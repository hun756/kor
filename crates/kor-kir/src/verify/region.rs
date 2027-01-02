//! Lambda/region structure checks and linear consumption accounting.

use kor_diag::DiagCode;

use super::{
    KirRegionId, KirVerifyError, Omega, compare_value_types, error, is_linear, region_error,
};
use crate::ir::KirLambdaId;
use crate::types::KirType;

pub(super) fn check_lambda(
    omega: &Omega,
    _lambda_id: KirLambdaId,
    lambda: &crate::ir::KirLambda,
    errors: &mut Vec<KirVerifyError>,
) {
    let Some(signature) = omega.types.get(lambda.sig) else {
        errors.push(error(
            DiagCode::KirPortTypeMismatch,
            "lambda signature type is missing",
        ));
        return;
    };
    let KirType::FnSig { params, results } = signature else {
        errors.push(error(
            DiagCode::KirPortTypeMismatch,
            "lambda signature is not a function signature",
        ));
        return;
    };
    let Some(root) = omega.regions.get(lambda.root_region) else {
        errors.push(error(
            DiagCode::KirPortTypeMismatch,
            "lambda root region is missing",
        ));
        return;
    };
    compare_value_types(
        omega,
        &root.params,
        params,
        lambda.root_region,
        None,
        errors,
    );
    compare_value_types(
        omega,
        &root.results,
        results,
        lambda.root_region,
        None,
        errors,
    );
}

pub(super) fn check_linear_consumption(
    omega: &Omega,
    region_id: KirRegionId,
    errors: &mut Vec<KirVerifyError>,
) {
    let Some(region) = omega.regions.get(region_id) else {
        return;
    };
    let mut defined = region.params.clone();
    for node_id in &region.nodes {
        if let Some(node) = omega.nodes.get(*node_id) {
            defined.extend(node.results.iter().copied());
        }
    }
    let mut uses = std::collections::BTreeMap::new();
    for node_id in &region.nodes {
        if let Some(node) = omega.nodes.get(*node_id) {
            node.op.for_each_operand(|operand| {
                *uses.entry(operand).or_insert(0usize) += 1;
            });
        }
    }
    for result in &region.results {
        *uses.entry(*result).or_insert(0usize) += 1;
    }
    for value in defined {
        let Some(ty) = omega.value_type(value) else {
            continue;
        };
        if is_linear(omega, ty) && uses.get(&value).copied().unwrap_or(0) != 1 {
            errors.push(region_error(
                DiagCode::KirLinearEdgeViolation,
                format!(
                    "linear value must be consumed exactly once: value={value:?} region={region_id:?} uses={}",
                    uses.get(&value).copied().unwrap_or(0)
                ),
                region_id,
            ));
        }
    }
}

pub(super) fn linear_consumption_count(omega: &Omega, region: &crate::ir::KirRegion) -> usize {
    region
        .nodes
        .iter()
        .filter_map(|node| omega.nodes.get(*node))
        .filter(|node| matches!(node.op, crate::ir::KirOp::Consume(_)))
        .count()
}
