//! Lambda reservation and signature planning for Q5.

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_hir::ReceiverMode;
use kor_kir::{CallingConv, KirBuilder, KirLambdaId, KirType, KirTypeId};
use kor_sema::{FunctionSignature, Ty, TypedModule};

use super::types::{erase_enum, kir_param_type_of, kir_struct_type_of, kir_value_type_of};
use super::{FallibleInfo, FuncPlan, PlanKey, SretPlan};

pub(super) fn reserve_plans(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
    prefix: &str,
) -> BTreeMap<PlanKey, FuncPlan> {
    let mut plans = BTreeMap::new();
    for function in &typed.functions {
        let shape = plan_shape(
            builder,
            typed,
            interner,
            state_ty,
            &function.signature,
            function.owner_type,
            function.receiver_mode.clone(),
        );
        let name = lambda_name(interner, prefix, function.owner_type, function.name);
        let lambda = builder.reserve_lambda(name, shape.kir_signature, CallingConv::Kor);
        plans.insert(
            (function.owner_type, function.name),
            shape.into_plan(&function.signature, lambda),
        );
    }
    plans
}

/// Reuses a lambda reserved by another module with this module's type arena.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_for_import(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
    signature: &FunctionSignature,
    owner: Option<SymId>,
    receiver_mode: Option<ReceiverMode>,
    lambda: KirLambdaId,
) -> FuncPlan {
    let shape = plan_shape(
        builder,
        typed,
        interner,
        state_ty,
        signature,
        owner,
        receiver_mode,
    );
    shape.into_plan(signature, lambda)
}

struct PlanShape {
    kir_signature: KirTypeId,
    fallible: Option<FallibleInfo>,
    receiver: Option<ReceiverMode>,
    receiver_ty: Option<Ty>,
    this_ty: Option<KirTypeId>,
    sret: Option<SretPlan>,
}

impl PlanShape {
    fn into_plan(self, signature: &FunctionSignature, lambda: KirLambdaId) -> FuncPlan {
        FuncPlan {
            lambda,
            params: signature.params.clone(),
            param_modes: signature.param_modes.clone(),
            ret: signature.ret.clone(),
            fallible: self.fallible,
            receiver: self.receiver,
            receiver_ty: self.receiver_ty,
            this_ty: self.this_ty,
            sret: self.sret,
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn plan_shape(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
    signature: &FunctionSignature,
    owner: Option<SymId>,
    receiver_mode: Option<ReceiverMode>,
) -> PlanShape {
    let param_types = signature
        .params
        .iter()
        .zip(&signature.param_modes)
        .map(|(ty, mode)| {
            let ty = erase_enum(ty, &typed.enums);
            kir_param_type_of(builder, &ty, *mode, &typed.types, interner)
        })
        .collect::<Vec<_>>();
    let semantic_ret = signature.ret.clone();
    let value_ret = kir_value_type_of(
        builder,
        &erase_enum(&semantic_ret, &typed.enums),
        &typed.types,
        interner,
    );
    let sret = match &semantic_ret {
        Ty::Aggregate(type_id) => {
            let struct_ty = kir_struct_type_of(builder, *type_id, &typed.types, interner);
            let ptr_ty = builder.ty(KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            });
            Some(SretPlan { struct_ty, ptr_ty })
        }
        _ => None,
    };
    let (receiver, receiver_ty, this_ty) = match (owner, receiver_mode) {
        (Some(owner), Some(mode)) if mode != ReceiverMode::Static => {
            let receiver_ty = typed
                .types
                .iter()
                .find(|(_, info)| info.name == owner)
                .map(|(type_id, _)| Ty::Aggregate(type_id));
            let this_ty = match &receiver_ty {
                Some(Ty::Aggregate(type_id)) => {
                    let struct_ty = kir_struct_type_of(builder, *type_id, &typed.types, interner);
                    Some(builder.ty(KirType::Ptr {
                        pointee: struct_ty,
                        mutable: !matches!(mode, ReceiverMode::In),
                    }))
                }
                _ => None,
            };
            (Some(mode), receiver_ty, this_ty)
        }
        _ => (None, None, None),
    };
    let fallible = signature.error_effects.first().map(|enum_id| {
        let err_ty = typed
            .enums
            .get(*enum_id)
            .map(|info| kir_value_type_of(builder, &info.backing, &typed.types, interner))
            .unwrap_or_else(|| builder.ty_i32());
        let ok_ty = sret.map(|plan| plan.ptr_ty).unwrap_or(value_ret);
        let result_ty = builder.ty(KirType::Result {
            ok: ok_ty,
            err: err_ty,
        });
        FallibleInfo {
            ok_ty,
            ok_is_void: sret.is_none() && semantic_ret == Ty::Void,
            err_ty,
            result_ty,
        }
    });
    let signature_ret = match fallible {
        Some(info) => info.result_ty,
        None if sret.is_some() => builder.ty_void(),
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
    signature_params.push(state_ty);
    let kir_signature = builder.ty_fn_sig(signature_params, vec![signature_ret, state_ty]);
    PlanShape {
        kir_signature,
        fallible,
        receiver,
        receiver_ty,
        this_ty,
        sret,
    }
}
