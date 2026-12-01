//! Verifier regression tests.

use super::*;
use crate::builder::KirBuilder;
use crate::ir::{CallingConv, KirOp};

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
