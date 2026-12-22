//! Lambda reservation, mono instantiation plans and call signatures.

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_hir::ReceiverMode;
use kor_kir::{CallingConv, KirBuilder, KirLambdaId, KirType, KirTypeId};
use kor_sema::{FunctionSignature, TypedModule};

use super::mono::{
    GlobalTypeArena, MonoArg, MonoCallKey, MonoLambdaPlan, MonoRuntime, MonoTy, mangle_mono_arg,
    module_path_text,
};
use super::types::{
    kir_param_from_mono, kir_scalar_from_mono, kir_struct_from_mono, kir_type_from_mono,
    mono_substituted,
};
use super::{FallibleInfo, FuncPlan, LowerError, PlanKey, SretPlan, WorkspaceModule};

/// Reserves lambdas for every concrete function/method of `typed`.
///
/// Generic free functions and methods of generic types are skipped; their
/// bodies are instantiated on demand through [`ensure_mono_lambda`].
pub(super) fn reserve_plans(
    ctx: &mut PlanCtx<'_>,
    typed: &TypedModule,
    module_idx: usize,
    interner: &Interner,
    prefix: &str,
) -> Result<BTreeMap<PlanKey, FuncPlan>, LowerError> {
    let mut plans = BTreeMap::new();
    for function in &typed.functions {
        if !function.generic_params.is_empty() {
            continue;
        }
        let owner_slot = match function.owner_type {
            Some(owner) => match typed.types.iter().find(|(_, info)| info.name == owner) {
                Some((slot, _)) => {
                    if ctx.arena.generic_param_count(module_idx, slot.into_usize()) > 0 {
                        continue;
                    }
                    Some((owner, slot))
                }
                None => None,
            },
            None => None,
        };
        let shape = plan_shape(
            ctx,
            module_idx,
            &function.signature,
            function.owner_type,
            function.receiver_mode.clone(),
            &[],
        )?;
        let name = lambda_name(interner, prefix, function.owner_type, function.name);
        let lambda = ctx
            .builder
            .reserve_lambda(name, shape.kir_signature, CallingConv::Kor);
        let plan = shape.into_plan(&function.signature, lambda);
        if let Some((_owner, slot)) = owner_slot
            && let Some(gid) = ctx.arena.local_type_global(module_idx, slot.into_usize())
        {
            let entry = MonoLambdaPlan { plan: plan.clone() };
            ctx.mono
                .concrete_method_lambdas
                .insert((gid, function.name), entry);
        }
        plans.insert((function.owner_type, function.name), plan);
    }
    Ok(plans)
}

/// Reuses a lambda reserved by another module with this module's type arena.
pub(super) fn plan_for_import(
    ctx: &mut PlanCtx<'_>,
    module_idx: usize,
    signature: &FunctionSignature,
    owner: Option<SymId>,
    receiver_mode: Option<ReceiverMode>,
    lambda: KirLambdaId,
) -> Result<FuncPlan, LowerError> {
    let shape = plan_shape(ctx, module_idx, signature, owner, receiver_mode, &[])?;
    Ok(shape.into_plan(signature, lambda))
}

/// Instantiates the generic function/method identified by `key`.
///
/// The plan is cached in `mono.mono_lambdas` and the body is scheduled on the
/// worklist for lowering in its defining module.
pub(super) fn ensure_mono_lambda(
    ctx: &mut PlanCtx<'_>,
    modules: &[WorkspaceModule<'_>],
    interner: &Interner,
    key: &MonoCallKey,
) -> Result<MonoLambdaPlan, LowerError> {
    if let Some(plan) = ctx.mono.mono_lambdas.get(key) {
        return Ok(plan.clone());
    }
    let module = modules
        .get(key.module_idx)
        .ok_or_else(|| LowerError::new("generic target module is out of range"))?;
    let function = module
        .typed
        .functions
        .iter()
        .find(|function| function.func == key.func_id)
        .ok_or_else(|| LowerError::new("generic target has no typed signature"))?;
    let module_text = module_path_text(module.typed.module_path.as_deref(), interner);
    let prefix = format!("{}__", module_text.replace('.', "_"));
    let args = key
        .subst
        .iter()
        .map(|arg| mangle_mono_arg(arg, ctx.arena))
        .collect::<Vec<_>>()
        .join("_");
    let name = match function.owner_type {
        Some(owner) => format!(
            "{prefix}{}__{args}__{}",
            interner.resolve(owner, str::to_string),
            interner.resolve(function.name, str::to_string)
        ),
        None => format!(
            "{prefix}{}__{args}",
            interner.resolve(function.name, str::to_string)
        ),
    };
    let shape = plan_shape(
        ctx,
        key.module_idx,
        &function.signature,
        function.owner_type,
        function.receiver_mode.clone(),
        &key.subst,
    )?;
    let lambda = ctx
        .builder
        .reserve_lambda(name, shape.kir_signature, CallingConv::Kor);
    let plan = shape.into_plan(&function.signature, lambda);
    let entry = MonoLambdaPlan { plan: plan.clone() };
    ctx.mono.mono_lambdas.insert(key.clone(), entry.clone());
    ctx.mono.worklist.enqueue(key.clone());
    Ok(entry)
}

fn lambda_name(interner: &Interner, prefix: &str, owner: Option<SymId>, name: SymId) -> String {
    match owner {
        Some(owner) => format!(
            "{prefix}{}__{}",
            interner.resolve(owner, str::to_string),
            interner.resolve(name, str::to_string)
        ),
        None => format!("{prefix}{}", interner.resolve(name, str::to_string)),
    }
}

struct PlanShape {
    kir_signature: KirTypeId,
    params: Vec<MonoTy>,
    ret: MonoTy,
    fallible: Option<FallibleInfo>,
    receiver: Option<ReceiverMode>,
    receiver_ty: Option<MonoTy>,
    this_ty: Option<KirTypeId>,
    sret: Option<SretPlan>,
    option_sret: Option<MonoTy>,
}

impl PlanShape {
    fn into_plan(self, signature: &FunctionSignature, lambda: KirLambdaId) -> FuncPlan {
        FuncPlan {
            lambda,
            params: self.params,
            param_modes: signature.param_modes.clone(),
            ret: self.ret,
            fallible: self.fallible,
            receiver: self.receiver,
            receiver_ty: self.receiver_ty,
            this_ty: self.this_ty,
            sret: self.sret,
            option_sret: self.option_sret,
        }
    }
}

fn plan_shape(
    ctx: &mut PlanCtx<'_>,
    module_idx: usize,
    signature: &FunctionSignature,
    owner: Option<SymId>,
    receiver_mode: Option<ReceiverMode>,
    subst: &[MonoArg],
) -> Result<PlanShape, LowerError> {
    let mut params = Vec::with_capacity(signature.params.len());
    let mut param_types = Vec::with_capacity(signature.params.len());
    for (ty, mode) in signature.params.iter().zip(&signature.param_modes) {
        let mono_ty = mono_substituted(ctx.arena, module_idx, subst, ty);
        param_types.push(kir_param_from_mono(
            ctx.builder,
            ctx.arena,
            ctx.mono,
            &mono_ty,
            *mode,
        )?);
        params.push(mono_ty);
    }
    let ret = mono_substituted(ctx.arena, module_idx, subst, &signature.ret);
    let option_sret = match &ret {
        MonoTy::Option(inner) if super::types::monoty_is_aggregate_like(ctx.arena, inner) => {
            Some((**inner).clone())
        }
        _ => None,
    };
    let sret = if let Some(inner) = &option_sret {
        let struct_ty =
            super::types::kir_inline_aggregate_from_mono(ctx.builder, ctx.arena, ctx.mono, inner)?;
        let ptr_ty = ctx.builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        });
        Some(SretPlan { struct_ty, ptr_ty })
    } else if super::types::monoty_is_aggregate_like(ctx.arena, &ret) {
        let struct_ty =
            super::types::kir_inline_aggregate_from_mono(ctx.builder, ctx.arena, ctx.mono, &ret)?;
        let ptr_ty = ctx.builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        });
        Some(SretPlan { struct_ty, ptr_ty })
    } else {
        None
    };
    let value_ret = if option_sret.is_some() {
        ctx.builder.ty_bool()
    } else {
        kir_type_from_mono(ctx.builder, ctx.arena, ctx.mono, &ret)?
    };
    let (receiver, receiver_ty, this_ty) = match (owner, receiver_mode) {
        (Some(owner), Some(mode)) if mode != ReceiverMode::Static => {
            let receiver_mono = match ctx.arena.type_global_of(module_idx, owner) {
                Some(gid) if subst.is_empty() => MonoTy::Aggregate(gid),
                Some(gid) => MonoTy::GenericApp {
                    base: gid,
                    args: subst.to_vec(),
                },
                None => MonoTy::Never,
            };
            let this_ty = if super::types::monoty_is_aggregate(&receiver_mono) {
                let struct_ty =
                    kir_struct_from_mono(ctx.builder, ctx.arena, ctx.mono, &receiver_mono)?;
                Some(ctx.builder.ty(KirType::Ptr {
                    pointee: struct_ty,
                    mutable: !matches!(mode, ReceiverMode::In),
                }))
            } else {
                None
            };
            (Some(mode), Some(receiver_mono), this_ty)
        }
        _ => (None, None, None),
    };
    let fallible = match signature.error_effects.first() {
        Some(enum_id) => {
            let err_mono = ctx
                .arena
                .mono_enum(module_idx, enum_id.into_usize())
                .map(MonoTy::Enum)
                .unwrap_or(MonoTy::U8);
            let err_ty = kir_scalar_backing(ctx.builder, ctx.arena, &err_mono)?;
            let ok_ty = sret.map(|plan| plan.ptr_ty).unwrap_or(value_ret);
            let result_ty = ctx.builder.ty(KirType::Result {
                ok: ok_ty,
                err: err_ty,
            });
            Some(FallibleInfo {
                ok_ty,
                ok_is_void: sret.is_none() && ret == MonoTy::Void,
                err_ty,
                result_ty,
            })
        }
        None => None,
    };
    let signature_ret = match fallible {
        Some(info) => info.result_ty,
        None if option_sret.is_some() => ctx.builder.ty_bool(),
        None if sret.is_some() => ctx.builder.ty_void(),
        None => value_ret,
    };
    let mut signature_params = Vec::new();
    if let Some(plan) = &sret {
        signature_params.push(plan.ptr_ty);
    }
    if let Some(this_ty) = this_ty {
        signature_params.push(this_ty);
    }
    signature_params.extend(param_types);
    signature_params.push(ctx.state_ty);
    let kir_signature = ctx
        .builder
        .ty_fn_sig(signature_params, vec![signature_ret, ctx.state_ty]);
    Ok(PlanShape {
        kir_signature,
        params,
        ret,
        fallible,
        receiver,
        receiver_ty,
        this_ty,
        sret,
        option_sret,
    })
}

fn kir_scalar_backing(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    let backing = match ty {
        MonoTy::Enum(id) => arena
            .enum_info(*id)
            .map(|info| info.backing_ty.clone())
            .unwrap_or(MonoTy::U8),
        other => other.clone(),
    };
    kir_scalar_from_mono(builder, &backing)
}

/// Inputs shared by every plan reservation: the builder being filled, the
/// workspace type arena, the mono runtime and the state type threaded through
/// each KIR signature.
pub(super) struct PlanCtx<'a> {
    pub(super) builder: &'a mut KirBuilder,
    pub(super) arena: &'a GlobalTypeArena,
    pub(super) mono: &'a mut MonoRuntime,
    pub(super) state_ty: KirTypeId,
}
