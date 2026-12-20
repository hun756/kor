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

fn slice_memory_module() -> Omega {
    let mut builder = KirBuilder::new("slice-mem");
    let u8_ty = builder.ty(crate::types::KirType::U8);
    let slice_ty = builder.ty(crate::types::KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    let slice_ptr_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: slice_ty,
        mutable: true,
    });
    let state_ty = builder.ty_state_mem();
    let state = builder.alloc_value(state_ty);
    let ptr = builder.alloc_value(slice_ptr_ty);
    let slice = builder.alloc_value(slice_ty);
    let region = builder.begin_region(vec![state, ptr, slice]).unwrap();
    let stored = builder
        .emit_op(
            KirOp::MemStore {
                mem: state,
                ptr,
                value: slice,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad { mem: stored, ptr },
            vec![slice_ty, state_ty],
        )
        .unwrap();
    builder
        .finish_region(region, vec![loaded[0], loaded[1]])
        .unwrap();
    let sig = builder.ty_fn_sig(
        vec![state_ty, slice_ptr_ty, slice_ty],
        vec![slice_ty, state_ty],
    );
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn accepts_slice_memory_load_and_store() {
    assert!(verify_module(&slice_memory_module(), u64::MAX).is_ok());
}

fn pointer_call_module(pass_mutable: bool) -> Omega {
    let mut builder = KirBuilder::new("ptr-ro");
    let i32_ty = builder.ty_i32();
    let mutable_ptr = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let read_only_ptr = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });
    let callee_ptr = if pass_mutable {
        read_only_ptr
    } else {
        mutable_ptr
    };
    let callee_param = builder.alloc_value(callee_ptr);
    let callee_region = builder.begin_region(vec![callee_param]).unwrap();
    builder.finish_region(callee_region, vec![]).unwrap();
    let callee_sig = builder.ty_fn_sig(vec![callee_ptr], vec![]);
    let callee = builder.begin_lambda("ro", callee_sig, CallingConv::Kor);
    let callee_id = builder.finish_lambda(callee, callee_region);

    let pointer_ty = if pass_mutable {
        mutable_ptr
    } else {
        read_only_ptr
    };
    let argument = builder.alloc_value(pointer_ty);
    let region = builder.begin_region(vec![argument]).unwrap();
    builder
        .emit_call(callee_id, vec![argument], vec![])
        .unwrap();
    builder.finish_region(region, vec![]).unwrap();
    let sig = builder.ty_fn_sig(vec![pointer_ty], vec![]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn accepts_mutable_to_read_only_pointer_coercion() {
    let omega = pointer_call_module(true);
    assert!(verify_module(&omega, u64::MAX).is_ok());
}

#[test]
fn rejects_read_only_to_mutable_pointer_coercion() {
    let omega = pointer_call_module(false);
    let errors = verify_module(&omega, u64::MAX).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code == DiagCode::KirPortTypeMismatch)
    );
}

fn extern_pointer_module(pass_read_only_to_mutable: bool) -> Omega {
    let mut builder = KirBuilder::new("extern-ptr-ro");
    let i32_ty = builder.ty_i32();
    let mutable_ptr = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let read_only_ptr = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });
    let param_ty = if pass_read_only_to_mutable {
        mutable_ptr
    } else {
        read_only_ptr
    };
    let sig = builder.ty_fn_sig(vec![param_ty], vec![]);
    let callee = builder.declare_extern("host_ptr", sig, CallingConv::C);
    let argument_ty = if pass_read_only_to_mutable {
        read_only_ptr
    } else {
        mutable_ptr
    };
    let argument = builder.alloc_value(argument_ty);
    let region = builder.begin_region(vec![argument]).unwrap();
    builder
        .emit_op(
            KirOp::ExternCall {
                callee,
                args: vec![argument],
            },
            vec![],
        )
        .unwrap();
    builder.finish_region(region, vec![]).unwrap();
    let main_sig = builder.ty_fn_sig(vec![argument_ty], vec![]);
    let main = builder.begin_lambda("main", main_sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn accepts_mutable_to_read_only_extern_pointer_coercion() {
    assert!(verify_module(&extern_pointer_module(false), u64::MAX).is_ok());
}

#[test]
fn rejects_read_only_to_mutable_extern_pointer_coercion() {
    let errors = verify_module(&extern_pointer_module(true), u64::MAX).unwrap_err();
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
fn rejects_variant_field_offset_mismatch_with_k0110() {
    use crate::types::KirUnionVariant;

    let mut builder = KirBuilder::new("union-offset");
    let u8_ty = builder.ty(crate::types::KirType::U8);
    let i32_ty = builder.ty_i32();
    let union_ty = builder.ty(crate::types::KirType::TaggedUnion {
        name: "Shape".into(),
        tag_ty: u8_ty,
        variants: vec![
            KirUnionVariant {
                fields: Vec::new(),
                field_offsets: Vec::new(),
            },
            KirUnionVariant {
                fields: vec![i32_ty],
                field_offsets: vec![4],
            },
        ],
        size: 8,
        align: 4,
    });
    let union_ptr_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: union_ty,
        mutable: true,
    });
    let field_ptr_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let region = builder.begin_region(Vec::new()).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![union_ptr_ty])
        .unwrap()[0];
    builder
        .emit_op(
            KirOp::VariantFieldPtr {
                base_ptr: slot,
                variant_index: 1,
                field_index: 0,
                byte_offset: 9,
            },
            vec![field_ptr_ty],
        )
        .unwrap();
    builder.finish_region(region, Vec::new()).unwrap();
    let sig = builder.ty_fn_sig(Vec::new(), Vec::new());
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

fn slice_bounds_module(state_is_mem: bool) -> Omega {
    let mut builder = KirBuilder::new("slice-bounds");
    let usize_ty = builder.ty(crate::types::KirType::Usize);
    let mem_ty = builder.ty_state_mem();
    let state_ty = if state_is_mem {
        mem_ty
    } else {
        builder.ty_i32()
    };
    let start = builder.alloc_value(usize_ty);
    let end = builder.alloc_value(usize_ty);
    let len = builder.alloc_value(usize_ty);
    let state = builder.alloc_value(state_ty);
    let region = builder.begin_region(vec![start, end, len, state]).unwrap();
    let next_state = builder
        .emit_op(
            KirOp::SliceBoundsCheck {
                start,
                end,
                len,
                inclusive: true,
                state,
            },
            vec![mem_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![next_state]).unwrap();
    let sig = builder.ty_fn_sig(vec![usize_ty, usize_ty, usize_ty, state_ty], vec![mem_ty]);
    let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    builder.finish()
}

#[test]
fn accepts_slice_bounds_check_over_mem_state() {
    assert!(verify_module(&slice_bounds_module(true), u64::MAX).is_ok());
}

#[test]
fn rejects_slice_bounds_check_with_non_mem_state_with_k0110() {
    let errors = verify_module(&slice_bounds_module(false), u64::MAX).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code == DiagCode::KirPortTypeMismatch
                && error.message.starts_with("SliceBoundsCheck"))
    );
}

fn mem_copy_module(dst_mutable: bool, same_pointee: bool) -> Omega {
    let mut builder = KirBuilder::new("mem-copy");
    let i32_ty = builder.ty_i32();
    let u8_ty = builder.ty(crate::types::KirType::U8);
    let dst_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: i32_ty,
        mutable: dst_mutable,
    });
    let src_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: if same_pointee { i32_ty } else { u8_ty },
        mutable: false,
    });
    let state_ty = builder.ty_state_mem();
    let state = builder.alloc_value(state_ty);
    let dst = builder.alloc_value(dst_ty);
    let src = builder.alloc_value(src_ty);
    let region = builder.begin_region(vec![state, dst, src]).unwrap();
    let copied = builder
        .emit_op(
            KirOp::MemCopy {
                mem: state,
                dst,
                src,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![copied]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty, dst_ty, src_ty], vec![state_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn accepts_mem_copy_between_matching_pointees() {
    let summary = verify_module(&mem_copy_module(true, true), u64::MAX).unwrap();
    assert_eq!(summary.lambda_count, 1);
}

#[test]
fn rejects_mem_copy_into_read_only_destination() {
    let errors = verify_module(&mem_copy_module(false, true), u64::MAX).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code == DiagCode::KirPortTypeMismatch)
    );
}

#[test]
fn rejects_mem_copy_with_mismatched_pointees() {
    let errors = verify_module(&mem_copy_module(true, false), u64::MAX).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|error| error.code == DiagCode::KirPortTypeMismatch)
    );
}

fn simd_binary_module(elem: crate::types::KirType, op: u8) -> Omega {
    let mut builder = KirBuilder::new("simd-binary");
    let elem_ty = builder.ty(elem);
    let simd_ty = builder.ty(crate::types::KirType::Simd {
        elem: elem_ty,
        lanes: 4,
    });
    let lhs = builder.alloc_value(simd_ty);
    let rhs = builder.alloc_value(simd_ty);
    let region = builder.begin_region(vec![lhs, rhs]).unwrap();
    let out = builder
        .emit_op(KirOp::SimdBinary { lhs, rhs, op }, vec![simd_ty])
        .unwrap()[0];
    builder.finish_region(region, vec![out]).unwrap();
    let sig = builder.ty_fn_sig(vec![simd_ty, simd_ty], vec![simd_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn accepts_simd_shifts_on_i32_and_u32_vectors() {
    for elem in [crate::types::KirType::I32, crate::types::KirType::U32] {
        for op in [9u8, 10u8] {
            assert!(verify_module(&simd_binary_module(elem.clone(), op), u64::MAX).is_ok());
        }
    }
}

#[test]
fn rejects_simd_shift_on_float_vectors() {
    for op in [9u8, 10u8] {
        let errors = verify_module(
            &simd_binary_module(crate::types::KirType::F32, op),
            u64::MAX,
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| {
            error.code == DiagCode::KirPortTypeMismatch && error.message.contains("SimdBinary")
        }));
    }
}

#[test]
fn rejects_simd_binary_op_above_ten() {
    let errors = verify_module(
        &simd_binary_module(crate::types::KirType::U32, 11),
        u64::MAX,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("SimdBinary")
    }));
}
