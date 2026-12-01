//! Lambda reservation and signature planning for Q5.

use std::collections::BTreeMap;

use kor_base::Interner;
use kor_hir::ReceiverMode;
use kor_kir::{CallingConv, KirBuilder, KirType, KirTypeId};
use kor_sema::{Ty, TypedModule};

use super::types::{erase_enum, kir_param_type_of, kir_struct_type_of, kir_value_type_of};
use super::{FallibleInfo, FuncPlan, PlanKey, SretPlan};

pub(super) fn reserve_plans(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
) -> BTreeMap<PlanKey, FuncPlan> {
    let mut plans = BTreeMap::new();
    for function in &typed.functions {
        let param_types = function
            .signature
            .params
            .iter()
            .zip(&function.signature.param_modes)
            .map(|(ty, mode)| {
                let ty = erase_enum(ty, &typed.enums);
                kir_param_type_of(builder, &ty, *mode, &typed.types, interner)
            })
            .collect::<Vec<_>>();
        let semantic_ret = function.signature.ret.clone();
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
        let (receiver, receiver_ty, this_ty) =
            match (function.owner_type, function.receiver_mode.clone()) {
                (Some(owner), Some(mode)) if mode != ReceiverMode::Static => {
                    let receiver_ty = typed
                        .types
                        .iter()
                        .find(|(_, info)| info.name == owner)
                        .map(|(type_id, _)| Ty::Aggregate(type_id));
                    let this_ty = match &receiver_ty {
                        Some(Ty::Aggregate(type_id)) => {
                            let struct_ty =
                                kir_struct_type_of(builder, *type_id, &typed.types, interner);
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
        let fallible = function.signature.error_effects.first().map(|enum_id| {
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
        let signature = builder.ty_fn_sig(signature_params, vec![signature_ret, state_ty]);
        let name = match function.owner_type {
            Some(owner) => format!(
                "{}__{}",
                interner.resolve(owner, str::to_string),
                interner.resolve(function.name, str::to_string)
            ),
            None => interner.resolve(function.name, str::to_string),
        };
        let lambda = builder.reserve_lambda(name, signature, CallingConv::Kor);
        plans.insert(
            (function.owner_type, function.name),
            FuncPlan {
                lambda,
                params: function.signature.params.clone(),
                param_modes: function.signature.param_modes.clone(),
                ret: semantic_ret,
                fallible,
                receiver,
                receiver_ty,
                this_ty,
                sret,
            },
        );
    }
    plans
}
