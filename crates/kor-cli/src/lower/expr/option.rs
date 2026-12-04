//! Option (`T?`) slot allocation, payload binding, unwrapping and coalescing.

use super::aggregate::{
    coerce_move_receiver, fill_struct_fields, lower_place_ptr, lower_tagged_variant,
};
use super::calls::{
    emit_call, generic_free_plan, lower_call, lower_method_call, mono_arg_of, push_call_args,
    resolve_value_method_plan, strip_move,
};
use super::{lower_expr, mono_kir};
use crate::lower::control::{begin_branch, capture_slots, emit_gamma_typed, restore_branch};
use crate::lower::memory::{
    alloc_kir_slot, alloc_slot, copy_aggregate, load, state_value, store_slot, void,
};
use crate::lower::mono::MonoTy;
use crate::lower::types::{build_error, kir_struct_from_mono};
use crate::lower::{FuncPlan, LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirType, KirValId};

pub(crate) fn option_agg_inner(
    arena: &crate::lower::mono::GlobalTypeArena,
    ty: &MonoTy,
) -> Option<MonoTy> {
    match ty {
        MonoTy::Option(inner) if monoty_is_aggregate_like_ty(arena, inner) => {
            Some((**inner).clone())
        }
        _ => None,
    }
}

pub(super) fn monoty_is_aggregate_like_ty(
    arena: &crate::lower::mono::GlobalTypeArena,
    ty: &MonoTy,
) -> bool {
    crate::lower::types::monoty_is_aggregate_like(arena, ty) || matches!(ty, MonoTy::Array { .. })
}

pub(crate) fn alloc_option_agg_slot(
    lowerer: &mut Lowerer<'_>,
    inner: &MonoTy,
) -> Result<crate::lower::LocalSlot, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let flag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: bool_ty,
        mutable: true,
    });
    let payload_ty = crate::lower::types::kir_inline_aggregate_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        inner,
    )?;
    let payload_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: payload_ty,
        mutable: true,
    });
    let flag_ptr = alloc_kir_slot(lowerer, bool_ty, flag_ptr_ty)?;
    let payload_ptr = alloc_kir_slot(lowerer, payload_ty, payload_ptr_ty)?;
    Ok(crate::lower::LocalSlot {
        ptr: flag_ptr,
        ty: MonoTy::Option(Box::new(inner.clone())),
        ptr_ty: flag_ptr_ty,
        aggregate: false,
        mutable: true,
        option: Some(crate::lower::OptionSlot {
            flag_ptr,
            val_ptr: payload_ptr,
            val_kir: payload_ty,
            inner_ty: inner.clone(),
        }),
        slice: None,
    })
}

pub(crate) fn lower_option_agg_into(
    lowerer: &mut Lowerer<'_>,
    dst: KirValId,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let node = lowerer
        .hir
        .exprs
        .get(expr)
        .cloned()
        .ok_or_else(|| LowerError::new("option aggregate expression is missing"))?;
    let inner = option_agg_inner(lowerer.arena, &lowerer.expr_ty(expr))
        .ok_or_else(|| LowerError::new("expression is not an aggregate option"))?;
    match node.kind {
        HirExprKind::Null => lowerer.builder.emit_const_bool(false).map_err(build_error),
        HirExprKind::LocalRef(name) => {
            let slot = lowerer
                .env
                .get(&name)
                .cloned()
                .ok_or_else(|| LowerError::new("option binding is unbound"))?;
            let Some(option) = slot.option else {
                // Implicit lift: a plain `V` local used where `V?` is expected.
                copy_aggregate(lowerer, dst, slot.ptr, &inner, true, true)?;
                return lowerer.builder.emit_const_bool(true).map_err(build_error);
            };
            let flag = load(lowerer, option.flag_ptr, MonoTy::Bool)?;
            copy_aggregate(lowerer, dst, option.val_ptr, &inner, true, true)?;
            Ok(flag)
        }
        HirExprKind::Call { .. } | HirExprKind::MethodCall { .. } => {
            if let Some((enum_id, variant_index)) = lowerer.typed.variant_calls.get(&expr).copied()
            {
                let args = match &node.kind {
                    HirExprKind::Call { args, .. } | HirExprKind::MethodCall { args, .. } => {
                        args.clone()
                    }
                    _ => Vec::new(),
                };
                let value = lower_tagged_variant(lowerer, enum_id, variant_index as usize, &args)?;
                copy_aggregate(lowerer, dst, value, &inner, true, true)?;
                return lowerer.builder.emit_const_bool(true).map_err(build_error);
            }
            let (plan, args, receiver_ptr) = option_agg_call_plan(lowerer, expr, &node)?;
            if plan.option_sret.is_none() {
                if plan.ret == inner {
                    // Implicit lift: `V` returned where `V?` is expected. Lower the
                    // call directly so the payload is not wrapped into an option.
                    let value = match &node.kind {
                        HirExprKind::MethodCall {
                            receiver,
                            method,
                            args,
                            ..
                        } => lower_method_call(lowerer, expr, *receiver, *method, args)?,
                        HirExprKind::Call { callee, args, .. } => {
                            lower_call(lowerer, expr, *callee, args)?
                        }
                        _ => lower_expr(lowerer, expr)?,
                    };
                    copy_aggregate(lowerer, dst, value, &inner, true, true)?;
                    return lowerer.builder.emit_const_bool(true).map_err(build_error);
                }
                let label = match &node.kind {
                    HirExprKind::MethodCall { method, .. } => {
                        lowerer.interner.resolve(*method, str::to_string)
                    }
                    HirExprKind::Call { callee, .. } => {
                        lowerer.interner.resolve(*callee, str::to_string)
                    }
                    _ => "?".to_string(),
                };
                return Err(LowerError::new(format!(
                    "call does not return an aggregate option: `{label}` ret={:?} in `{}`",
                    plan.ret, lowerer.current_function
                )));
            }
            emit_option_agg_call_into(lowerer, &plan, &args, receiver_ptr, dst)
        }
        HirExprKind::StructLit {
            type_name, fields, ..
        } => {
            let _ = type_name;
            let struct_ty =
                kir_struct_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &inner)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            });
            let base = alloc_kir_slot(lowerer, struct_ty, ptr_ty)?;
            fill_struct_fields(lowerer, base, &inner, &fields)?;
            copy_aggregate(lowerer, dst, base, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
        HirExprKind::RawBlock(block) | HirExprKind::Block(block) => {
            let saved = lowerer.suppress_option_lift;
            lowerer.suppress_option_lift = true;
            let lowered = lowerer.lower_block(&block);
            lowerer.suppress_option_lift = saved;
            let (value, _) = lowered?;
            copy_aggregate(lowerer, dst, value, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
        _ => {
            let value = lower_expr(lowerer, expr)?;
            copy_aggregate(lowerer, dst, value, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
    }
}

fn option_agg_call_plan(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    node: &kor_hir::HirExpr,
) -> Result<(FuncPlan, Vec<HirExprId>, Option<KirValId>), LowerError> {
    match &node.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let Some(plan) = lowerer.plans.get(&(None, *callee)).cloned() {
                return Ok((plan, args.clone(), None));
            }
            if let Some(inst_args) = lowerer.typed.instantiated_calls.get(&expr).cloned()
                && !inst_args.is_empty()
            {
                let subst = inst_args
                    .iter()
                    .map(|arg| mono_arg_of(lowerer, arg))
                    .collect::<Vec<_>>();
                let plan = generic_free_plan(lowerer, *callee, subst)?;
                return Ok((plan, args.clone(), None));
            }
            Err(LowerError::new("aggregate option call has no plan"))
        }
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let plan = resolve_value_method_plan(lowerer, *receiver, *method)?
                .ok_or_else(|| LowerError::new("aggregate option method has no plan"))?;
            let receiver_ptr = if plan.receiver.is_some() {
                let (pointer, _) = lower_place_ptr(lowerer, strip_move(lowerer, *receiver))?;
                Some(coerce_move_receiver(
                    lowerer,
                    pointer,
                    plan.this_ty,
                    plan.receiver_ty.as_ref(),
                )?)
            } else {
                None
            };
            Ok((plan, args.clone(), receiver_ptr))
        }
        _ => Err(LowerError::new("expression is not a call")),
    }
}

fn emit_option_agg_call_into(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    receiver_ptr: Option<KirValId>,
    dst: KirValId,
) -> Result<KirValId, LowerError> {
    let mut values = Vec::with_capacity(args.len() + 3);
    values.push(dst);
    if let Some(pointer) = receiver_ptr {
        values.push(pointer);
    }
    push_call_args(lowerer, plan, args, &mut values)?;
    values.push(state_value(lowerer)?);
    let results = emit_call(lowerer, plan, values)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("aggregate option call produced no flag"))
}

pub(super) fn lower_coalesce(
    lowerer: &mut Lowerer<'_>,
    lhs: HirExprId,
    rhs: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(lhs)) {
        return lower_coalesce_agg(lowerer, lhs, rhs, &inner);
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(lhs_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let then_value = if matches!(ty, MonoTy::Option(_)) {
        lhs_value
    } else {
        let inner = match lowerer.expr_ty(lhs) {
            MonoTy::Option(inner) => *inner,
            _ => MonoTy::Never,
        };
        let inner_ty = mono_kir(lowerer, &inner)?;
        lowerer
            .builder
            .emit_op(KirOp::OptionUnwrap(lhs_value), vec![inner_ty])
            .map_err(build_error)?[0]
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = lower_expr(lowerer, rhs)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn lower_coalesce_agg(
    lowerer: &mut Lowerer<'_>,
    lhs: HirExprId,
    rhs: HirExprId,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let payload_ty = crate::lower::types::kir_inline_aggregate_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        inner,
    )?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: payload_ty,
        mutable: true,
    });
    let dst = alloc_kir_slot(lowerer, payload_ty, ptr_ty)?;
    let condition = lower_option_agg_into(lowerer, dst, lhs)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let then_value = dst;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let fallback = lower_expr(lowerer, rhs)?;
    copy_aggregate(lowerer, dst, fallback, inner, true, true)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![dst, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        ptr_ty,
    )
}

/// Lowers an `if const name = value` scrutinee, binds `name` in the current
/// scope, and returns the is-some condition. Used by the statement-level
/// guard restructure so the branch body can use the binding.
pub(crate) fn bind_if_const_payload(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
        let option_slot = alloc_option_agg_slot(lowerer, &inner)?;
        let option = option_slot
            .option
            .clone()
            .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
        let condition = lower_option_agg_into(lowerer, option.val_ptr, value)?;
        let payload_slot = crate::lower::LocalSlot {
            ptr: option.val_ptr,
            ty: inner.clone(),
            ptr_ty: lowerer.builder.ty(KirType::Ptr {
                pointee: option.val_kir,
                mutable: true,
            }),
            aggregate: true,
            mutable: true,
            option: None,
            slice: None,
        };
        lowerer.env.insert(name, payload_slot);
        return Ok(condition);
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
    let inner_ty = mono_kir(lowerer, &inner)?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    let slot = alloc_slot(lowerer, &inner)?;
    store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    Ok(condition)
}

pub(super) fn lower_if_const(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
    then_block: &kor_hir::HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
    expr_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
        return lower_if_const_agg(
            lowerer,
            name,
            value,
            then_block,
            else_branch,
            expr_ty,
            &inner,
        );
    }
    let opt_value = lower_expr(lowerer, value)?;
    let want_value = !matches!(expr_ty, MonoTy::Void | MonoTy::Never);
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let inner_ty = mono_kir(lowerer, &inner)?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    let slot = alloc_slot(lowerer, &inner)?;
    store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    let (then_value, _then_state) = lowerer.lower_block(then_block)?;
    let then_value = if want_value {
        then_value
    } else {
        void(lowerer)?
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            let (value, _state) = lowerer.lower_block(block)?;
            value
        }
        Some(kor_hir::HirElse::If(if_expr)) => lower_expr(lowerer, *if_expr)?,
        None => void(lowerer)?,
    };
    let else_value = if want_value {
        else_value
    } else {
        void(lowerer)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, expr_ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn lower_if_const_agg(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
    then_block: &kor_hir::HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
    expr_ty: &MonoTy,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let want_value = !matches!(expr_ty, MonoTy::Void | MonoTy::Never);
    let option_slot = alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = crate::lower::LocalSlot {
        ptr: option.val_ptr,
        ty: inner.clone(),
        ptr_ty: lowerer.builder.ty(KirType::Ptr {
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
    let (then_value, _then_state) = lowerer.lower_block(then_block)?;
    let then_value = if want_value {
        then_value
    } else {
        void(lowerer)?
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            let (value, _state) = lowerer.lower_block(block)?;
            value
        }
        Some(kor_hir::HirElse::If(if_expr)) => lower_expr(lowerer, *if_expr)?,
        None => void(lowerer)?,
    };
    let else_value = if want_value {
        else_value
    } else {
        void(lowerer)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, expr_ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}
