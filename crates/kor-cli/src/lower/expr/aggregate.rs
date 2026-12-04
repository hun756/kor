//! Aggregate, enum, option and place lowering.

use super::calls::{
    emit_call, generic_free_plan, lower_call, lower_method_call, mono_arg_of, push_call_args,
    resolve_value_method_plan, strip_move,
};
use super::literal::lower_const_value;
use super::slices::{lower_index_ptr, mono_len_value};
use super::{lower_expr, mono_kir};
use crate::lower::control::{begin_branch, capture_slots, emit_gamma_typed, restore_branch};
use crate::lower::memory::{
    alloc_kir_slot, alloc_slot, copy_aggregate, load, load_slot, state_value, store, store_slot,
    void,
};
use crate::lower::mono::MonoTy;
use crate::lower::types::{
    build_error, kir_field_from_mono, kir_scalar_from_mono, kir_struct_from_mono,
    kir_type_from_mono, kir_union_from_mono, monoty_is_aggregate_like, resolve,
};
use crate::lower::{FuncPlan, LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};
use std::collections::BTreeMap;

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

pub(super) fn lower_catch_value(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
    fallback: HirExprId,
) -> Result<KirValId, LowerError> {
    let info = crate::lower::flow::result_info(lowerer, inner)?;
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
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![ok_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let fallback_value = lower_expr(lowerer, fallback)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![fallback_value, else_state])
        .map_err(build_error)?;

    crate::lower::control::emit_gamma_typed(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
        info.ok_ty,
    )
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

fn struct_lit_mono_ty(
    lowerer: &Lowerer<'_>,
    expr: HirExprId,
    type_name: SymId,
) -> Result<MonoTy, LowerError> {
    let Some((slot, _)) = lowerer
        .typed
        .types
        .iter()
        .find(|(_, info)| info.name == type_name)
    else {
        return Err(LowerError::new("struct literal has no aggregate layout"));
    };
    let global = lowerer
        .arena
        .local_type_global(lowerer.module_idx, slot.into_usize())
        .ok_or_else(|| LowerError::new("struct literal type has no global id"))?;
    let generic_count = lowerer
        .arena
        .generic_param_count(lowerer.module_idx, slot.into_usize());
    if generic_count == 0 {
        return Ok(MonoTy::Aggregate(global));
    }
    let args = lowerer
        .typed
        .instantiated_types
        .get(&expr)
        .map(|args| {
            args.iter()
                .map(|arg| mono_arg_of(lowerer, arg))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(MonoTy::GenericApp { base: global, args })
}

pub(super) fn lower_struct_lit(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    type_name: SymId,
    fields: &[(SymId, HirExprId)],
) -> Result<KirValId, LowerError> {
    let mono = struct_lit_mono_ty(lowerer, expr, type_name)?;
    let struct_ty = kir_struct_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: struct_ty,
        mutable: true,
    });
    let results = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![ptr_ty])
        .map_err(build_error)?;
    let base = results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("struct allocation produced no pointer"))?;
    fill_struct_fields(lowerer, base, &mono, fields)?;
    Ok(base)
}

pub(super) fn lower_dot_variant(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let (enum_id, variant_index) = lowerer
        .typed
        .variant_calls
        .get(&expr)
        .copied()
        .ok_or_else(|| LowerError::new("dot variant has no resolved enum"))?;
    let info = lowerer
        .typed
        .enums
        .get(enum_id)
        .cloned()
        .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
    if info.is_tagged_union() {
        return lower_tagged_variant(lowerer, enum_id, variant_index as usize, &[]);
    }
    let global = lowerer
        .arena
        .mono_enum(lowerer.module_idx, enum_id.into_usize())
        .ok_or_else(|| LowerError::new("enum has no global identity"))?;
    let mono = MonoTy::Enum(global);
    let ty_id = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    lowerer
        .builder
        .emit_const_int(ty_id, variant_index as i128)
        .map_err(build_error)
}

pub(super) fn lower_tagged_variant(
    lowerer: &mut Lowerer<'_>,
    enum_id: kor_sema::EnumId,
    variant_index: usize,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let info = lowerer
        .typed
        .enums
        .get(enum_id)
        .cloned()
        .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
    let global = lowerer
        .arena
        .mono_enum(lowerer.module_idx, enum_id.into_usize())
        .ok_or_else(|| LowerError::new("enum has no global identity"))?;
    let mono = MonoTy::Enum(global);
    let union_ty = kir_union_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: union_ty,
        mutable: true,
    });
    let base = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![ptr_ty])
        .map_err(build_error)?[0];
    let backing = lowerer.mono_plain_ty(&info.backing);
    let tag_ty = kir_scalar_from_mono(&mut lowerer.builder, &backing);
    let tag = lowerer
        .builder
        .emit_const_int(tag_ty, variant_index as i128)
        .map_err(build_error)?;
    let tag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_ty,
        mutable: true,
    });
    let tag_ptr = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: base }, vec![tag_ptr_ty])
        .map_err(build_error)?[0];
    store(lowerer, tag_ptr, tag)?;
    let Some(variant) = info.variants.get(variant_index) else {
        return Err(LowerError::new("unknown enum variant"));
    };
    let offsets = info
        .variant_offsets
        .get(variant_index)
        .cloned()
        .unwrap_or_default();
    for (field_index, arg) in args.iter().enumerate() {
        let Some(field_ty) = variant.fields.get(field_index) else {
            return Err(LowerError::new("variant payload arity mismatch"));
        };
        let Some(offset) = offsets.get(field_index).copied() else {
            return Err(LowerError::new("variant field offset is missing"));
        };
        let field_ty = lowerer.mono_plain_ty(field_ty);
        let field_elem =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &field_ty)?;
        let field_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let field_ptr = lowerer
            .builder
            .emit_op(
                KirOp::VariantFieldPtr {
                    base_ptr: base,
                    variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                    field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![field_ptr_ty],
            )
            .map_err(build_error)?[0];
        let value = lower_expr(lowerer, *arg)?;
        if monoty_is_aggregate_like(lowerer.arena, &field_ty) {
            let src_mutable = place_mutability(lowerer, *arg);
            crate::lower::memory::copy_aggregate(
                lowerer,
                field_ptr,
                value,
                &field_ty,
                true,
                src_mutable,
            )?;
        } else {
            store(lowerer, field_ptr, value)?;
        }
    }
    Ok(base)
}

pub(crate) fn lower_struct_into_sret(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    expr: HirExprId,
) -> Result<(), LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr) else {
        return Err(LowerError::new("struct literal is missing"));
    };
    let HirExprKind::StructLit {
        type_name, fields, ..
    } = &node.kind
    else {
        return Err(LowerError::new("sret return expects a struct literal"));
    };
    let type_name = *type_name;
    let fields = fields.clone();
    let mono = struct_lit_mono_ty(lowerer, expr, type_name)?;
    fill_struct_fields(lowerer, base, &mono, &fields)
}

fn fill_struct_fields(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    mono: &MonoTy,
    fields: &[(SymId, HirExprId)],
) -> Result<(), LowerError> {
    let mut by_name = BTreeMap::new();
    for (name, value) in fields {
        by_name.insert(*name, *value);
    }
    let arena = lowerer.arena;
    let Some(field_defs) = arena.concrete_fields(mono) else {
        return Err(LowerError::new("struct literal has no aggregate layout"));
    };
    let layout = arena.layout_of(mono)?;
    for (index, (field_name, field_ty)) in field_defs.iter().enumerate() {
        let Some(value_id) = by_name.get(field_name).copied() else {
            return Err(LowerError::new("struct literal is missing a field"));
        };
        let value = lower_expr(lowerer, value_id)?;
        let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_from_mono(&mut lowerer.builder, arena, lowerer.mono, field_ty)?;
        let field_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let pointers = lowerer
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: base,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![field_ptr_ty],
            )
            .map_err(|error| {
                LowerError::new(format!(
                    "struct field `{}` of {:?}: {error:?} in `{}`",
                    resolve(lowerer.interner, *field_name),
                    mono,
                    lowerer.current_function
                ))
            })?;
        let pointer = pointers
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("field address produced no pointer"))?;
        if crate::lower::types::monoty_is_place_value(lowerer.arena, field_ty) {
            let src_mutable = place_mutability(lowerer, value_id);
            crate::lower::memory::copy_aggregate(
                lowerer,
                pointer,
                value,
                field_ty,
                true,
                src_mutable,
            )?;
        } else {
            store(lowerer, pointer, value)?;
        }
    }
    Ok(())
}

pub(super) fn lower_field_access(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
    let (pointer, field_ty) = lower_field_ptr(lowerer, base, field)?;
    if crate::lower::types::monoty_is_place_value(lowerer.arena, &field_ty) {
        Ok(pointer)
    } else {
        load(lowerer, pointer, field_ty)
    }
}

fn place_expr_type(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<MonoTy> {
    let node = lowerer.hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::LocalRef(name) => lowerer.env.get(name).map(|slot| slot.ty.clone()),
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            lowerer.env.get(&this_symbol).map(|slot| slot.ty.clone())
        }
        HirExprKind::FieldAccess { base, field } => {
            let base_ty = place_expr_type(lowerer, *base)?;
            let fields = lowerer.arena.concrete_fields(&base_ty)?;
            fields
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ty)| ty.clone())
        }
        HirExprKind::Move(inner) | HirExprKind::Inout(inner) => place_expr_type(lowerer, *inner),
        _ => None,
    }
}

fn lower_field_ptr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<(KirValId, MonoTy), LowerError> {
    let base_ty = place_expr_type(lowerer, base).unwrap_or_else(|| lowerer.expr_ty(base));
    let arena = lowerer.arena;
    let Some(field_defs) = arena.concrete_fields(&base_ty) else {
        return Err(LowerError::new(format!(
            "field access base is not an aggregate: {base_ty:?}"
        )));
    };
    let layout = arena.layout_of(&base_ty)?;
    let Some((index, (_, field_ty))) = field_defs
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name == &field)
    else {
        return Err(LowerError::new("unknown aggregate field"));
    };
    let field_ty = field_ty.clone();
    let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
    let base_ptr = lower_expr(lowerer, base)?;
    let field_elem = kir_field_from_mono(&mut lowerer.builder, arena, lowerer.mono, &field_ty)?;
    let mutable = place_mutability(lowerer, base);
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: field_elem,
        mutable,
    });
    let results = lowerer
        .builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr,
                field_index: u32::try_from(index).unwrap_or(u32::MAX),
                byte_offset: offset,
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?;
    let pointer = results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("field access produced no pointer"))?;
    Ok((pointer, field_ty))
}

pub(super) fn place_mutability(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::This) => lowerer.this_mutable,
        Some(HirExprKind::LocalRef(name)) => lowerer
            .env
            .get(name)
            .map(|slot| slot.mutable)
            .unwrap_or(true),
        Some(
            HirExprKind::FieldAccess { base, .. }
            | HirExprKind::Inout(base)
            | HirExprKind::Move(base)
            | HirExprKind::Deref(base),
        ) => place_mutability(lowerer, *base),
        _ => true,
    }
}

/// A move/inout receiver owns its value: when the caller only has a
/// read-only pointer to an owned aggregate (e.g. a by-value parameter),
/// copy it into a fresh mutable slot so the ownership transfer checks out.
pub(super) fn coerce_move_receiver(
    lowerer: &mut Lowerer<'_>,
    pointer: KirValId,
    expected: Option<KirTypeId>,
    ty: Option<&MonoTy>,
) -> Result<KirValId, LowerError> {
    let (Some(expected), Some(ty)) = (expected, ty) else {
        return Ok(pointer);
    };
    let Some(KirType::Ptr {
        pointee: want,
        mutable: true,
    }) = lowerer.builder.type_at(expected).cloned()
    else {
        return Ok(pointer);
    };
    let Some(actual) = lowerer.builder.value_type(pointer) else {
        return Ok(pointer);
    };
    let Some(KirType::Ptr {
        pointee: have,
        mutable: false,
    }) = lowerer.builder.type_at(actual).cloned()
    else {
        return Ok(pointer);
    };
    if have != want {
        return Ok(pointer);
    }
    let slot = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: want }, vec![expected])
        .map_err(build_error)?[0];
    copy_aggregate(lowerer, slot, pointer, ty, true, false)?;
    Ok(slot)
}

pub(super) fn lower_place_ptr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<(KirValId, MonoTy), LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("place expression is missing"));
    };
    match node.kind {
        HirExprKind::LocalRef(name) => {
            let slot = lowerer.env.get(&name).cloned().ok_or_else(|| {
                LowerError::new(format!(
                    "place local is unbound: `{}`",
                    lowerer.interner.resolve(name, |text| text.to_string())
                ))
            })?;
            Ok((slot.ptr, slot.ty))
        }
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            let slot = lowerer
                .env
                .get(&this_symbol)
                .cloned()
                .ok_or_else(|| LowerError::new("`this` is unbound outside a method"))?;
            Ok((slot.ptr, slot.ty))
        }
        HirExprKind::FieldAccess { base, field } => lower_field_ptr(lowerer, base, field),
        HirExprKind::Index { base, index } => lower_index_ptr(lowerer, base, index),
        HirExprKind::Inout(inner) | HirExprKind::Move(inner) => lower_place_ptr(lowerer, inner),
        _ => Err(LowerError::new("expression is not an addressable place")),
    }
}

pub(crate) fn lower_local_ref(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    expr: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if !lowerer.env.contains_key(&name) {
        let meta_value = lowerer.typed.meta_refs.get(&expr).cloned();
        if let Some(value) = meta_value {
            return lower_const_value(lowerer, ty, value);
        }
        if let Some(index) = lowerer.typed.const_param_refs.get(&expr).copied() {
            let value = match lowerer.subst.get(index as usize) {
                Some(crate::lower::mono::MonoArg::ConstInt(value)) => Some(*value),
                _ => None,
            };
            let Some(value) = value else {
                return Err(LowerError::new(
                    "const generic parameter is not resolved at runtime",
                ));
            };
            let ty_id = mono_kir(lowerer, ty)?;
            return lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error);
        }
    }
    let slot = lowerer.env.get(&name).cloned().ok_or_else(|| {
        LowerError::new(format!(
            "unbound local `{}`",
            resolve(lowerer.interner, name)
        ))
    })?;
    if slot.aggregate {
        Ok(slot.ptr)
    } else {
        load_slot(lowerer, &slot)
    }
}

pub(crate) fn lower_field_access_expr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let local_ty = lowerer.typed.expr_ty(base);
    if matches!(
        local_ty,
        kor_sema::Ty::Unit { .. } | kor_sema::Ty::AffineUnit { .. }
    ) && resolve(lowerer.interner, field) == "value"
    {
        return lower_expr(lowerer, base);
    }
    if resolve(lowerer.interner, field) == "ptr"
        && let MonoTy::Slice { elem, mutable } = &base_ty
    {
        let slice = lower_expr(lowerer, base)?;
        let elem_kir =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem)?;
        let ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: elem_kir,
            mutable: *mutable,
        });
        return Ok(lowerer
            .builder
            .emit_op(KirOp::SlicePtr(slice), vec![ptr_ty])
            .map_err(build_error)?[0]);
    }
    if resolve(lowerer.interner, field) == "len" {
        match &base_ty {
            MonoTy::Array { len, .. } => {
                let usize_ty = lowerer.builder.ty(KirType::Usize);
                return lowerer
                    .builder
                    .emit_const_int(usize_ty, i128::from(mono_len_value(len)))
                    .map_err(build_error);
            }
            MonoTy::Slice { .. } => {
                let slice = lower_expr(lowerer, base)?;
                let usize_ty = lowerer.builder.ty(KirType::Usize);
                return Ok(lowerer
                    .builder
                    .emit_op(KirOp::SliceLen(slice), vec![usize_ty])
                    .map_err(build_error)?[0]);
            }
            _ => {}
        }
    }
    if let Some(base_node) = lowerer.hir.exprs.get(base)
        && let HirExprKind::LocalRef(name) = base_node.kind
        && let Some(enum_id) = lowerer.typed.enum_ids.get(&name).copied()
    {
        let Some(info) = lowerer.typed.enums.get(enum_id).cloned() else {
            return Err(LowerError::new("enum declaration is missing"));
        };
        let Some(index) = info
            .variants
            .iter()
            .position(|variant| variant.name == field)
        else {
            return Err(LowerError::new("unknown enum variant"));
        };
        if info.is_tagged_union() {
            return lower_tagged_variant(lowerer, enum_id, index, &[]);
        }
        let backing = lowerer.mono_plain_ty(&info.backing);
        let ty_id = kir_scalar_from_mono(&mut lowerer.builder, &backing);
        return lowerer
            .builder
            .emit_const_int(ty_id, index as i128)
            .map_err(build_error);
    }
    lower_field_access(lowerer, base, field)
}

pub(crate) fn lower_deref(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let pointer = lower_expr(lowerer, base)?;
    let result_ty = mono_kir(lowerer, ty)?;
    let results = lowerer
        .builder
        .emit_op(
            KirOp::MemLoad {
                mem: state_value(lowerer)?,
                ptr: pointer,
            },
            vec![result_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("dereference produced no value"))
}
