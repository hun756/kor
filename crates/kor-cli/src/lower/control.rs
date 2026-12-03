//! Gamma and Theta lowering for `if` and `while`, plus branch save/restore.

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId};
use kor_kir::{KirOp, KirRegionId, KirType, KirTypeId, KirValId};

use super::expr::lower_expr;
use super::memory::{alloc_slot, load_slot, state_value, store, store_slot, void};
use super::mono::MonoTy;
use super::types::build_error;
use super::{BranchStart, EarlyReturn, LocalSlot, LoopContext, LowerError, Lowerer, ResultExit};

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
            let any_returns = arms
                .iter()
                .any(|arm| super::flow::arm_returns(lowerer, arm.body));
            let all_returns = arms
                .iter()
                .all(|arm| super::flow::arm_returns(lowerer, arm.body));
            (any_returns && !all_returns)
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
                || match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        block_contains_mixed_switch(lowerer, block)
                    }
                    Some(kor_hir::HirElse::If(inner)) => {
                        expr_contains_mixed_switch(lowerer, *inner)
                    }
                    None => false,
                }
        }
        kor_hir::HirExprKind::IfConst {
            value,
            then_block,
            else_branch,
            ..
        } => {
            expr_contains_mixed_switch(lowerer, *value)
                || block_contains_mixed_switch(lowerer, then_block)
                || match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        block_contains_mixed_switch(lowerer, block)
                    }
                    Some(kor_hir::HirElse::If(inner)) => {
                        expr_contains_mixed_switch(lowerer, *inner)
                    }
                    None => false,
                }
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
            let any_returns = arms
                .iter()
                .any(|arm| super::flow::arm_returns(lowerer, arm.body));
            let all_returns = arms
                .iter()
                .all(|arm| super::flow::arm_returns(lowerer, arm.body));
            (mixed && any_returns && !all_returns)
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

fn with_early_guard(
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
    let want_value = !matches!(value_ty, MonoTy::Void | MonoTy::Never);
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let then_region = lower_if_branch(lowerer, Some(then_block), &slots, want_value)?;
    let else_region = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            lower_if_branch(lowerer, Some(block), &slots, want_value)?
        }
        Some(kor_hir::HirElse::If(if_expr)) => {
            lower_else_if_branch(lowerer, *if_expr, &slots, want_value)?
        }
        None => lower_if_branch(lowerer, None, &slots, want_value)?,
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
    want_value: bool,
) -> Result<KirRegionId, LowerError> {
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = if let Some(block) = block {
        let (value, _) = lowerer.lower_block(block)?;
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
    want_value: bool,
) -> Result<KirRegionId, LowerError> {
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

pub(super) fn lower_while(
    lowerer: &mut Lowerer<'_>,
    cond: HirExprId,
    body: &HirBlock,
) -> Result<(), LowerError> {
    ensure_early_return(lowerer)?;
    let slots = capture_slots(lowerer);
    let break_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let continue_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    let base_state = state_value(lowerer)?;

    let mut body_params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in &slots {
        body_params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let body_region = lowerer
        .builder
        .begin_region(body_params.clone())
        .map_err(build_error)?;
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    lowerer.state = Some(body_params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = body_params[index + 1];
        }
    }

    let condition = lower_expr(lowerer, cond)?;
    let branch_state = state_value(lowerer)?;

    let (then_region, _then_params, then_saved) = begin_branch(lowerer, &slots)?;
    lowerer.loop_stack.push(LoopContext {
        break_slot: break_slot.clone(),
        continue_slot: continue_slot.clone(),
        defer_base: lowerer.defers.len(),
    });
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    lower_loop_body(lowerer, body)?;
    lowerer.loop_stack.pop();
    let then_state = state_value(lowerer)?;
    let mut then_results = vec![then_state];
    then_results.extend(_then_params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(then_region, then_results)
        .map_err(build_error)?;
    restore_branch(lowerer, then_saved);

    let (else_region, _else_params, else_saved) = begin_branch(lowerer, &slots)?;
    let else_state = state_value(lowerer)?;
    let mut else_results = vec![else_state];
    else_results.extend(_else_params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(else_region, else_results)
        .map_err(build_error)?;
    restore_branch(lowerer, else_saved);

    let mut inputs = vec![branch_state];
    inputs.extend(body_params.iter().skip(1).copied());
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
    let gamma = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            result_types.clone(),
        )
        .map_err(build_error)?;
    let _body_state = gamma
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("while branch produced no state"))?;
    lowerer.state = gamma.first().copied();
    let broken = load_slot(lowerer, &break_slot)?;
    let next_condition = and_not(lowerer, condition, broken)?;
    let next_condition = with_early_guard(lowerer, next_condition)?;
    let final_state = state_value(lowerer)?;
    let mut body_results = vec![final_state];
    body_results.extend(body_params.iter().skip(1).copied());
    body_results.push(next_condition);
    lowerer
        .builder
        .finish_region(body_region, body_results)
        .map_err(build_error)?;
    lowerer.env = saved_env;
    lowerer.state = saved_state;

    let mut init_args = vec![base_state];
    init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let theta = lowerer
        .builder
        .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
        .map_err(build_error)?;
    lowerer.state = theta.first().copied();
    Ok(())
}

fn mono_is_integer(ty: &MonoTy) -> bool {
    matches!(
        ty,
        MonoTy::I8
            | MonoTy::I16
            | MonoTy::I32
            | MonoTy::I64
            | MonoTy::U8
            | MonoTy::U16
            | MonoTy::U32
            | MonoTy::U64
            | MonoTy::Isize
            | MonoTy::Usize
            | MonoTy::TypeParam(_)
    )
}

pub(super) fn lower_for(
    lowerer: &mut Lowerer<'_>,
    binding: SymId,
    iterable: HirExprId,
    body: &HirBlock,
) -> Result<(), LowerError> {
    ensure_early_return(lowerer)?;
    let Some(kor_hir::HirExpr {
        kind:
            kor_hir::HirExprKind::Range {
                start,
                end,
                inclusive,
            },
        ..
    }) = lowerer.hir.exprs.get(iterable).cloned()
    else {
        return Err(LowerError::new("`for` iterable is not a range"));
    };
    let start_literal = match lowerer.hir.exprs.get(start).map(|expr| expr.kind.clone()) {
        Some(kor_hir::HirExprKind::IntLit(value)) => Some(value),
        _ => None,
    };
    let end_ty = lowerer.expr_ty(end);
    let loop_ty = if start_literal.is_some() && mono_is_integer(&end_ty) {
        end_ty
    } else {
        lowerer.expr_ty(start)
    };
    let start_value = match start_literal {
        Some(value) if loop_ty != lowerer.expr_ty(start) => {
            let ty_id = super::expr::mono_kir(lowerer, &loop_ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)?
        }
        _ => lower_expr(lowerer, start)?,
    };
    let end_value = lower_expr(lowerer, end)?;
    let cur_slot = alloc_slot(lowerer, &loop_ty)?;
    store(lowerer, cur_slot.ptr, start_value)?;
    let iter_slot = alloc_slot(lowerer, &loop_ty)?;
    store(lowerer, iter_slot.ptr, start_value)?;
    lowerer.env.insert(binding, iter_slot.clone());

    let slots = capture_slots(lowerer);
    let break_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let continue_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    let base_state = state_value(lowerer)?;

    let mut body_params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in &slots {
        body_params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let body_region = lowerer
        .builder
        .begin_region(body_params.clone())
        .map_err(build_error)?;
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    lowerer.state = Some(body_params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = body_params[index + 1];
        }
    }

    let cur = load_slot(lowerer, &cur_slot)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(
            if inclusive {
                KirOp::CmpSle(cur, end_value)
            } else {
                KirOp::CmpSlt(cur, end_value)
            },
            vec![bool_ty],
        )
        .map_err(build_error)?[0];
    store(lowerer, iter_slot.ptr, cur)?;
    let branch_state = state_value(lowerer)?;

    let (then_region, _then_params, then_saved) = begin_branch(lowerer, &slots)?;
    lowerer.loop_stack.push(LoopContext {
        break_slot: break_slot.clone(),
        continue_slot: continue_slot.clone(),
        defer_base: lowerer.defers.len(),
    });
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    lower_loop_body(lowerer, body)?;
    lowerer.loop_stack.pop();
    let then_state = state_value(lowerer)?;
    let mut then_results = vec![then_state];
    then_results.extend(_then_params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(then_region, then_results)
        .map_err(build_error)?;
    restore_branch(lowerer, then_saved);

    let (else_region, _else_params, else_saved) = begin_branch(lowerer, &slots)?;
    let else_state = state_value(lowerer)?;
    let mut else_results = vec![else_state];
    else_results.extend(_else_params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(else_region, else_results)
        .map_err(build_error)?;
    restore_branch(lowerer, else_saved);

    let mut inputs = vec![branch_state];
    inputs.extend(body_params.iter().skip(1).copied());
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
    let gamma = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            result_types.clone(),
        )
        .map_err(build_error)?;
    let _body_state = gamma
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("for branch produced no state"))?;
    lowerer.state = gamma.first().copied();
    let broken = load_slot(lowerer, &break_slot)?;
    let mut next_condition = and_not(lowerer, condition, broken)?;
    if inclusive {
        let at_end = lowerer
            .builder
            .emit_op(KirOp::CmpNe(cur, end_value), vec![bool_ty])
            .map_err(build_error)?[0];
        next_condition = and_bools(lowerer, next_condition, at_end)?;
    }
    let next_condition = with_early_guard(lowerer, next_condition)?;
    let loop_kir = super::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &loop_ty,
    )?;
    let one = lowerer
        .builder
        .emit_const_int(loop_kir, 1)
        .map_err(build_error)?;
    let next = lowerer
        .builder
        .emit_op(KirOp::AddWrap(cur, one), vec![loop_kir])
        .map_err(build_error)?[0];
    store(lowerer, cur_slot.ptr, next)?;
    let final_state = state_value(lowerer)?;
    let mut body_results = vec![final_state];
    body_results.extend(body_params.iter().skip(1).copied());
    body_results.push(next_condition);
    lowerer
        .builder
        .finish_region(body_region, body_results)
        .map_err(build_error)?;
    lowerer.env = saved_env;
    lowerer.state = saved_state;

    let mut init_args = vec![base_state];
    init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let theta = lowerer
        .builder
        .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
        .map_err(build_error)?;
    lowerer.state = theta.first().copied();
    Ok(())
}

fn and_bools(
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
    let not_rhs = lowerer
        .builder
        .emit_op(KirOp::CmpEq(rhs, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let total = lowerer
        .builder
        .emit_op(KirOp::AddWrap(not_lhs, not_rhs), vec![bool_ty])
        .map_err(build_error)?[0];
    Ok(lowerer
        .builder
        .emit_op(KirOp::CmpEq(total, false_value), vec![bool_ty])
        .map_err(build_error)?[0])
}

fn and_not(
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

pub(super) fn lower_loop(lowerer: &mut Lowerer<'_>, body: &HirBlock) -> Result<(), LowerError> {
    ensure_early_return(lowerer)?;
    let slots = capture_slots(lowerer);
    let break_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let continue_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let initial = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, initial)?;
    store(lowerer, continue_slot.ptr, initial)?;
    let base_state = state_value(lowerer)?;

    let mut body_params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in &slots {
        body_params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let body_region = lowerer
        .builder
        .begin_region(body_params.clone())
        .map_err(build_error)?;
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    lowerer.state = Some(body_params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = body_params[index + 1];
        }
    }
    lowerer.loop_stack.push(LoopContext {
        break_slot: break_slot.clone(),
        continue_slot: continue_slot.clone(),
        defer_base: lowerer.defers.len(),
    });
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    lower_loop_body(lowerer, body)?;
    lowerer.loop_stack.pop();

    let broken = load_slot(lowerer, &break_slot)?;
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    let next_condition = lowerer
        .builder
        .emit_op(KirOp::CmpEq(broken, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let next_condition = with_early_guard(lowerer, next_condition)?;
    let mut body_results = vec![state_value(lowerer)?];
    body_results.extend(body_params.iter().skip(1).copied());
    body_results.push(next_condition);
    lowerer
        .builder
        .finish_region(body_region, body_results)
        .map_err(build_error)?;
    lowerer.env = saved_env;
    lowerer.state = saved_state;

    let mut init_args = vec![base_state];
    init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
    let theta = lowerer
        .builder
        .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
        .map_err(build_error)?;
    lowerer.state = theta.first().copied();
    Ok(())
}

fn lower_loop_body(lowerer: &mut Lowerer<'_>, body: &HirBlock) -> Result<(), LowerError> {
    let Some(context) = lowerer.loop_stack.last().cloned() else {
        return Err(LowerError::new("loop body has no loop context"));
    };
    for stmt_id in &body.stmts {
        let escapes_binding = matches!(
            lowerer.hir.stmts.get(*stmt_id).map(|stmt| &stmt.kind),
            Some(
                kor_hir::HirStmtKind::GuardConst { .. }
                    | kor_hir::HirStmtKind::Binding { .. }
                    | kor_hir::HirStmtKind::Defer { .. }
            )
        );
        if escapes_binding {
            let single = HirBlock {
                span: body.span,
                stmts: vec![*stmt_id],
            };
            let _ = lowerer.lower_block(&single)?;
            continue;
        }
        let run = run_condition(lowerer)?;

        let branch_state = state_value(lowerer)?;
        let slots = capture_slots(lowerer);
        let saved_defers = lowerer.defers.clone();

        let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
        let single = HirBlock {
            span: body.span,
            stmts: vec![*stmt_id],
        };
        let (then_value, _) = lowerer.lower_block(&single)?;
        let then_state = state_value(lowerer)?;
        restore_branch(lowerer, saved);
        lowerer.defers = saved_defers.clone();
        lowerer
            .builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
        let else_value = void(lowerer)?;
        let else_state = state_value(lowerer)?;
        restore_branch(lowerer, saved);
        lowerer.defers = saved_defers;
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
    }
    let base = context.defer_base;
    if lowerer.defers.len() > base {
        if let Some(early) = lowerer.early_return.clone() {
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
            super::flow::emit_hooks_range(lowerer, base, false)?;
            let then_state = state_value(lowerer)?;
            let then_value = void(lowerer)?;
            restore_branch(lowerer, saved);
            lowerer
                .builder
                .finish_region(then_region, vec![then_value, then_state])
                .map_err(build_error)?;
            let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
            let else_state = state_value(lowerer)?;
            let else_value = void(lowerer)?;
            restore_branch(lowerer, saved);
            lowerer
                .builder
                .finish_region(else_region, vec![else_value, else_state])
                .map_err(build_error)?;
            emit_gamma_typed(
                lowerer,
                condition,
                branch_state,
                &slots,
                vec![then_region, else_region],
                lowerer.void_ty,
            )?;
        } else {
            super::flow::emit_hooks_range(lowerer, base, false)?;
        }
        lowerer.defers.truncate(base);
    }
    Ok(())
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
