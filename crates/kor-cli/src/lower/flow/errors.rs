//! Guard, `try`/`catch`, `throw` and fallible `Result` wrapping/propagation.

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId, HirExprKind};
use kor_kir::{KirOp, KirValId};

use super::bind_value;
use super::defer::run_exit_hooks;
use super::lower_scope;
use crate::lower::control::{begin_branch, capture_slots, emit_gamma_flow, restore_branch};
use crate::lower::expr::lower_expr;
use crate::lower::memory::{alloc_slot, state_value, store, void};
use crate::lower::mono::MonoTy;
use crate::lower::types::build_error;
use crate::lower::{FallibleInfo, LowerError, Lowerer};

/// Wraps the successful value of a fallible function, or yields it bare when
/// the function is infallible.
pub(super) fn finish_ok(
    lowerer: &mut Lowerer<'_>,
    value: Option<KirValId>,
) -> Result<KirValId, LowerError> {
    match lowerer.fallible {
        Some(info) => {
            let ok_val = if info.ok_is_void {
                None
            } else {
                Some(match value {
                    Some(value) => value,
                    None => void(lowerer)?,
                })
            };
            let results = lowerer
                .builder
                .emit_op(
                    KirOp::ResultOk {
                        ok_val,
                        result_ty: info.result_ty,
                    },
                    vec![info.result_ty],
                )
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("ResultOk produced no value"))
        }
        None => match value {
            Some(value) => Ok(value),
            None => void(lowerer),
        },
    }
}

fn finish_err(lowerer: &mut Lowerer<'_>, err_value: KirValId) -> Result<KirValId, LowerError> {
    let info = lowerer
        .fallible
        .ok_or_else(|| LowerError::new("throw outside a fallible function"))?;
    let results = lowerer
        .builder
        .emit_op(
            KirOp::ResultErr {
                err_val: err_value,
                result_ty: info.result_ty,
            },
            vec![info.result_ty],
        )
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("ResultErr produced no value"))
}

pub(in crate::lower) fn finish_return_value(
    lowerer: &mut Lowerer<'_>,
    value: KirValId,
) -> Result<KirValId, LowerError> {
    if lowerer.function_sret_option {
        return finish_ok(lowerer, Some(value));
    }
    if let Some(sret) = lowerer.function_sret {
        if value != sret {
            let ret = lowerer.function_ret.clone();
            crate::lower::memory::copy_aggregate(lowerer, sret, value, &ret, true, true)?;
        }
        if lowerer.fallible.is_some() {
            finish_ok(lowerer, Some(sret))
        } else {
            finish_ok(lowerer, None)
        }
    } else {
        finish_ok(lowerer, Some(value))
    }
}

/// Negates a boolean condition without branching, used by the `if`/`if const`
/// guards that run their tail only when the condition is false.
pub(super) fn negated_condition(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
) -> Result<KirValId, LowerError> {
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    Ok(lowerer
        .builder
        .emit_op(KirOp::CmpEq(condition, false_value), vec![bool_ty])
        .map_err(build_error)?[0])
}

pub(in crate::lower) fn result_info(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<FallibleInfo, LowerError> {
    match lowerer.hir.exprs.get(expr).map(|node| node.kind.clone()) {
        Some(HirExprKind::Call { callee, .. }) => lowerer
            .plans
            .get(&(None, callee))
            .and_then(|plan| plan.fallible)
            .ok_or_else(|| {
                LowerError::new(format!(
                    "call does not produce a result value: `{}` in `{}`",
                    lowerer.interner.resolve(callee, |text| text.to_string()),
                    lowerer.current_function
                ))
            }),
        Some(HirExprKind::MethodCall {
            receiver, method, ..
        }) => crate::lower::expr::resolve_value_method_plan(lowerer, receiver, method)?
            .and_then(|plan| plan.fallible)
            .ok_or_else(|| LowerError::new("method call does not produce a result value")),
        Some(HirExprKind::Try(inner)) => result_info(lowerer, inner),
        _ => Err(LowerError::new(
            "expression does not produce a result value",
        )),
    }
}

pub(super) fn lower_throw(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
) -> Result<KirValId, LowerError> {
    let err_value = lower_expr(lowerer, inner)?;
    run_exit_hooks(lowerer, true)?;
    finish_err(lowerer, err_value)
}

pub(in crate::lower) fn lower_throw_expr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    match lowerer.hir.exprs.get(expr).map(|node| node.kind.clone()) {
        Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
        Some(HirExprKind::Block(block)) => {
            let base = lowerer.defers.len();
            lower_scope(lowerer, &block.stmts, 0, base)
        }
        _ => Err(LowerError::new("diverging arm is not lowered")),
    }
}

/// Lowers a `throw` that sits inside a nested block. The error payload is also
/// recorded in the function-level exit slot so an enclosing statement gamma
/// that discards branch values cannot lose the divergence.
pub(in crate::lower) fn lower_nested_throw(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<(KirValId, KirValId), LowerError> {
    match lowerer.hir.exprs.get(expr).map(|node| node.kind.clone()) {
        Some(HirExprKind::Throw(inner)) => {
            crate::lower::control::ensure_result_exit(lowerer)?;
            let err_value = lower_expr(lowerer, inner)?;
            run_exit_hooks(lowerer, true)?;
            if let Some(exit) = lowerer.result_exit.clone() {
                crate::lower::memory::store(lowerer, exit.err_slot.ptr, err_value)?;
                let set = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
                store(lowerer, exit.flag.ptr, set)?;
            }
            let result = finish_err(lowerer, err_value)?;
            Ok((result, state_value(lowerer)?))
        }
        Some(HirExprKind::Block(block)) => {
            let base = lowerer.defers.len();
            let value = lower_scope(lowerer, &block.stmts, 0, base)?;
            Ok((value, state_value(lowerer)?))
        }
        _ => Err(LowerError::new("diverging arm is not lowered")),
    }
}

/// Nested-block guard restructure: the remaining statements of the block run
/// only on the true path, the else block (which must diverge) runs on the
/// false path. Both arms yield void; guards are statements, not values.
pub(in crate::lower) fn lower_guard_block(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    else_block: &HirBlock,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<(KirValId, KirValId), LowerError> {
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block_stmts(stmts, next, base)?;
    let then_value = void(lowerer)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block_scoped(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = crate::lower::control::emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    Ok((value, state_value(lowerer)?))
}

/// Trailing `guard const` in a block: the payload binding must escape the
/// statement so per-statement block walkers (loop bodies) can keep lowering
/// the remaining statements with the binding live and run-gated.
pub(in crate::lower) fn lower_guard_const_bind_here(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
    else_block: &HirBlock,
) -> Result<(), LowerError> {
    let opt_value = lower_expr(lowerer, value)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let slot = alloc_slot(lowerer, &inner)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let inner_ty = crate::lower::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    crate::lower::memory::store_slot(lowerer, &slot, payload)?;
    let then_value = void(lowerer)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block_scoped(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    crate::lower::control::emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    lowerer.env.insert(name, slot);
    Ok(())
}

/// One `if const name = value` guard: the binding, its fallback block and the
/// statement window the branch body continues into.
#[derive(Clone, Copy)]
pub(in crate::lower) struct GuardConst<'a> {
    pub(in crate::lower) name: SymId,
    pub(in crate::lower) value: HirExprId,
    pub(in crate::lower) else_block: &'a HirBlock,
    pub(in crate::lower) stmts: &'a [kor_hir::HirStmtId],
    pub(in crate::lower) next: usize,
    pub(in crate::lower) base: usize,
}

pub(in crate::lower) fn lower_guard_const_block(
    lowerer: &mut Lowerer<'_>,
    guard: &GuardConst<'_>,
) -> Result<(KirValId, KirValId), LowerError> {
    let GuardConst {
        name,
        value,
        else_block,
        stmts,
        next,
        base,
    } = *guard;

    if let Some(inner) =
        crate::lower::expr::option_agg_inner(lowerer.arena, &lowerer.expr_ty(value))
    {
        return lower_guard_const_block_agg(lowerer, guard, &inner);
    }
    let opt_value = lower_expr(lowerer, value)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let slot = alloc_slot(lowerer, &inner)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let inner_ty = crate::lower::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    crate::lower::memory::store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    let _ = lowerer.lower_block_stmts(stmts, next, base)?;
    let then_value = void(lowerer)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block_scoped(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = crate::lower::control::emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    Ok((value, state_value(lowerer)?))
}

fn lower_guard_const_block_agg(
    lowerer: &mut Lowerer<'_>,
    guard: &GuardConst<'_>,
    inner: &MonoTy,
) -> Result<(KirValId, KirValId), LowerError> {
    let GuardConst {
        name,
        value,
        else_block,
        stmts,
        next,
        base,
    } = *guard;

    let option_slot = crate::lower::expr::alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = crate::lower::expr::lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = crate::lower::LocalSlot {
        ptr: option.val_ptr,
        ty: inner.clone(),
        ptr_ty: lowerer.builder.ty(kor_kir::KirType::Ptr {
            pointee: option.val_kir,
            mutable: true,
        }),
        aggregate: true,
        mutable: true,
        option: None,
        slice: None,
    };
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    lowerer.env.insert(name, payload_slot);
    let _ = lowerer.lower_block_stmts(stmts, next, base)?;
    let then_value = void(lowerer)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block_scoped(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = crate::lower::control::emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    Ok((value, state_value(lowerer)?))
}

pub(super) fn lower_guard_const_flow(
    lowerer: &mut Lowerer<'_>,
    guard: &GuardConst<'_>,
) -> Result<KirValId, LowerError> {
    let GuardConst {
        name,
        value,
        else_block,
        stmts,
        next,
        base,
    } = *guard;

    if let Some(inner) =
        crate::lower::expr::option_agg_inner(lowerer.arena, &lowerer.expr_ty(value))
    {
        return lower_guard_const_agg(lowerer, guard, &inner);
    }
    let opt_value = lower_expr(lowerer, value)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let slot = alloc_slot(lowerer, &inner)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let inner_ty = crate::lower::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    crate::lower::memory::store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    let then_value = lower_scope(lowerer, stmts, next, base)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_base = lowerer.defers.len();
    let else_value = lower_scope(lowerer, &else_block.stmts, 0, else_base)?;
    lowerer.defers.truncate(else_base);
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

fn lower_guard_const_agg(
    lowerer: &mut Lowerer<'_>,
    guard: &GuardConst<'_>,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let GuardConst {
        name,
        value,
        else_block,
        stmts,
        next,
        base,
    } = *guard;

    let option_slot = crate::lower::expr::alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = crate::lower::expr::lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = crate::lower::LocalSlot {
        ptr: option.val_ptr,
        ty: inner.clone(),
        ptr_ty: lowerer.builder.ty(kor_kir::KirType::Ptr {
            pointee: option.val_kir,
            mutable: true,
        }),
        aggregate: true,
        mutable: true,
        option: None,
        slice: None,
    };
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    lowerer.env.insert(name, payload_slot);
    let then_value = lower_scope(lowerer, stmts, next, base)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_base = lowerer.defers.len();
    let else_value = lower_scope(lowerer, &else_block.stmts, 0, else_base)?;
    lowerer.defers.truncate(else_base);
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

pub(super) fn lower_guard(
    lowerer: &mut Lowerer<'_>,
    cond: HirExprId,
    else_block: &HirBlock,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let condition = lower_expr(lowerer, cond)?;
    lower_guard_condition(lowerer, condition, else_block, stmts, next, base, None)
}

pub(super) fn lower_if_return_flow(
    lowerer: &mut Lowerer<'_>,
    cond: HirExprId,
    then_block: &HirBlock,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let condition = lower_expr(lowerer, cond)?;
    let negated = negated_condition(lowerer, condition)?;
    lower_guard_condition(lowerer, negated, then_block, stmts, next, base, None)
}

pub(super) fn lower_guard_condition(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    else_block: &HirBlock,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
    forced_ty: Option<kor_kir::KirTypeId>,
) -> Result<KirValId, LowerError> {
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let then_value = lower_scope(lowerer, stmts, next, base)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_base = lowerer.defers.len();
    let else_value = lower_scope(lowerer, &else_block.stmts, 0, else_base)?;
    lowerer.defers.truncate(else_base);
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    if let Some(ty) = forced_ty {
        return crate::lower::control::emit_gamma_typed(
            lowerer,
            condition,
            branch_state,
            &slots,
            vec![then_region, else_region],
            ty,
        );
    }
    emit_gamma_flow(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

pub(super) fn lower_try_flow(
    lowerer: &mut Lowerer<'_>,
    binding: Option<(SymId, MonoTy)>,
    inner: HirExprId,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let info = result_info(lowerer, inner)?;
    let result = lower_expr(lowerer, inner)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_ok = lowerer
        .builder
        .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let ok_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
        .map_err(build_error)?[0];
    if let Some((name, ty)) = binding {
        bind_value(lowerer, name, ty, ok_value)?;
    }
    let then_value = lower_scope(lowerer, stmts, next, base)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let err_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapErr(result), vec![info.err_ty])
        .map_err(build_error)?[0];
    run_exit_hooks(lowerer, true)?;
    let err_result = finish_err(lowerer, err_value)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![err_result, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

pub(super) fn lower_catch_flow(
    lowerer: &mut Lowerer<'_>,
    binding: Option<(SymId, MonoTy)>,
    inner: HirExprId,
    fallback: HirExprId,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let info = result_info(lowerer, inner)?;
    let result = lower_expr(lowerer, inner)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_ok = lowerer
        .builder
        .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let ok_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
        .map_err(build_error)?[0];
    if let Some((name, ty)) = binding.clone() {
        bind_value(lowerer, name, ty, ok_value)?;
    }
    let then_value = lower_scope(lowerer, stmts, next, base)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = if lowerer.expr_ty(fallback) == MonoTy::Never {
        lower_diverging_fallback(lowerer, fallback)?
    } else {
        let fallback_value = lower_expr(lowerer, fallback)?;
        if let Some((name, ty)) = binding.clone() {
            bind_value(lowerer, name, ty, fallback_value)?;
        }
        lower_scope(lowerer, stmts, next, base)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

pub(super) fn lower_try_return(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
) -> Result<KirValId, LowerError> {
    let info = result_info(lowerer, inner)?;
    let result = lower_expr(lowerer, inner)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_ok = lowerer
        .builder
        .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let ok_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
        .map_err(build_error)?[0];
    run_exit_hooks(lowerer, false)?;
    let ok_result = finish_return_value(lowerer, ok_value)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![ok_result, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let err_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapErr(result), vec![info.err_ty])
        .map_err(build_error)?[0];
    run_exit_hooks(lowerer, true)?;
    let err_result = finish_err(lowerer, err_value)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![err_result, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

pub(super) fn lower_catch_return(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
    fallback: HirExprId,
) -> Result<KirValId, LowerError> {
    let info = result_info(lowerer, inner)?;
    let result = lower_expr(lowerer, inner)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_ok = lowerer
        .builder
        .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let ok_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
        .map_err(build_error)?[0];
    run_exit_hooks(lowerer, false)?;
    let ok_result = finish_return_value(lowerer, ok_value)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![ok_result, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_result = if lowerer.expr_ty(fallback) == MonoTy::Never {
        lower_diverging_fallback(lowerer, fallback)?
    } else {
        let fallback_value = lower_expr(lowerer, fallback)?;
        run_exit_hooks(lowerer, false)?;
        finish_return_value(lowerer, fallback_value)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_result, else_state])
        .map_err(build_error)?;

    emit_gamma_flow(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
    )
}

fn lower_diverging_fallback(
    lowerer: &mut Lowerer<'_>,
    fallback: HirExprId,
) -> Result<KirValId, LowerError> {
    match lowerer
        .hir
        .exprs
        .get(fallback)
        .map(|expr| expr.kind.clone())
    {
        Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
        Some(HirExprKind::Block(block)) => {
            let base = lowerer.defers.len();
            lower_scope(lowerer, &block.stmts, 0, base)
        }
        _ => Err(LowerError::new("diverging catch fallback is not lowered")),
    }
}
