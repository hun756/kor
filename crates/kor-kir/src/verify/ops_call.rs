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

pub(super) fn call_indirect(
    ctx: &mut NodeCheckCtx<'_>,
    sig: KirTypeId,
    fn_ptr: KirValId,
    args: Vec<KirValId>,
) {
    let omega = ctx.omega;
    let Some(KirType::FnSig {
        params,
        results: signature_results,
    }) = omega.types.get(sig)
    else {
        ctx.fail("CallIndirect signature type is not a function signature");
        return;
    };
    let ptr_ok = matches!(
        omega.value_type(fn_ptr).and_then(|ty| omega.types.get(ty)),
        Some(KirType::Ptr { .. })
    );
    if !ptr_ok {
        ctx.fail("CallIndirect target must be a pointer");
    }
    if args.len() != params.len() {
        ctx.fail("CallIndirect argument arity does not match the signature");
    } else {
        for (arg, param) in args.iter().zip(params) {
            let accepted = omega.value_type(*arg).is_some_and(|actual| {
                same_type(omega, actual, *param)
                    || read_only_pointer_coercion(omega, actual, *param)
            });
            if !accepted {
                ctx.fail("CallIndirect argument type does not match the signature");
            }
        }
    }
    let node_result_types = ctx.result_types();
    if !same_type_signature(omega, &node_result_types, signature_results) {
        ctx.fail("CallIndirect result types do not match the signature");
    }
}

pub(super) fn tail_call(ctx: &mut NodeCheckCtx<'_>, callee: KirLambdaId, args: Vec<KirValId>) {
    let omega = ctx.omega;
    let Some(lambda) = omega.lambdas.get(callee) else {
        ctx.fail("unknown tail-call target");
        return;
    };
    let Some(KirType::FnSig {
        params,
        results: signature_results,
    }) = omega.types.get(lambda.sig)
    else {
        ctx.fail("tail-call target has no function signature");
        return;
    };
    // A tail call never returns, but it still *declares* the callee's result
    // row (dead values): the state result is produced (and then yielded by
    // the enclosing region) exactly like a direct call's, keeping the linear
    // state chain single-use.
    let node_result_types = ctx.result_types();
    if !same_type_signature(omega, &node_result_types, signature_results) {
        ctx.fail("tail-call result types do not match the signature");
    }
    if args.len() != params.len() {
        ctx.fail("tail-call argument arity does not match the signature");
    } else {
        for (arg, param) in args.iter().zip(params) {
            let accepted = omega.value_type(*arg).is_some_and(|actual| {
                same_type(omega, actual, *param)
                    || read_only_pointer_coercion(omega, actual, *param)
            });
            if !accepted {
                ctx.fail("tail-call argument type does not match the signature");
            }
        }
    }
}

/// Enclosing-lambda rule for `TailCall`: the callee's result signature must
/// match the containing lambda's result signature exactly. Walks the lambda's
/// region tree (gamma branches, theta bodies) collecting tail calls.
pub(super) fn tail_call_enclosing_check(
    omega: &crate::ir::Omega,
    lambda_id: KirLambdaId,
    errors: &mut Vec<super::KirVerifyError>,
) {
    let Some(lambda) = omega.lambdas.get(lambda_id) else {
        return;
    };
    let Some(KirType::FnSig {
        results: own_results,
        ..
    }) = omega.types.get(lambda.sig)
    else {
        return;
    };
    let own_results = own_results.clone();
    let mut stack = vec![lambda.root_region];
    let mut visited: Vec<crate::ir::KirRegionId> = Vec::new();
    while let Some(region_id) = stack.pop() {
        if visited.contains(&region_id) {
            continue;
        }
        visited.push(region_id);
        let Some(region) = omega.regions.get(region_id) else {
            continue;
        };
        for node_id in &region.nodes {
            let Some(node) = omega.nodes.get(*node_id) else {
                continue;
            };
            match &node.op {
                crate::ir::KirOp::TailCall { callee, .. } => {
                    let matches = omega
                        .lambdas
                        .get(*callee)
                        .and_then(|target| omega.types.get(target.sig))
                        .is_some_and(|ty| {
                            matches!(ty, KirType::FnSig{ results, .. } if same_type_signature(omega, results, &own_results))
                        });
                    if !matches {
                        errors.push(super::error(
                            DiagCode::KirPortTypeMismatch,
                            "tail-call target results do not match the enclosing lambda",
                        ));
                    }
                }
                crate::ir::KirOp::Gamma { branches, .. } => {
                    stack.extend(branches.iter().copied());
                }
                crate::ir::KirOp::Theta { body, .. } => {
                    stack.push(*body);
                }
                _ => {}
            }
        }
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
