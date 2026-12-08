//! KBC2 round-trip and corruption tests.

use super::*;
use crate::builder::KirBuilder;
use crate::ir::CallingConv;
use crate::types::KirUnionVariant;

fn demo_omega() -> Omega {
    let mut builder = KirBuilder::new("demo");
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
fn kbc_round_trips_slice_memory_ops() {
    let mut builder = KirBuilder::new("slice-mem-kbc");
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
            crate::ir::KirOp::MemStore {
                mem: state,
                ptr,
                value: slice,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            crate::ir::KirOp::MemLoad { mem: stored, ptr },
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
    let omega = builder.finish();

    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert_eq!(decoded.omega.nodes.len(), omega.nodes.len());
    assert!(crate::verify::verify_module(&decoded.omega, u64::MAX).is_ok());
    assert!(crate::text::emit_text(&decoded.omega).contains("slice<@t"));
}

#[test]
fn kbc_round_trips() {
    let omega = demo_omega();
    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    assert_eq!(&bytes[..4], b"KBC2");
    assert_eq!(get_u16(&bytes, 4).unwrap(), 2);
    assert_eq!(get_u16(&bytes, 6).unwrap(), 2026);
    let decoded = decode_kbc(&bytes).unwrap();
    assert_eq!(decoded.omega.name, omega.name);
    assert_eq!(decoded.omega.nodes.len(), omega.nodes.len());
    assert_eq!(decoded.allowed_cap_mask, u64::MAX);
    assert_eq!(decoded.proof.lambda_count, 1);
}

#[test]
fn kbc_round_trips_array_and_slice_operations() {
    let mut builder = KirBuilder::new("arrays");
    let i32_ty = builder.ty_i32();
    let usize_ty = builder.ty(KirType::Usize);
    let array_ty = builder.ty(KirType::Array {
        elem: i32_ty,
        len: 4,
        stride: 4,
        align: 4,
    });
    let array_ptr_ty = builder.ty(KirType::Ptr {
        pointee: array_ty,
        mutable: true,
    });
    let slice_ty = builder.ty(KirType::Slice {
        elem: i32_ty,
        mutable: false,
    });
    let slice_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });
    let elem_mut_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let region = builder.begin_region(Vec::new()).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: array_ty }, vec![array_ptr_ty])
        .unwrap()[0];
    let index = builder.emit_const_int(usize_ty, 0).unwrap();
    builder
        .emit_op(KirOp::BoundsCheck { index, len: index }, Vec::new())
        .unwrap();
    builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: slot,
                index,
                elem_stride: 4,
            },
            vec![elem_mut_ty],
        )
        .unwrap();
    let len = builder.emit_const_int(usize_ty, 4).unwrap();
    let state_ty = builder.ty_state_mem();
    let state = builder.alloc_value(state_ty);
    let checked = builder
        .emit_op(
            KirOp::SliceBoundsCheck {
                start: index,
                end: len,
                len,
                inclusive: false,
                state,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let slice = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: slot,
                len,
                slice_ty,
            },
            vec![slice_ty],
        )
        .unwrap()[0];
    builder
        .emit_op(KirOp::Consume(checked), Vec::new())
        .unwrap();
    builder
        .emit_op(KirOp::SlicePtr(slice), vec![slice_ptr_ty])
        .unwrap();
    builder
        .emit_op(KirOp::SliceLen(slice), vec![usize_ty])
        .unwrap();
    builder.finish_region(region, Vec::new()).unwrap();
    let sig = builder.ty_fn_sig(Vec::new(), Vec::new());
    let lambda = builder.begin_lambda("arrays", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    let omega = builder.finish();
    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert!(
        decoded
            .omega
            .types
            .iter()
            .any(|(_, ty)| matches!(ty, KirType::Array { .. }))
    );
    assert!(
        decoded
            .omega
            .types
            .iter()
            .any(|(_, ty)| matches!(ty, KirType::Slice { .. }))
    );
}

#[test]
fn kbc_round_trips_tagged_union_operations() {
    let mut builder = KirBuilder::new("tagged");
    let u8_ty = builder.ty(KirType::U8);
    let i32_ty = builder.ty_i32();
    let state_ty = builder.ty_state_mem();
    let union_ty = builder.ty(KirType::TaggedUnion {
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
            KirUnionVariant {
                fields: vec![i32_ty, i32_ty],
                field_offsets: vec![4, 8],
            },
        ],
        size: 12,
        align: 4,
    });
    let union_ptr_ty = builder.ty(KirType::Ptr {
        pointee: union_ty,
        mutable: true,
    });
    let tag_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: true,
    });
    let field_ptr_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let memory = builder.alloc_value(state_ty);
    let region = builder.begin_region(vec![memory]).unwrap();
    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![union_ptr_ty])
        .unwrap()[0];
    let tag = builder.emit_const_int(u8_ty, 2).unwrap();
    let tag_ptr = builder
        .emit_op(KirOp::TagPtr { base_ptr: slot }, vec![tag_ptr_ty])
        .unwrap()[0];
    let mem = builder
        .emit_op(
            KirOp::MemStore {
                mem: memory,
                ptr: tag_ptr,
                value: tag,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let field_ptr = builder
        .emit_op(
            KirOp::VariantFieldPtr {
                base_ptr: slot,
                variant_index: 2,
                field_index: 1,
                byte_offset: 8,
            },
            vec![field_ptr_ty],
        )
        .unwrap()[0];
    let seven = builder.emit_const_int(i32_ty, 7).unwrap();
    let mem = builder
        .emit_op(
            KirOp::MemStore {
                mem,
                ptr: field_ptr,
                value: seven,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem,
                ptr: field_ptr,
            },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    builder
        .emit_op(KirOp::Consume(loaded[1]), Vec::new())
        .unwrap();
    builder.finish_region(region, vec![loaded[0]]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty], vec![i32_ty]);
    let lambda = builder.begin_lambda("tagged", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    let omega = builder.finish();
    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert!(
        decoded
            .omega
            .types
            .iter()
            .any(|(_, ty)| matches!(ty, KirType::TaggedUnion { .. }))
    );
    assert!(decoded.omega.nodes.iter().any(|(_, node)| {
        matches!(
            node.op,
            KirOp::TagPtr { .. } | KirOp::VariantFieldPtr { .. }
        )
    }));
}

#[test]
fn kbc_round_trips_result_operations() {
    let mut builder = KirBuilder::new("result");
    let i32_ty = builder.ty_i32();
    let u8_ty = builder.ty(KirType::U8);
    let bool_ty = builder.ty_bool();
    let result_ty = builder.ty(KirType::Result {
        ok: i32_ty,
        err: u8_ty,
    });
    let region = builder.begin_region(Vec::new()).unwrap();
    let payload = builder
        .emit_op(
            KirOp::ConstInt {
                ty: i32_ty,
                value: 7,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    let ok = builder
        .emit_op(
            KirOp::ResultOk {
                ok_val: Some(payload),
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    let is_ok = builder
        .emit_op(KirOp::ResultIsOk(ok), vec![bool_ty])
        .unwrap()[0];
    let unwrapped = builder
        .emit_op(KirOp::ResultUnwrapOk(ok), vec![i32_ty])
        .unwrap()[0];
    let err_code = builder
        .emit_op(
            KirOp::ConstInt {
                ty: u8_ty,
                value: 1,
            },
            vec![u8_ty],
        )
        .unwrap()[0];
    let err = builder
        .emit_op(
            KirOp::ResultErr {
                err_val: err_code,
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    let unwrapped_err = builder
        .emit_op(KirOp::ResultUnwrapErr(err), vec![u8_ty])
        .unwrap()[0];
    let quotient = builder
        .emit_op(KirOp::DivExact(payload, payload), vec![i32_ty])
        .unwrap()[0];
    let remainder = builder
        .emit_op(KirOp::RemExact(payload, payload), vec![i32_ty])
        .unwrap()[0];
    builder
        .finish_region(
            region,
            vec![is_ok, unwrapped, unwrapped_err, quotient, remainder],
        )
        .unwrap();
    let sig = builder.ty_fn_sig(Vec::new(), vec![bool_ty, i32_ty, u8_ty, i32_ty, i32_ty]);
    let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    let omega = builder.finish();

    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert_eq!(decoded.omega, omega);
    assert!(crate::verify::verify_module(&decoded.omega, u64::MAX).is_ok());
    assert!(crate::text::emit_text(&decoded.omega).contains("result.unwrap_ok"));
}

#[test]
fn kbc_rejects_checksum_corruption() {
    let mut bytes = emit_kbc(&demo_omega(), u64::MAX).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    assert_eq!(decode_kbc(&bytes), Err(KbcError::ChecksumMismatch));
}

#[test]
fn kbc_rejects_bad_magic() {
    let mut bytes = emit_kbc(&demo_omega(), u64::MAX).unwrap();
    bytes[0] = b'X';
    assert!(matches!(
        decode_kbc(&bytes),
        Err(KbcError::MalformedHeader(_))
    ));
}

#[test]
fn kbc_round_trips_option_and_checked_arithmetic() {
    use crate::ir::KirOp;
    use crate::text::emit_text;
    use crate::types::KirType;

    let mut builder = KirBuilder::new("option");
    let i32_ty = builder.ty_i32();
    let option_ty = builder.ty(KirType::Option(i32_ty));
    let bool_ty = builder.ty_bool();
    let region = builder.begin_region(vec![]).unwrap();
    let value = builder
        .emit_op(
            KirOp::ConstInt {
                ty: i32_ty,
                value: 42,
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    let none = builder
        .emit_op(KirOp::OptionNone { opt_ty: option_ty }, vec![option_ty])
        .unwrap()[0];
    let some = builder
        .emit_op(
            KirOp::OptionSome {
                val: value,
                opt_ty: option_ty,
            },
            vec![option_ty],
        )
        .unwrap()[0];
    let _ = none;
    let is_some = builder
        .emit_op(KirOp::OptionIsSome(some), vec![bool_ty])
        .unwrap()[0];
    let inner = builder
        .emit_op(KirOp::OptionUnwrap(some), vec![i32_ty])
        .unwrap()[0];
    let add = builder
        .emit_op(KirOp::AddChecked(value, value), vec![option_ty])
        .unwrap()[0];
    let sub = builder
        .emit_op(KirOp::SubChecked(value, value), vec![option_ty])
        .unwrap()[0];
    let mul = builder
        .emit_op(KirOp::MulChecked(value, value), vec![option_ty])
        .unwrap()[0];
    let div = builder
        .emit_op(KirOp::DivChecked(value, value), vec![option_ty])
        .unwrap()[0];
    builder
        .finish_region(region, vec![is_some, inner, add, sub, mul, div])
        .unwrap();
    let sig = builder.ty_fn_sig(
        vec![],
        vec![bool_ty, i32_ty, option_ty, option_ty, option_ty, option_ty],
    );
    let lambda = builder.begin_lambda("opt", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    let omega = builder.finish();

    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert_eq!(decoded.omega.nodes.len(), omega.nodes.len());
    assert!(
        decoded
            .omega
            .types
            .iter()
            .any(|(_, ty)| matches!(ty, KirType::Option(_)))
    );
    let text = emit_text(&decoded.omega);
    assert_eq!(text, emit_text(&omega));
    assert!(text.contains("option.some"));
    assert!(text.contains("div.checked"));
}

#[test]
fn kbc_round_trips_mem_copy() {
    let mut builder = KirBuilder::new("mem-copy-kbc");
    let i32_ty = builder.ty_i32();
    let dst_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let src_ty = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });
    let state_ty = builder.ty_state_mem();
    let memory = builder.alloc_value(state_ty);
    let dst = builder.alloc_value(dst_ty);
    let src = builder.alloc_value(src_ty);
    let region = builder.begin_region(vec![memory, dst, src]).unwrap();
    let copied = builder
        .emit_op(
            KirOp::MemCopy {
                mem: memory,
                dst,
                src,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    builder.finish_region(region, vec![copied]).unwrap();
    let sig = builder.ty_fn_sig(vec![state_ty, dst_ty, src_ty], vec![state_ty]);
    let lambda = builder.begin_lambda("copy", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    let omega = builder.finish();
    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    let decoded = decode_kbc(&bytes).unwrap();
    assert!(
        decoded
            .omega
            .nodes
            .iter()
            .any(|(_, node)| matches!(node.op, KirOp::MemCopy { .. }))
    );
    assert_eq!(emit_text(&decoded.omega), emit_text(&omega));
}
