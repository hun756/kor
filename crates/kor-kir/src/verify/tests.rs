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

struct PointerShape {
    capability: bool,
    mutable: bool,
    pointee: crate::types::KirType,
}

fn shape(capability: bool, mutable: bool, pointee: crate::types::KirType) -> PointerShape {
    PointerShape {
        capability,
        mutable,
        pointee,
    }
}

fn shaped_pointer(builder: &mut KirBuilder, shape: &PointerShape) -> crate::types::KirTypeId {
    let pointee = builder.ty(shape.pointee.clone());
    let pointer = builder.ty(crate::types::KirType::Ptr {
        pointee,
        mutable: shape.mutable,
    });
    if shape.capability {
        builder.ty(crate::types::KirType::InteriorMut(pointer))
    } else {
        pointer
    }
}

fn ptr_cast_module(source: PointerShape, destination: PointerShape) -> Omega {
    let mut builder = KirBuilder::new("ptr-cast");
    let source_ty = shaped_pointer(&mut builder, &source);
    let destination_ty = shaped_pointer(&mut builder, &destination);
    let value = builder.alloc_value(source_ty);
    let region = builder.begin_region(vec![value]).unwrap();
    let cast = builder
        .emit_op(
            KirOp::PtrCast {
                ptr: value,
                dst_ptr_ty: destination_ty,
            },
            vec![destination_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![cast]).unwrap();
    let sig = builder.ty_fn_sig(vec![source_ty], vec![destination_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn interior_mut_projection_verifies_and_roundtrips_through_kbc() {
    use crate::types::KirType;
    let omega = ptr_cast_module(
        shape(true, false, KirType::I32),
        shape(false, true, KirType::I32),
    );
    assert!(verify_module(&omega, u64::MAX).is_ok());
    for bytes in [
        crate::kbc::emit_kbc(&omega, u64::MAX).unwrap(),
        crate::kbc::emit_kbc3(&omega, u64::MAX).unwrap(),
    ] {
        let decoded = crate::kbc::decode_kbc(&bytes).unwrap();
        assert!(verify_module(&decoded.omega, u64::MAX).is_ok());
        assert!(crate::text::emit_text(&decoded.omega).contains("interior_mut"));
    }
}

#[test]
fn interior_mut_projection_cannot_change_the_pointee() {
    use crate::types::KirType;
    let errors = verify_module(
        &ptr_cast_module(
            shape(true, false, KirType::I32),
            shape(false, true, KirType::U32),
        ),
        u64::MAX,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch
            && error.message.contains("keep the pointee type identical")
    }));
}

#[test]
fn plain_pointer_cast_cannot_manufacture_interior_mut() {
    use crate::types::KirType;
    let errors = verify_module(
        &ptr_cast_module(
            shape(false, false, KirType::I32),
            shape(true, false, KirType::I32),
        ),
        u64::MAX,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch
            && error.message.contains("manufacture an InteriorMut")
    }));
}

#[test]
fn interior_mut_must_wrap_a_read_only_pointer() {
    use crate::types::KirType;
    let errors = verify_module(
        &ptr_cast_module(
            shape(true, true, KirType::I32),
            shape(false, true, KirType::I32),
        ),
        u64::MAX,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("read-only pointer")
    }));
}

#[test]
fn plain_read_only_pointer_still_cannot_gain_mutability() {
    use crate::types::KirType;
    let errors = verify_module(
        &ptr_cast_module(
            shape(false, false, KirType::I32),
            shape(false, true, KirType::I32),
        ),
        u64::MAX,
    )
    .unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("exclusive pointer")
    }));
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

// Sprint 79: core.atomic parity. The KOR-1 semantic checker rejects
// unsupported `Atomic<T>` widths (E0619) and illegal orderings (E0620); the
// Rust verifier is the last line of defence and accepts exactly the same
// scalar atomic widths and ordering matrix.

#[derive(Clone, Copy)]
enum AtomicProbe {
    Load,
    Store,
    Rmw,
    Cas,
    Fence,
    RmwWithOp(u8),
    CasWeak,
    Pause,
    Yield,
    CompilerFence,
}

fn atomic_probe_module(pointee: crate::types::KirType, probe: AtomicProbe, ordering: u8) -> Omega {
    atomic_probe_module_with(|builder| builder.ty(pointee), probe, ordering)
}

fn atomic_probe_module_with(
    pointee: impl FnOnce(&mut KirBuilder) -> crate::types::KirTypeId,
    probe: AtomicProbe,
    ordering: u8,
) -> Omega {
    let mut builder = KirBuilder::new("atomic-probe");
    let pointee_ty = pointee(&mut builder);
    let state_ty = builder.ty_state_mem();
    let ptr_ty = builder.ty(crate::types::KirType::Ptr {
        pointee: pointee_ty,
        mutable: true,
    });
    let st0 = builder.alloc_value(state_ty);
    let ptr = builder.alloc_value(ptr_ty);
    let (region, sig) = match probe {
        AtomicProbe::Load => {
            let region = builder.begin_region(vec![st0, ptr]).unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicLoad {
                        state: st0,
                        ptr,
                        ordering,
                    },
                    vec![pointee_ty, state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0], out[1]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty, ptr_ty], vec![pointee_ty, state_ty]);
            (region, sig)
        }
        AtomicProbe::Store => {
            let value = builder.alloc_value(pointee_ty);
            let region = builder.begin_region(vec![st0, ptr, value]).unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicStore {
                        state: st0,
                        ptr,
                        value,
                        ordering,
                    },
                    vec![state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty, ptr_ty, pointee_ty], vec![state_ty]);
            (region, sig)
        }
        AtomicProbe::Rmw => {
            let value = builder.alloc_value(pointee_ty);
            let region = builder.begin_region(vec![st0, ptr, value]).unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicRmw {
                        state: st0,
                        ptr,
                        value,
                        op: 0,
                        ordering,
                    },
                    vec![pointee_ty, state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0], out[1]]).unwrap();
            let sig = builder.ty_fn_sig(
                vec![state_ty, ptr_ty, pointee_ty],
                vec![pointee_ty, state_ty],
            );
            (region, sig)
        }
        AtomicProbe::Cas => {
            let expected = builder.alloc_value(pointee_ty);
            let desired = builder.alloc_value(pointee_ty);
            let region = builder
                .begin_region(vec![st0, ptr, expected, desired])
                .unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicCas {
                        state: st0,
                        ptr,
                        expected,
                        desired,
                        ordering,
                    },
                    vec![pointee_ty, state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0], out[1]]).unwrap();
            let sig = builder.ty_fn_sig(
                vec![state_ty, ptr_ty, pointee_ty, pointee_ty],
                vec![pointee_ty, state_ty],
            );
            (region, sig)
        }
        AtomicProbe::Fence => {
            let region = builder.begin_region(vec![st0]).unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicFence {
                        state: st0,
                        ordering,
                    },
                    vec![state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty], vec![state_ty]);
            (region, sig)
        }
        AtomicProbe::RmwWithOp(op) => {
            let value = builder.alloc_value(pointee_ty);
            let region = builder.begin_region(vec![st0, ptr, value]).unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicRmw {
                        state: st0,
                        ptr,
                        value,
                        op,
                        ordering,
                    },
                    vec![pointee_ty, state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0], out[1]]).unwrap();
            let sig = builder.ty_fn_sig(
                vec![state_ty, ptr_ty, pointee_ty],
                vec![pointee_ty, state_ty],
            );
            (region, sig)
        }
        AtomicProbe::CasWeak => {
            let expected = builder.alloc_value(pointee_ty);
            let desired = builder.alloc_value(pointee_ty);
            let region = builder
                .begin_region(vec![st0, ptr, expected, desired])
                .unwrap();
            let out = builder
                .emit_op(
                    KirOp::AtomicCasWeak {
                        state: st0,
                        ptr,
                        expected,
                        desired,
                        ordering,
                    },
                    vec![pointee_ty, state_ty],
                )
                .unwrap();
            builder.finish_region(region, vec![out[0], out[1]]).unwrap();
            let sig = builder.ty_fn_sig(
                vec![state_ty, ptr_ty, pointee_ty, pointee_ty],
                vec![pointee_ty, state_ty],
            );
            (region, sig)
        }
        AtomicProbe::Pause => {
            let region = builder.begin_region(vec![st0]).unwrap();
            let out = builder
                .emit_op(KirOp::CpuPause { state: st0 }, vec![state_ty])
                .unwrap();
            builder.finish_region(region, vec![out[0]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty], vec![state_ty]);
            (region, sig)
        }
        AtomicProbe::Yield => {
            let region = builder.begin_region(vec![st0]).unwrap();
            let out = builder
                .emit_op(KirOp::ThreadYield { state: st0 }, vec![state_ty])
                .unwrap();
            builder.finish_region(region, vec![out[0]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty], vec![state_ty]);
            (region, sig)
        }
        AtomicProbe::CompilerFence => {
            let region = builder.begin_region(vec![st0]).unwrap();
            let out = builder
                .emit_op(KirOp::AtomicCompilerFence { state: st0 }, vec![state_ty])
                .unwrap();
            builder.finish_region(region, vec![out[0]]).unwrap();
            let sig = builder.ty_fn_sig(vec![state_ty], vec![state_ty]);
            (region, sig)
        }
    };
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    builder.finish()
}

#[test]
fn atomic_verifier_accepts_supported_widths_and_legal_orderings() {
    use crate::types::KirType;
    let supported = [
        KirType::Bool,
        KirType::I8,
        KirType::I16,
        KirType::I32,
        KirType::I64,
        KirType::U8,
        KirType::U16,
        KirType::U32,
        KirType::U64,
        KirType::Isize,
        KirType::Usize,
    ];
    for pointee in supported {
        for ordering in [0u8, 1, 4] {
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::Load, ordering),
                    u64::MAX
                )
                .is_ok(),
                "load of {pointee:?} with ordering {ordering} should verify"
            );
        }
        for ordering in [0u8, 2, 4] {
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::Store, ordering),
                    u64::MAX
                )
                .is_ok(),
                "store of {pointee:?} with ordering {ordering} should verify"
            );
        }
        for ordering in 0u8..=4 {
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::Rmw, ordering),
                    u64::MAX
                )
                .is_ok(),
                "rmw of {pointee:?} with ordering {ordering} should verify"
            );
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::Cas, ordering),
                    u64::MAX
                )
                .is_ok(),
                "cas of {pointee:?} with ordering {ordering} should verify"
            );
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::Fence, ordering),
                    u64::MAX
                )
                .is_ok(),
                "fence for {pointee:?} with ordering {ordering} should verify"
            );
        }
    }
    let omega = atomic_probe_module_with(
        |builder| {
            let u8_ty = builder.ty_u8();
            builder.ty(KirType::Ptr {
                pointee: u8_ty,
                mutable: false,
            })
        },
        AtomicProbe::Load,
        0,
    );
    assert!(verify_module(&omega, u64::MAX).is_ok());
}

#[test]
fn wp10_atomic_ops_accept_extended_domain_and_reject_overruns() {
    use crate::types::KirType;
    for pointee in [KirType::I32, KirType::U64, KirType::I8, KirType::U16] {
        for ordering in 0u8..=4 {
            // WP10 extends the RMW domain to Nand/Min/Max.
            for op in [6u8, 7, 8] {
                assert!(
                    verify_module(
                        &atomic_probe_module(pointee.clone(), AtomicProbe::RmwWithOp(op), ordering),
                        u64::MAX
                    )
                    .is_ok(),
                    "rmw op {op} of {pointee:?} at ordering {ordering} should verify"
                );
            }
            assert!(
                verify_module(
                    &atomic_probe_module(pointee.clone(), AtomicProbe::CasWeak, ordering),
                    u64::MAX
                )
                .is_ok(),
                "weak cas of {pointee:?} at ordering {ordering} should verify"
            );
        }
        for probe in [
            AtomicProbe::Pause,
            AtomicProbe::Yield,
            AtomicProbe::CompilerFence,
        ] {
            assert!(
                verify_module(&atomic_probe_module(pointee.clone(), probe, 4), u64::MAX).is_ok(),
                "state-only wp10 probe should verify for {pointee:?}"
            );
        }

        // One past the extended RMW domain.
        assert!(
            verify_module(
                &atomic_probe_module(pointee.clone(), AtomicProbe::RmwWithOp(9), 4),
                u64::MAX
            )
            .is_err(),
            "rmw op 9 must stay rejected for {pointee:?}"
        );
        // A weak CAS keeps the strong form's ordering ceiling.
        assert!(
            verify_module(
                &atomic_probe_module(pointee.clone(), AtomicProbe::CasWeak, 5),
                u64::MAX
            )
            .is_err(),
            "weak cas ordering 5 must be rejected for {pointee:?}"
        );
    }
}

#[test]
fn atomic_verifier_rejects_illegal_orderings_and_unsupported_widths() {
    use crate::types::KirType;
    for ordering in [2u8, 3] {
        let errors = verify_module(
            &atomic_probe_module(KirType::I32, AtomicProbe::Load, ordering),
            u64::MAX,
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| {
            error.code == DiagCode::KirPortTypeMismatch && error.message.contains("AtomicLoad")
        }));
    }
    for ordering in [1u8, 3] {
        let errors = verify_module(
            &atomic_probe_module(KirType::I32, AtomicProbe::Store, ordering),
            u64::MAX,
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| {
            error.code == DiagCode::KirPortTypeMismatch && error.message.contains("AtomicStore")
        }));
    }
    for probe in [AtomicProbe::Rmw, AtomicProbe::Cas, AtomicProbe::Fence] {
        let errors =
            verify_module(&atomic_probe_module(KirType::I32, probe, 5), u64::MAX).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == DiagCode::KirPortTypeMismatch)
        );
    }
    for unsupported in [KirType::F32, KirType::F64] {
        let errors = verify_module(
            &atomic_probe_module(unsupported, AtomicProbe::Load, 0),
            u64::MAX,
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| {
            error.code == DiagCode::KirPortTypeMismatch && error.message.contains("AtomicLoad")
        }));
    }
    for wide in [KirType::I128, KirType::U128] {
        for probe in [AtomicProbe::Load, AtomicProbe::Store, AtomicProbe::Rmw] {
            let errors =
                verify_module(&atomic_probe_module(wide.clone(), probe, 0), u64::MAX).unwrap_err();
            assert!(
                errors.iter().any(|error| {
                    error.code == DiagCode::KirPortTypeMismatch && error.message.contains("128-bit")
                }),
                "128-bit atomics must be rejected honestly for {wide:?}"
            );
        }
    }
}

#[test]
fn accepts_128_bit_integer_arithmetic() {
    use crate::types::KirType;
    let mut builder = KirBuilder::new("wide-arith");
    let i128_ty = builder.ty(KirType::I128);
    let u128_ty = builder.ty(KirType::U128);
    let bool_ty = builder.ty_bool();
    let a = builder.alloc_value(i128_ty);
    let b = builder.alloc_value(i128_ty);
    let c = builder.alloc_value(u128_ty);
    let region = builder.begin_region(vec![a, b, c]).unwrap();
    let constant = builder.emit_const_int(i128_ty, -7).unwrap();
    let sum = builder
        .emit_op(KirOp::AddWrap(a, b), vec![i128_ty])
        .unwrap()[0];
    let diff = builder
        .emit_op(KirOp::SubWrap(sum, constant), vec![i128_ty])
        .unwrap()[0];
    let product = builder
        .emit_op(KirOp::MulWrap(sum, diff), vec![i128_ty])
        .unwrap()[0];
    let quotient = builder
        .emit_op(KirOp::DivExact(product, b), vec![i128_ty])
        .unwrap()[0];
    let remainder = builder
        .emit_op(KirOp::RemExact(product, b), vec![i128_ty])
        .unwrap()[0];
    let shifted = builder
        .emit_op(KirOp::ShlExact(quotient, b), vec![i128_ty])
        .unwrap()[0];
    let compared = builder
        .emit_op(KirOp::CmpSlt(shifted, remainder), vec![bool_ty])
        .unwrap()[0];
    let casted = builder
        .emit_op(
            KirOp::IntCast {
                val: c,
                dst_ty: i128_ty,
            },
            vec![i128_ty],
        )
        .unwrap()[0];
    builder
        .finish_region(region, vec![compared, casted])
        .unwrap();
    let sig = builder.ty_fn_sig(vec![i128_ty, i128_ty, u128_ty], vec![bool_ty, i128_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    assert!(verify_module(&builder.finish(), u64::MAX).is_ok());
}

#[test]
fn rejects_int_arithmetic_on_non_integer_types() {
    let mut builder = KirBuilder::new("arith_non_int");
    let bool_ty = builder.ty_bool();
    let a = builder.alloc_value(bool_ty);
    let b = builder.alloc_value(bool_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let out = builder
        .emit_op(KirOp::AddExact(a, b), vec![bool_ty])
        .unwrap()[0];
    builder.finish_region(region, vec![out]).unwrap();
    let sig = builder.ty_fn_sig(vec![bool_ty, bool_ty], vec![bool_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    let errors = verify_module(&builder.finish(), u64::MAX).unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("integer")
    }));
}

#[test]
fn accepts_bitwise_binary_on_bool() {
    let mut builder = KirBuilder::new("bitwise_bool");
    let bool_ty = builder.ty_bool();
    let a = builder.alloc_value(bool_ty);
    let b = builder.alloc_value(bool_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let and_v = builder
        .emit_op(KirOp::BitAnd(a, b), vec![bool_ty])
        .unwrap()[0];
    let or_v = builder
        .emit_op(KirOp::BitOr(and_v, b), vec![bool_ty])
        .unwrap()[0];
    let xor_v = builder
        .emit_op(KirOp::BitXor(or_v, a), vec![bool_ty])
        .unwrap()[0];
    builder.finish_region(region, vec![xor_v]).unwrap();
    let sig = builder.ty_fn_sig(vec![bool_ty, bool_ty], vec![bool_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    assert!(verify_module(&builder.finish(), u64::MAX).is_ok());
}

#[test]
fn rejects_checked_arith_with_extra_results() {
    let mut builder = KirBuilder::new("checked_extra_res");
    let i32_ty = builder.ty_i32();
    let opt_i32 = builder.ty(crate::types::KirType::Option(i32_ty));
    let a = builder.alloc_value(i32_ty);
    let b = builder.alloc_value(i32_ty);
    let region = builder.begin_region(vec![a, b]).unwrap();
    let out = builder
        .emit_op(KirOp::AddChecked(a, b), vec![opt_i32, i32_ty])
        .unwrap()[0];
    builder.finish_region(region, vec![out]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![opt_i32]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    let errors = verify_module(&builder.finish(), u64::MAX).unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("exactly one")
    }));
}

#[test]
fn rejects_theta_body_param_type_mismatch() {
    let mut builder = KirBuilder::new("theta_param_mismatch");
    let i32_ty = builder.ty_i32();
    let u32_ty = builder.ty(crate::types::KirType::U32);
    let bool_ty = builder.ty_bool();
    let init = builder.alloc_value(i32_ty);
    let body_param = builder.alloc_value(u32_ty);
    let body_region = builder.begin_region(vec![body_param]).unwrap();
    let cont = builder.emit_const_bool(false).unwrap();
    let yielded = builder.emit_const_int(i32_ty, 0).unwrap();
    builder
        .finish_region(body_region, vec![cont, yielded])
        .unwrap();
    let root = builder.begin_region(vec![init]).unwrap();
    let out = builder
        .emit_op(
            KirOp::Theta {
                init_args: vec![init],
                body: body_region,
                continue_cond_idx: 0,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    builder.finish_region(root, vec![out]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, root);
    let _ = bool_ty;
    let errors = verify_module(&builder.finish(), u64::MAX).unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch && error.message.contains("value type mismatch")
    }));
}

#[test]
fn rejects_node_with_unknown_result_value_id() {
    let mut builder = KirBuilder::new("unknown_node_result");
    let i32_ty = builder.ty_i32();
    let region = builder.begin_region(vec![]).unwrap();
    let good = builder.emit_const_int(i32_ty, 1).unwrap();
    builder.finish_region(region, vec![good]).unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    let mut omega = builder.finish();
    let bogus = kor_base::Idx::from_usize(9999).unwrap();
    let node_id = omega.regions[region].nodes[0];
    omega.nodes[node_id].results.push(bogus);
    let errors = verify_module(&omega, u64::MAX).unwrap_err();
    assert!(errors.iter().any(|error| {
        error.code == DiagCode::KirPortTypeMismatch
            && error.message.contains("node result is not a known value")
    }));
}
