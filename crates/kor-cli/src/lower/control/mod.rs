//! Gamma lowering, branch save/restore and the loop-shaped AST scans.

mod loops;

pub(super) use self::loops::{lower_for, lower_loop, lower_while};
use super::expr::lower_expr;
use super::memory::{alloc_slot, load_slot, state_value, store, store_slot, void};
use super::mono::MonoTy;
use super::types::build_error;
use super::{BranchStart, EarlyReturn, LocalSlot, LowerError, Lowerer, ResultExit};
use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId};
use kor_kir::{KirOp, KirRegionId, KirType, KirTypeId, KirValId};

pub(super) fn ensure_early_return(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    if lowerer.early_return.is_some() {
        return Ok(());
    }
    let ret_ty = lowerer.function_ret.clone();
    // Void functions still need the flag: a bare `return` inside a loop must
    // gate the remaining statements. The value slot is a dummy in that case.
    let value_slot = if matches!(ret_ty, MonoTy::Void | MonoTy::Never) {
        alloc_slot(lowerer, &MonoTy::Bool)?
    } else {
        alloc_slot(lowerer, &ret_ty)?
    };
    let flag = alloc_slot(lowerer, &MonoTy::Bool)?;
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, flag.ptr, cleared)?;
    lowerer.early_return = Some(EarlyReturn { value_slot, flag });
    Ok(())
}

pub(super) fn early_return_active(lowerer: &Lowerer<'_>) -> bool {
    lowerer.early_return.is_some() && !lowerer.loop_stack.is_empty()
}

/// Allocates the function-level exit slot used by nested `throw` statements.
/// The slot lives in the function root region so any branch can record the
/// error payload and flag without dominance problems.
pub(super) fn ensure_result_exit(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    if lowerer.result_exit.is_some() {
        return Ok(());
    }
    let Some(info) = lowerer.fallible else {
        return Ok(());
    };
    let err_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: info.err_ty,
        mutable: true,
    });
    let err_ptr = super::memory::alloc_kir_slot(lowerer, info.err_ty, err_ptr_ty)?;
    let err_slot = LocalSlot {
        ptr: err_ptr,
        ty: MonoTy::Never,
        ptr_ty: err_ptr_ty,
        aggregate: false,
        mutable: true,
        option: None,
        slice: None,
    };
    let flag = alloc_slot(lowerer, &MonoTy::Bool)?;
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, flag.ptr, cleared)?;
    lowerer.result_exit = Some(ResultExit { err_slot, flag });
    Ok(())
}

/// Replaces the normal function result with the recorded nested-throw result
/// when the exit flag is set.
pub(super) fn select_result_exit(
    lowerer: &mut Lowerer<'_>,
    normal: KirValId,
) -> Result<KirValId, LowerError> {
    let Some(exit) = lowerer.result_exit.clone() else {
        return Ok(normal);
    };
    let Some(info) = lowerer.fallible else {
        return Ok(normal);
    };
    let errored = load_slot(lowerer, &exit.flag)?;
    let stored = super::memory::load_kir(lowerer, exit.err_slot.ptr, info.err_ty)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let results = lowerer
        .builder
        .emit_op(
            KirOp::ResultErr {
                err_val: stored,
                result_ty: info.result_ty,
            },
            vec![info.result_ty],
        )
        .map_err(build_error)?;
    let err_result = results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("result exit produced no value"))?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(then_region, vec![err_result, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(else_region, vec![normal, else_state])
        .map_err(build_error)?;

    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            errored,
            inputs,
            vec![then_region, else_region],
            vec![info.result_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("result exit produced no value"))
}

/// Condition that is true only while the current region should keep running:
/// not broken, not continued and no early return recorded.
pub(super) fn run_condition(lowerer: &mut Lowerer<'_>) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let mut run = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    if let Some(context) = lowerer.loop_stack.last().cloned() {
        let broken = load_slot(lowerer, &context.break_slot)?;
        let continued = load_slot(lowerer, &context.continue_slot)?;
        let total = lowerer
            .builder
            .emit_op(KirOp::AddWrap(continued, broken), vec![bool_ty])
            .map_err(build_error)?[0];
        run = lowerer
            .builder
            .emit_op(KirOp::CmpEq(total, false_value), vec![bool_ty])
            .map_err(build_error)?[0];
    }
    if let Some(early) = lowerer.early_return.clone() {
        let returned = load_slot(lowerer, &early.flag)?;
        let not_run = lowerer
            .builder
            .emit_op(KirOp::CmpEq(run, false_value), vec![bool_ty])
            .map_err(build_error)?[0];
        let total = lowerer
            .builder
            .emit_op(KirOp::AddWrap(not_run, returned), vec![bool_ty])
            .map_err(build_error)?[0];
        run = lowerer
            .builder
            .emit_op(KirOp::CmpEq(total, false_value), vec![bool_ty])
            .map_err(build_error)?[0];
    }
    if let Some(exit) = lowerer.result_exit.clone() {
        let errored = load_slot(lowerer, &exit.flag)?;
        run = and_not(lowerer, run, errored)?;
    }
    Ok(run)
}

/// Returns true when the body contains any loop. Loops need early-return
/// slots, so those are allocated in the function root region where their
/// addresses dominate every branch and loop that reads or writes them.
pub(super) fn body_has_loop(lowerer: &Lowerer<'_>, body: &HirBlock) -> bool {
    block_has_loop(lowerer, body, true)
}

/// True only when the body contains a real loop construct. Mixed-return
/// switches also need early-return slots, but they do not change return
/// lowering semantics the way loops do.
pub(super) fn body_has_real_loop(lowerer: &Lowerer<'_>, body: &HirBlock) -> bool {
    block_has_loop(lowerer, body, false)
}

pub(super) fn expr_contains_mixed_switch(lowerer: &Lowerer<'_>, expr_id: HirExprId) -> bool {
    let Some(expr) = lowerer.hir.exprs.get(expr_id) else {
        return false;
    };
    match &expr.kind {
        kor_hir::HirExprKind::Switch { scrutinee, arms } => {
            switch_has_mixed_arms(lowerer, arms)
                || expr_contains_mixed_switch(lowerer, *scrutinee)
                || arms
                    .iter()
                    .any(|arm| expr_contains_mixed_switch(lowerer, arm.body))
        }
        kor_hir::HirExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_contains_mixed_switch(lowerer, *cond)
                || block_contains_mixed_switch(lowerer, then_block)
                || else_contains_mixed_switch(lowerer, else_branch.as_ref())
        }
        kor_hir::HirExprKind::IfConst {
            value,
            then_block,
            else_branch,
            ..
        } => {
            expr_contains_mixed_switch(lowerer, *value)
                || block_contains_mixed_switch(lowerer, then_block)
                || else_contains_mixed_switch(lowerer, else_branch.as_ref())
        }
        kor_hir::HirExprKind::Block(block) | kor_hir::HirExprKind::RawBlock(block) => {
            block_contains_mixed_switch(lowerer, block)
        }
        kor_hir::HirExprKind::While { cond, body } => {
            expr_contains_mixed_switch(lowerer, *cond) || block_contains_mixed_switch(lowerer, body)
        }
        kor_hir::HirExprKind::Loop { body } => block_contains_mixed_switch(lowerer, body),
        kor_hir::HirExprKind::For { iterable, body, .. } => {
            expr_contains_mixed_switch(lowerer, *iterable)
                || block_contains_mixed_switch(lowerer, body)
        }
        kor_hir::HirExprKind::Binary { lhs, rhs, .. }
        | kor_hir::HirExprKind::Coalesce { lhs, rhs } => {
            expr_contains_mixed_switch(lowerer, *lhs) || expr_contains_mixed_switch(lowerer, *rhs)
        }
        kor_hir::HirExprKind::Unary { operand, .. } => {
            expr_contains_mixed_switch(lowerer, *operand)
        }
        kor_hir::HirExprKind::Call { args, .. } => args
            .iter()
            .any(|arg| expr_contains_mixed_switch(lowerer, *arg)),
        kor_hir::HirExprKind::MethodCall { receiver, args, .. } => {
            expr_contains_mixed_switch(lowerer, *receiver)
                || args
                    .iter()
                    .any(|arg| expr_contains_mixed_switch(lowerer, *arg))
        }
        kor_hir::HirExprKind::Index { base, index } => {
            expr_contains_mixed_switch(lowerer, *base)
                || expr_contains_mixed_switch(lowerer, *index)
        }
        kor_hir::HirExprKind::SubSlice {
            base, start, end, ..
        } => {
            expr_contains_mixed_switch(lowerer, *base)
                || start.is_some_and(|start| expr_contains_mixed_switch(lowerer, start))
                || end.is_some_and(|end| expr_contains_mixed_switch(lowerer, end))
        }
        kor_hir::HirExprKind::Range { start, end, .. } => {
            expr_contains_mixed_switch(lowerer, *start) || expr_contains_mixed_switch(lowerer, *end)
        }
        kor_hir::HirExprKind::Deref(inner)
        | kor_hir::HirExprKind::Move(inner)
        | kor_hir::HirExprKind::Inout(inner)
        | kor_hir::HirExprKind::Try(inner)
        | kor_hir::HirExprKind::Throw(inner) => expr_contains_mixed_switch(lowerer, *inner),
        kor_hir::HirExprKind::Catch { expr, fallback } => {
            expr_contains_mixed_switch(lowerer, *expr)
                || expr_contains_mixed_switch(lowerer, *fallback)
        }
        kor_hir::HirExprKind::StructLit { fields, .. } => fields
            .iter()
            .any(|(_, value)| expr_contains_mixed_switch(lowerer, *value)),
        kor_hir::HirExprKind::TypeInst { base, .. }
        | kor_hir::HirExprKind::FieldAccess { base, .. } => {
            expr_contains_mixed_switch(lowerer, *base)
        }
        kor_hir::HirExprKind::ArrayLit(items) => items
            .iter()
            .any(|item| expr_contains_mixed_switch(lowerer, *item)),
        kor_hir::HirExprKind::ArrayRepeat { value, count } => {
            expr_contains_mixed_switch(lowerer, *value)
                || expr_contains_mixed_switch(lowerer, *count)
        }
        _ => false,
    }
}

/// True when a switch returns from some but not every arm: the statement
/// gamma must then gate the statements that follow it.
fn switch_has_mixed_arms(lowerer: &Lowerer<'_>, arms: &[kor_hir::HirSwitchArm]) -> bool {
    let any_returns = arms
        .iter()
        .any(|arm| super::flow::arm_returns(lowerer, arm.body));
    let all_returns = arms
        .iter()
        .all(|arm| super::flow::arm_returns(lowerer, arm.body));
    any_returns && !all_returns
}

fn else_contains_mixed_switch(
    lowerer: &Lowerer<'_>,
    else_branch: Option<&kor_hir::HirElse>,
) -> bool {
    match else_branch {
        Some(kor_hir::HirElse::Block(block)) => block_contains_mixed_switch(lowerer, block),
        Some(kor_hir::HirElse::If(inner)) => expr_contains_mixed_switch(lowerer, *inner),
        None => false,
    }
}

fn block_contains_mixed_switch(lowerer: &Lowerer<'_>, block: &HirBlock) -> bool {
    block.stmts.iter().any(|stmt| {
        let Some(stmt) = lowerer.hir.stmts.get(*stmt) else {
            return false;
        };
        match &stmt.kind {
            kor_hir::HirStmtKind::Guard {
                cond, else_block, ..
            } => {
                expr_contains_mixed_switch(lowerer, *cond)
                    || block_contains_mixed_switch(lowerer, else_block)
            }
            kor_hir::HirStmtKind::GuardConst {
                value, else_block, ..
            } => {
                expr_contains_mixed_switch(lowerer, *value)
                    || block_contains_mixed_switch(lowerer, else_block)
            }
            kor_hir::HirStmtKind::Binding { init, .. } => {
                expr_contains_mixed_switch(lowerer, *init)
            }
            kor_hir::HirStmtKind::MetaConst { value, .. } => {
                expr_contains_mixed_switch(lowerer, *value)
            }
            kor_hir::HirStmtKind::Defer { body, .. } => expr_contains_mixed_switch(lowerer, *body),
            kor_hir::HirStmtKind::Expr { expr } => expr_contains_mixed_switch(lowerer, *expr),
            kor_hir::HirStmtKind::Return { value } => {
                value.is_some_and(|value| expr_contains_mixed_switch(lowerer, value))
            }
            kor_hir::HirStmtKind::Break { .. } | kor_hir::HirStmtKind::Continue { .. } => false,
        }
    })
}

fn block_has_loop(lowerer: &Lowerer<'_>, block: &HirBlock, mixed: bool) -> bool {
    block
        .stmts
        .iter()
        .any(|stmt| stmt_has_loop(lowerer, *stmt, mixed))
}

fn stmt_has_loop(lowerer: &Lowerer<'_>, stmt_id: kor_hir::HirStmtId, mixed: bool) -> bool {
    let Some(stmt) = lowerer.hir.stmts.get(stmt_id) else {
        return false;
    };
    match &stmt.kind {
        kor_hir::HirStmtKind::Return { .. }
        | kor_hir::HirStmtKind::Break { .. }
        | kor_hir::HirStmtKind::Continue { .. } => false,
        kor_hir::HirStmtKind::Guard {
            cond, else_block, ..
        } => expr_has_loop(lowerer, *cond, mixed) || block_has_loop(lowerer, else_block, mixed),
        kor_hir::HirStmtKind::GuardConst {
            value, else_block, ..
        } => expr_has_loop(lowerer, *value, mixed) || block_has_loop(lowerer, else_block, mixed),
        kor_hir::HirStmtKind::Binding { init, .. } => expr_has_loop(lowerer, *init, mixed),
        kor_hir::HirStmtKind::MetaConst { value, .. } => expr_has_loop(lowerer, *value, mixed),
        kor_hir::HirStmtKind::Defer { body, .. } => expr_has_loop(lowerer, *body, mixed),
        kor_hir::HirStmtKind::Expr { expr } => expr_has_loop(lowerer, *expr, mixed),
    }
}

fn expr_has_loop(lowerer: &Lowerer<'_>, expr_id: HirExprId, mixed: bool) -> bool {
    let Some(expr) = lowerer.hir.exprs.get(expr_id) else {
        return false;
    };
    let any = |ids: &[HirExprId]| ids.iter().any(|id| expr_has_loop(lowerer, *id, mixed));
    match &expr.kind {
        kor_hir::HirExprKind::While { .. }
        | kor_hir::HirExprKind::For { .. }
        | kor_hir::HirExprKind::Loop { .. } => true,
        kor_hir::HirExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_has_loop(lowerer, *cond, mixed)
                || block_has_loop(lowerer, then_block, mixed)
                || match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => block_has_loop(lowerer, block, mixed),
                    Some(kor_hir::HirElse::If(inner)) => expr_has_loop(lowerer, *inner, mixed),
                    None => false,
                }
        }
        kor_hir::HirExprKind::IfConst {
            value,
            then_block,
            else_branch,
            ..
        } => {
            expr_has_loop(lowerer, *value, mixed)
                || block_has_loop(lowerer, then_block, mixed)
                || match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => block_has_loop(lowerer, block, mixed),
                    Some(kor_hir::HirElse::If(inner)) => expr_has_loop(lowerer, *inner, mixed),
                    None => false,
                }
        }
        kor_hir::HirExprKind::RawBlock(block) | kor_hir::HirExprKind::Block(block) => {
            block_has_loop(lowerer, block, mixed)
        }
        kor_hir::HirExprKind::Switch { scrutinee, arms } => {
            (mixed && switch_has_mixed_arms(lowerer, arms))
                || expr_has_loop(lowerer, *scrutinee, mixed)
                || arms
                    .iter()
                    .any(|arm| expr_has_loop(lowerer, arm.body, mixed))
        }
        kor_hir::HirExprKind::Unary { operand, .. } => expr_has_loop(lowerer, *operand, mixed),
        kor_hir::HirExprKind::Binary { lhs, rhs, .. } => {
            expr_has_loop(lowerer, *lhs, mixed) || expr_has_loop(lowerer, *rhs, mixed)
        }
        kor_hir::HirExprKind::Call { args, .. } => any(args),
        kor_hir::HirExprKind::MethodCall { receiver, args, .. } => {
            expr_has_loop(lowerer, *receiver, mixed) || any(args)
        }
        kor_hir::HirExprKind::Index { base, index } => {
            expr_has_loop(lowerer, *base, mixed) || expr_has_loop(lowerer, *index, mixed)
        }
        kor_hir::HirExprKind::SubSlice {
            base, start, end, ..
        } => {
            expr_has_loop(lowerer, *base, mixed)
                || start.is_some_and(|start| expr_has_loop(lowerer, start, mixed))
                || end.is_some_and(|end| expr_has_loop(lowerer, end, mixed))
        }
        kor_hir::HirExprKind::Range { start, end, .. } => {
            expr_has_loop(lowerer, *start, mixed) || expr_has_loop(lowerer, *end, mixed)
        }
        kor_hir::HirExprKind::Coalesce { lhs, rhs } => {
            expr_has_loop(lowerer, *lhs, mixed) || expr_has_loop(lowerer, *rhs, mixed)
        }
        kor_hir::HirExprKind::Deref(inner)
        | kor_hir::HirExprKind::Move(inner)
        | kor_hir::HirExprKind::Inout(inner)
        | kor_hir::HirExprKind::Try(inner)
        | kor_hir::HirExprKind::Throw(inner) => expr_has_loop(lowerer, *inner, mixed),
        kor_hir::HirExprKind::Catch { expr, fallback } => {
            expr_has_loop(lowerer, *expr, mixed) || expr_has_loop(lowerer, *fallback, mixed)
        }
        kor_hir::HirExprKind::StructLit { fields, .. } => fields
            .iter()
            .any(|(_, value)| expr_has_loop(lowerer, *value, mixed)),
        kor_hir::HirExprKind::TypeInst { base, .. }
        | kor_hir::HirExprKind::FieldAccess { base, .. } => expr_has_loop(lowerer, *base, mixed),
        kor_hir::HirExprKind::ArrayLit(items) => any(items),
        kor_hir::HirExprKind::ArrayRepeat { value, count } => {
            expr_has_loop(lowerer, *value, mixed) || expr_has_loop(lowerer, *count, mixed)
        }
        _ => false,
    }
}

/// True when a nested block can leave the function or the loop while more code
/// is still emitted after it.
///
/// The block walker (`lower_block_stmts`) keeps no notion of "this statement
/// ended the function": its tail value is simply the last statement's value,
/// and an `if` used as a statement hands its branch gamma a value that the
/// enclosing region throws away. So a `return` that sits inside an `if` arm, an
/// `else` arm, a `switch` arm or a bare block is silently dropped unless the
/// root early-return value and flag slots exist to carry it out. Loops already
/// force those slots through [`body_has_loop`]; this scan covers the loop-free
/// shapes, which otherwise miscompile to whichever statement comes last.
pub(super) fn body_has_nested_early_return(lowerer: &Lowerer<'_>, body: &HirBlock) -> bool {
    block_needs_early_return(lowerer, body, true)
}

fn block_needs_early_return(lowerer: &Lowerer<'_>, block: &HirBlock, at_tail: bool) -> bool {
    let last_index = block.stmts.len().saturating_sub(1);
    for (index, stmt_id) in block.stmts.iter().enumerate() {
        let Some(stmt) = lowerer.hir.stmts.get(*stmt_id) else {
            continue;
        };
        let is_last = index == last_index;
        match &stmt.kind {
            kor_hir::HirStmtKind::Return { value } => {
                if !is_last || !at_tail {
                    return true;
                }
                if value.is_some_and(|value| expr_needs_early_return(lowerer, value, false)) {
                    return true;
                }
            }
            kor_hir::HirStmtKind::Break { .. } | kor_hir::HirStmtKind::Continue { .. } => {
                if !is_last || !at_tail {
                    return true;
                }
            }
            kor_hir::HirStmtKind::Guard {
                cond, else_block, ..
            }
            | kor_hir::HirStmtKind::GuardConst {
                value: cond,
                else_block,
                ..
            } => {
                if expr_needs_early_return(lowerer, *cond, false)
                    || block_needs_early_return(lowerer, else_block, false)
                {
                    return true;
                }
            }
            kor_hir::HirStmtKind::Binding { init, .. } => {
                if expr_needs_early_return(lowerer, *init, false) {
                    return true;
                }
            }
            kor_hir::HirStmtKind::MetaConst { value, .. }
            | kor_hir::HirStmtKind::Defer { body: value, .. } => {
                if expr_needs_early_return(lowerer, *value, false) {
                    return true;
                }
            }
            kor_hir::HirStmtKind::Expr { expr } => {
                if expr_needs_early_return(lowerer, *expr, is_last && at_tail) {
                    return true;
                }
            }
        }
    }
    false
}

fn expr_needs_early_return(lowerer: &Lowerer<'_>, expr_id: HirExprId, at_tail: bool) -> bool {
    let Some(expr) = lowerer.hir.exprs.get(expr_id) else {
        return false;
    };
    let any = |ids: &[HirExprId]| {
        ids.iter()
            .any(|id| expr_needs_early_return(lowerer, *id, false))
    };
    match &expr.kind {
        kor_hir::HirExprKind::If {
            cond,
            then_block,
            else_branch,
        }
        | kor_hir::HirExprKind::IfConst {
            value: cond,
            then_block,
            else_branch,
            ..
        } => {
            expr_needs_early_return(lowerer, *cond, false)
                || block_needs_early_return(lowerer, then_block, at_tail)
                || match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        block_needs_early_return(lowerer, block, at_tail)
                    }
                    Some(kor_hir::HirElse::If(inner)) => {
                        expr_needs_early_return(lowerer, *inner, at_tail)
                    }
                    None => false,
                }
        }
        kor_hir::HirExprKind::Block(block) | kor_hir::HirExprKind::RawBlock(block) => {
            block_needs_early_return(lowerer, block, at_tail)
        }
        kor_hir::HirExprKind::Switch { scrutinee, arms } => {
            expr_needs_early_return(lowerer, *scrutinee, false)
                || arms
                    .iter()
                    .any(|arm| block_needs_early_return_expr(lowerer, arm.body))
        }
        kor_hir::HirExprKind::While { cond, body } => {
            expr_needs_early_return(lowerer, *cond, false)
                || block_needs_early_return(lowerer, body, false)
        }
        kor_hir::HirExprKind::Loop { body } => block_needs_early_return(lowerer, body, false),
        kor_hir::HirExprKind::For { iterable, body, .. } => {
            expr_needs_early_return(lowerer, *iterable, false)
                || block_needs_early_return(lowerer, body, false)
        }
        kor_hir::HirExprKind::Binary { lhs, rhs, .. }
        | kor_hir::HirExprKind::Coalesce { lhs, rhs }
        | kor_hir::HirExprKind::Range {
            start: lhs,
            end: rhs,
            ..
        } => {
            expr_needs_early_return(lowerer, *lhs, false)
                || expr_needs_early_return(lowerer, *rhs, false)
        }
        kor_hir::HirExprKind::Unary { operand, .. }
        | kor_hir::HirExprKind::Deref(operand)
        | kor_hir::HirExprKind::Move(operand)
        | kor_hir::HirExprKind::Inout(operand)
        | kor_hir::HirExprKind::Try(operand)
        | kor_hir::HirExprKind::Throw(operand)
        | kor_hir::HirExprKind::TypeInst { base: operand, .. }
        | kor_hir::HirExprKind::FieldAccess { base: operand, .. } => {
            expr_needs_early_return(lowerer, *operand, false)
        }
        kor_hir::HirExprKind::Call { args, .. } => any(args),
        kor_hir::HirExprKind::MethodCall { receiver, args, .. } => {
            expr_needs_early_return(lowerer, *receiver, false) || any(args)
        }
        kor_hir::HirExprKind::Index { base, index } => {
            expr_needs_early_return(lowerer, *base, false)
                || expr_needs_early_return(lowerer, *index, false)
        }
        kor_hir::HirExprKind::SubSlice {
            base, start, end, ..
        } => {
            expr_needs_early_return(lowerer, *base, false)
                || start.is_some_and(|start| expr_needs_early_return(lowerer, start, false))
                || end.is_some_and(|end| expr_needs_early_return(lowerer, end, false))
        }
        kor_hir::HirExprKind::Catch { expr, fallback } => {
            expr_needs_early_return(lowerer, *expr, false)
                || expr_needs_early_return(lowerer, *fallback, false)
        }
        kor_hir::HirExprKind::StructLit { fields, .. } => fields
            .iter()
            .any(|(_, value)| expr_needs_early_return(lowerer, *value, false)),
        kor_hir::HirExprKind::ArrayLit(items) => any(items),
        kor_hir::HirExprKind::ArrayRepeat { value, count } => {
            expr_needs_early_return(lowerer, *value, false)
                || expr_needs_early_return(lowerer, *count, false)
        }
        _ => false,
    }
}

/// A `switch` arm body is an expression, but its statements live in a block, so
/// the scan has to step through that block on the arm's behalf.
fn block_needs_early_return_expr(lowerer: &Lowerer<'_>, body: HirExprId) -> bool {
    match lowerer.hir.exprs.get(body).map(|node| &node.kind) {
        Some(kor_hir::HirExprKind::Block(block) | kor_hir::HirExprKind::RawBlock(block)) => {
            block_needs_early_return(lowerer, block, false)
        }
        _ => expr_needs_early_return(lowerer, body, false),
    }
}

/// Records an early `return` only while the region is still live.
///
/// Without the gate a second `return` later in the same block overwrites the
/// value the first one recorded, which is how a nested `if .. return` ends up
/// silently losing to the statement that follows it.
pub(super) fn guarded_early_return(
    lowerer: &mut Lowerer<'_>,
    value: Option<HirExprId>,
) -> Result<(), LowerError> {
    let run = run_condition(lowerer)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    match value {
        Some(value) => lower_early_return(lowerer, value)?,
        None => mark_void_return(lowerer)?,
    }
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    let then_value = void(lowerer)?;
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    let else_value = void(lowerer)?;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        run,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    Ok(())
}

pub(super) fn lower_early_return(
    lowerer: &mut Lowerer<'_>,
    value: kor_hir::HirExprId,
) -> Result<(), LowerError> {
    let Some(early) = lowerer.early_return.clone() else {
        return Err(LowerError::new("early return slot is missing"));
    };
    let raw = lower_expr(lowerer, value)?;
    store_slot(lowerer, &early.value_slot, raw)?;
    super::flow::emit_hooks_range(lowerer, 0, false)?;
    let true_value = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, early.flag.ptr, true_value)?;
    Ok(())
}

/// Bare `return` in a void function: record the flag so gated statements stop.
pub(super) fn mark_void_return(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    let Some(early) = lowerer.early_return.clone() else {
        return Ok(());
    };
    super::flow::emit_hooks_range(lowerer, 0, false)?;
    let true_value = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, early.flag.ptr, true_value)
}

pub(super) fn with_early_guard(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
) -> Result<KirValId, LowerError> {
    let Some(early) = lowerer.early_return.clone() else {
        return Ok(condition);
    };
    let returned = load_slot(lowerer, &early.flag)?;
    and_not(lowerer, condition, returned)
}

pub(super) fn select_early_return(
    lowerer: &mut Lowerer<'_>,
    normal: KirValId,
) -> Result<KirValId, LowerError> {
    let Some(early) = lowerer.early_return.clone() else {
        return Ok(normal);
    };
    let condition = load_slot(lowerer, &early.flag)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let returned = if matches!(lowerer.function_ret, MonoTy::Void | MonoTy::Never) {
        void(lowerer)?
    } else {
        let raw = load_slot(lowerer, &early.value_slot)?;
        super::flow::finish_return_value(lowerer, raw)?
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(then_region, vec![returned, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(else_region, vec![normal, else_state])
        .map_err(build_error)?;

    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            vec![lowerer.function_result_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("early return selection produced no value"))
}

pub(super) fn lower_if(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    cond: HirExprId,
    then_block: &HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
) -> Result<KirValId, LowerError> {
    let condition = lower_expr(lowerer, cond)?;
    let value_ty = lowerer.expr_ty(expr);
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let then_region = lower_if_branch(lowerer, Some(then_block), &slots, &value_ty)?;
    let else_region = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            lower_if_branch(lowerer, Some(block), &slots, &value_ty)?
        }
        Some(kor_hir::HirElse::If(if_expr)) => {
            lower_else_if_branch(lowerer, *if_expr, &slots, &value_ty)?
        }
        None => lower_if_branch(lowerer, None, &slots, &value_ty)?,
    };
    let mut inputs = vec![branch_state];
    for (_, slot) in &slots {
        inputs.push(slot.ptr);
    }
    let value_ty_id = super::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &value_ty,
    )?;
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            vec![value_ty_id, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("if produced no value"))
}

fn lower_if_branch(
    lowerer: &mut Lowerer<'_>,
    block: Option<&HirBlock>,
    slots: &[(SymId, LocalSlot)],
    value_ty: &MonoTy,
) -> Result<KirRegionId, LowerError> {
    let want_value = !matches!(value_ty, MonoTy::Void | MonoTy::Never);
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = if let Some(block) = block {
        let (value, _) = lowerer.lower_block_scoped(block)?;
        if want_value { value } else { void(lowerer)? }
    } else {
        void(lowerer)?
    };
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok(region)
}

fn lower_else_if_branch(
    lowerer: &mut Lowerer<'_>,
    if_expr: HirExprId,
    slots: &[(SymId, LocalSlot)],
    value_ty: &MonoTy,
) -> Result<KirRegionId, LowerError> {
    let want_value = !matches!(value_ty, MonoTy::Void | MonoTy::Never);
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = lower_expr(lowerer, if_expr)?;
    let value = if want_value { value } else { void(lowerer)? };
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok(region)
}

pub(super) fn and_not(
    lowerer: &mut Lowerer<'_>,
    lhs: KirValId,
    rhs: KirValId,
) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let not_lhs = lowerer
        .builder
        .emit_op(KirOp::CmpEq(lhs, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let total = lowerer
        .builder
        .emit_op(KirOp::AddWrap(not_lhs, rhs), vec![bool_ty])
        .map_err(build_error)?[0];
    Ok(lowerer
        .builder
        .emit_op(KirOp::CmpEq(total, false_value), vec![bool_ty])
        .map_err(build_error)?[0])
}

pub(super) fn begin_branch(
    lowerer: &mut Lowerer<'_>,
    slots: &[(SymId, LocalSlot)],
) -> Result<BranchStart, LowerError> {
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    let mut params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in slots {
        params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let region = lowerer
        .builder
        .begin_region(params.clone())
        .map_err(build_error)?;
    lowerer.state = Some(params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = params[index + 1];
        }
    }
    Ok((region, params, (saved_env, saved_state)))
}

pub(super) fn restore_branch(
    lowerer: &mut Lowerer<'_>,
    saved: (
        std::collections::BTreeMap<SymId, LocalSlot>,
        Option<KirValId>,
    ),
) {
    lowerer.env = saved.0;
    lowerer.state = saved.1;
}

pub(super) fn capture_slots(lowerer: &Lowerer<'_>) -> Vec<(SymId, LocalSlot)> {
    lowerer
        .env
        .iter()
        .map(|(name, slot)| (*name, slot.clone()))
        .collect()
}

pub(super) fn lower_guarded_return(
    lowerer: &mut Lowerer<'_>,
    value: Option<HirExprId>,
) -> Result<KirValId, LowerError> {
    let Some(early) = lowerer.early_return.clone() else {
        return Err(LowerError::new("guarded return has no early slot"));
    };
    let returned = load_slot(lowerer, &early.flag)?;
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::CmpEq(returned, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let slots = capture_slots(lowerer);
    let branch_state = state_value(lowerer)?;

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let raw = match value {
        Some(value) => lower_expr(lowerer, value)?,
        None => void(lowerer)?,
    };
    super::flow::run_exit_hooks(lowerer, false)?;
    let returned_value = super::flow::finish_return_value(lowerer, raw)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(then_region, vec![returned_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let early_value = if matches!(lowerer.function_ret, MonoTy::Void | MonoTy::Never) {
        void(lowerer)?
    } else {
        let stored = load_slot(lowerer, &early.value_slot)?;
        super::flow::finish_return_value(lowerer, stored)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(else_region, vec![early_value, else_state])
        .map_err(build_error)?;

    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            vec![lowerer.function_result_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("guarded return produced no value"))
}

pub(super) fn emit_gamma_flow(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    branch_state: KirValId,
    slots: &[(SymId, LocalSlot)],
    branches: Vec<KirRegionId>,
) -> Result<KirValId, LowerError> {
    let value_ty = lowerer.function_result_ty;
    emit_gamma_typed(lowerer, condition, branch_state, slots, branches, value_ty)
}

pub(super) fn emit_gamma_typed(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    branch_state: KirValId,
    slots: &[(SymId, LocalSlot)],
    branches: Vec<KirRegionId>,
    value_ty: KirTypeId,
) -> Result<KirValId, LowerError> {
    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            branches,
            vec![value_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("flow gamma produced no value"))
}
