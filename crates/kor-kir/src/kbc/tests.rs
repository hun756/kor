//! KBC2 round-trip and corruption tests.

use super::*;
use crate::builder::KirBuilder;
use crate::ir::{CallingConv, KirValId};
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
fn kbc_round_trips_128_bit_scalars() {
    let mut builder = KirBuilder::new("wide");
    let i128_ty = builder.ty(KirType::I128);
    let u128_ty = builder.ty(KirType::U128);
    let region = builder.begin_region(vec![]).unwrap();
    let signed = builder.emit_const_int(i128_ty, i128::MIN + 7).unwrap();
    let unsigned = builder.emit_const_int(u128_ty, i128::MAX).unwrap();
    builder
        .finish_region(region, vec![signed, unsigned])
        .unwrap();
    let sig = builder.ty_fn_sig(vec![], vec![i128_ty, u128_ty]);
    let main = builder.begin_lambda("wide", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    let omega = builder.finish();

    assert_eq!(
        crate::layout::layout_of(&omega, i128_ty),
        crate::layout::KirLayout {
            size: 16,
            align: 16
        }
    );
    for encoded in [
        emit_kbc(&omega, u64::MAX).unwrap(),
        emit_kbc3(&omega, u64::MAX).unwrap(),
    ] {
        let decoded = decode_kbc(&encoded).unwrap();
        assert_eq!(decoded.omega.types.len(), omega.types.len());
        assert!(
            crate::verify::verify_module(&decoded.omega, u64::MAX).is_ok(),
            "128-bit scalars must survive the KBC roundtrip and verify"
        );
        let text = crate::text::emit_text(&decoded.omega);
        assert!(text.contains("i128"));
        assert!(text.contains("u128"));
    }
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

#[test]
fn kbc2_legacy_decode_unchanged() {
    let omega = demo_omega();
    let bytes = emit_kbc(&omega, u64::MAX).unwrap();
    assert_eq!(&bytes[..4], b"KBC2");
    assert_eq!(get_u16(&bytes, 4).unwrap(), 2);
    let decoded = decode_kbc(&bytes).unwrap();
    assert_eq!(decoded.omega, omega);
    assert!(crate::verify::verify_module(&decoded.omega, u64::MAX).is_ok());
}

#[test]
fn kbc3_roundtrip_all_ops_and_producer_reconstruction() {
    use crate::types::KirUnionVariant;

    let mut builder = KirBuilder::new("kbc3-all-ops");
    let i8_ty = builder.ty(KirType::I8);
    let i32_ty = builder.ty_i32();
    let i64_ty = builder.ty(KirType::I64);
    let u8_ty = builder.ty_u8();
    let bool_ty = builder.ty_bool();
    let f32_ty = builder.ty(KirType::F32);
    let f64_ty = builder.ty(KirType::F64);
    let usize_ty = builder.ty(KirType::Usize);
    let state_ty = builder.ty_state_mem();
    let result_ty = builder.ty(KirType::Result {
        ok: i32_ty,
        err: u8_ty,
    });
    let option_ty = builder.ty(KirType::Option(i32_ty));
    let slice_ty = builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    let slice_ptr_ty = builder.ty(KirType::Ptr {
        pointee: slice_ty,
        mutable: true,
    });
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
    let ptr_i32_mut = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: true,
    });
    let ptr_i32_ro = builder.ty(KirType::Ptr {
        pointee: i32_ty,
        mutable: false,
    });
    let struct_ty = builder.ty(KirType::Struct {
        name: "Pair".into(),
        fields: vec![i32_ty, i32_ty],
        size: 8,
        align: 4,
        offsets: vec![0, 4],
    });
    let struct_ptr_ty = builder.ty(KirType::Ptr {
        pointee: struct_ty,
        mutable: true,
    });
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
    let global_ptr_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });

    // helper(i32, i32) -> i32
    let helper_sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
    let ha = builder.alloc_value(i32_ty);
    let hb = builder.alloc_value(i32_ty);
    let hreg = builder.begin_region(vec![ha, hb]).unwrap();
    let hsum = builder.emit_add_exact(i32_ty, ha, hb).unwrap();
    builder.finish_region(hreg, vec![hsum]).unwrap();
    let helper_draft = builder.begin_lambda("helper", helper_sig, CallingConv::Kor);
    let helper = builder.finish_lambda(helper_draft, hreg);
    builder.add_rec_group(vec![helper]);

    // tailer(i32, i32) -> i32 : tail-calls helper (enclosing results match).
    let ta = builder.alloc_value(i32_ty);
    let tb = builder.alloc_value(i32_ty);
    let treg = builder.begin_region(vec![ta, tb]).unwrap();
    let tc = builder
        .emit_op(
            KirOp::TailCall {
                callee: helper,
                args: vec![ta, tb],
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    builder.finish_region(treg, vec![tc]).unwrap();
    let tailer_draft = builder.begin_lambda("tailer", helper_sig, CallingConv::Kor);
    let _tailer = builder.finish_lambda(tailer_draft, treg);

    let func_ptr_ty = builder.ty(KirType::Ptr {
        pointee: helper_sig,
        mutable: false,
    });
    let ext_sig = builder.ty_fn_sig(vec![i32_ty], vec![i32_ty]);
    let ext = builder.declare_extern("ext_fn", ext_sig, CallingConv::C);
    let aligned_delta = builder.add_delta_aligned("vtbl", vec![1, 2, 3, 4], 16, vec![(0, helper)]);
    let _plain_delta = builder.add_delta("plain_data", vec![9, 9, 9]);

    // main(state, ptr<slice>, slice) -> collected results
    let st0 = builder.alloc_value(state_ty);
    let sptr = builder.alloc_value(slice_ptr_ty);
    let slc = builder.alloc_value(slice_ty);
    let mreg = builder.begin_region(vec![st0, sptr, slc]).unwrap();
    let mut results: Vec<KirValId> = Vec::new();
    let mut st = st0;

    let stored = builder
        .emit_op(
            KirOp::MemStore {
                mem: st,
                ptr: sptr,
                value: slc,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let loaded = builder
        .emit_op(
            KirOp::MemLoad {
                mem: stored,
                ptr: sptr,
            },
            vec![slice_ty, state_ty],
        )
        .unwrap();
    results.push(loaded[0]);
    st = loaded[1];

    let c3 = builder.emit_const_int(i32_ty, 3).unwrap();
    results.push(c3);
    let c_i8 = builder.emit_const_int(i8_ty, -5).unwrap();
    results.push(c_i8);
    let c_big32 = builder.emit_const_int(i32_ty, 70_000).unwrap();
    results.push(c_big32);
    let c_i64 = builder.emit_const_int(i64_ty, 5_000_000_000).unwrap();
    results.push(c_i64);
    let c_huge = builder.emit_const_int(i64_ty, 1i128 << 70).unwrap();
    results.push(c_huge);
    let c_true = builder.emit_const_bool(true).unwrap();
    results.push(c_true);
    let c_f64 = builder.emit_const_float(f64_ty, 1.5f64.to_bits()).unwrap();
    results.push(c_f64);
    let c_f64b = builder.emit_const_float(f64_ty, 2.5f64.to_bits()).unwrap();
    results.push(c_f64b);
    let c_f32 = builder
        .emit_const_float(f32_ty, u64::from(0.5f32.to_bits()))
        .unwrap();
    results.push(c_f32);
    let c1u8 = builder.emit_const_int(u8_ty, 1).unwrap();
    results.push(c1u8);

    let binary_i32: Vec<KirOp> = vec![
        KirOp::AddExact(c_big32, c3),
        KirOp::SubExact(c_big32, c3),
        KirOp::MulExact(c_big32, c3),
        KirOp::DivExact(c_big32, c3),
        KirOp::RemExact(c_big32, c3),
        KirOp::AddWrap(c_big32, c3),
        KirOp::SubWrap(c_big32, c3),
        KirOp::MulWrap(c_big32, c3),
        KirOp::AddSat(c_big32, c3),
        KirOp::SubSat(c_big32, c3),
        KirOp::MulSat(c_big32, c3),
        KirOp::BitAnd(c_big32, c3),
        KirOp::BitOr(c_big32, c3),
        KirOp::BitXor(c_big32, c3),
        KirOp::ShlExact(c3, c3),
        KirOp::ShrExact(c_big32, c3),
    ];
    for op in binary_i32 {
        results.push(builder.emit_op(op, vec![i32_ty]).unwrap()[0]);
    }
    let checked_ops: Vec<KirOp> = vec![
        KirOp::AddChecked(c_big32, c3),
        KirOp::SubChecked(c_big32, c3),
        KirOp::MulChecked(c_big32, c3),
        KirOp::DivChecked(c_big32, c3),
    ];
    for op in checked_ops {
        results.push(builder.emit_op(op, vec![option_ty]).unwrap()[0]);
    }
    let cmps: Vec<KirOp> = vec![
        KirOp::CmpEq(c3, c_big32),
        KirOp::CmpNe(c3, c_big32),
        KirOp::CmpSlt(c3, c_big32),
        KirOp::CmpSle(c3, c_big32),
        KirOp::CmpSgt(c3, c_big32),
        KirOp::CmpSge(c3, c_big32),
    ];
    for op in cmps {
        results.push(builder.emit_op(op, vec![bool_ty]).unwrap()[0]);
    }
    results.push(builder.emit_op(KirOp::BitNot(c3), vec![i32_ty]).unwrap()[0]);

    let binary_f64: Vec<KirOp> = vec![
        KirOp::FAdd(c_f64, c_f64b),
        KirOp::FSub(c_f64, c_f64b),
        KirOp::FMul(c_f64, c_f64b),
        KirOp::FDiv(c_f64, c_f64b),
    ];
    for op in binary_f64 {
        results.push(builder.emit_op(op, vec![f64_ty]).unwrap()[0]);
    }
    results.push(builder.emit_op(KirOp::FNeg(c_f64), vec![f64_ty]).unwrap()[0]);
    let fcmps: Vec<KirOp> = vec![
        KirOp::FCmpEq(c_f64, c_f64b),
        KirOp::FCmpNe(c_f64, c_f64b),
        KirOp::FCmpLt(c_f64, c_f64b),
        KirOp::FCmpLe(c_f64, c_f64b),
        KirOp::FCmpGt(c_f64, c_f64b),
        KirOp::FCmpGe(c_f64, c_f64b),
    ];
    for op in fcmps {
        results.push(builder.emit_op(op, vec![bool_ty]).unwrap()[0]);
    }
    results.push(
        builder
            .emit_op(KirOp::FloatToI32Sat(c_f64), vec![i32_ty])
            .unwrap()[0],
    );
    results.push(
        builder
            .emit_op(
                KirOp::IntCast {
                    val: c_i64,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0],
    );

    let some = builder
        .emit_op(
            KirOp::OptionSome {
                val: c3,
                opt_ty: option_ty,
            },
            vec![option_ty],
        )
        .unwrap()[0];
    let none = builder
        .emit_op(KirOp::OptionNone { opt_ty: option_ty }, vec![option_ty])
        .unwrap()[0];
    let is_some = builder
        .emit_op(KirOp::OptionIsSome(some), vec![bool_ty])
        .unwrap()[0];
    let unwrapped = builder
        .emit_op(KirOp::OptionUnwrap(some), vec![i32_ty])
        .unwrap()[0];
    results.extend([some, none, is_some, unwrapped]);

    let ok = builder
        .emit_op(
            KirOp::ResultOk {
                ok_val: Some(c3),
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    let errv = builder
        .emit_op(
            KirOp::ResultErr {
                err_val: c1u8,
                result_ty,
            },
            vec![result_ty],
        )
        .unwrap()[0];
    let is_ok = builder
        .emit_op(KirOp::ResultIsOk(ok), vec![bool_ty])
        .unwrap()[0];
    let unw_ok = builder
        .emit_op(KirOp::ResultUnwrapOk(ok), vec![i32_ty])
        .unwrap()[0];
    let unw_err = builder
        .emit_op(KirOp::ResultUnwrapErr(ok), vec![u8_ty])
        .unwrap()[0];
    results.extend([ok, errv, is_ok, unw_ok, unw_err]);

    let slot = builder
        .emit_op(KirOp::StackSlot { elem_ty: i32_ty }, vec![ptr_i32_mut])
        .unwrap()[0];
    results.push(slot);
    st = builder
        .emit_op(
            KirOp::MemStore {
                mem: st,
                ptr: slot,
                value: c3,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let ld = builder
        .emit_op(
            KirOp::MemLoad { mem: st, ptr: slot },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    results.push(ld[0]);
    st = ld[1];
    st = builder
        .emit_op(
            KirOp::MemStoreUnaligned {
                mem: st,
                ptr: slot,
                value: c_big32,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let ldu = builder
        .emit_op(
            KirOp::MemLoadUnaligned { mem: st, ptr: slot },
            vec![i32_ty, state_ty],
        )
        .unwrap();
    results.push(ldu[0]);
    st = ldu[1];
    let slot2 = builder
        .emit_op(KirOp::StackSlot { elem_ty: i32_ty }, vec![ptr_i32_mut])
        .unwrap()[0];
    results.push(slot2);
    st = builder
        .emit_op(
            KirOp::MemCopy {
                mem: st,
                dst: slot2,
                src: slot,
            },
            vec![state_ty],
        )
        .unwrap()[0];

    let sslot = builder
        .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![struct_ptr_ty])
        .unwrap()[0];
    results.push(sslot);
    let fp0 = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: sslot,
                field_index: 0,
                byte_offset: 0,
            },
            vec![ptr_i32_mut],
        )
        .unwrap()[0];
    results.push(fp0);
    let fp1 = builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr: sslot,
                field_index: 1,
                byte_offset: 4,
            },
            vec![ptr_i32_mut],
        )
        .unwrap()[0];
    results.push(fp1);
    st = builder
        .emit_op(
            KirOp::MemStore {
                mem: st,
                ptr: fp0,
                value: c3,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let fld = builder
        .emit_op(KirOp::MemLoad { mem: st, ptr: fp0 }, vec![i32_ty, state_ty])
        .unwrap();
    results.push(fld[0]);
    st = fld[1];

    let aslot = builder
        .emit_op(KirOp::StackSlot { elem_ty: array_ty }, vec![array_ptr_ty])
        .unwrap()[0];
    results.push(aslot);
    let idx = builder.emit_const_int(usize_ty, 0).unwrap();
    results.push(idx);
    builder
        .emit_op(
            KirOp::BoundsCheck {
                index: idx,
                len: idx,
            },
            Vec::new(),
        )
        .unwrap();
    let len_c = builder.emit_const_int(usize_ty, 4).unwrap();
    results.push(len_c);
    st = builder
        .emit_op(
            KirOp::SliceBoundsCheck {
                start: idx,
                end: len_c,
                len: len_c,
                inclusive: false,
                state: st,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let ep = builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: aslot,
                index: idx,
                elem_stride: 4,
            },
            vec![ptr_i32_mut],
        )
        .unwrap()[0];
    results.push(ep);
    let slice_i32_ty = builder.ty(KirType::Slice {
        elem: i32_ty,
        mutable: false,
    });
    let sl2 = builder
        .emit_op(
            KirOp::SliceMake {
                ptr: ep,
                len: len_c,
                slice_ty: slice_i32_ty,
            },
            vec![slice_i32_ty],
        )
        .unwrap()[0];
    results.push(sl2);
    let u8_ptr_ro_ty = builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let sptr2 = builder
        .emit_op(KirOp::SlicePtr(slc), vec![u8_ptr_ro_ty])
        .unwrap()[0];
    results.push(sptr2);
    let slen = builder
        .emit_op(KirOp::SliceLen(slc), vec![usize_ty])
        .unwrap()[0];
    results.push(slen);

    let uslot = builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![union_ptr_ty])
        .unwrap()[0];
    results.push(uslot);
    let tagv = builder.emit_const_int(u8_ty, 2).unwrap();
    results.push(tagv);
    let tptr = builder
        .emit_op(KirOp::TagPtr { base_ptr: uslot }, vec![tag_ptr_ty])
        .unwrap()[0];
    results.push(tptr);
    st = builder
        .emit_op(
            KirOp::MemStore {
                mem: st,
                ptr: tptr,
                value: tagv,
            },
            vec![state_ty],
        )
        .unwrap()[0];
    let vfp = builder
        .emit_op(
            KirOp::VariantFieldPtr {
                base_ptr: uslot,
                variant_index: 2,
                field_index: 1,
                byte_offset: 8,
            },
            vec![ptr_i32_mut],
        )
        .unwrap()[0];
    results.push(vfp);
    st = builder
        .emit_op(
            KirOp::MemStore {
                mem: st,
                ptr: vfp,
                value: c3,
            },
            vec![state_ty],
        )
        .unwrap()[0];

    let cond = builder
        .emit_op(KirOp::CmpSlt(c3, c_big32), vec![bool_ty])
        .unwrap()[0];
    results.push(cond);
    let gx = builder.alloc_value(i32_ty);
    let greg = builder.begin_region(vec![gx]).unwrap();
    let gzero = builder.emit_const_int(i32_ty, 0).unwrap();
    let gneg = builder
        .emit_op(KirOp::SubWrap(gzero, gx), vec![i32_ty])
        .unwrap()[0];
    builder.finish_region(greg, vec![gneg]).unwrap();
    let ex = builder.alloc_value(i32_ty);
    let ereg = builder.begin_region(vec![ex]).unwrap();
    builder.finish_region(ereg, vec![ex]).unwrap();
    let gres = builder
        .emit_gamma(cond, vec![c3], vec![greg, ereg], vec![i32_ty])
        .unwrap();
    results.push(gres[0]);

    let t_one = builder.emit_const_int(i32_ty, 1).unwrap();
    results.push(t_one);
    let bn = builder.alloc_value(i32_ty);
    let ba = builder.alloc_value(i32_ty);
    let body = builder.begin_region(vec![bn, ba]).unwrap();
    let inc = builder
        .emit_op(KirOp::AddWrap(bn, t_one), vec![i32_ty])
        .unwrap()[0];
    let bcond = builder
        .emit_op(KirOp::CmpSlt(inc, c_big32), vec![bool_ty])
        .unwrap()[0];
    builder.finish_region(body, vec![inc, ba, bcond]).unwrap();
    let tres = builder
        .emit_theta(vec![c_big32, c3], body, 2, vec![i32_ty, i32_ty])
        .unwrap();
    results.extend(tres);

    let callr = builder
        .emit_call(helper, vec![c3, c_big32], vec![i32_ty])
        .unwrap();
    results.push(callr[0]);
    let fa = builder
        .emit_op(KirOp::FuncAddr { callee: helper }, vec![func_ptr_ty])
        .unwrap()[0];
    results.push(fa);
    let cir = builder
        .emit_op(
            KirOp::CallIndirect {
                sig: helper_sig,
                fn_ptr: fa,
                args: vec![c3, c_big32],
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    results.push(cir);
    let ext_r = builder
        .emit_op(
            KirOp::ExternCall {
                callee: ext,
                args: vec![c3],
            },
            vec![i32_ty],
        )
        .unwrap()[0];
    results.push(ext_r);
    let gda = builder
        .emit_op(
            KirOp::GlobalDataAddr {
                delta: aligned_delta,
            },
            vec![global_ptr_ty],
        )
        .unwrap()[0];
    results.push(gda);
    let pn = builder
        .emit_op(
            KirOp::PtrNull {
                ptr_ty: ptr_i32_mut,
            },
            vec![ptr_i32_mut],
        )
        .unwrap()[0];
    results.push(pn);
    let isn = builder
        .emit_op(KirOp::PtrIsNull(pn), vec![bool_ty])
        .unwrap()[0];
    results.push(isn);
    let pc = builder
        .emit_op(
            KirOp::PtrCast {
                ptr: slot,
                dst_ptr_ty: ptr_i32_ro,
            },
            vec![ptr_i32_ro],
        )
        .unwrap()[0];
    results.push(pc);

    st = builder
        .emit_op(KirOp::OpaqueBarrier(st), vec![state_ty])
        .unwrap()[0];
    builder.emit_op(KirOp::Consume(st), Vec::new()).unwrap();
    builder
        .emit_op(KirOp::Trap { code: 7 }, Vec::new())
        .unwrap();

    builder.finish_region(mreg, results.clone()).unwrap();
    let result_tys: Vec<crate::types::KirTypeId> = results
        .iter()
        .map(|value| builder.value_type(*value).unwrap())
        .collect();
    let main_sig = builder.ty_fn_sig(vec![state_ty, slice_ptr_ty, slice_ty], result_tys);
    let main_draft = builder.begin_lambda("main", main_sig, CallingConv::Kor);
    let _main = builder.finish_lambda(main_draft, mreg);

    let mut omega = builder.finish();
    omega.abi_version = KBC3_ABI_VERSION;

    let bytes3 = emit_kbc3(&omega, u64::MAX).unwrap();
    assert_eq!(&bytes3[..4], b"KBC3");
    assert_eq!(get_u16(&bytes3, 4).unwrap(), 3);
    let decoded3 = decode_kbc(&bytes3).unwrap();
    assert_eq!(decoded3.omega, omega);
    assert!(crate::verify::verify_module(&decoded3.omega, u64::MAX).is_ok());

    let mut omega2 = omega.clone();
    omega2.abi_version = KBC_ABI_VERSION;
    let bytes2 = emit_kbc(&omega2, u64::MAX).unwrap();
    assert_eq!(&bytes2[..4], b"KBC2");
    assert!(
        bytes3.len() < bytes2.len(),
        "KBC3 ({} B) must be smaller than KBC2 ({} B)",
        bytes3.len(),
        bytes2.len()
    );
    let decoded2 = decode_kbc(&bytes2).unwrap();
    assert_eq!(decoded2.omega, omega2);
    assert_eq!(
        crate::text::emit_text(&decoded3.omega),
        crate::text::emit_text(&decoded2.omega)
    );
}

#[test]
fn atomic_ops_kbc_roundtrip_and_verify() {
    fn build(ordering_load: u8, rmw_op: u8) -> Omega {
        let mut builder = KirBuilder::new("atomic-ops");
        let i32_ty = builder.ty_i32();
        let state_ty = builder.ty_state_mem();
        let ptr_ty = builder.ty(crate::types::KirType::Ptr {
            pointee: i32_ty,
            mutable: true,
        });
        let st0 = builder.alloc_value(state_ty);
        let p = builder.alloc_value(ptr_ty);
        let a = builder.alloc_value(i32_ty);
        let b = builder.alloc_value(i32_ty);
        let region = builder.begin_region(vec![st0, p, a, b]).unwrap();
        let r1 = builder
            .emit_op(
                KirOp::AtomicLoad {
                    state: st0,
                    ptr: p,
                    ordering: ordering_load,
                },
                vec![i32_ty, state_ty],
            )
            .unwrap();
        let st2 = builder
            .emit_op(
                KirOp::AtomicStore {
                    state: r1[1],
                    ptr: p,
                    value: a,
                    ordering: 2,
                },
                vec![state_ty],
            )
            .unwrap()[0];
        let r3 = builder
            .emit_op(
                KirOp::AtomicRmw {
                    state: st2,
                    ptr: p,
                    value: b,
                    op: rmw_op,
                    ordering: 4,
                },
                vec![i32_ty, state_ty],
            )
            .unwrap();
        let r4 = builder
            .emit_op(
                KirOp::AtomicCas {
                    state: r3[1],
                    ptr: p,
                    expected: a,
                    desired: b,
                    ordering: 3,
                },
                vec![i32_ty, state_ty],
            )
            .unwrap();
        let st5 = builder
            .emit_op(
                KirOp::AtomicFence {
                    state: r4[1],
                    ordering: 4,
                },
                vec![state_ty],
            )
            .unwrap()[0];
        builder
            .finish_region(region, vec![r1[0], r3[0], r4[0], st5])
            .unwrap();
        let sig = builder.ty_fn_sig(
            vec![state_ty, ptr_ty, i32_ty, i32_ty],
            vec![i32_ty, i32_ty, i32_ty, state_ty],
        );
        let draft = builder.begin_lambda("atomics", sig, CallingConv::Kor);
        builder.finish_lambda(draft, region);
        let mut omega = builder.finish();
        omega.abi_version = KBC3_ABI_VERSION;
        omega
    }

    let omega = build(1, 0);
    let bytes3 = emit_kbc3(&omega, u64::MAX).unwrap();
    assert_eq!(&bytes3[..4], b"KBC3");
    let decoded3 = decode_kbc(&bytes3).unwrap();
    assert_eq!(decoded3.omega, omega);
    assert!(crate::verify::verify_module(&decoded3.omega, u64::MAX).is_ok());

    let mut omega2 = omega.clone();
    omega2.abi_version = KBC_ABI_VERSION;
    let bytes2 = emit_kbc(&omega2, u64::MAX).unwrap();
    assert_eq!(&bytes2[..4], b"KBC2");
    let decoded2 = decode_kbc(&bytes2).unwrap();
    assert_eq!(decoded2.omega, omega2);

    // Rejected by the verifier: Release ordering on a load.
    let bad_load = build(2, 0);
    assert!(crate::verify::verify_module(&bad_load, u64::MAX).is_err());
    // Rejected by the verifier: rmw op out of range.
    let bad_rmw = build(1, 9);
    assert!(crate::verify::verify_module(&bad_rmw, u64::MAX).is_err());
}

/// WP10: tags 99..102 are appended above the pre-existing space, and the
/// wire tag is what the self-hosted emitter has to agree on, so it is pinned
/// byte-for-byte rather than inferred from a round-trip.
fn wire_tag_v2(op: &KirOp) -> u8 {
    let mut out = Vec::new();
    super::ops::write_op(&mut out, op);
    out[0]
}

fn wire_tag_v3(op: &KirOp) -> u8 {
    let mut out = Vec::new();
    super::ops::write_op_v3(&mut out, op);
    out[0]
}

#[test]
fn wp10_atomic_tags_are_appended_and_never_renumber_existing_ones() {
    let mut builder = KirBuilder::new("wp10-tags");
    let state_ty = builder.ty_state_mem();
    let st = builder.alloc_value(state_ty);

    // Tags 81..85 must stay bit-identical.
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicLoad {
            state: st,
            ptr: st,
            ordering: 0
        }),
        81
    );
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicStore {
            state: st,
            ptr: st,
            value: st,
            ordering: 0
        }),
        82
    );
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicRmw {
            state: st,
            ptr: st,
            value: st,
            op: 6,
            ordering: 0
        }),
        83
    );
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicCas {
            state: st,
            ptr: st,
            expected: st,
            desired: st,
            ordering: 0
        }),
        84
    );
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicFence {
            state: st,
            ordering: 4
        }),
        85
    );
    assert_eq!(wire_tag_v2(&KirOp::SimdReduce { vec: st, op: 0 }), 98);

    // The WP10 additions.
    assert_eq!(
        wire_tag_v2(&KirOp::AtomicCasWeak {
            state: st,
            ptr: st,
            expected: st,
            desired: st,
            ordering: 4
        }),
        99
    );
    assert_eq!(wire_tag_v2(&KirOp::CpuPause { state: st }), 100);
    assert_eq!(wire_tag_v2(&KirOp::ThreadYield { state: st }), 101);
    assert_eq!(wire_tag_v2(&KirOp::AtomicCompilerFence { state: st }), 102);

    // KBC2 and KBC3 must agree on every tag.
    for op in [
        KirOp::AtomicCasWeak {
            state: st,
            ptr: st,
            expected: st,
            desired: st,
            ordering: 4,
        },
        KirOp::CpuPause { state: st },
        KirOp::ThreadYield { state: st },
        KirOp::AtomicCompilerFence { state: st },
    ] {
        assert_eq!(wire_tag_v2(&op), wire_tag_v3(&op));
    }
}

#[test]
fn wp10_atomic_ops_kbc_roundtrip_and_verify() {
    fn build(rmw_op: u8, tail: &str) -> Omega {
        let mut builder = KirBuilder::new("wp10-atomic-ops");
        let i32_ty = builder.ty_i32();
        let state_ty = builder.ty_state_mem();
        let ptr_ty = builder.ty(crate::types::KirType::Ptr {
            pointee: i32_ty,
            mutable: true,
        });
        let st0 = builder.alloc_value(state_ty);
        let p = builder.alloc_value(ptr_ty);
        let a = builder.alloc_value(i32_ty);
        let b = builder.alloc_value(i32_ty);
        let region = builder.begin_region(vec![st0, p, a, b]).unwrap();
        let r1 = builder
            .emit_op(
                KirOp::AtomicRmw {
                    state: st0,
                    ptr: p,
                    value: a,
                    op: rmw_op,
                    ordering: 4,
                },
                vec![i32_ty, state_ty],
            )
            .unwrap();
        let r2 = builder
            .emit_op(
                KirOp::AtomicCasWeak {
                    state: r1[1],
                    ptr: p,
                    expected: a,
                    desired: b,
                    ordering: 4,
                },
                vec![i32_ty, state_ty],
            )
            .unwrap();
        let st3 = match tail {
            "pause" => builder
                .emit_op(KirOp::CpuPause { state: r2[1] }, vec![state_ty])
                .unwrap()[0],
            "yield" => builder
                .emit_op(KirOp::ThreadYield { state: r2[1] }, vec![state_ty])
                .unwrap()[0],
            "cfence" => builder
                .emit_op(KirOp::AtomicCompilerFence { state: r2[1] }, vec![state_ty])
                .unwrap()[0],
            "bad-order" => builder
                .emit_op(
                    KirOp::AtomicCasWeak {
                        state: r2[1],
                        ptr: p,
                        expected: a,
                        desired: b,
                        ordering: 5,
                    },
                    vec![i32_ty, state_ty],
                )
                .unwrap()[1],
            _ => r2[1],
        };
        builder
            .finish_region(region, vec![r1[0], r2[0], st3])
            .unwrap();
        let sig = builder.ty_fn_sig(
            vec![state_ty, ptr_ty, i32_ty, i32_ty],
            vec![i32_ty, i32_ty, state_ty],
        );
        let draft = builder.begin_lambda("wp10", sig, CallingConv::Kor);
        builder.finish_lambda(draft, region);
        let mut omega = builder.finish();
        omega.abi_version = KBC3_ABI_VERSION;
        omega
    }

    for rmw_op in [6u8, 7, 8] {
        for tail in ["", "pause", "yield", "cfence"] {
            let omega = build(rmw_op, tail);
            assert!(
                crate::verify::verify_module(&omega, u64::MAX).is_ok(),
                "verifier rejected rmw op {rmw_op} tail {tail}"
            );

            let bytes3 = emit_kbc3(&omega, u64::MAX).unwrap();
            assert_eq!(&bytes3[..4], b"KBC3");
            let decoded3 = decode_kbc(&bytes3).unwrap();
            assert_eq!(decoded3.omega, omega);
            assert!(crate::verify::verify_module(&decoded3.omega, u64::MAX).is_ok());

            let mut omega2 = omega.clone();
            omega2.abi_version = KBC_ABI_VERSION;
            let bytes2 = emit_kbc(&omega2, u64::MAX).unwrap();
            assert_eq!(&bytes2[..4], b"KBC2");
            let decoded2 = decode_kbc(&bytes2).unwrap();
            assert_eq!(decoded2.omega, omega2);

            assert_eq!(
                crate::text::emit_text(&decoded3.omega),
                crate::text::emit_text(&omega)
            );
            // The mnemonics are part of the contract the self-hosted
            // formatter has to agree with, so pin the spelling too.
            let text = crate::text::emit_text(&omega);
            assert!(
                text.contains(&format!("atomic.rmw{rmw_op}")),
                "text output missing atomic.rmw{rmw_op}: {text}"
            );
            assert!(
                text.contains("atomic.cas_weak"),
                "text output missing atomic.cas_weak: {text}"
            );
            let tail_mnemonic = match tail {
                "pause" => "cpu.pause",
                "yield" => "thread.yield",
                "cfence" => "atomic.compiler_fence",
                _ => "",
            };
            if !tail_mnemonic.is_empty() {
                assert!(
                    text.contains(tail_mnemonic),
                    "text output missing {tail_mnemonic}: {text}"
                );
            }
        }
    }

    // The extended domain stops at 8; 9 is still rejected.
    assert!(crate::verify::verify_module(&build(9, ""), u64::MAX).is_err());
    // A weak CAS keeps the strong form's ordering ceiling.
    assert!(crate::verify::verify_module(&build(6, "bad-order"), u64::MAX).is_err());
}

#[test]
fn simd_ops_kbc_roundtrip_and_verify() {
    fn build(mutate: &str) -> Omega {
        let mut builder = KirBuilder::new("simd-ops");
        let f32_ty = builder.ty(crate::types::KirType::F32);
        let u32_ty = builder.ty(crate::types::KirType::U32);
        let i32_ty = builder.ty_i32();
        let state_ty = builder.ty_state_mem();
        let simd_ty = builder.ty(crate::types::KirType::Simd {
            elem: f32_ty,
            lanes: 4,
        });
        let mask_ty = builder.ty(crate::types::KirType::Simd {
            elem: u32_ty,
            lanes: 4,
        });
        let bad_simd_ty = builder.ty(crate::types::KirType::Simd {
            elem: f32_ty,
            lanes: 3,
        });
        let i32x4_ty = builder.ty(crate::types::KirType::Simd {
            elem: i32_ty,
            lanes: 4,
        });
        let ptr_ty = builder.ty(crate::types::KirType::Ptr {
            pointee: simd_ty,
            mutable: true,
        });
        let st0 = builder.alloc_value(state_ty);
        let p = builder.alloc_value(ptr_ty);
        let a = builder.alloc_value(f32_ty);
        let region = builder.begin_region(vec![st0, p, a]).unwrap();
        let v1 = builder
            .emit_op(KirOp::SimdSplat { simd_ty, val: a }, vec![simd_ty])
            .unwrap()[0];
        let r2 = builder
            .emit_op(
                KirOp::SimdLoad {
                    state: st0,
                    ptr: p,
                    simd_ty,
                    aligned: true,
                },
                vec![simd_ty, state_ty],
            )
            .unwrap();
        let v3 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v1,
                    rhs: r2[0],
                    op: 0,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v4 = builder
            .emit_op(
                KirOp::SimdFma {
                    a: v3,
                    b: v1,
                    c: r2[0],
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v5 = builder
            .emit_op(KirOp::SimdUnary { vec: v4, op: 2 }, vec![simd_ty])
            .unwrap()[0];
        let v6 = builder
            .emit_op(KirOp::SimdUnary { vec: v5, op: 1 }, vec![simd_ty])
            .unwrap()[0];
        let v7 = builder
            .emit_op(KirOp::SimdUnary { vec: v6, op: 0 }, vec![simd_ty])
            .unwrap()[0];
        let v8 = builder
            .emit_op(KirOp::SimdUnary { vec: v7, op: 3 }, vec![simd_ty])
            .unwrap()[0];
        let v9 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v8,
                    rhs: v1,
                    op: 2,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v10 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v9,
                    rhs: v1,
                    op: 3,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v11 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v10,
                    rhs: r2[0],
                    op: 4,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v12 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v11,
                    rhs: r2[0],
                    op: 5,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v13 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v12,
                    rhs: r2[0],
                    op: 6,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v14 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v13,
                    rhs: r2[0],
                    op: 7,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v15 = builder
            .emit_op(
                KirOp::SimdBinary {
                    lhs: v14,
                    rhs: r2[0],
                    op: 8,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let m1 = builder
            .emit_op(
                KirOp::SimdCmp {
                    lhs: v15,
                    rhs: r2[0],
                    op: 0,
                },
                vec![mask_ty],
            )
            .unwrap()[0];
        let m2 = builder
            .emit_op(
                KirOp::SimdCmp {
                    lhs: v15,
                    rhs: r2[0],
                    op: 2,
                },
                vec![mask_ty],
            )
            .unwrap()[0];
        let v16 = builder
            .emit_op(
                KirOp::SimdSelect {
                    mask: m1,
                    on_true: v15,
                    on_false: r2[0],
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let (extract_lane, extract_ty) = if mutate == "lane_oob" {
            (4u8, f32_ty)
        } else {
            (2u8, f32_ty)
        };
        let s1 = builder
            .emit_op(
                KirOp::SimdExtract {
                    vec: v16,
                    lane: extract_lane,
                },
                vec![extract_ty],
            )
            .unwrap()[0];
        let v17 = builder
            .emit_op(
                KirOp::SimdReplace {
                    vec: v16,
                    val: a,
                    lane: 1,
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let v18 = builder
            .emit_op(
                KirOp::SimdShuffle {
                    lhs: v17,
                    rhs: r2[0],
                    mask_lo: u64::from_le_bytes([0, 5, 10, 15, 20, 21, 22, 23]),
                    mask_hi: u64::from_le_bytes([24, 25, 26, 27, 28, 29, 30, 31]),
                },
                vec![simd_ty],
            )
            .unwrap()[0];
        let bits = builder
            .emit_op(KirOp::SimdBitmask { vec: m2 }, vec![u32_ty])
            .unwrap()[0];
        let s2 = builder
            .emit_op(KirOp::SimdReduce { vec: v18, op: 0 }, vec![f32_ty])
            .unwrap()[0];
        let s3 = builder
            .emit_op(KirOp::SimdReduce { vec: v18, op: 1 }, vec![f32_ty])
            .unwrap()[0];
        let s4 = builder
            .emit_op(KirOp::SimdReduce { vec: v18, op: 2 }, vec![f32_ty])
            .unwrap()[0];
        let st2 = builder
            .emit_op(
                KirOp::SimdStore {
                    state: r2[1],
                    ptr: p,
                    vec: v18,
                    aligned: true,
                },
                vec![state_ty],
            )
            .unwrap()[0];
        // Mutation hooks for verifier rejection cases.
        if mutate == "bad_combo" {
            let _ = builder
                .emit_op(
                    KirOp::SimdSplat {
                        simd_ty: bad_simd_ty,
                        val: a,
                    },
                    vec![bad_simd_ty],
                )
                .unwrap();
        }
        if mutate == "int_sqrt" {
            let iv = builder.emit_const_int(i32_ty, 3).unwrap();
            let ivec = builder
                .emit_op(
                    KirOp::SimdSplat {
                        simd_ty: i32x4_ty,
                        val: iv,
                    },
                    vec![i32x4_ty],
                )
                .unwrap()[0];
            let _ = builder
                .emit_op(KirOp::SimdUnary { vec: ivec, op: 2 }, vec![i32x4_ty])
                .unwrap();
        }
        builder
            .finish_region(region, vec![s1, s2, s3, s4, bits, st2])
            .unwrap();
        let sig = builder.ty_fn_sig(
            vec![state_ty, ptr_ty, f32_ty],
            vec![f32_ty, f32_ty, f32_ty, f32_ty, u32_ty, state_ty],
        );
        let draft = builder.begin_lambda("simd", sig, CallingConv::Kor);
        builder.finish_lambda(draft, region);
        let mut omega = builder.finish();
        omega.abi_version = KBC3_ABI_VERSION;
        omega
    }

    let omega = build("");
    let bytes3 = emit_kbc3(&omega, u64::MAX).unwrap();
    assert_eq!(&bytes3[..4], b"KBC3");
    let decoded3 = decode_kbc(&bytes3).unwrap();
    assert_eq!(decoded3.omega, omega);
    assert!(crate::verify::verify_module(&decoded3.omega, u64::MAX).is_ok());

    let mut omega2 = omega.clone();
    omega2.abi_version = KBC_ABI_VERSION;
    let bytes2 = emit_kbc(&omega2, u64::MAX).unwrap();
    assert_eq!(&bytes2[..4], b"KBC2");
    let decoded2 = decode_kbc(&bytes2).unwrap();
    assert_eq!(decoded2.omega, omega2);

    // Rejected: invalid (elem, lanes) combination.
    assert!(crate::verify::verify_module(&build("bad_combo"), u64::MAX).is_err());
    // Rejected: extract lane out of bounds.
    assert!(crate::verify::verify_module(&build("lane_oob"), u64::MAX).is_err());
    // Rejected: sqrt is float-only (int vector result type also mismatched).
    assert!(crate::verify::verify_module(&build("int_sqrt"), u64::MAX).is_err());
}

#[test]
fn kbc_codec_rejects_oversized_counts_without_oom() {
    let mut reader = super::codec::Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(super::codec::read_id_list(&mut reader).is_err());
    let mut reader = super::codec::Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(super::codec::read_node_id_list(&mut reader).is_err());
    // uleb32 encoding of ((16_777_217 << 1) | 1) consecutive run
    let mut encoded = Vec::new();
    super::codec::write_uleb32(&mut encoded, ((16 * 1024 * 1024 + 1) << 1) | 1);
    super::codec::write_uleb32(&mut encoded, 0);
    let mut reader = super::codec::Reader::new(&encoded);
    assert!(super::codec::read_u32_list_v3(&mut reader).is_err());
    // Non-consecutive v3 list claiming more elements than bytes remain
    let mut encoded = Vec::new();
    super::codec::write_uleb32(&mut encoded, 100 << 1);
    let mut reader = super::codec::Reader::new(&encoded);
    assert!(super::codec::read_u32_list_v3(&mut reader).is_err());
}

#[test]
fn kbc_codec_rejects_offset_overflow_in_getters() {
    let bytes = [0u8; 16];
    assert!(super::codec::get_u16(&bytes, usize::MAX).is_err());
    assert!(super::codec::get_u32(&bytes, usize::MAX - 2).is_err());
    assert!(super::codec::get_u64(&bytes, usize::MAX - 4).is_err());
}

#[test]
fn validate_omega_refs_catches_option_and_tail_call_oob() {
    let mut builder = KirBuilder::new("oob_refs");
    let i32_ty = builder.ty_i32();
    let sig = builder.ty_fn_sig(vec![], vec![i32_ty]);
    let region = builder.begin_region(vec![]).unwrap();
    let val = builder.emit_const_int(i32_ty, 1).unwrap();
    builder.finish_region(region, vec![val]).unwrap();
    let main = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(main, region);
    let mut omega = builder.finish();
    assert!(super::validate_omega_refs(&omega).is_ok());

    let bogus_ty = kor_base::Idx::from_usize(999).unwrap();
    omega.types.alloc(KirType::Option(bogus_ty));
    assert!(super::validate_omega_refs(&omega).is_err());

    let mut omega2 = {
        let mut b = KirBuilder::new("oob_op_ty");
        let i32_ty = b.ty_i32();
        let sig = b.ty_fn_sig(vec![], vec![i32_ty]);
        let r = b.begin_region(vec![]).unwrap();
        let v = b.emit_const_int(i32_ty, 1).unwrap();
        b.finish_region(r, vec![v]).unwrap();
        let m = b.begin_lambda("main", sig, CallingConv::Kor);
        b.finish_lambda(m, r);
        b.finish()
    };
    let bogus_fn = kor_base::Idx::from_usize(999).unwrap();
    let node_id = omega2.regions[region].nodes[0];
    omega2.nodes[node_id].op = KirOp::FuncAddr { callee: bogus_fn };
    assert!(super::validate_omega_refs(&omega2).is_err());

    let mut omega3 = {
        let mut b = KirBuilder::new("oob_const_ty");
        let i32_ty = b.ty_i32();
        let sig = b.ty_fn_sig(vec![], vec![i32_ty]);
        let r = b.begin_region(vec![]).unwrap();
        let v = b.emit_const_int(i32_ty, 1).unwrap();
        b.finish_region(r, vec![v]).unwrap();
        let m = b.begin_lambda("main", sig, CallingConv::Kor);
        b.finish_lambda(m, r);
        b.finish()
    };
    let node_id3 = omega3.regions[region].nodes[0];
    omega3.nodes[node_id3].op = KirOp::ConstInt {
        ty: bogus_ty,
        value: 0,
    };
    assert!(super::validate_omega_refs(&omega3).is_err());
}
