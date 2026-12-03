//! Per-opcode typing checks for the RVSDG verifier.

use kor_diag::DiagCode;

use super::region::linear_consumption_count;
use super::{
    KirNodeId, KirRegionId, KirValId, KirVerifyError, Omega, compare_value_types, error,
    input_types, is_bool, is_float, is_integer, is_linear, is_state_mem, node_error,
    result_matches, result_matches_kind, result_types, same_type, same_type_signature,
    same_value_signature,
};
use crate::ir::KirOp;
use crate::types::KirType;

pub(super) fn check_node(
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
        | KirOp::MulSat(a, b)
        | KirOp::DivExact(a, b)
        | KirOp::RemExact(a, b) => {
            check_same_binary_types(omega, a, b, results, region, node_id, errors);
        }
        KirOp::BitAnd(a, b) | KirOp::BitOr(a, b) | KirOp::BitXor(a, b) => {
            check_same_binary_types(omega, a, b, results, region, node_id, errors);
        }
        KirOp::BitNot(value) => {
            let Some(ty) = omega.value_type(value) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown bitwise operand",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_integer(omega, ty)
                || !result_matches(omega, results, &[ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "BitNot requires an integer operand and the same result type",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ShlExact(a, b) | KirOp::ShrExact(a, b) => {
            check_shift_types(omega, a, b, results, region, node_id, errors);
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
                    errors.push(node_error(
                        DiagCode::KirPortTypeMismatch,
                        format!(
                            "Gamma branches do not yield matching types: branch={branch_id:?} actual=[{actual}] expected=[{expected}]"
                        ),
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
            if args.len() != params.len() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "call argument arity does not match the signature",
                    region,
                    node_id,
                ));
            } else {
                for (arg, param) in args.iter().zip(params) {
                    let accepted = omega.value_type(*arg).is_some_and(|actual| {
                        same_type(omega, actual, *param)
                            || read_only_pointer_coercion(omega, actual, *param)
                    });
                    if !accepted {
                        errors.push(node_error(
                            DiagCode::KirPortTypeMismatch,
                            "call argument type does not match the signature (ptr.ro coercion is one-way)",
                            region,
                            node_id,
                        ));
                    }
                }
            }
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
        KirOp::TagPtr { base_ptr } => {
            let Some(base_ty) = omega.value_type(base_ptr) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown TagPtr base",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "TagPtr base must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::TaggedUnion { tag_ty, .. }) = omega.types.get(*pointee) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "TagPtr base must point to a tagged union",
                    region,
                    node_id,
                ));
                return;
            };
            let expected = KirType::Ptr {
                pointee: *tag_ty,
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
                    "TagPtr result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::VariantFieldPtr {
            base_ptr,
            variant_index,
            field_index,
            byte_offset,
        } => {
            let Some(base_ty) = omega.value_type(base_ptr) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown VariantFieldPtr base",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "VariantFieldPtr base must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::TaggedUnion { variants, .. }) = omega.types.get(*pointee) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "VariantFieldPtr base must point to a tagged union",
                    region,
                    node_id,
                ));
                return;
            };
            let variant_pos = usize::try_from(variant_index).unwrap_or(usize::MAX);
            let Some(variant) = variants.get(variant_pos) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "VariantFieldPtr variant index is out of bounds",
                    region,
                    node_id,
                ));
                return;
            };
            let field_pos = usize::try_from(field_index).unwrap_or(usize::MAX);
            let Some(field_ty) = variant.fields.get(field_pos) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "VariantFieldPtr field index is out of bounds",
                    region,
                    node_id,
                ));
                return;
            };
            if variant.field_offsets.get(field_pos) != Some(&byte_offset) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "VariantFieldPtr byte offset does not match the layout",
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
                    "VariantFieldPtr result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::ExternCall { callee, args } => {
            let Some(extern_func) = omega.externs.get(callee) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown extern callee",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::FnSig {
                params,
                results: signature_results,
            }) = omega.types.get(extern_func.sig)
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "extern callee has no function signature",
                    region,
                    node_id,
                ));
                return;
            };
            if args.len() != params.len() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "extern call argument arity does not match the signature",
                    region,
                    node_id,
                ));
            } else {
                for (arg, param) in args.iter().zip(params) {
                    let accepted = omega.value_type(*arg).is_some_and(|actual| {
                        same_type(omega, actual, *param)
                            || read_only_pointer_coercion(omega, actual, *param)
                    });
                    if !accepted {
                        errors.push(node_error(
                            DiagCode::KirPortTypeMismatch,
                            "extern call argument type does not match the signature",
                            region,
                            node_id,
                        ));
                    }
                }
            }
            if !same_type_signature(omega, &result_types(omega, results), signature_results) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "extern call result types do not match the signature",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::GlobalDataAddr { delta } => {
            if omega.deltas.get(delta).is_none() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown GlobalDataAddr delta",
                    region,
                    node_id,
                ));
                return;
            }
            let Ok(u8_ty) = omega
                .types
                .iter()
                .find(|(_, ty)| matches!(ty, KirType::U8))
                .map(|(id, _)| id)
                .ok_or(())
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "GlobalDataAddr requires a U8 type",
                    region,
                    node_id,
                ));
                return;
            };
            let expected = KirType::Ptr {
                pointee: u8_ty,
                mutable: false,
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
                    "GlobalDataAddr must produce ptr.ro<u8>",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::PtrNull { ptr_ty } => {
            if !matches!(omega.types.get(ptr_ty), Some(KirType::Ptr { .. })) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrNull type must be a pointer",
                    region,
                    node_id,
                ));
                return;
            }
            if !result_matches_kind(
                omega,
                results,
                |ty| omega.types.get(ptr_ty) == Some(ty),
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrNull result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::PtrIsNull(value) => {
            let Some(KirType::Ptr { .. }) =
                omega.value_type(value).and_then(|ty| omega.types.get(ty))
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrIsNull operand must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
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
                    "PtrIsNull result must be bool",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::PtrCast { ptr, dst_ptr_ty } => {
            let Some(KirType::Ptr {
                mutable: src_mutable,
                ..
            }) = omega.value_type(ptr).and_then(|ty| omega.types.get(ty))
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrCast source must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(KirType::Ptr {
                mutable: dst_mutable,
                ..
            }) = omega.types.get(dst_ptr_ty)
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrCast destination must be a pointer type",
                    region,
                    node_id,
                ));
                return;
            };
            if !src_mutable && *dst_mutable {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrCast cannot turn ptr.ro into an exclusive pointer",
                    region,
                    node_id,
                ));
            }
            if !result_matches_kind(
                omega,
                results,
                |ty| omega.types.get(dst_ptr_ty) == Some(ty),
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "PtrCast result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::IntCast { val, dst_ty } => {
            let Some(src_ty) = omega.value_type(val).and_then(|ty| omega.types.get(ty)) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown IntCast operand",
                    region,
                    node_id,
                ));
                return;
            };
            let Some(dst) = omega.types.get(dst_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown IntCast destination type",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_integer_kir_type(src_ty) || !is_integer_kir_type(dst) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "IntCast requires integer source and destination types",
                    region,
                    node_id,
                ));
            }
            if !result_matches_kind(
                omega,
                results,
                |ty| omega.types.get(dst_ty) == Some(ty),
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "IntCast result type mismatch",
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
        KirOp::OptionSome { val, opt_ty } => {
            let Some(KirType::Option(inner)) = omega.types.get(opt_ty) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "OptionSome type is not an option",
                    region,
                    node_id,
                ));
                return;
            };
            let payload_matches = omega
                .value_type(val)
                .is_some_and(|ty| same_type(omega, ty, *inner));
            if !payload_matches
                || !result_matches(omega, results, &[opt_ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "OptionSome payload or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::OptionNone { opt_ty } => {
            if !matches!(omega.types.get(opt_ty), Some(KirType::Option(_)))
                || !result_matches(omega, results, &[opt_ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "OptionNone type or result mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::OptionIsSome(value) => {
            let is_option = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Option(_)));
            if !is_option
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
                    "OptionIsSome operand or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::OptionUnwrap(value) => {
            let inner = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .and_then(|ty| match ty {
                    KirType::Option(inner) => Some(*inner),
                    _ => None,
                });
            let Some(inner) = inner else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "OptionUnwrap operand is not an option",
                    region,
                    node_id,
                ));
                return;
            };
            if !result_matches(omega, results, &[inner], region, node_id, errors) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    format!(
                        "OptionUnwrap result type mismatch (expected {:?}, got {:?})",
                        omega.types.get(inner),
                        results
                            .iter()
                            .map(|value| omega
                                .value_type(*value)
                                .and_then(|ty| omega.types.get(ty)))
                            .collect::<Vec<_>>()
                    ),
                    region,
                    node_id,
                ));
            }
        }
        KirOp::AddChecked(a, b)
        | KirOp::SubChecked(a, b)
        | KirOp::MulChecked(a, b)
        | KirOp::DivChecked(a, b) => {
            let Some(lhs_ty) = omega.value_type(a) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown checked arithmetic operand",
                    region,
                    node_id,
                ));
                return;
            };
            let rhs_matches = omega
                .value_type(b)
                .is_some_and(|ty| same_type(omega, ty, lhs_ty));
            let Some(KirType::Option(inner)) = results
                .first()
                .and_then(|result| omega.value_type(*result))
                .and_then(|ty| omega.types.get(ty))
            else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "checked arithmetic result is not an option",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_integer(omega, lhs_ty) || !rhs_matches || !same_type(omega, *inner, lhs_ty) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "checked arithmetic requires equal integer operands and Option<T> result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::FAdd(a, b) | KirOp::FSub(a, b) | KirOp::FMul(a, b) | KirOp::FDiv(a, b) => {
            let Some(lhs) = omega.value_type(a) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown float operand",
                    region,
                    node_id,
                ));
                return;
            };
            let rhs_matches = omega
                .value_type(b)
                .is_some_and(|ty| same_type(omega, ty, lhs));
            if !is_float(omega, lhs)
                || !rhs_matches
                || !result_matches(omega, results, &[lhs], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "float arithmetic requires matching f32/f64 operands",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::FNeg(value) => {
            let Some(ty) = omega.value_type(value) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown float operand",
                    region,
                    node_id,
                ));
                return;
            };
            if !is_float(omega, ty)
                || !result_matches(omega, results, &[ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "float negation requires an f32/f64 value",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::FCmpEq(a, b)
        | KirOp::FCmpNe(a, b)
        | KirOp::FCmpLt(a, b)
        | KirOp::FCmpLe(a, b)
        | KirOp::FCmpGt(a, b)
        | KirOp::FCmpGe(a, b) => {
            let Some(lhs) = omega.value_type(a) else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "unknown float comparison operand",
                    region,
                    node_id,
                ));
                return;
            };
            let rhs_matches = omega
                .value_type(b)
                .is_some_and(|ty| same_type(omega, ty, lhs));
            if !is_float(omega, lhs)
                || !rhs_matches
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
                    "float comparison requires matching operands and bool result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::FloatToI32Sat(value) => {
            let is_float_input = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::F32 | KirType::F64));
            if !is_float_input
                || !result_matches_kind(
                    omega,
                    results,
                    |ty| matches!(ty, KirType::I32),
                    region,
                    node_id,
                    errors,
                )
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "FloatToI32Sat requires a float input and i32 result",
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
        KirOp::ElemPtr {
            base_ptr,
            index,
            elem_stride,
        } => {
            let base = omega
                .value_type(base_ptr)
                .and_then(|ty| omega.types.get(ty));
            let index_ok = omega
                .value_type(index)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Usize));
            let Some(KirType::Ptr { pointee, mutable }) = base else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ElemPtr base must be a pointer",
                    region,
                    node_id,
                ));
                return;
            };
            let elem = match omega.types.get(*pointee) {
                Some(KirType::Array { elem, stride, .. }) => {
                    if *stride != elem_stride {
                        errors.push(node_error(
                            DiagCode::KirPortTypeMismatch,
                            "ElemPtr stride does not match the array layout",
                            region,
                            node_id,
                        ));
                    }
                    Some(*elem)
                }
                Some(_) => Some(*pointee),
                None => None,
            };
            let Some(elem) = elem else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ElemPtr base pointee is unknown",
                    region,
                    node_id,
                ));
                return;
            };
            if !index_ok
                || !result_matches_kind(
                    omega,
                    results,
                    |ty| {
                        matches!(
                            ty,
                            KirType::Ptr {
                                pointee,
                                mutable: result_mutable,
                            } if *pointee == elem && *result_mutable == *mutable
                        )
                    },
                    region,
                    node_id,
                    errors,
                )
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "ElemPtr requires a usize index and matching element pointer result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::BoundsCheck { index, len } => {
            let operands_ok = omega
                .value_type(index)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Usize))
                && omega
                    .value_type(len)
                    .and_then(|ty| omega.types.get(ty))
                    .is_some_and(|ty| matches!(ty, KirType::Usize));
            if !operands_ok || !results.is_empty() {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "BoundsCheck requires usize operands and no results",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::SliceBoundsCheck {
            start,
            end,
            len,
            inclusive: _,
            state,
        } => {
            let usize_operand = |value| {
                omega
                    .value_type(value)
                    .and_then(|ty| omega.types.get(ty))
                    .is_some_and(|ty| matches!(ty, KirType::Usize))
            };
            let state_ok = omega
                .value_type(state)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::State(crate::types::StateKind::Mem)));
            let result_ok = results.len() == 1
                && omega
                    .value_type(results[0])
                    .and_then(|ty| omega.types.get(ty))
                    .is_some_and(|ty| matches!(ty, KirType::State(crate::types::StateKind::Mem)));
            if !usize_operand(start)
                || !usize_operand(end)
                || !usize_operand(len)
                || !state_ok
                || !result_ok
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SliceBoundsCheck requires usize bounds, a mem state, and one mem state result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::SliceMake { ptr, len, slice_ty } => {
            let expected = match omega.types.get(slice_ty) {
                Some(KirType::Slice { elem, mutable }) => Some((*elem, *mutable)),
                _ => None,
            };
            let Some((slice_elem, slice_mutable)) = expected else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SliceMake type is not a slice",
                    region,
                    node_id,
                ));
                return;
            };
            let ptr_info = omega.value_type(ptr).and_then(|ty| omega.types.get(ty));
            let ptr_ok = match ptr_info {
                Some(KirType::Ptr {
                    pointee,
                    mutable: true,
                }) => match omega.types.get(*pointee) {
                    Some(KirType::Array { elem, .. }) => *elem == slice_elem,
                    Some(_) => *pointee == slice_elem,
                    None => false,
                },
                Some(KirType::Ptr {
                    pointee,
                    mutable: false,
                }) => {
                    if slice_mutable {
                        false
                    } else {
                        match omega.types.get(*pointee) {
                            Some(KirType::Array { elem, .. }) => *elem == slice_elem,
                            Some(_) => *pointee == slice_elem,
                            None => false,
                        }
                    }
                }
                _ => false,
            };
            let len_ok = omega
                .value_type(len)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Usize));
            if !ptr_ok
                || !len_ok
                || !result_matches(omega, results, &[slice_ty], region, node_id, errors)
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SliceMake pointer, length or result type mismatch",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::SlicePtr(value) => {
            let slice = omega.value_type(value).and_then(|ty| omega.types.get(ty));
            let Some(KirType::Slice { elem, mutable }) = slice else {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SlicePtr operand is not a slice",
                    region,
                    node_id,
                ));
                return;
            };
            if !result_matches_kind(
                omega,
                results,
                |ty| {
                    matches!(
                        ty,
                        KirType::Ptr {
                            pointee,
                            mutable: result_mutable,
                        } if *pointee == *elem && *result_mutable == *mutable
                    )
                },
                region,
                node_id,
                errors,
            ) {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SlicePtr requires a pointer result",
                    region,
                    node_id,
                ));
            }
        }
        KirOp::SliceLen(value) => {
            let is_slice = omega
                .value_type(value)
                .and_then(|ty| omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::Slice { .. }));
            if !is_slice
                || !result_matches_kind(
                    omega,
                    results,
                    |ty| matches!(ty, KirType::Usize),
                    region,
                    node_id,
                    errors,
                )
            {
                errors.push(node_error(
                    DiagCode::KirPortTypeMismatch,
                    "SliceLen requires a slice operand and usize result",
                    region,
                    node_id,
                ));
            }
        }
    }
}

fn read_only_pointer_coercion(
    omega: &Omega,
    actual: crate::types::KirTypeId,
    expected: crate::types::KirTypeId,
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

fn check_shift_types(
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
            "unknown shift operand",
            region,
            node,
        ));
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            "unknown shift operand",
            region,
            node,
        ));
        return;
    };
    let rhs_ok =
        same_type(omega, lhs_ty, rhs_ty) || matches!(omega.types.get(rhs_ty), Some(KirType::U32));
    if !is_integer(omega, lhs_ty)
        || !is_integer(omega, rhs_ty)
        || !rhs_ok
        || !result_matches(omega, results, &[lhs_ty], region, node, errors)
    {
        errors.push(node_error(
            DiagCode::KirPortTypeMismatch,
            "Shift types must be integer with matching or U32 amount",
            region,
            node,
        ));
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

fn is_integer_kir_type(ty: &KirType) -> bool {
    matches!(
        ty,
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
}
