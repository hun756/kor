//! Theta lowering: `loop`, `while` and range `for` iteration.

use std::collections::BTreeMap;

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId};
use kor_kir::{KirOp, KirRegionId, KirTypeId, KirValId};

use super::{
    and_not, begin_branch, capture_slots, emit_gamma_typed, ensure_early_return, restore_branch,
    run_condition, with_early_guard,
};
use crate::lower::expr::lower_expr;
use crate::lower::memory::{alloc_slot, load_slot, state_value, store, void};
use crate::lower::mono::MonoTy;
use crate::lower::types::build_error;
use crate::lower::{LocalSlot, LoopContext, LowerError, Lowerer};

pub(in crate::lower) fn lower_loop(
    lowerer: &mut Lowerer<'_>,
    body: &HirBlock,
) -> Result<(), LowerError> {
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

pub(in crate::lower) fn lower_while(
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
                    | kor_hir::HirStmtKind::Hold { .. }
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
            crate::lower::flow::emit_hooks_range(lowerer, base, false)?;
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
            crate::lower::flow::emit_hooks_range(lowerer, base, false)?;
        }
        lowerer.defers.truncate(base);
    }
    Ok(())
}

/// The break/continue flags plus the memory state a loop body starts from.
struct LoopFlags {
    break_slot: LocalSlot,
    continue_slot: LocalSlot,
    base_state: KirValId,
}

/// A range `for` header, resolved once so the loop body can be lowered in
/// focused steps without carrying a long argument list.
struct ForLoop {
    inclusive: bool,
    loop_ty: MonoTy,
    cur_slot: LocalSlot,
    end_value: KirValId,
    cur: KirValId,
    condition: KirValId,
    branch_state: KirValId,
    slots: Vec<(SymId, LocalSlot)>,
    flags: LoopFlags,
    body_region: KirRegionId,
    body_params: Vec<KirValId>,
    saved_env: BTreeMap<SymId, LocalSlot>,
    saved_state: Option<KirValId>,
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

pub(in crate::lower) fn lower_for(
    lowerer: &mut Lowerer<'_>,
    binding: SymId,
    iterable: HirExprId,
    body: &HirBlock,
) -> Result<(), LowerError> {
    ensure_early_return(lowerer)?;
    let cursor = open_for_loop(lowerer, binding, iterable)?;
    let (then_region, else_region) = run_for_branches(lowerer, &cursor, body)?;
    let result_types = emit_for_gamma(lowerer, &cursor, then_region, else_region)?;
    let next_condition = for_next_condition(lowerer, &cursor)?;
    advance_for_cursor(lowerer, &cursor)?;
    finish_for_loop(lowerer, cursor, next_condition, result_types)
}

/// Reads the `for` header range, resolving the loop type, the bounds and the
/// cursor/iteration slots, then opens the Theta body region.
fn open_for_loop(
    lowerer: &mut Lowerer<'_>,
    binding: SymId,
    iterable: HirExprId,
) -> Result<ForLoop, LowerError> {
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
    let (loop_ty, start_value, end_value) = for_bounds(lowerer, start, end)?;
    let (cur_slot, iter_slot) = for_cursor(lowerer, binding, &loop_ty, start_value)?;
    let slots = capture_slots(lowerer);
    let flags = open_loop_flags(lowerer)?;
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
    let (cur, condition, branch_state) =
        for_condition(lowerer, &cur_slot, &iter_slot, end_value, inclusive)?;
    Ok(ForLoop {
        inclusive,
        loop_ty,
        cur_slot,
        end_value,
        cur,
        condition,
        branch_state,
        slots,
        flags,
        body_region,
        body_params,
        saved_env,
        saved_state,
    })
}

/// Resolves the induction type, the start value (remapping an integer literal
/// onto the end type when needed) and the end value.
fn for_bounds(
    lowerer: &mut Lowerer<'_>,
    start: HirExprId,
    end: HirExprId,
) -> Result<(MonoTy, KirValId, KirValId), LowerError> {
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
            let ty_id = crate::lower::expr::mono_kir(lowerer, &loop_ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)?
        }
        _ => lower_expr(lowerer, start)?,
    };
    let end_value = lower_expr(lowerer, end)?;
    Ok((loop_ty, start_value, end_value))
}

/// Allocates the live-value cursor and the binding slot, seeding both with the
/// start value and publishing the binding into the environment.
fn for_cursor(
    lowerer: &mut Lowerer<'_>,
    binding: SymId,
    loop_ty: &MonoTy,
    start_value: KirValId,
) -> Result<(LocalSlot, LocalSlot), LowerError> {
    let cur_slot = alloc_slot(lowerer, loop_ty)?;
    store(lowerer, cur_slot.ptr, start_value)?;
    let iter_slot = alloc_slot(lowerer, loop_ty)?;
    store(lowerer, iter_slot.ptr, start_value)?;
    lowerer.env.insert(binding, iter_slot.clone());
    Ok((cur_slot, iter_slot))
}

fn open_loop_flags(lowerer: &mut Lowerer<'_>) -> Result<LoopFlags, LowerError> {
    let break_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let continue_slot = alloc_slot(lowerer, &MonoTy::Bool)?;
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    let base_state = state_value(lowerer)?;
    Ok(LoopFlags {
        break_slot,
        continue_slot,
        base_state,
    })
}

/// Loads the cursor, builds the bound test, republishes the binding and
/// snapshots the state the branch gamma starts from.
fn for_condition(
    lowerer: &mut Lowerer<'_>,
    cur_slot: &LocalSlot,
    iter_slot: &LocalSlot,
    end_value: KirValId,
    inclusive: bool,
) -> Result<(KirValId, KirValId, KirValId), LowerError> {
    let cur = load_slot(lowerer, cur_slot)?;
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
    Ok((cur, condition, branch_state))
}

/// Runs the body on the taken branch and the empty region on the not-taken one.
fn run_for_branches(
    lowerer: &mut Lowerer<'_>,
    cursor: &ForLoop,
    body: &HirBlock,
) -> Result<(KirRegionId, KirRegionId), LowerError> {
    let (then_region, _then_params, then_saved) = begin_branch(lowerer, &cursor.slots)?;
    lowerer.loop_stack.push(LoopContext {
        break_slot: cursor.flags.break_slot.clone(),
        continue_slot: cursor.flags.continue_slot.clone(),
        defer_base: lowerer.defers.len(),
    });
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, cursor.flags.break_slot.ptr, cleared)?;
    store(lowerer, cursor.flags.continue_slot.ptr, cleared)?;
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

    let (else_region, _else_params, else_saved) = begin_branch(lowerer, &cursor.slots)?;
    let else_state = state_value(lowerer)?;
    let mut else_results = vec![else_state];
    else_results.extend(_else_params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(else_region, else_results)
        .map_err(build_error)?;
    restore_branch(lowerer, else_saved);
    Ok((then_region, else_region))
}

/// Emits the branch gamma that carries the loop state and the captured slots,
/// returning the result types the enclosing Theta must reproduce.
fn emit_for_gamma(
    lowerer: &mut Lowerer<'_>,
    cursor: &ForLoop,
    then_region: KirRegionId,
    else_region: KirRegionId,
) -> Result<Vec<KirTypeId>, LowerError> {
    let mut inputs = vec![cursor.branch_state];
    inputs.extend(cursor.body_params.iter().skip(1).copied());
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(cursor.slots.iter().map(|(_, slot)| slot.ptr_ty));
    let gamma = lowerer
        .builder
        .emit_gamma(
            cursor.condition,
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
    Ok(result_types)
}

/// Decides whether the Theta iterates again: not broken, still inside the
/// bound and no early return recorded.
fn for_next_condition(lowerer: &mut Lowerer<'_>, cursor: &ForLoop) -> Result<KirValId, LowerError> {
    let broken = load_slot(lowerer, &cursor.flags.break_slot)?;
    let bool_ty = lowerer.builder.ty_bool();
    let mut next_condition = and_not(lowerer, cursor.condition, broken)?;
    if cursor.inclusive {
        let at_end = lowerer
            .builder
            .emit_op(KirOp::CmpNe(cursor.cur, cursor.end_value), vec![bool_ty])
            .map_err(build_error)?[0];
        next_condition = and_bools(lowerer, next_condition, at_end)?;
    }
    with_early_guard(lowerer, next_condition)
}

/// Adds one onto the cursor and stores it back for the next iteration.
fn advance_for_cursor(lowerer: &mut Lowerer<'_>, cursor: &ForLoop) -> Result<(), LowerError> {
    let loop_kir = crate::lower::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &cursor.loop_ty,
    )?;
    let one = lowerer
        .builder
        .emit_const_int(loop_kir, 1)
        .map_err(build_error)?;
    let next = lowerer
        .builder
        .emit_op(KirOp::AddWrap(cursor.cur, one), vec![loop_kir])
        .map_err(build_error)?[0];
    store(lowerer, cursor.cur_slot.ptr, next)?;
    Ok(())
}

/// Closes the Theta body region, restores the caller frame and emits the loop.
fn finish_for_loop(
    lowerer: &mut Lowerer<'_>,
    cursor: ForLoop,
    next_condition: KirValId,
    result_types: Vec<KirTypeId>,
) -> Result<(), LowerError> {
    let final_state = state_value(lowerer)?;
    let mut body_results = vec![final_state];
    body_results.extend(cursor.body_params.iter().skip(1).copied());
    body_results.push(next_condition);
    lowerer
        .builder
        .finish_region(cursor.body_region, body_results)
        .map_err(build_error)?;
    let base_state = cursor.flags.base_state;
    let body_region = cursor.body_region;
    lowerer.env = cursor.saved_env;
    lowerer.state = cursor.saved_state;
    let slots = cursor.slots;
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
