//! Region, control-flow and result/error propagation checks.

use kor_diag::DiagCode;

use super::ctx::NodeCheckCtx;
use super::region::linear_consumption_count;
use super::{KirRegionId, KirValId, is_bool, same_type, same_value_signature};
use crate::types::{KirType, KirTypeId};

pub(super) fn gamma(
    ctx: &mut NodeCheckCtx<'_>,
    cond: KirValId,
    inputs: Vec<KirValId>,
    branches: Vec<KirRegionId>,
) {
    let omega = ctx.omega;
    let Some(cond_ty) = omega.value_type(cond) else {
        ctx.fail("unknown Gamma condition");
        return;
    };
    if !is_bool(omega, cond_ty) {
        ctx.fail("Gamma condition must be bool");
    }
    let expected_results = ctx.result_types();
    let input_types = ctx.value_types(&inputs);
    let mut branch_signatures = Vec::new();
    for branch in &branches {
        let Some(branch_region) = omega.regions.get(*branch) else {
            ctx.fail("unknown Gamma branch region");
            continue;
        };
        ctx.compare_value_types(&branch_region.params, &input_types, *branch);
        branch_signatures.push(branch_region.results.clone());
    }
    for (branch_id, signature) in branches.iter().zip(&branch_signatures) {
        if !same_value_signature(omega, signature, &expected_results) {
            let actual = signature
                .iter()
                .map(|value| {
                    let ty = omega.value_type(*value);
                    format!(
                        "{value:?}->{ty:?}={:?}",
                        ty.and_then(|ty| omega.types.get(ty))
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let expected = expected_results
                .iter()
                .map(|ty| format!("{ty:?}={:?}", omega.types.get(*ty)))
                .collect::<Vec<_>>()
                .join(",");
            ctx.fail(format!(
                "Gamma branches do not yield matching types: branch={branch_id:?} actual=[{actual}] expected=[{expected}]"
            ));
        }
    }
    let branch_linear_counts = branches
        .iter()
        .filter_map(|branch| omega.regions.get(*branch))
        .map(|branch| linear_consumption_count(omega, branch))
        .collect::<Vec<_>>();
    if branch_linear_counts
        .windows(2)
        .any(|pair| pair[0] != pair[1])
    {
        ctx.fail_unscoped(
            DiagCode::KirLinearEdgeViolation,
            "Gamma branches consume linear values asymmetrically",
        );
    }
}

pub(super) fn theta(
    ctx: &mut NodeCheckCtx<'_>,
    init_args: Vec<KirValId>,
    body: KirRegionId,
    continue_cond_idx: usize,
) {
    let omega = ctx.omega;
    let Some(body_region) = omega.regions.get(body) else {
        ctx.fail("unknown Theta body region");
        return;
    };
    if continue_cond_idx >= body_region.results.len() {
        ctx.fail("Theta continue index is out of bounds");
        return;
    }
    let Some(continue_ty) = omega.value_type(body_region.results[continue_cond_idx]) else {
        ctx.fail("Theta continue value is unknown");
        return;
    };
    if !is_bool(omega, continue_ty) {
        ctx.fail("Theta continue port must be bool");
    }
    let mut body_results = body_region.results.clone();
    let _ = body_results.remove(continue_cond_idx);
    let init_types = ctx.value_types(&init_args);
    ctx.compare_value_types(&body_region.params, &init_types, body);
    ctx.compare_value_types(&body_results, &init_types, body);
    let node_result_types = ctx.result_types();
    if !same_value_signature(omega, &body_results, &node_result_types) {
        ctx.fail("Theta results do not match body yields");
    }
}

pub(super) fn trap(ctx: &mut NodeCheckCtx<'_>) {
    if !ctx.results.is_empty() {
        ctx.fail("Trap cannot produce results");
    }
}

pub(super) fn result_ok(
    ctx: &mut NodeCheckCtx<'_>,
    ok_val: Option<KirValId>,
    result_ty: KirTypeId,
) {
    let omega = ctx.omega;
    let Some(KirType::Result { ok, .. }) = omega.types.get(result_ty) else {
        ctx.fail("ResultOk result type is not a result");
        return;
    };
    let payload_matches = match ok_val {
        Some(value) => omega
            .value_type(value)
            .is_some_and(|ty| same_type(omega, ty, *ok)),
        None => matches!(omega.types.get(*ok), Some(KirType::Void)),
    };
    if !payload_matches || !ctx.result_matches(&[result_ty]) {
        ctx.fail("ResultOk payload or result type mismatch");
    }
}

pub(super) fn result_err(ctx: &mut NodeCheckCtx<'_>, err_val: KirValId, result_ty: KirTypeId) {
    let omega = ctx.omega;
    let Some(KirType::Result { err, .. }) = omega.types.get(result_ty) else {
        ctx.fail("ResultErr result type is not a result");
        return;
    };
    let payload_matches = omega
        .value_type(err_val)
        .is_some_and(|ty| same_type(omega, ty, *err));
    if !payload_matches || !ctx.result_matches(&[result_ty]) {
        ctx.fail("ResultErr payload or result type mismatch");
    }
}

pub(super) fn result_is_ok(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let is_result = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::Result { .. }));
    if !is_result || !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool)) {
        ctx.fail("ResultIsOk operand or result type mismatch");
    }
}

pub(super) fn result_unwrap_ok(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let ok_ty = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .and_then(|ty| match ty {
            KirType::Result { ok, .. } => Some(*ok),
            _ => None,
        });
    let Some(ok_ty) = ok_ty else {
        ctx.fail("ResultUnwrapOk operand is not a result");
        return;
    };
    if !ctx.result_matches(&[ok_ty]) {
        ctx.fail("ResultUnwrapOk result type mismatch");
    }
}

pub(super) fn result_unwrap_err(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let err_ty = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .and_then(|ty| match ty {
            KirType::Result { err, .. } => Some(*err),
            _ => None,
        });
    let Some(err_ty) = err_ty else {
        ctx.fail("ResultUnwrapErr operand is not a result");
        return;
    };
    if !ctx.result_matches(&[err_ty]) {
        ctx.fail("ResultUnwrapErr result type mismatch");
    }
}
