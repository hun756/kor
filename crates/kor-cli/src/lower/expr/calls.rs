//! Direct, method, generic, extern and plan-driven call lowering.

use super::aggregate::{
    coerce_move_receiver, lower_field_ptr, lower_place_ptr, lower_tagged_variant, read_pointee,
};
use super::intrinsics::{lower_consume_intrinsic, lower_intrinsic_call};
use super::slices::mono_len_value;
use super::{lower_expr, mono_kir};
use crate::lower::memory::{alloc_kir_slot, copy_aggregate, state_value, store, void};
use crate::lower::mono::{MonoArg, MonoCallKey, MonoTy};
use crate::lower::types::{
    build_error, kir_field_from_mono, kir_type_from_mono, mono_size_align, mono_substituted,
    monoty_is_aggregate_like, resolve,
};
use crate::lower::{FuncPlan, LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirType, KirValId};

pub(super) fn call_returns_optional(lowerer: &Lowerer<'_>, callee: SymId) -> bool {
    let name = resolve(lowerer.interner, callee);
    if matches!(
        name.as_str(),
        "sizeOf"
            | "alignOf"
            | "ptrNull"
            | "ptrIsNull"
            | "ptrCast"
            | "ptrAdd"
            | "ptrSlice"
            | "ptrRead"
            | "ptrWrite"
    ) {
        return false;
    }
    lowerer
        .plans
        .get(&(None, callee))
        .is_none_or(|plan| plan.fallible.is_none() && matches!(plan.ret, MonoTy::Option(_)))
}

pub(super) fn method_returns_optional(
    lowerer: &Lowerer<'_>,
    receiver: HirExprId,
    method: SymId,
) -> bool {
    let target = strip_move(lowerer, receiver);
    let receiver_ty = lowerer.expr_ty(target);
    let method_name = resolve(lowerer.interner, method);
    if matches!(method_name.as_str(), "withAddr" | "wrappingAdd")
        && matches!(receiver_ty, MonoTy::Ptr { .. })
    {
        return true;
    }
    if method_name == "fromAddr" && is_ptr_module_receiver(lowerer, target) {
        return true;
    }
    match &receiver_ty {
        MonoTy::Aggregate(gid) => {
            if let Some(entry) = lowerer.mono.concrete_method_lambdas.get(&(*gid, method)) {
                return entry.plan.fallible.is_none()
                    && matches!(entry.plan.ret, MonoTy::Option(_));
            }
            let Some(owner) = lowerer.arena.type_info(*gid).map(|info| info.name) else {
                return false;
            };
            match lowerer.plans.get(&(Some(owner), method)) {
                Some(plan) => plan.fallible.is_none() && matches!(plan.ret, MonoTy::Option(_)),
                None => false,
            }
        }
        MonoTy::GenericApp { base, args } => {
            let Some(info) = lowerer.arena.type_info(*base) else {
                return false;
            };
            let Some(method_info) = info.methods.get(&method) else {
                return false;
            };
            let key = MonoCallKey {
                module_idx: method_info.owner_module_idx,
                func_id: method_info.func_id,
                subst: args.clone(),
            };
            if let Some(entry) = lowerer.mono.mono_lambdas.get(&key) {
                return entry.plan.fallible.is_none()
                    && matches!(entry.plan.ret, MonoTy::Option(_));
            }
            let Some(module) = lowerer.modules.get(method_info.owner_module_idx) else {
                return false;
            };
            let Some(function) = module
                .typed
                .functions
                .iter()
                .find(|function| function.func == method_info.func_id)
            else {
                return false;
            };
            let ret = mono_substituted(
                lowerer.arena,
                method_info.owner_module_idx,
                args,
                &function.signature.ret,
            );
            function.signature.error_effects.is_empty() && matches!(ret, MonoTy::Option(_))
        }
        _ => false,
    }
}

pub(super) fn strip_move(lowerer: &Lowerer<'_>, receiver: HirExprId) -> HirExprId {
    match lowerer.hir.exprs.get(receiver).map(|expr| &expr.kind) {
        Some(HirExprKind::Move(inner)) => *inner,
        _ => receiver,
    }
}

fn static_type_name(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<(SymId, HirExprId)> {
    let node = lowerer.hir.exprs.get(receiver)?;
    let HirExprKind::TypeInst { base, .. } = &node.kind else {
        return None;
    };
    match lowerer.hir.exprs.get(*base).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name)) if !lowerer.env.contains_key(name) => {
            Some((*name, receiver))
        }
        _ => None,
    }
}

fn plain_type_receiver(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<SymId> {
    match lowerer.hir.exprs.get(receiver).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name))
            if !lowerer.env.contains_key(name)
                && !lowerer.typed.enum_ids.contains_key(name)
                && lowerer
                    .typed
                    .types
                    .iter()
                    .any(|(_, info)| info.name == *name) =>
        {
            Some(*name)
        }
        _ => None,
    }
}

pub(super) fn mono_arg_of(lowerer: &Lowerer<'_>, arg: &kor_sema::GenericArgVal) -> MonoArg {
    match arg {
        kor_sema::GenericArgVal::Ty(ty) => MonoArg::Ty(lowerer.mono_ty_of(ty)),
        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Int(value)) => MonoArg::ConstInt(*value),
        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Param(index)) => MonoArg::Param(*index),
        kor_sema::GenericArgVal::Const(
            kor_sema::ConstVal::Bool(_) | kor_sema::ConstVal::Symbol(_),
        ) => MonoArg::ConstInt(0),
    }
}

fn static_generic_args(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<Vec<MonoArg>> {
    let args = lowerer.typed.instantiated_types.get(&receiver)?;
    if args.is_empty() {
        return None;
    }
    Some(args.iter().map(|arg| mono_arg_of(lowerer, arg)).collect())
}

fn concrete_method_plan(
    lowerer: &Lowerer<'_>,
    gid: crate::lower::mono::GlobalTypeId,
    method: SymId,
) -> Option<FuncPlan> {
    if let Some(entry) = lowerer.mono.concrete_method_lambdas.get(&(gid, method)) {
        return Some(entry.plan.clone());
    }
    let owner = lowerer.arena.type_info(gid)?.name;
    lowerer.plans.get(&(Some(owner), method)).cloned()
}

/// Resolves the plan for a value-receiver method call.
pub(crate) fn resolve_value_method_plan(
    lowerer: &mut Lowerer<'_>,
    receiver: HirExprId,
    method: SymId,
) -> Result<Option<FuncPlan>, LowerError> {
    let target = strip_move(lowerer, receiver);
    let receiver_mono = lowerer.expr_ty(target);
    match &receiver_mono {
        MonoTy::Aggregate(gid) => Ok(concrete_method_plan(lowerer, *gid, method)),
        MonoTy::GenericApp { base, args } => {
            let Some(info) = lowerer.arena.type_info(*base) else {
                return Ok(None);
            };
            let Some(method_info) = info.methods.get(&method) else {
                return Ok(None);
            };
            let key = MonoCallKey {
                module_idx: method_info.owner_module_idx,
                func_id: method_info.func_id,
                subst: args.clone(),
            };
            Ok(Some(lowerer.ensure_mono_lambda(&key)?.plan))
        }
        _ => Ok(None),
    }
}

fn generic_static_plan(
    lowerer: &mut Lowerer<'_>,
    type_name: SymId,
    method: SymId,
    subst: Vec<MonoArg>,
) -> Result<FuncPlan, LowerError> {
    let target = if let Some(function) = lowerer
        .typed
        .functions
        .iter()
        .find(|function| function.owner_type == Some(type_name) && function.name == method)
    {
        MonoCallKey {
            module_idx: lowerer.module_idx,
            func_id: function.func,
            subst,
        }
    } else {
        let imported = lowerer
            .typed
            .imported_methods
            .get(&(type_name, method))
            .ok_or_else(|| LowerError::new("generic static method is not imported"))?;
        let module_idx = lowerer
            .arena
            .module_idx(&imported.symbol.module)
            .ok_or_else(|| LowerError::new("generic static method module is unknown"))?;
        let target_name = imported.symbol.name;
        let owner = imported.owner;
        let function =
            lowerer
                .modules
                .get(module_idx)
                .and_then(|module| {
                    module.typed.functions.iter().find(|function| {
                        function.name == target_name && function.owner_type == owner
                    })
                })
                .ok_or_else(|| LowerError::new("generic static method has no typed body"))?;
        MonoCallKey {
            module_idx,
            func_id: function.func,
            subst,
        }
    };
    Ok(lowerer.ensure_mono_lambda(&target)?.plan)
}

pub(super) fn generic_free_plan(
    lowerer: &mut Lowerer<'_>,
    callee: SymId,
    subst: Vec<MonoArg>,
) -> Result<FuncPlan, LowerError> {
    if let Some(function) = lowerer
        .typed
        .functions
        .iter()
        .find(|function| function.owner_type.is_none() && function.name == callee)
    {
        let key = MonoCallKey {
            module_idx: lowerer.module_idx,
            func_id: function.func,
            subst,
        };
        return Ok(lowerer.ensure_mono_lambda(&key)?.plan);
    }
    let imported = lowerer
        .typed
        .imported_functions
        .get(&callee)
        .ok_or_else(|| LowerError::new("generic call target is unknown"))?;
    let module_idx = lowerer
        .arena
        .module_idx(&imported.symbol.module)
        .ok_or_else(|| LowerError::new("generic call target module is unknown"))?;
    let target_name = imported.symbol.name;
    let function = lowerer
        .modules
        .get(module_idx)
        .and_then(|module| {
            module
                .typed
                .functions
                .iter()
                .find(|function| function.owner_type.is_none() && function.name == target_name)
        })
        .ok_or_else(|| LowerError::new("generic call target has no typed body"))?;
    let key = MonoCallKey {
        module_idx,
        func_id: function.func,
        subst,
    };
    Ok(lowerer.ensure_mono_lambda(&key)?.plan)
}

pub(super) fn lower_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    callee: SymId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let callee_name = resolve(lowerer.interner, callee);
    if lowerer.typed.units.contains_key(&callee_name) {
        let Some(arg) = args.first() else {
            return Err(LowerError::new("unit constructor requires an argument"));
        };
        return lower_expr(lowerer, *arg);
    }
    if callee_name == "consume" {
        return lower_consume_intrinsic(lowerer, args);
    }
    if let Some(value) = lower_intrinsic_call(lowerer, expr, &callee_name, args)? {
        return Ok(value);
    }
    let extern_func = lowerer
        .typed
        .externs
        .iter()
        .find(|item| item.name == callee)
        .cloned();
    if let Some(extern_func) = extern_func {
        return lower_extern_call(lowerer, &extern_func, args);
    }
    if let Some(inst_args) = lowerer.typed.instantiated_calls.get(&expr).cloned()
        && !inst_args.is_empty()
    {
        let subst = inst_args
            .iter()
            .map(|arg| mono_arg_of(lowerer, arg))
            .collect::<Vec<_>>();
        let plan = generic_free_plan(lowerer, callee, subst)?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    let plan = lowerer
        .plans
        .get(&(None, callee))
        .cloned()
        .ok_or_else(|| LowerError::new("call target has no KIR lambda"))?;
    emit_plan_call(lowerer, &plan, args, None)
}

fn strip_option(ty: MonoTy) -> MonoTy {
    match ty {
        MonoTy::Option(inner) => *inner,
        other => other,
    }
}

/// Wraps a raw pointer into `T*?`, yielding `null` for the zero address.
fn wrap_nonnull_optional(
    lowerer: &mut Lowerer<'_>,
    value: KirValId,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let opt_mono = MonoTy::Option(Box::new(inner.clone()));
    let opt_ty = mono_kir(lowerer, &opt_mono)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_null = lowerer
        .builder
        .emit_op(KirOp::PtrIsNull(value), vec![bool_ty])
        .map_err(build_error)?[0];
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let is_some = lowerer
        .builder
        .emit_op(KirOp::CmpEq(is_null, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = crate::lower::control::capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = crate::lower::control::begin_branch(lowerer, &slots)?;
    let some = lowerer
        .builder
        .emit_op(KirOp::OptionSome { val: value, opt_ty }, vec![opt_ty])
        .map_err(build_error)?[0];
    let then_state = state_value(lowerer)?;
    crate::lower::control::restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![some, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = crate::lower::control::begin_branch(lowerer, &slots)?;
    let none = lowerer
        .builder
        .emit_op(KirOp::OptionNone { opt_ty }, vec![opt_ty])
        .map_err(build_error)?[0];
    let else_state = state_value(lowerer)?;
    crate::lower::control::restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![none, else_state])
        .map_err(build_error)?;

    crate::lower::control::emit_gamma_typed(
        lowerer,
        is_some,
        branch_state,
        &slots,
        vec![then_region, else_region],
        opt_ty,
    )
}

fn is_ptr_module_receiver(lowerer: &Lowerer<'_>, receiver: HirExprId) -> bool {
    matches!(
        lowerer.hir.exprs.get(receiver).map(|expr| &expr.kind),
        Some(HirExprKind::LocalRef(name))
            if resolve(lowerer.interner, *name) == "ptr" && !lowerer.env.contains_key(name)
    )
}

fn lower_pointer_builtin_method(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    target: HirExprId,
    method: &str,
    args: &[HirExprId],
) -> Result<Option<KirValId>, LowerError> {
    let receiver_ty = lowerer.expr_ty(target);
    let MonoTy::Ptr { inner, mutable, .. } = receiver_ty else {
        return Ok(None);
    };
    match method {
        "addr" => {
            let receiver = lower_expr(lowerer, target)?;
            let dst_ty = lowerer.builder.ty(KirType::Usize);
            Ok(Some(
                lowerer
                    .builder
                    .emit_op(
                        KirOp::IntCast {
                            val: receiver,
                            dst_ty,
                        },
                        vec![dst_ty],
                    )
                    .map_err(build_error)?[0],
            ))
        }
        "withAddr" => {
            let _ = lower_expr(lowerer, target)?;
            let Some(arg) = args.first() else {
                return Err(LowerError::new("withAddr expects one address argument"));
            };
            let addr = lower_expr(lowerer, *arg)?;
            let dst_mono = strip_option(lowerer.expr_ty(expr));
            let dst_ty = mono_kir(lowerer, &dst_mono)?;
            let pointer = lowerer
                .builder
                .emit_op(KirOp::IntCast { val: addr, dst_ty }, vec![dst_ty])
                .map_err(build_error)?[0];
            Ok(Some(wrap_nonnull_optional(lowerer, pointer, &dst_mono)?))
        }
        "wrappingAdd" => {
            let receiver = lower_expr(lowerer, target)?;
            let Some(arg) = args.first() else {
                return Err(LowerError::new("wrappingAdd expects one offset argument"));
            };
            let index = lower_expr(lowerer, *arg)?;
            let stride = mono_size_align(lowerer.arena, &inner).0.max(1);
            let dst_mono = strip_option(lowerer.expr_ty(expr));
            let dst_ty = mono_kir(lowerer, &dst_mono)?;
            let pointer = lowerer
                .builder
                .emit_op(
                    KirOp::ElemPtr {
                        base_ptr: receiver,
                        index,
                        elem_stride: stride,
                    },
                    vec![dst_ty],
                )
                .map_err(build_error)?[0];
            Ok(Some(wrap_nonnull_optional(lowerer, pointer, &dst_mono)?))
        }
        "writeInit" => {
            let pointer = lower_expr(lowerer, target)?;
            let Some(arg) = args.first() else {
                return Err(LowerError::new("writeInit expects a value argument"));
            };
            let value = lower_expr(lowerer, *arg)?;
            let value_ty = lowerer.expr_ty(*arg);
            if monoty_is_aggregate_like(lowerer.arena, &value_ty) {
                copy_aggregate(lowerer, pointer, value, &value_ty, true, true)?;
            } else {
                store(lowerer, pointer, value)?;
            }
            Ok(Some(void(lowerer)?))
        }
        "readMove" => {
            let pointer = lower_expr(lowerer, target)?;
            let value_ty = lowerer.expr_ty(expr);
            Ok(Some(read_pointee(lowerer, pointer, &value_ty)?))
        }
        "dropInPlace" => {
            let _ = lower_expr(lowerer, target)?;
            let _ = mutable;
            Ok(Some(void(lowerer)?))
        }
        "cast" | "castMut" => {
            let pointer = lower_expr(lowerer, target)?;
            let dst_mono = lowerer.expr_ty(expr);
            let dst_ty = mono_kir(lowerer, &dst_mono)?;
            Ok(Some(
                lowerer
                    .builder
                    .emit_op(
                        KirOp::IntCast {
                            val: pointer,
                            dst_ty,
                        },
                        vec![dst_ty],
                    )
                    .map_err(build_error)?[0],
            ))
        }
        "asSlice" | "asMutSlice" => {
            let pointer = lower_expr(lowerer, target)?;
            let Some(arg) = args.first() else {
                return Err(LowerError::new("slice bridge expects a length argument"));
            };
            let len = lower_expr(lowerer, *arg)?;
            let slice_mono = lowerer.expr_ty(expr);
            let slice_ty = mono_kir(lowerer, &slice_mono)?;
            Ok(Some(
                lowerer
                    .builder
                    .emit_op(
                        KirOp::SliceMake {
                            ptr: pointer,
                            len,
                            slice_ty,
                        },
                        vec![slice_ty],
                    )
                    .map_err(build_error)?[0],
            ))
        }
        _ => Ok(None),
    }
}

pub(super) fn lower_method_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    receiver: HirExprId,
    method: SymId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    if let Some((enum_id, variant_index)) = lowerer.typed.variant_calls.get(&expr).copied() {
        return lower_tagged_variant(lowerer, enum_id, variant_index as usize, args);
    }
    let target = strip_move(lowerer, receiver);
    let method_name = resolve(lowerer.interner, method);
    if method_name == "fromAddr" && is_ptr_module_receiver(lowerer, target) {
        let Some(arg) = args.first() else {
            return Err(LowerError::new("ptr.fromAddr expects one address argument"));
        };
        let addr = lower_expr(lowerer, *arg)?;
        let dst_mono = strip_option(lowerer.expr_ty(expr));
        let dst_ty = mono_kir(lowerer, &dst_mono)?;
        let pointer = lowerer
            .builder
            .emit_op(KirOp::IntCast { val: addr, dst_ty }, vec![dst_ty])
            .map_err(build_error)?[0];
        return wrap_nonnull_optional(lowerer, pointer, &dst_mono);
    }
    if matches!(lowerer.expr_ty(target), MonoTy::Ptr { .. })
        && let Some(value) =
            lower_pointer_builtin_method(lowerer, expr, target, &method_name, args)?
    {
        return Ok(value);
    }
    if resolve(lowerer.interner, method) == "truncToI32" {
        let value = lower_expr(lowerer, target)?;
        let i32_ty = lowerer.builder.ty_i32();
        return Ok(lowerer
            .builder
            .emit_op(KirOp::FloatToI32Sat(value), vec![i32_ty])
            .map_err(build_error)?[0]);
    }
    if matches!(
        resolve(lowerer.interner, method).as_str(),
        "toI128" | "toU128"
    ) {
        return Err(LowerError::new(
            "128-bit scalar conversions are not supported by the KIR/Cranelift backend yet",
        ));
    }
    if let Some(dst) = match resolve(lowerer.interner, method).as_str() {
        "toI8" => Some(KirType::I8),
        "toI32" => Some(KirType::I32),
        "toI64" => Some(KirType::I64),
        "toU8" => Some(KirType::U8),
        "toU32" => Some(KirType::U32),
        "toU64" => Some(KirType::U64),
        "toIsize" => Some(KirType::Isize),
        "toUsize" => Some(KirType::Usize),
        _ => None,
    } {
        let value = lower_expr(lowerer, target)?;
        let dst_ty = lowerer.builder.ty(dst);
        return Ok(lowerer
            .builder
            .emit_op(KirOp::IntCast { val: value, dst_ty }, vec![dst_ty])
            .map_err(build_error)?[0]);
    }
    let module_alias = match lowerer.hir.exprs.get(target).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name)) if lowerer.typed.module_aliases.contains(name) => {
            Some(*name)
        }
        _ => None,
    };
    if let Some(alias) = module_alias {
        let plan = lowerer
            .plans
            .get(&(Some(alias), method))
            .cloned()
            .ok_or_else(|| LowerError::new("module function target has no KIR lambda"))?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    if let Some((type_name, receiver_expr)) = static_type_name(lowerer, receiver) {
        if let Some(subst) = static_generic_args(lowerer, receiver_expr) {
            let plan = generic_static_plan(lowerer, type_name, method, subst)?;
            return emit_plan_call(lowerer, &plan, args, None);
        }
        let plan = lowerer
            .plans
            .get(&(Some(type_name), method))
            .cloned()
            .ok_or_else(|| LowerError::new("static method target has no KIR lambda"))?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    if let Some(type_name) = plain_type_receiver(lowerer, target)
        && let Some(plan) = lowerer.plans.get(&(Some(type_name), method)).cloned()
    {
        return emit_plan_call(lowerer, &plan, args, None);
    }
    let receiver_mono = lowerer.expr_ty(target);
    let owner = match &receiver_mono {
        MonoTy::Aggregate(gid) => lowerer.arena.type_info(*gid).map(|info| info.name),
        MonoTy::GenericApp { base, .. } => lowerer.arena.type_info(*base).map(|info| info.name),
        _ => None,
    };
    if let Some(owner) = owner
        && let Some(forward) = lowerer.typed.forward_methods.get(&(owner, method)).cloned()
    {
        let field_mono = lowerer
            .arena
            .concrete_fields(&receiver_mono)
            .and_then(|fields| {
                fields
                    .into_iter()
                    .find(|(name, _)| *name == forward.field)
                    .map(|(_, ty)| ty)
            })
            .unwrap_or_else(|| lowerer.mono_ty_of(&forward.field_ty));
        let plan = match &field_mono {
            MonoTy::Aggregate(gid) => concrete_method_plan(lowerer, *gid, method),
            MonoTy::GenericApp { base, args } => {
                let method_info = lowerer
                    .arena
                    .type_info(*base)
                    .and_then(|info| info.methods.get(&method))
                    .cloned();
                match method_info {
                    Some(method_info) => {
                        let key = MonoCallKey {
                            module_idx: method_info.owner_module_idx,
                            func_id: method_info.func_id,
                            subst: args.clone(),
                        };
                        Some(lowerer.ensure_mono_lambda(&key)?.plan)
                    }
                    None => None,
                }
            }
            _ => None,
        };
        if let Some(plan) = plan {
            let (field_ptr, _) = lower_field_ptr(lowerer, target, forward.field)?;
            let receiver_ptr = if plan.receiver.is_some() {
                Some(coerce_move_receiver(
                    lowerer,
                    field_ptr,
                    plan.this_ty,
                    plan.receiver_ty.as_ref(),
                )?)
            } else {
                None
            };
            return emit_plan_call(lowerer, &plan, args, receiver_ptr);
        }
    }
    let plan = resolve_value_method_plan(lowerer, target, method)?.ok_or_else(|| {
        LowerError::new(format!(
            "method target has no KIR lambda: `{}` on `{:?}` in `{}`",
            lowerer.interner.resolve(method, str::to_string),
            lowerer.expr_ty(target),
            lowerer.current_function
        ))
    })?;
    let receiver_ptr = if plan.receiver.is_some() {
        let (pointer, _) = lower_place_ptr(lowerer, target)?;
        Some(coerce_move_receiver(
            lowerer,
            pointer,
            plan.this_ty,
            plan.receiver_ty.as_ref(),
        )?)
    } else {
        None
    };
    emit_plan_call(lowerer, &plan, args, receiver_ptr)
}

fn lower_extern_call(
    lowerer: &mut Lowerer<'_>,
    extern_func: &kor_sema::TypedExtern,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let extern_id = if let Some(id) = lowerer.extern_kir.get(&extern_func.symbol).copied() {
        id
    } else {
        let mut params = Vec::with_capacity(extern_func.signature.params.len() + 1);
        for param in &extern_func.signature.params {
            let mono = lowerer.mono_plain_ty(param);
            params.push(kir_type_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &mono,
            )?);
        }
        params.push(lowerer.state_ty);
        let ret = lowerer.mono_plain_ty(&extern_func.signature.ret);
        let ret_ty = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &ret)?;
        let results = vec![ret_ty, lowerer.state_ty];
        let sig = lowerer.builder.ty_fn_sig(params, results);
        let id = lowerer.builder.declare_extern(
            extern_func.symbol.clone(),
            sig,
            kor_kir::CallingConv::C,
        );
        lowerer.extern_kir.insert(extern_func.symbol.clone(), id);
        id
    };
    let ret = lowerer.mono_plain_ty(&extern_func.signature.ret);
    let ret_ty = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &ret)?;
    let mut values = Vec::with_capacity(args.len() + 1);
    for arg in args {
        values.push(lower_expr(lowerer, *arg)?);
    }
    values.push(state_value(lowerer)?);
    let results = lowerer
        .builder
        .emit_op(
            KirOp::ExternCall {
                callee: extern_id,
                args: values,
            },
            vec![ret_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("extern call produced no value"))
}

fn emit_plan_call(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    receiver_ptr: Option<KirValId>,
) -> Result<KirValId, LowerError> {
    let sret_slot = reserve_sret(lowerer, plan)?;
    let mut values = Vec::with_capacity(args.len() + 3);
    if let Some(slot) = sret_slot {
        values.push(slot);
    }
    if let Some(pointer) = receiver_ptr {
        values.push(pointer);
    }
    push_call_args(lowerer, plan, args, &mut values)?;
    values.push(state_value(lowerer)?);
    let results = emit_call(lowerer, plan, values)?;
    call_result(plan, sret_slot, &results)
}

fn reserve_sret(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
) -> Result<Option<KirValId>, LowerError> {
    match &plan.sret {
        Some(sret) => Ok(Some(alloc_kir_slot(lowerer, sret.struct_ty, sret.ptr_ty)?)),
        None => Ok(None),
    }
}

pub(super) fn push_call_args(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    values: &mut Vec<KirValId>,
) -> Result<(), LowerError> {
    for (index, arg) in args.iter().enumerate() {
        if let Some(slice_ty) = plan.params.get(index).cloned()
            && let MonoTy::Slice { elem, .. } = &slice_ty
        {
            let inner = match lowerer.hir.exprs.get(*arg).map(|expr| &expr.kind) {
                Some(HirExprKind::Inout(inner)) | Some(HirExprKind::Move(inner)) => *inner,
                _ => *arg,
            };
            let actual_ty = lowerer.expr_ty(inner);
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem)?;
            let usize_ty = lowerer.builder.ty(KirType::Usize);
            let slice_kir = mono_kir(lowerer, &slice_ty)?;
            let (ptr, len) = match &actual_ty {
                MonoTy::Array { len, .. } => {
                    let ptr = lower_expr(lowerer, inner)?;
                    let len = lowerer
                        .builder
                        .emit_const_int(usize_ty, i128::from(mono_len_value(len)))
                        .map_err(build_error)?;
                    (ptr, len)
                }
                MonoTy::Slice {
                    mutable: actual_mutable,
                    ..
                } => {
                    let value = lower_expr(lowerer, inner)?;
                    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                        pointee: elem_kir,
                        mutable: *actual_mutable,
                    });
                    let ptr = lowerer
                        .builder
                        .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                        .map_err(build_error)?[0];
                    let len = lowerer
                        .builder
                        .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                        .map_err(build_error)?[0];
                    (ptr, len)
                }
                _ => {
                    return Err(LowerError::new(
                        "slice parameter requires an array or slice argument",
                    ));
                }
            };
            values.push(
                lowerer
                    .builder
                    .emit_op(
                        KirOp::SliceMake {
                            ptr,
                            len,
                            slice_ty: slice_kir,
                        },
                        vec![slice_kir],
                    )
                    .map_err(build_error)?[0],
            );
            continue;
        }
        let mode = plan
            .param_modes
            .get(index)
            .copied()
            .unwrap_or(kor_hir::ParamMode::In);
        if matches!(mode, kor_hir::ParamMode::Inout) {
            let inner = match lowerer.hir.exprs.get(*arg).map(|expr| &expr.kind) {
                Some(HirExprKind::Inout(inner)) | Some(HirExprKind::Move(inner)) => *inner,
                _ => *arg,
            };
            let (pointer, _) = lower_place_ptr(lowerer, inner)?;
            values.push(pointer);
        } else {
            values.push(lower_expr(lowerer, *arg)?);
        }
    }
    Ok(())
}

pub(super) fn emit_call(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    values: Vec<KirValId>,
) -> Result<Vec<KirValId>, LowerError> {
    let ret_ty = match plan.fallible {
        Some(info) => info.result_ty,
        None if plan.option_sret.is_some() => lowerer.builder.ty_bool(),
        None if plan.sret.is_some() => lowerer.void_ty,
        None => mono_kir(lowerer, &plan.ret)?,
    };
    let results = lowerer
        .builder
        .emit_op(
            KirOp::Call {
                callee: plan.lambda,
                args: values,
            },
            vec![ret_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    Ok(results)
}

fn call_result(
    plan: &FuncPlan,
    sret_slot: Option<KirValId>,
    results: &[KirValId],
) -> Result<KirValId, LowerError> {
    if plan.fallible.is_none()
        && let Some(slot) = sret_slot
    {
        return Ok(slot);
    }
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("call produced no value"))
}
