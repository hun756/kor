//! Control-flow-aware lowering: guard, try/catch, throw, and LIFO defers.

use kor_base::SymId;
use kor_hir::{DeferKind, HirBlock, HirExprId, HirExprKind, HirStmtKind};
use kor_kir::{KirOp, KirValId};

use super::control::{begin_branch, capture_slots, emit_gamma_flow, restore_branch};
use super::expr::lower_expr;
use super::memory::{alloc_slot, state_value, store, void};
use super::mono::MonoTy;
use super::types::build_error;
use super::{DeferHook, FallibleInfo, LowerError, Lowerer};

pub(super) fn lower_scope(
    lowerer: &mut Lowerer<'_>,
    stmts: &[kor_hir::HirStmtId],
    start: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let Some(stmt_id) = stmts.get(start).copied() else {
        run_hooks(lowerer, base, false)?;
        if lowerer.function_ret != MonoTy::Void
            && lowerer.fallible.is_some_and(|info| !info.ok_is_void)
        {
            // The tail is only reached after an early return; still produce a
            // correctly typed placeholder so the ResultOk node verifies.
            let fallback = default_return_value(lowerer)?;
            return finish_ok(lowerer, Some(fallback));
        }
        return finish_ok(lowerer, None);
    };
    let Some(stmt) = lowerer.hir.stmts.get(stmt_id).cloned() else {
        return lower_scope(lowerer, stmts, start + 1, base);
    };
    match stmt.kind {
        HirStmtKind::Binding { name, init, ty, .. } => {
            let binding_ty = ty
                .as_ref()
                .map(|summary| {
                    let local = super::types::binding_ty_from_summary(
                        summary,
                        &lowerer.typed.units,
                        lowerer.typed,
                        lowerer.interner,
                    );
                    lowerer.mono_ty_of(&local)
                })
                .unwrap_or_else(|| lowerer.expr_ty(init));
            if let Some(inner) = super::expr::option_agg_inner(lowerer.arena, &binding_ty) {
                let slot = super::expr::alloc_option_agg_slot(lowerer, &inner)?;
                let option = slot
                    .option
                    .clone()
                    .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
                super::expr::lower_option_agg_into(lowerer, option.val_ptr, init)?;
                lowerer.env.insert(name, slot);
                return lower_scope(lowerer, stmts, start + 1, base);
            }
            match lowerer.hir.exprs.get(init).map(|expr| expr.kind.clone()) {
                Some(HirExprKind::Try(inner)) => lower_try_flow(
                    lowerer,
                    Some((name, binding_ty)),
                    inner,
                    stmts,
                    start + 1,
                    base,
                ),
                Some(HirExprKind::Catch {
                    expr: inner,
                    fallback,
                }) => lower_catch_flow(
                    lowerer,
                    Some((name, binding_ty)),
                    inner,
                    fallback,
                    stmts,
                    start + 1,
                    base,
                ),
                _ => {
                    let value = lower_expr(lowerer, init)?;
                    bind_value(lowerer, name, binding_ty, value)?;
                    lower_scope(lowerer, stmts, start + 1, base)
                }
            }
        }
        HirStmtKind::Return { value } => {
            if let Some(value) = value
                && lowerer.early_return.is_some()
                && (super::control::early_return_active(lowerer)
                    || (!lowerer.function_has_loop && lowerer.function_sret.is_none()))
            {
                super::control::lower_early_return(lowerer, value)?;
                return lower_scope(lowerer, stmts, start + 1, base);
            }
            if lowerer.early_return.is_some() && lowerer.loop_stack.is_empty() {
                return super::control::lower_guarded_return(lowerer, value);
            }
            match value {
                Some(value) => {
                    if lowerer.function_sret_option {
                        let sret = lowerer
                            .function_sret
                            .ok_or_else(|| LowerError::new("option sret is missing"))?;
                        let flag = super::expr::lower_option_agg_into(lowerer, sret, value)?;
                        run_exit_hooks(lowerer, false)?;
                        return Ok(flag);
                    }
                    match lowerer.hir.exprs.get(value).map(|expr| expr.kind.clone()) {
                        Some(HirExprKind::Switch { scrutinee, arms })
                            if lowerer.fallible.is_some()
                                && arms
                                    .iter()
                                    .any(|arm| lowerer.expr_ty(arm.body) == MonoTy::Never) =>
                        {
                            super::expr::lower_switch_return(lowerer, scrutinee, &arms)
                        }
                        Some(HirExprKind::Try(inner)) => lower_try_return(lowerer, inner),
                        Some(HirExprKind::Catch {
                            expr: inner,
                            fallback,
                        }) => lower_catch_return(lowerer, inner, fallback),
                        Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
                        _ => {
                            let value = prelower_return_operand(lowerer, value)?;
                            run_exit_hooks(lowerer, false)?;
                            finish_return_value(lowerer, value)
                        }
                    }
                }
                None => {
                    run_exit_hooks(lowerer, false)?;
                    finish_ok(lowerer, None)
                }
            }
        }
        HirStmtKind::Guard {
            cond, else_block, ..
        } => lower_guard(lowerer, cond, &else_block, stmts, start + 1, base),
        HirStmtKind::GuardConst {
            name,
            value,
            else_block,
            ..
        } => lower_guard_const_flow(
            lowerer,
            &GuardConst {
                name,
                value,
                else_block: &else_block,
                stmts,
                next: start + 1,
                base,
            },
        ),
        HirStmtKind::Break { .. } => {
            lower_break(lowerer)?;
            lower_scope(lowerer, stmts, start + 1, base)
        }
        HirStmtKind::Continue { .. } => {
            lower_continue(lowerer)?;
            lower_scope(lowerer, stmts, start + 1, base)
        }
        HirStmtKind::Defer { kind, body, .. } => {
            lowerer.defers.push(DeferHook { kind, body });
            lower_scope(lowerer, stmts, start + 1, base)
        }
        HirStmtKind::MetaConst { .. } => lower_scope(lowerer, stmts, start + 1, base),
        HirStmtKind::Expr { expr } => {
            match lowerer.hir.exprs.get(expr).map(|expr| expr.kind.clone()) {
                Some(HirExprKind::Try(inner)) => {
                    lower_try_flow(lowerer, None, inner, stmts, start + 1, base)
                }
                Some(HirExprKind::Catch {
                    expr: inner,
                    fallback,
                }) => lower_catch_flow(lowerer, None, inner, fallback, stmts, start + 1, base),
                Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
                Some(HirExprKind::If {
                    cond,
                    then_block,
                    else_branch: None,
                }) if start + 1 < stmts.len()
                    && lowerer.loop_stack.is_empty()
                    && block_returns(lowerer, &then_block) =>
                {
                    lower_if_return_flow(lowerer, cond, &then_block, stmts, start + 1, base)
                }
                Some(HirExprKind::IfConst {
                    name,
                    value,
                    then_block,
                    else_branch: None,
                }) if start + 1 < stmts.len()
                    && lowerer.loop_stack.is_empty()
                    && block_returns(lowerer, &then_block) =>
                {
                    let condition = super::expr::bind_if_const_payload(lowerer, name, value)?;
                    let false_value = lowerer
                        .builder
                        .emit_const_bool(false)
                        .map_err(build_error)?;
                    let bool_ty = lowerer.builder.ty_bool();
                    let negated = lowerer
                        .builder
                        .emit_op(KirOp::CmpEq(condition, false_value), vec![bool_ty])
                        .map_err(build_error)?[0];
                    lower_guard_condition(
                        lowerer,
                        negated,
                        &then_block,
                        stmts,
                        start + 1,
                        base,
                        None,
                    )
                }
                Some(HirExprKind::Switch { scrutinee, arms })
                    if lowerer.loop_stack.is_empty()
                        && arms.iter().all(|arm| arm_returns(lowerer, arm.body)) =>
                {
                    super::expr::lower_switch_return(lowerer, scrutinee, &arms)
                }
                _ => {
                    let value = lower_expr(lowerer, expr)?;
                    if start + 1 == stmts.len() {
                        run_exit_hooks(lowerer, false)?;
                        let value_is_void = lowerer
                            .builder
                            .value_type(value)
                            .and_then(|ty| lowerer.builder.type_at(ty))
                            .is_some_and(|ty| matches!(ty, kor_kir::KirType::Void));
                        if value_is_void && lowerer.function_ret != MonoTy::Void {
                            // Unreachable tail after a fully-returning construct:
                            // still produce a correctly typed placeholder value.
                            let fallback = default_return_value(lowerer)?;
                            finish_return_value(lowerer, fallback)
                        } else {
                            finish_return_value(lowerer, value)
                        }
                    } else if lowerer.early_return.is_some()
                        && !lowerer.function_has_loop
                        && start + 1 < stmts.len()
                        && super::control::expr_contains_mixed_switch(lowerer, expr)
                    {
                        let run = super::control::run_condition(lowerer)?;
                        let empty = HirBlock {
                            span: lowerer
                                .hir
                                .exprs
                                .get(expr)
                                .map(|node| node.span)
                                .unwrap_or(kor_base::TextSpan { start: 0, end: 0 }),
                            stmts: Vec::new(),
                        };
                        lower_guard_condition(
                            lowerer,
                            run,
                            &empty,
                            stmts,
                            start + 1,
                            base,
                            Some(lowerer.void_ty),
                        )
                    } else {
                        lower_scope(lowerer, stmts, start + 1, base)
                    }
                }
            }
        }
    }
}

pub(super) fn default_return_value(lowerer: &mut Lowerer<'_>) -> Result<KirValId, LowerError> {
    let ret = lowerer.function_ret.clone();
    match &ret {
        MonoTy::Void => void(lowerer),
        MonoTy::Bool => lowerer.builder.emit_const_bool(false).map_err(build_error),
        MonoTy::I8
        | MonoTy::I16
        | MonoTy::I32
        | MonoTy::I64
        | MonoTy::U8
        | MonoTy::U16
        | MonoTy::U32
        | MonoTy::U64
        | MonoTy::Isize
        | MonoTy::Usize => {
            let ty = super::expr::mono_kir(lowerer, &ret)?;
            lowerer.builder.emit_const_int(ty, 0).map_err(build_error)
        }
        MonoTy::Option(_) => {
            let opt_ty = super::expr::mono_kir(lowerer, &ret)?;
            Ok(lowerer
                .builder
                .emit_op(KirOp::OptionNone { opt_ty }, vec![opt_ty])
                .map_err(build_error)?[0])
        }
        MonoTy::Ptr { .. } => {
            let ptr_ty = super::expr::mono_kir(lowerer, &ret)?;
            Ok(lowerer
                .builder
                .emit_op(KirOp::PtrNull { ptr_ty }, vec![ptr_ty])
                .map_err(build_error)?[0])
        }
        _ if super::types::monoty_is_aggregate_like(lowerer.arena, &ret) => {
            let struct_ty = super::types::kir_inline_aggregate_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &ret,
            )?;
            let ptr_ty = lowerer.builder.ty(kor_kir::KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            });
            Ok(lowerer
                .builder
                .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![ptr_ty])
                .map_err(build_error)?[0])
        }
        _ => void(lowerer),
    }
}

fn prelower_return_operand(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let sret = lowerer.function_sret;
    let is_struct_lit = matches!(
        lowerer.hir.exprs.get(expr).map(|node| &node.kind),
        Some(HirExprKind::StructLit { .. })
    );
    if let (Some(sret), true) = (sret, is_struct_lit) {
        super::expr::lower_struct_into_sret(lowerer, sret, expr)?;
        return Ok(sret);
    }
    lower_expr(lowerer, expr)
}

pub(super) fn finish_return_value(
    lowerer: &mut Lowerer<'_>,
    value: KirValId,
) -> Result<KirValId, LowerError> {
    if let Some(sret) = lowerer.function_sret {
        if value != sret {
            let ret = lowerer.function_ret.clone();
            super::memory::copy_aggregate(lowerer, sret, value, &ret, true, true)?;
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

fn bind_value(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    ty: MonoTy,
    value: KirValId,
) -> Result<(), LowerError> {
    let slot = if super::types::monoty_is_aggregate_like(lowerer.arena, &ty)
        || matches!(ty, MonoTy::Array { .. })
    {
        let ptr_ty = match &ty {
            MonoTy::Array { .. } => {
                let array_ty = super::types::kir_type_from_mono(
                    &mut lowerer.builder,
                    lowerer.arena,
                    lowerer.mono,
                    &ty,
                )?;
                lowerer.builder.ty(kor_kir::KirType::Ptr {
                    pointee: array_ty,
                    mutable: true,
                })
            }
            _ => super::types::kir_type_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &ty,
            )?,
        };
        super::LocalSlot {
            ptr: value,
            ptr_ty,
            ty,
            aggregate: true,
            mutable: true,
            option: None,
            slice: None,
        }
    } else {
        let slot = alloc_slot(lowerer, &ty)?;
        super::memory::store_slot(lowerer, &slot, value)?;
        slot
    };
    lowerer.env.insert(name, slot);
    Ok(())
}

fn finish_ok(lowerer: &mut Lowerer<'_>, value: Option<KirValId>) -> Result<KirValId, LowerError> {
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

pub(super) fn emit_hooks_range(
    lowerer: &mut Lowerer<'_>,
    skip: usize,
    failure: bool,
) -> Result<(), LowerError> {
    let hooks = lowerer
        .defers
        .iter()
        .skip(skip)
        .cloned()
        .collect::<Vec<_>>();
    for hook in hooks.into_iter().rev() {
        let wanted = match hook.kind {
            DeferKind::Defer => true,
            DeferKind::Errdefer => failure,
            DeferKind::Okdefer => !failure,
        };
        if wanted {
            let _ = lower_expr(lowerer, hook.body)?;
        }
    }
    Ok(())
}

fn run_hooks(lowerer: &mut Lowerer<'_>, skip: usize, failure: bool) -> Result<(), LowerError> {
    let hooks = lowerer.defers.split_off(skip);
    for hook in hooks.into_iter().rev() {
        let wanted = match hook.kind {
            DeferKind::Defer => true,
            DeferKind::Errdefer => failure,
            DeferKind::Okdefer => !failure,
        };
        if wanted {
            let _ = lower_expr(lowerer, hook.body)?;
        }
    }
    Ok(())
}

pub(super) fn run_exit_hooks(lowerer: &mut Lowerer<'_>, failure: bool) -> Result<(), LowerError> {
    run_hooks(lowerer, 0, failure)
}

fn lower_throw(lowerer: &mut Lowerer<'_>, inner: HirExprId) -> Result<KirValId, LowerError> {
    let err_value = lower_expr(lowerer, inner)?;
    run_exit_hooks(lowerer, true)?;
    finish_err(lowerer, err_value)
}

pub(super) fn lower_throw_expr(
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
pub(super) fn lower_nested_throw(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<(KirValId, KirValId), LowerError> {
    match lowerer.hir.exprs.get(expr).map(|node| node.kind.clone()) {
        Some(HirExprKind::Throw(inner)) => {
            super::control::ensure_result_exit(lowerer)?;
            let err_value = lower_expr(lowerer, inner)?;
            run_exit_hooks(lowerer, true)?;
            if let Some(exit) = lowerer.result_exit.clone() {
                super::memory::store(lowerer, exit.err_slot.ptr, err_value)?;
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

pub(super) fn lower_break(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    let context = lowerer
        .loop_stack
        .last()
        .cloned()
        .ok_or_else(|| LowerError::new("break outside a lowered loop"))?;
    let flag = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, context.break_slot.ptr, flag)
}

pub(super) fn lower_continue(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    let context = lowerer
        .loop_stack
        .last()
        .cloned()
        .ok_or_else(|| LowerError::new("continue outside a lowered loop"))?;
    let flag = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, context.continue_slot.ptr, flag)
}

pub(super) fn result_info(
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
        }) => super::expr::resolve_value_method_plan(lowerer, receiver, method)?
            .and_then(|plan| plan.fallible)
            .ok_or_else(|| LowerError::new("method call does not produce a result value")),
        Some(HirExprKind::Try(inner)) => result_info(lowerer, inner),
        _ => Err(LowerError::new(
            "expression does not produce a result value",
        )),
    }
}

/// Nested-block guard restructure: the remaining statements of the block run
/// only on the true path, the else block (which must diverge) runs on the
/// false path. Both arms yield void; guards are statements, not values.
pub(super) fn lower_guard_block(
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
    let _ = lowerer.lower_block(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = super::control::emit_gamma_typed(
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
pub(super) fn lower_guard_const_bind_here(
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
    let inner_ty = super::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    super::memory::store_slot(lowerer, &slot, payload)?;
    let then_value = void(lowerer)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let _ = lowerer.lower_block(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    super::control::emit_gamma_typed(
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
pub(super) struct GuardConst<'a> {
    pub(super) name: SymId,
    pub(super) value: HirExprId,
    pub(super) else_block: &'a HirBlock,
    pub(super) stmts: &'a [kor_hir::HirStmtId],
    pub(super) next: usize,
    pub(super) base: usize,
}

pub(super) fn lower_guard_const_block(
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

    if let Some(inner) = super::expr::option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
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
    let inner_ty = super::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    super::memory::store_slot(lowerer, &slot, payload)?;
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
    let _ = lowerer.lower_block(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = super::control::emit_gamma_typed(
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

    let option_slot = super::expr::alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = super::expr::lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = super::LocalSlot {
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
    let _ = lowerer.lower_block(else_block)?;
    let else_value = void(lowerer)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value = super::control::emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        lowerer.void_ty,
    )?;
    Ok((value, state_value(lowerer)?))
}

fn lower_guard_const_flow(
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

    if let Some(inner) = super::expr::option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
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
    let inner_ty = super::types::kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &inner,
    )?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    super::memory::store_slot(lowerer, &slot, payload)?;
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

    let option_slot = super::expr::alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = super::expr::lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = super::LocalSlot {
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

fn lower_guard(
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

fn lower_if_return_flow(
    lowerer: &mut Lowerer<'_>,
    cond: HirExprId,
    then_block: &HirBlock,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let condition = lower_expr(lowerer, cond)?;
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    let negated = lowerer
        .builder
        .emit_op(KirOp::CmpEq(condition, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    lower_guard_condition(lowerer, negated, then_block, stmts, next, base, None)
}

pub(super) fn block_returns(lowerer: &Lowerer<'_>, block: &HirBlock) -> bool {
    let Some(stmt) = block
        .stmts
        .last()
        .and_then(|stmt| lowerer.hir.stmts.get(*stmt))
    else {
        return false;
    };
    match &stmt.kind {
        HirStmtKind::Return { .. } => true,
        HirStmtKind::Expr { expr } => expr_returns(lowerer, *expr),
        _ => false,
    }
}

pub(super) fn expr_returns(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::Throw(_)) => true,
        Some(HirExprKind::Block(block) | HirExprKind::RawBlock(block)) => {
            block_returns(lowerer, block)
        }
        Some(HirExprKind::If {
            then_block,
            else_branch,
            ..
        }) => {
            if !block_returns(lowerer, then_block) {
                return false;
            }
            match else_branch {
                Some(kor_hir::HirElse::Block(block)) => block_returns(lowerer, block),
                Some(kor_hir::HirElse::If(inner)) => expr_returns(lowerer, *inner),
                None => false,
            }
        }
        Some(HirExprKind::Switch { arms, .. }) => {
            arms.iter().all(|arm| arm_returns(lowerer, arm.body))
        }
        _ => false,
    }
}

pub(super) fn arm_returns(lowerer: &Lowerer<'_>, body: HirExprId) -> bool {
    expr_returns(lowerer, body)
}

fn lower_guard_condition(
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
        return super::control::emit_gamma_typed(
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

fn lower_try_flow(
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

fn lower_catch_flow(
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

fn lower_try_return(lowerer: &mut Lowerer<'_>, inner: HirExprId) -> Result<KirValId, LowerError> {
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

fn lower_catch_return(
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
