//! Single-pass verifier for the KOR-0 structural RVSDG.

use kor_base::ContentHash;
use kor_diag::DiagCode;

use crate::ir::{KirLambdaId, KirNodeId, KirOp, KirRegionId, KirValId, Omega, PROFILE_GPU};
use crate::text::emit_text;
use crate::types::{KirType, KirTypeId, StateKind};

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

    for (region_id, region) in omega.regions.iter() {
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
                check_node(
                    omega,
                    region_id,
                    *node_id,
                    node.op.clone(),
                    node.results.as_slice(),
                    &mut errors,
                );
            } else {
                errors.push(region_error(
                    DiagCode::KirPortTypeMismatch,
                    "region references an unknown node",
                    region_id,
                ));
            }
        }
        check_linear_consumption(omega, region_id, &mut errors);
    }

    for (lambda_id, lambda) in omega.lambdas.iter() {
        check_lambda(omega, lambda_id, lambda, &mut errors);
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

fn check_lambda(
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

fn check_node(
    omega: &Omega,
    region: KirRegionId,
    node_id: KirNodeId,
    op: KirOp,
    results: &[KirValId],
    errors: &mut Vec<KirVerifyError>,
) {
    match op {
        KirOp::ConstInt { ty, .. } => {
            if !is_integer(omega, ty)
                || !result_matches(omega, results, &[ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ConstInt requires an integer result type",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ConstBool(_) => {
            if !result_matches_kind(
                omega,
                results,
                |ty| matches!(ty, KirType::Bool),
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ConstBool requires a bool result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ConstFloat { ty, .. } => {
            if !is_float(omega, ty)
                || !result_matches(omega, results, &[ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ConstFloat requires a float result type",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::AddExact(a, b)
        | KirOp::SubExact(a, b)
        | KirOp::MulExact(a, b)
        | KirOp::AddWrap(a, b)
        | KirOp::SubWrap(a, b)
        | KirOp::MulWrap(a, b)
        | KirOp::AddSat(a, b)
        | KirOp::SubSat(a, b)
        | KirOp::MulSat(a, b) => {
            check_same_binary_types(omega, a, b, results, region, node_id, errors);
        }
        KirOp::DivExact(a, b) | KirOp::RemExact(a, b) => {
            check_same_binary_types(omega, a, b, results, region, node_id, errors);
        }
        KirOp::CmpEq(a, b)
        | KirOp::CmpNe(a, b)
        | KirOp::CmpSlt(a, b)
        | KirOp::CmpSle(a, b)
        | KirOp::CmpSgt(a, b)
        | KirOp::CmpSge(a, b) => {
            let Some(lhs) = omega.value_type(a) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown comparison operand",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(rhs) = omega.value_type(b) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown comparison operand",
                    region,
                    node_id,
                ));
                return;
            };
            if !same_type(omega, lhs, rhs)
                || !result_matches_kind(
                    omega,
                    results,
                    |ty| matches!(ty, KirType::Bool),
                    region,
                    node_id,
                    errors,
                )
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "comparison operands or result mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => {
            let Some(cond_ty) = omega.value_type(cond) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown Gamma condition",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_bool(omega, cond_ty) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Gamma condition must be bool",
                    region,
                    node_id,
                ));
            }
            let expected_results = result_types(omega, results);
            let mut branch_signatures = Vec::new();
            for branch in &branches {
                let Some(branch_region) = omega.regions.get(*branch) else {
                    errors.push(node_error(
                        DiagCode::KirPortTypeMismatch,
                        "unknown Gamma branch region",
                        region,
                        node_id,
                    ));
                    continue;
                };
                compare_value_types(
                    omega,
                    &branch_region.params,
                    &input_types(omega, &inputs),
                    *branch,
                    None,
                    errors,
                );
                branch_signatures.push(branch_region.results.clone());
            }
            for signature in &branch_signatures {
                if !same_value_signature(omega, signature, &expected_results) {
                    errors.push(node_error(
                        DiagCode::KirPortTypeMismatch,
                        "Gamma branches do not yield matching types",
                        region,
                        node_id,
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
                errors.push(error(
                    DiagCode::KirLinearEdgeViolation,
                    "Gamma branches consume linear values asymmetrically",
                ));
            }
        }
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => {
            let Some(body_region) = omega.regions.get(body) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown Theta body region",
                    region,
                    node_id,
                ));
                return;
            };
            if continue_cond_idx >= body_region.results.len() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Theta continue index is out of bounds",
                    region,
                    node_id,
                ));
                return;
            }
            let Some(continue_ty) = omega.value_type(body_region.results[continue_cond_idx]) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Theta continue value is unknown",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_bool(omega, continue_ty) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Theta continue port must be bool",
                    region,
                    node_id,
                ));
            }
            let mut body_results = body_region.results.clone();
            let _ = body_results.remove(continue_cond_idx);
            compare_value_types(
                omega,
                &body_results,
                &input_types(omega, &init_args),
                body,
                None,
                errors,
            );
            if !same_value_signature(omega, &body_results, &result_types(omega, results)) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Theta results do not match body yields",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::Call { callee, args } => {
            let Some(lambda) = omega.lambdas.get(callee) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown call target",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::FnSig {
                params,
                results: signature_results,
            }) = omega.types.get(lambda.sig)
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "call target has no function signature",
                    region,
                    node_id,
                ));
                return;
            };
            compare_value_types(omega, &args, params, region, Some(node_id), errors);
            if !same_type_signature(omega, &result_types(omega, results), signature_results) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "call result types do not match the signature",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::StackSlot { elem_ty } => {
            let expected = KirType::Ptr {
                pointee: elem_ty,
                mutable: true,
            };
            if !result_matches_kind(
                omega,
                results,
                |ty| ty == &expected,
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "StackSlot must produce a mutable pointer",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => {
            let Some(base_ty) = omega.value_type(base_ptr) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown FieldPtr base",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FieldPtr base must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Struct {
                fields, offsets, ..
            }) = omega.types.get(*pointee)
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FieldPtr base must point to a struct",
                    region,
                    node_id,
                ));
                return;
            };
            let index = usize::try_from(field_index).unwrap_or(usize::MAX);
            let Some(field_ty) = fields.get(index) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FieldPtr index is out of bounds",
                    region,
                    node_id,
                ));
                return;
            };
            if offsets.get(index) != Some(&byte_offset) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FieldPtr byte offset does not match the layout",
                    region,
                    node_id,
                ));
            }
            let expected = KirType::Ptr {
                pointee: *field_ty,
                mutable: *mutable,
            };
            if !result_matches_kind(
                omega,
                results,
                |ty| ty == &expected,
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FieldPtr result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::MemLoad { mem, ptr } => {
            let Some(mem_ty) = omega.value_type(mem) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown memory state",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(ptr_ty) = omega.value_type(ptr) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown memory pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr { pointee, .. }) = omega.types.get(ptr_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "MemLoad pointer type is not a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let expected_ok = results.len() == 2
                && omega
                    .value_type(results[0])
                    .is_some_and(|actual| same_type(omega, actual, *pointee))
                && omega
                    .value_type(results[1])
                    .is_some_and(|actual| is_state_mem(omega, actual));
            if !is_state_mem(omega, mem_ty) || !expected_ok {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "MemLoad result or state type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::MemStore { mem, ptr, value } => {
            let Some(mem_ty) = omega.value_type(mem) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown memory state",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(ptr_ty) = omega.value_type(ptr) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown memory pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(value_ty) = omega.value_type(value) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown stored value",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr { pointee, .. }) = omega.types.get(ptr_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "MemStore pointer type is not a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let expected_ok = results.len() == 1
                && omega
                    .value_type(results[0])
                    .is_some_and(|actual| is_state_mem(omega, actual));
            if !is_state_mem(omega, mem_ty) || !same_type(omega, value_ty, *pointee) || !expected_ok
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "MemStore type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::Consume(value) => {
            let Some(ty) = omega.value_type(value) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown consumed value",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_linear(omega, ty) || !results.is_empty() {
                errors.push(node_error(
                    DiagCode::KirLinearEdgeViolation,
                    "Consume requires a linear operand and no results",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::OpaqueBarrier(_) => {}
        KirOp::ResultOk { ok_val, result_ty } => {
            let Some(KirType::Result { ok, .. }) = omega.types.get(result_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultOk result type is not a result",
                    region,
                    node_id,
                ));
                return;
            };
            let payload_matches = match ok_val {
                Some(value) => omega
                    .value_type(value)
                    .is_some_and(|ty| same_type(omega, ty, *ok)),
                None => matches!(omega.types.get(*ok), Some(KirType::Void)),
            };
            if !payload_matches
                || !result_matches(omega, results, &[result_ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultOk payload or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ResultErr { err_val, result_ty } => {
            let Some(KirType::Result { err, .. }) = omega.types.get(result_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultErr result type is not a result",
                    region,
                    node_id,
                ));
                return;
            };
            let payload_matches = omega
                .value_type(err_val)
                .is_some_and(|ty| same_type(omega, ty, *err));
            if !payload_matches
                || !result_matches(omega, results, &[result_ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultErr payload or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ResultIsOk(value) => {
            let is_result = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Result { .. }));
            if !is_result
                || !result_matches_kind(
                    omega,
                    results,
                    |ty| matches!(ty, KirType::Bool),
                    region,
                    node_id,
                    errors,
                )
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultIsOk operand or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ResultUnwrapOk(value) => {
            let ok_ty = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .and_then(|ty| match ty {
                    KirType::Result { ok, .. } => Some(*ok),
                    _ => None,
                });
            let Some(ok_ty) = ok_ty else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultUnwrapOk operand is not a result",
                    region,
                    node_id,
                ));
                return;
            };
            if !result_matches(omega, results, &[ok_ty], region, node_id, errors) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultUnwrapOk result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ResultUnwrapErr(value) => {
            let err_ty = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .and_then(|ty| match ty {
                    KirType::Result { err, .. } => Some(*err),
                    _ => None,
                });
            let Some(err_ty) = err_ty else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultUnwrapErr operand is not a result",
                    region,
                    node_id,
                ));
                return;
            };
            if !result_matches(omega, results, &[err_ty], region, node_id, errors) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ResultUnwrapErr result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::Trap { .. } => {
            if !results.is_empty() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "Trap cannot produce results",
                    region,
                    node_id,
                ));
            }
        }
    }
}

fn check_linear_consumption(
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
            for operand in node.op.operands() {
                *uses.entry(operand).or_insert(0usize) += 1;
            }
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
                "linear value must be consumed exactly once",
                region_id,
            ));
        }
    }
}

fn check_same_binary_types(
    omega: &Omega,
    lhs: KirValId,
    rhs: KirValId,
    results: &[KirValId],
    region: KirRegionId,
    node: KirNodeId,
    errors: &mut Vec<KirVerifyError>,
) {
    let Some(lhs_ty) = omega.value_type(lhs) else {
        errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            "unknown arithmetic operand",
            region,
            node,
        ));
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            "unknown arithmetic operand",
            region,
            node,
        ));
        return;
    };
    if !same_type(omega, lhs_ty, rhs_ty)
        || !result_matches(omega, results, &[lhs_ty], region, node, errors)
    {
        errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            "arithmetic operand or result type mismatch",
            region,
            node,
        ));
    }
}

fn compare_value_types(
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
            push_error(
                errors,
                DiagCode::KirPortTypeMismatch,
                "value type mismatch",
                region,
                node,
            );
        }
    }
}

fn result_types(omega: &Omega, values: &[KirValId]) -> Vec<KirTypeId> {
    values
        .iter()
        .filter_map(|value| omega.value_type(*value))
        .collect()
}

fn input_types(omega: &Omega, values: &[KirValId]) -> Vec<KirTypeId> {
    values
        .iter()
        .filter_map(|value| omega.value_type(*value))
        .collect()
}

fn result_matches(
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

fn result_matches_kind(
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

fn same_type_signature(omega: &Omega, actual: &[KirTypeId], expected: &[KirTypeId]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| same_type(omega, *actual, *expected))
}

fn same_value_signature(omega: &Omega, actual: &[KirValId], expected: &[KirTypeId]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    actual.iter().zip(expected).all(|(value, expected_ty)| {
        omega
            .value_type(*value)
            .is_some_and(|actual_ty| same_type(omega, actual_ty, *expected_ty))
    })
}

fn same_type(omega: &Omega, lhs: KirTypeId, rhs: KirTypeId) -> bool {
    omega
        .types
        .get(lhs)
        .is_some_and(|lhs| omega.types.get(rhs).is_some_and(|rhs| lhs == rhs))
}

fn is_bool(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::Bool))
}

fn is_integer(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(
        omega.types.get(ty),
        Some(
            KirType::I8
                | KirType::I16
                | KirType::I32
                | KirType::I64
                | KirType::U8
                | KirType::U16
                | KirType::U32
                | KirType::U64
                | KirType::Isize
                | KirType::Usize
        )
    )
}

fn is_float(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::F32 | KirType::F64))
}

fn is_linear(omega: &Omega, ty: KirTypeId) -> bool {
    omega.types.get(ty).is_some_and(KirType::is_linear)
}

fn is_state_mem(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::State(StateKind::Mem)))
}

fn linear_consumption_count(omega: &Omega, region: &crate::ir::KirRegion) -> usize {
    region
        .nodes
        .iter()
        .filter_map(|node| omega.nodes.get(*node))
        .filter(|node| matches!(node.op, KirOp::Consume(_)))
        .count()
}

fn push_error(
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

fn error(code: DiagCode, message: impl Into<String>) -> KirVerifyError {
    KirVerifyError {
        code,
        message: message.into(),
        region: None,
        node: None,
    }
}

fn region_error(code: DiagCode, message: impl Into<String>, region: KirRegionId) -> KirVerifyError {
    KirVerifyError {
        code,
        message: message.into(),
        region: Some(region),
        node: None,
    }
}

fn node_error(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::KirBuilder;
    use crate::ir::CallingConv;

    fn typed_module() -> Omega {
        let mut builder = KirBuilder::new("verify");
        let i32_ty = builder.ty_i32();
        let lhs = builder.alloc_value(i32_ty);
        let rhs = builder.alloc_value(i32_ty);
        let region = builder.begin_region(vec![lhs, rhs]).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        builder.finish()
    }

    #[test]
    fn accepts_a_well_typed_module() {
        let summary = verify_module(&typed_module(), u64::MAX).unwrap();
        assert_eq!(summary.lambda_count, 1);
        assert_eq!(summary.region_count, 1);
        assert_eq!(summary.node_count, 1);
    }

    #[test]
    fn rejects_capability_escape_with_k0101() {
        let mut builder = KirBuilder::new("cap");
        builder.set_cap_mask(2);
        let omega = builder.finish();
        let errors = verify_module(&omega, 1).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == DiagCode::KbcChecksumOrCapMismatch)
        );
    }

    #[test]
    fn rejects_gpu_recursion_with_k0135() {
        let mut builder = KirBuilder::new("gpu");
        builder.set_profile_mask(PROFILE_GPU);
        builder.add_rec_group(Vec::new());
        let omega = builder.finish();
        let errors = verify_module(&omega, u64::MAX).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == DiagCode::KirGpuProfileViolation)
        );
    }

    #[test]
    fn rejects_mismatched_operand_types_with_k0110() {
        let mut builder = KirBuilder::new("mismatch");
        let i32_ty = builder.ty_i32();
        let bool_ty = builder.ty_bool();
        let lhs = builder.alloc_value(i32_ty);
        let rhs = builder.alloc_value(bool_ty);
        let region = builder.begin_region(vec![lhs, rhs]).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.ty_fn_sig(vec![i32_ty, bool_ty], vec![i32_ty]);
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        let errors = verify_module(&builder.finish(), u64::MAX).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == DiagCode::KirPortTypeMismatch)
        );
    }

    #[test]
    fn rejects_linear_leak_with_k0120() {
        let mut builder = KirBuilder::new("leak");
        let i32_ty = builder.ty_i32();
        let linear_ty = builder.ty_linear(i32_ty);
        let linear = builder.alloc_value(linear_ty);
        let region = builder.begin_region(vec![linear]).unwrap();
        builder.finish_region(region, Vec::new()).unwrap();
        let sig = builder.ty_fn_sig(vec![linear_ty], Vec::new());
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        let errors = verify_module(&builder.finish(), u64::MAX).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == DiagCode::KirLinearEdgeViolation)
        );
    }

    #[test]
    fn accepts_consumed_linear_value() {
        let mut builder = KirBuilder::new("consume");
        let i32_ty = builder.ty_i32();
        let linear_ty = builder.ty_linear(i32_ty);
        let linear = builder.alloc_value(linear_ty);
        let region = builder.begin_region(vec![linear]).unwrap();
        builder.emit_op(KirOp::Consume(linear), Vec::new()).unwrap();
        builder.finish_region(region, Vec::new()).unwrap();
        let sig = builder.ty_fn_sig(vec![linear_ty], Vec::new());
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        assert!(verify_module(&builder.finish(), u64::MAX).is_ok());
    }
}
