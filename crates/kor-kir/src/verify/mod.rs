//! Single-pass verifier for the KOR-0 structural RVSDG.
//!
//! [`node`] validates per-opcode typing and [`region`] validates lambda/region
//! structure and linear consumption. This module keeps the entry point and the
//! shared type helpers.

mod ctx;
mod node;
mod ops_agg;
mod ops_arith;
mod ops_call;
mod ops_cf;
mod ops_mem;
mod ops_simd;
mod region;

#[cfg(test)]
mod tests;

use kor_base::ContentHash;
use kor_diag::DiagCode;

use crate::ir::{KirNodeId, KirRegionId, KirValId, Omega, PROFILE_GPU};
use crate::text::emit_text;
use crate::types::{KirType, KirTypeId, StateKind};

use node::check_node;
use region::{check_lambda, check_linear_consumption};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofCertSummary {
    pub lambda_count: u32,
    pub value_count: u32,
    pub node_count: u32,
    pub region_count: u32,
    pub cap_mask: u64,
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirVerifyError {
    pub code: DiagCode,
    pub message: String,
    pub region: Option<KirRegionId>,
    pub node: Option<KirNodeId>,
}

fn verify_threads(work: usize) -> usize {
    if work < 256 {
        return 1;
    }
    let cap = std::thread::available_parallelism().map_or(1, usize::from);
    let wanted = std::env::var("KOR_COMPILE_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(cap);
    wanted.clamp(1, cap).min(work).max(1)
}

fn check_region(
    omega: &Omega,
    region_id: KirRegionId,
    region: &crate::ir::KirRegion,
    errors: &mut Vec<KirVerifyError>,
) {
    for parameter in &region.params {
        if omega.value_type(*parameter).is_none() {
            errors.push(region_error(
                DiagCode::KirPortTypeMismatch,
                "region parameter is not a known value",
                region_id,
            ));
        }
    }
    for result in &region.results {
        if omega.value_type(*result).is_none() {
            errors.push(region_error(
                DiagCode::KirPortTypeMismatch,
                "region result is not a known value",
                region_id,
            ));
        }
    }
    for node_id in &region.nodes {
        if let Some(node) = omega.nodes.get(*node_id) {
            if node
                .results
                .iter()
                .any(|result| omega.value_type(*result).is_none())
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "node result is not a known value",
                    region_id,
                    *node_id,
                ));
            }
            check_node(
                omega,
                region_id,
                *node_id,
                node.op.clone(),
                node.results.as_slice(),
                errors,
            );
        } else {
            errors.push(region_error(
                DiagCode::KirPortTypeMismatch,
                "region references an unknown node",
                region_id,
            ));
        }
    }
    check_linear_consumption(omega, region_id, errors);
}

pub fn verify_module(
    omega: &Omega,
    allowed_cap_mask: u64,
) -> Result<ProofCertSummary, Vec<KirVerifyError>> {
    let mut errors = Vec::new();

    if omega.cap_mask & !allowed_cap_mask != 0 {
        errors.push(error(
            DiagCode::KbcChecksumOrCapMismatch,
            "module capabilities exceed the allowed ceiling",
        ));
    }

    if omega.profile_mask & PROFILE_GPU != 0 && !omega.rec_groups.is_empty() {
        errors.push(error(
            DiagCode::KirGpuProfileViolation,
            "GPU profile forbids recursive groups",
        ));
    }

    // Sprint 32A: region and lambda checks are independent per item; run
    // them in scoped-thread chunks and concatenate errors in the original
    // iteration order (byte-identical error lists to the serial path).
    let region_items: Vec<(KirRegionId, &crate::ir::KirRegion)> = omega.regions.iter().collect();
    let region_threads = verify_threads(region_items.len());
    if region_threads <= 1 {
        for (region_id, region) in &region_items {
            check_region(omega, *region_id, region, &mut errors);
        }
    } else {
        let chunk_size = region_items.len().div_ceil(region_threads);
        let chunks: Vec<&[(KirRegionId, &crate::ir::KirRegion)]> =
            region_items.chunks(chunk_size).collect();
        let per_chunk: Vec<Vec<KirVerifyError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = chunks
                .iter()
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut local: Vec<KirVerifyError> = Vec::new();
                        for &(region_id, region) in chunk.iter() {
                            check_region(omega, region_id, region, &mut local);
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        for chunk_errors in per_chunk {
            errors.extend(chunk_errors);
        }
    }

    let lambda_items: Vec<_> = omega.lambdas.iter().collect();
    let lambda_threads = verify_threads(lambda_items.len());
    if lambda_threads <= 1 {
        for (lambda_id, lambda) in &lambda_items {
            check_lambda(omega, *lambda_id, lambda, &mut errors);
            ops_call::tail_call_enclosing_check(omega, *lambda_id, &mut errors);
        }
    } else {
        let chunk_size = lambda_items.len().div_ceil(lambda_threads);
        let lambda_chunks: Vec<&[(crate::ir::KirLambdaId, &crate::KirLambda)]> =
            lambda_items.chunks(chunk_size).collect();
        let per_chunk: Vec<Vec<KirVerifyError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = lambda_chunks
                .iter()
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut local: Vec<KirVerifyError> = Vec::new();
                        for &(lambda_id, lambda) in chunk.iter() {
                            check_lambda(omega, lambda_id, lambda, &mut local);
                            ops_call::tail_call_enclosing_check(omega, lambda_id, &mut local);
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        for chunk_errors in per_chunk {
            errors.extend(chunk_errors);
        }
    }

    if errors.is_empty() {
        let text = emit_text(omega);
        Ok(ProofCertSummary {
            lambda_count: u32::try_from(omega.lambdas.len()).unwrap_or(u32::MAX),
            value_count: u32::try_from(omega.values.len()).unwrap_or(u32::MAX),
            node_count: u32::try_from(omega.nodes.len()).unwrap_or(u32::MAX),
            region_count: u32::try_from(omega.regions.len()).unwrap_or(u32::MAX),
            cap_mask: omega.cap_mask,
            content_hash: ContentHash::of_bytes(text.as_bytes()),
        })
    } else {
        Err(errors)
    }
}

pub(super) fn compare_value_types(
    omega: &Omega,
    values: &[KirValId],
    expected: &[KirTypeId],
    region: KirRegionId,
    node: Option<KirNodeId>,
    errors: &mut Vec<KirVerifyError>,
) {
    if values.len() != expected.len() {
        push_error(
            errors,
            DiagCode::KirPortTypeMismatch,
            "value arity mismatch",
            region,
            node,
        );
        return;
    }
    for (value, expected_ty) in values.iter().zip(expected) {
        let Some(actual) = omega.value_type(*value) else {
            push_error(
                errors,
                DiagCode::KirPortTypeMismatch,
                "unknown value",
                region,
                node,
            );
            continue;
        };
        if !same_type(omega, actual, *expected_ty) {
            let actual_ty = omega.types.get(actual);
            let expected = omega.types.get(*expected_ty);
            let pointee_detail = match (actual_ty, expected) {
                (
                    Some(KirType::Ptr {
                        pointee: actual_pointee,
                        ..
                    }),
                    Some(KirType::Ptr {
                        pointee: expected_pointee,
                        ..
                    }),
                ) => format!(
                    " actual_pointee={:?} expected_pointee={:?}",
                    omega.types.get(*actual_pointee),
                    omega.types.get(*expected_pointee)
                ),
                _ => String::new(),
            };
            push_error(
                errors,
                DiagCode::KirPortTypeMismatch,
                format!(
                    "value type mismatch: actual={actual_ty:?} expected={expected:?}{pointee_detail} region={region:?} node={node:?}"
                ),
                region,
                node,
            );
        }
    }
}

pub(super) fn result_types(omega: &Omega, values: &[KirValId]) -> Vec<KirTypeId> {
    values
        .iter()
        .filter_map(|value| omega.value_type(*value))
        .collect()
}

pub(super) fn input_types(omega: &Omega, values: &[KirValId]) -> Vec<KirTypeId> {
    values
        .iter()
        .filter_map(|value| omega.value_type(*value))
        .collect()
}

pub(super) fn result_matches(
    omega: &Omega,
    results: &[KirValId],
    expected: &[KirTypeId],
    region: KirRegionId,
    node: KirNodeId,
    errors: &mut Vec<KirVerifyError>,
) -> bool {
    if results.len() != expected.len() {
        push_error(
            errors,
            DiagCode::KirPortTypeMismatch,
            "result arity mismatch",
            region,
            Some(node),
        );
        return false;
    }
    let mut matches = true;
    for (value, expected_ty) in results.iter().zip(expected) {
        let Some(actual) = omega.value_type(*value) else {
            matches = false;
            continue;
        };
        if !same_type(omega, actual, *expected_ty) {
            matches = false;
        }
    }
    matches
}

pub(super) fn result_matches_kind(
    omega: &Omega,
    results: &[KirValId],
    predicate: impl Fn(&KirType) -> bool,
    region: KirRegionId,
    node: KirNodeId,
    errors: &mut Vec<KirVerifyError>,
) -> bool {
    if results.len() != 1 {
        push_error(
            errors,
            DiagCode::KirPortTypeMismatch,
            "expected one result",
            region,
            Some(node),
        );
        return false;
    }
    let Some(ty) = omega.value_type(results[0]) else {
        return false;
    };
    let Some(kir_type) = omega.types.get(ty) else {
        return false;
    };
    predicate(kir_type)
}

pub(super) fn same_type_signature(
    omega: &Omega,
    actual: &[KirTypeId],
    expected: &[KirTypeId],
) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| same_type(omega, *actual, *expected))
}

pub(super) fn same_value_signature(
    omega: &Omega,
    actual: &[KirValId],
    expected: &[KirTypeId],
) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    actual.iter().zip(expected).all(|(value, expected_ty)| {
        omega
            .value_type(*value)
            .is_some_and(|actual_ty| same_type(omega, actual_ty, *expected_ty))
    })
}

pub(super) fn same_type(omega: &Omega, lhs: KirTypeId, rhs: KirTypeId) -> bool {
    omega
        .types
        .get(lhs)
        .is_some_and(|lhs| omega.types.get(rhs).is_some_and(|rhs| lhs == rhs))
}

pub(super) fn is_bool(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::Bool))
}

pub(super) fn is_integer(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(
        omega.types.get(ty),
        Some(
            KirType::I8
                | KirType::I16
                | KirType::I32
                | KirType::I64
                | KirType::I128
                | KirType::U8
                | KirType::U16
                | KirType::U32
                | KirType::U64
                | KirType::U128
                | KirType::Isize
                | KirType::Usize
        )
    )
}

pub(super) fn is_float(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::F32 | KirType::F64))
}

pub(super) fn is_linear(omega: &Omega, ty: KirTypeId) -> bool {
    omega.types.get(ty).is_some_and(KirType::is_linear)
}

pub(super) fn is_state_mem(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::State(StateKind::Mem)))
}

pub(super) fn push_error(
    errors: &mut Vec<KirVerifyError>,
    code: DiagCode,
    message: impl Into<String>,
    region: KirRegionId,
    node: Option<KirNodeId>,
) {
    errors.push(KirVerifyError {
        code,
        message: message.into(),
        region: Some(region),
        node,
    });
}

pub(super) fn error(code: DiagCode, message: impl Into<String>) -> KirVerifyError {
    KirVerifyError {
        code,
        message: message.into(),
        region: None,
        node: None,
    }
}

pub(super) fn region_error(
    code: DiagCode,
    message: impl Into<String>,
    region: KirRegionId,
) -> KirVerifyError {
    KirVerifyError {
        code,
        message: message.into(),
        region: Some(region),
        node: None,
    }
}

pub(super) fn node_error(
    code: DiagCode,
    message: impl Into<String>,
    region: KirRegionId,
    node: KirNodeId,
) -> KirVerifyError {
    KirVerifyError {
        code,
        message: message.into(),
        region: Some(region),
        node: Some(node),
    }
}
