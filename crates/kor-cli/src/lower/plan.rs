//! Lambda reservation and signature planning for Q5.

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_kir::{CallingConv, KirBuilder, KirType, KirTypeId};
use kor_sema::{Ty, TypedModule};

use super::types::{kir_param_type_of, kir_value_type_of};
use super::{FallibleInfo, FuncPlan};

pub(super) fn reserve_plans(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
) -> BTreeMap<SymId, FuncPlan> {
    let mut plans = BTreeMap::new();
    for function in &typed.functions {
        let param_types = function
            .signature
            .params
            .iter()
            .zip(&function.signature.param_modes)
            .map(|(ty, mode)| kir_param_type_of(builder, ty, *mode, &typed.types, interner))
            .collect::<Vec<_>>();
        let ret_ty = kir_value_type_of(builder, &function.signature.ret, &typed.types, interner);
        let fallible = function.signature.error_effects.first().map(|enum_id| {
            let err_ty = typed
                .enums
                .get(*enum_id)
                .map(|info| kir_value_type_of(builder, &info.backing, &typed.types, interner))
                .unwrap_or_else(|| builder.ty_i32());
            let result_ty = builder.ty(KirType::Result {
                ok: ret_ty,
                err: err_ty,
            });
            FallibleInfo {
                ok_ty: ret_ty,
                ok_is_void: function.signature.ret == Ty::Void,
                err_ty,
                result_ty,
            }
        });
        let signature_ret = fallible.map(|info| info.result_ty).unwrap_or(ret_ty);
        let signature = builder.ty_fn_sig(
            {
                let mut types = param_types;
                types.push(state_ty);
                types
            },
            vec![signature_ret, state_ty],
        );
        let name = interner.resolve(function.name, str::to_string);
        let lambda = builder.reserve_lambda(name, signature, CallingConv::Kor);
        plans.insert(
            function.name,
            FuncPlan {
                lambda,
                params: function.signature.params.clone(),
                param_modes: function.signature.param_modes.clone(),
                ret: function.signature.ret.clone(),
                fallible,
            },
        );
    }
    plans
}
