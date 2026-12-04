//! Call, extern-call, linear-consume and effect barrier checks.

use kor_diag::DiagCode;

use super::ctx::NodeCheckCtx;
use super::{KirValId, is_linear, same_type, same_type_signature};
use crate::ir::{KirExternId, KirLambdaId};
use crate::types::{KirType, KirTypeId};

pub(super) fn call(ctx: &mut NodeCheckCtx<'_>, callee: KirLambdaId, args: Vec<KirValId>) {
    let omega = ctx.omega;
    let Some(lambda) = omega.lambdas.get(callee) else {
        ctx.fail("unknown call target");
        return;
    };
    let Some(KirType::FnSig {
        params,
        results: signature_results,
    }) = omega.types.get(lambda.sig)
    else {
        ctx.fail("call target has no function signature");
        return;
    };
    if args.len() != params.len() {
        ctx.fail("call argument arity does not match the signature");
    } else {
        for (arg, param) in args.iter().zip(params) {
            let accepted = omega.value_type(*arg).is_some_and(|actual| {
                same_type(omega, actual, *param)
                    || read_only_pointer_coercion(omega, actual, *param)
            });
            if !accepted {
                ctx.fail(
                    "call argument type does not match the signature (ptr.ro coercion is one-way)",
                );
            }
        }
    }
    let node_result_types = ctx.result_types();
    if !same_type_signature(omega, &node_result_types, signature_results) {
        ctx.fail("call result types do not match the signature");
    }
}

pub(super) fn extern_call(ctx: &mut NodeCheckCtx<'_>, callee: KirExternId, args: Vec<KirValId>) {
    let omega = ctx.omega;
    let Some(extern_func) = omega.externs.get(callee) else {
        ctx.fail("unknown extern callee");
        return;
    };
    let Some(KirType::FnSig {
        params,
        results: signature_results,
    }) = omega.types.get(extern_func.sig)
    else {
        ctx.fail("extern callee has no function signature");
        return;
    };
    if args.len() != params.len() {
        ctx.fail("extern call argument arity does not match the signature");
    } else {
        for (arg, param) in args.iter().zip(params) {
            let accepted = omega.value_type(*arg).is_some_and(|actual| {
                same_type(omega, actual, *param)
                    || read_only_pointer_coercion(omega, actual, *param)
            });
            if !accepted {
                ctx.fail("extern call argument type does not match the signature");
            }
        }
    }
    let node_result_types = ctx.result_types();
    if !same_type_signature(omega, &node_result_types, signature_results) {
        ctx.fail("extern call result types do not match the signature");
    }
}

pub(super) fn consume(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let Some(ty) = omega.value_type(value) else {
        ctx.fail("unknown consumed value");
        return;
    };
    if !is_linear(omega, ty) || !ctx.results.is_empty() {
        ctx.fail_code(
            DiagCode::KirLinearEdgeViolation,
            "Consume requires a linear operand and no results",
        );
    }
}

fn read_only_pointer_coercion(
    omega: &crate::ir::Omega,
    actual: KirTypeId,
    expected: KirTypeId,
) -> bool {
    matches!(
        (omega.types.get(actual), omega.types.get(expected)),
        (
            Some(KirType::Ptr {
                pointee: actual_pointee,
                mutable: true,
            }),
            Some(KirType::Ptr {
                pointee: expected_pointee,
                mutable: false,
            }),
        ) if actual_pointee == expected_pointee
    )
}
