//! KBC2 opcode encoding and decoding.

use crate::ir::KirOp;

use super::KbcError;
use super::codec::{
    Reader, checked_cap, read_const_int_v3, read_id_list, read_id_list_v3, read_idx, read_idx_v3,
    read_opt_id_v3, read_optional_idx, read_u32_list_v3, write_const_int_v3, write_i128,
    write_id_list, write_id_list_v3, write_opt_id_v3, write_optional_idx, write_u8, write_u16,
    write_u32, write_u32_list_v3, write_u64, write_uleb32, write_uleb64,
};

pub(super) fn write_op(output: &mut Vec<u8>, op: &KirOp) {
    let tag: u8 = match op {
        KirOp::ConstInt { .. } => 0,
        KirOp::ConstBool(_) => 1,
        KirOp::ConstFloat { .. } => 2,
        KirOp::AddExact(..) => 3,
        KirOp::SubExact(..) => 4,
        KirOp::MulExact(..) => 5,
        KirOp::AddWrap(..) => 6,
        KirOp::SubWrap(..) => 7,
        KirOp::MulWrap(..) => 8,
        KirOp::AddSat(..) => 9,
        KirOp::SubSat(..) => 10,
        KirOp::MulSat(..) => 11,
        KirOp::CmpEq(..) => 12,
        KirOp::CmpNe(..) => 13,
        KirOp::CmpSlt(..) => 14,
        KirOp::CmpSle(..) => 15,
        KirOp::CmpSgt(..) => 16,
        KirOp::CmpSge(..) => 17,
        KirOp::Gamma { .. } => 18,
        KirOp::Theta { .. } => 19,
        KirOp::Call { .. } => 20,
        KirOp::StackSlot { .. } => 21,
        KirOp::MemLoad { .. } => 22,
        KirOp::MemStore { .. } => 23,
        KirOp::MemCopy { .. } => 75,
        KirOp::Consume(_) => 24,
        KirOp::OpaqueBarrier(_) => 25,
        KirOp::Trap { .. } => 26,
        KirOp::FieldPtr { .. } => 27,
        KirOp::DivExact(..) => 28,
        KirOp::RemExact(..) => 29,
        KirOp::ResultOk { .. } => 30,
        KirOp::ResultErr { .. } => 31,
        KirOp::ResultIsOk(_) => 32,
        KirOp::ResultUnwrapOk(_) => 33,
        KirOp::ResultUnwrapErr(_) => 34,
        KirOp::OptionSome { .. } => 35,
        KirOp::OptionNone { .. } => 36,
        KirOp::OptionIsSome(_) => 37,
        KirOp::OptionUnwrap(_) => 38,
        KirOp::AddChecked(..) => 39,
        KirOp::SubChecked(..) => 40,
        KirOp::MulChecked(..) => 41,
        KirOp::DivChecked(..) => 42,
        KirOp::ElemPtr { .. } => 43,
        KirOp::BoundsCheck { .. } => 44,
        KirOp::SliceMake { .. } => 45,
        KirOp::SlicePtr(_) => 46,
        KirOp::SliceLen(_) => 47,
        KirOp::FAdd(..) => 48,
        KirOp::FSub(..) => 49,
        KirOp::FMul(..) => 50,
        KirOp::FDiv(..) => 51,
        KirOp::FNeg(_) => 52,
        KirOp::FCmpEq(..) => 53,
        KirOp::FCmpNe(..) => 54,
        KirOp::FCmpLt(..) => 55,
        KirOp::FCmpLe(..) => 56,
        KirOp::FCmpGt(..) => 57,
        KirOp::FCmpGe(..) => 58,
        KirOp::FloatToI32Sat(_) => 59,
        KirOp::TagPtr { .. } => 60,
        KirOp::VariantFieldPtr { .. } => 61,
        KirOp::ExternCall { .. } => 62,
        KirOp::GlobalDataAddr { .. } => 63,
        KirOp::PtrNull { .. } => 64,
        KirOp::PtrIsNull(_) => 65,
        KirOp::PtrCast { .. } => 66,
        KirOp::IntCast { .. } => 67,
        KirOp::BitAnd(..) => 68,
        KirOp::BitOr(..) => 69,
        KirOp::BitXor(..) => 70,
        KirOp::BitNot(_) => 71,
        KirOp::ShlExact(..) => 72,
        KirOp::ShrExact(..) => 73,
        KirOp::SliceBoundsCheck { .. } => 74,
        KirOp::MemLoadUnaligned { .. } => 76,
        KirOp::MemStoreUnaligned { .. } => 77,
        KirOp::FuncAddr { .. } => 78,
        KirOp::CallIndirect { .. } => 79,
        KirOp::TailCall { .. } => 80,
        KirOp::AtomicLoad { .. } => 81,
        KirOp::AtomicStore { .. } => 82,
        KirOp::AtomicRmw { .. } => 83,
        KirOp::AtomicCas { .. } => 84,
        KirOp::AtomicFence { .. } => 85,
        KirOp::SimdSplat { .. } => 86,
        KirOp::SimdLoad { .. } => 87,
        KirOp::SimdStore { .. } => 88,
        KirOp::SimdUnary { .. } => 89,
        KirOp::SimdBinary { .. } => 90,
        KirOp::SimdFma { .. } => 91,
        KirOp::SimdCmp { .. } => 92,
        KirOp::SimdSelect { .. } => 93,
        KirOp::SimdExtract { .. } => 94,
        KirOp::SimdReplace { .. } => 95,
        KirOp::SimdShuffle { .. } => 96,
        KirOp::SimdBitmask { .. } => 97,
        KirOp::SimdReduce { .. } => 98,
        KirOp::AtomicCasWeak { .. } => 99,
        KirOp::CpuPause { .. } => 100,
        KirOp::ThreadYield { .. } => 101,
        KirOp::AtomicCompilerFence { .. } => 102,
    };
    write_u8(output, tag);
    match op {
        KirOp::ConstInt { ty, value } => {
            write_u32(output, ty.raw_u32());
            write_i128(output, *value);
        }
        KirOp::ConstBool(value) => write_u8(output, u8::from(*value)),
        KirOp::ConstFloat { ty, bits } => {
            write_u32(output, ty.raw_u32());
            write_u64(output, *bits);
        }
        KirOp::AddExact(a, b)
        | KirOp::SubExact(a, b)
        | KirOp::MulExact(a, b)
        | KirOp::DivExact(a, b)
        | KirOp::RemExact(a, b)
        | KirOp::AddWrap(a, b)
        | KirOp::SubWrap(a, b)
        | KirOp::MulWrap(a, b)
        | KirOp::AddSat(a, b)
        | KirOp::SubSat(a, b)
        | KirOp::MulSat(a, b)
        | KirOp::BitAnd(a, b)
        | KirOp::BitOr(a, b)
        | KirOp::BitXor(a, b)
        | KirOp::ShlExact(a, b)
        | KirOp::ShrExact(a, b)
        | KirOp::CmpEq(a, b)
        | KirOp::CmpNe(a, b)
        | KirOp::CmpSlt(a, b)
        | KirOp::CmpSle(a, b)
        | KirOp::CmpSgt(a, b)
        | KirOp::CmpSge(a, b) => {
            write_u32(output, a.raw_u32());
            write_u32(output, b.raw_u32());
        }
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => {
            write_u32(output, cond.raw_u32());
            write_id_list(output, inputs);
            write_u32(output, branches.len() as u32);
            for branch in branches {
                write_u32(output, branch.raw_u32());
            }
        }
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => {
            write_id_list(output, init_args);
            write_u32(output, body.raw_u32());
            write_u32(output, *continue_cond_idx as u32);
        }
        KirOp::Call { callee, args } => {
            write_u32(output, callee.raw_u32());
            write_id_list(output, args);
        }
        KirOp::StackSlot { elem_ty } => write_u32(output, elem_ty.raw_u32()),
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => {
            write_u32(output, base_ptr.raw_u32());
            write_u32(output, *field_index);
            write_u32(output, *byte_offset);
        }
        KirOp::ExternCall { callee, args } => {
            write_u32(output, callee.raw_u32());
            write_id_list(output, args);
        }
        KirOp::GlobalDataAddr { delta } => write_u32(output, delta.raw_u32()),
        KirOp::PtrNull { ptr_ty } => write_u32(output, ptr_ty.raw_u32()),
        KirOp::PtrIsNull(value) => write_u32(output, value.raw_u32()),
        KirOp::PtrCast { ptr, dst_ptr_ty } => {
            write_u32(output, ptr.raw_u32());
            write_u32(output, dst_ptr_ty.raw_u32());
        }
        KirOp::IntCast { val, dst_ty } => {
            write_u32(output, val.raw_u32());
            write_u32(output, dst_ty.raw_u32());
        }
        KirOp::TagPtr { base_ptr } => write_u32(output, base_ptr.raw_u32()),
        KirOp::VariantFieldPtr {
            base_ptr,
            variant_index,
            field_index,
            byte_offset,
        } => {
            write_u32(output, base_ptr.raw_u32());
            write_u32(output, *variant_index);
            write_u32(output, *field_index);
            write_u32(output, *byte_offset);
        }
        KirOp::MemLoad { mem, ptr } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
        }
        KirOp::MemStore { mem, ptr, value } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, value.raw_u32());
        }
        KirOp::MemLoadUnaligned { mem, ptr } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
        }
        KirOp::MemStoreUnaligned { mem, ptr, value } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, value.raw_u32());
        }
        KirOp::FuncAddr { callee } => write_u32(output, callee.raw_u32()),
        KirOp::CallIndirect { sig, fn_ptr, args } => {
            write_u32(output, sig.raw_u32());
            write_u32(output, fn_ptr.raw_u32());
            write_id_list(output, args);
        }
        KirOp::TailCall { callee, args } => {
            write_u32(output, callee.raw_u32());
            write_id_list(output, args);
        }
        KirOp::AtomicLoad {
            state,
            ptr,
            ordering,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicStore {
            state,
            ptr,
            value,
            ordering,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, value.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicRmw {
            state,
            ptr,
            value,
            op,
            ordering,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, value.raw_u32());
            write_u8(output, *op);
            write_u8(output, *ordering);
        }
        KirOp::AtomicCas {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, expected.raw_u32());
            write_u32(output, desired.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicFence { state, ordering } => {
            write_u32(output, state.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicCasWeak {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, expected.raw_u32());
            write_u32(output, desired.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::CpuPause { state }
        | KirOp::ThreadYield { state }
        | KirOp::AtomicCompilerFence { state } => {
            write_u32(output, state.raw_u32());
        }
        KirOp::SimdSplat { simd_ty, val } => {
            write_u32(output, simd_ty.raw_u32());
            write_u32(output, val.raw_u32());
        }
        KirOp::SimdLoad {
            state,
            ptr,
            simd_ty,
            aligned,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, simd_ty.raw_u32());
            write_u8(output, u8::from(*aligned));
        }
        KirOp::SimdStore {
            state,
            ptr,
            vec,
            aligned,
        } => {
            write_u32(output, state.raw_u32());
            write_u32(output, ptr.raw_u32());
            write_u32(output, vec.raw_u32());
            write_u8(output, u8::from(*aligned));
        }
        KirOp::SimdUnary { vec, op } => {
            write_u32(output, vec.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdBinary { lhs, rhs, op } => {
            write_u32(output, lhs.raw_u32());
            write_u32(output, rhs.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdFma { a, b, c } => {
            write_u32(output, a.raw_u32());
            write_u32(output, b.raw_u32());
            write_u32(output, c.raw_u32());
        }
        KirOp::SimdCmp { lhs, rhs, op } => {
            write_u32(output, lhs.raw_u32());
            write_u32(output, rhs.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdSelect {
            mask,
            on_true,
            on_false,
        } => {
            write_u32(output, mask.raw_u32());
            write_u32(output, on_true.raw_u32());
            write_u32(output, on_false.raw_u32());
        }
        KirOp::SimdExtract { vec, lane } => {
            write_u32(output, vec.raw_u32());
            write_u8(output, *lane);
        }
        KirOp::SimdReplace { vec, val, lane } => {
            write_u32(output, vec.raw_u32());
            write_u32(output, val.raw_u32());
            write_u8(output, *lane);
        }
        KirOp::SimdShuffle {
            lhs,
            rhs,
            mask_lo,
            mask_hi,
        } => {
            write_u32(output, lhs.raw_u32());
            write_u32(output, rhs.raw_u32());
            write_u64(output, *mask_lo);
            write_u64(output, *mask_hi);
        }
        KirOp::SimdBitmask { vec } => {
            write_u32(output, vec.raw_u32());
        }
        KirOp::SimdReduce { vec, op } => {
            write_u32(output, vec.raw_u32());
            write_u8(output, *op);
        }
        KirOp::MemCopy { mem, dst, src } => {
            write_u32(output, mem.raw_u32());
            write_u32(output, dst.raw_u32());
            write_u32(output, src.raw_u32());
        }
        KirOp::Consume(value) | KirOp::OpaqueBarrier(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::ResultOk { ok_val, result_ty } => {
            write_optional_idx(output, *ok_val);
            write_u32(output, result_ty.raw_u32());
        }
        KirOp::ResultErr { err_val, result_ty } => {
            write_u32(output, err_val.raw_u32());
            write_u32(output, result_ty.raw_u32());
        }
        KirOp::ResultIsOk(value) | KirOp::ResultUnwrapOk(value) | KirOp::ResultUnwrapErr(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::OptionSome { val, opt_ty } => {
            write_u32(output, val.raw_u32());
            write_u32(output, opt_ty.raw_u32());
        }
        KirOp::OptionNone { opt_ty } => write_u32(output, opt_ty.raw_u32()),
        KirOp::OptionIsSome(value) | KirOp::OptionUnwrap(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::AddChecked(a, b)
        | KirOp::SubChecked(a, b)
        | KirOp::MulChecked(a, b)
        | KirOp::DivChecked(a, b) => {
            write_u32(output, a.raw_u32());
            write_u32(output, b.raw_u32());
        }
        KirOp::ElemPtr {
            base_ptr,
            index,
            elem_stride,
        } => {
            write_u32(output, base_ptr.raw_u32());
            write_u32(output, index.raw_u32());
            write_u32(output, *elem_stride);
        }
        KirOp::BoundsCheck { index, len } => {
            write_u32(output, index.raw_u32());
            write_u32(output, len.raw_u32());
        }
        KirOp::SliceBoundsCheck {
            start,
            end,
            len,
            inclusive,
            state,
        } => {
            write_u32(output, start.raw_u32());
            write_u32(output, end.raw_u32());
            write_u32(output, len.raw_u32());
            write_u8(output, u8::from(*inclusive));
            write_u32(output, state.raw_u32());
        }
        KirOp::SliceMake { ptr, len, slice_ty } => {
            write_u32(output, ptr.raw_u32());
            write_u32(output, len.raw_u32());
            write_u32(output, slice_ty.raw_u32());
        }
        KirOp::SlicePtr(value) | KirOp::SliceLen(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::FAdd(a, b)
        | KirOp::FSub(a, b)
        | KirOp::FMul(a, b)
        | KirOp::FDiv(a, b)
        | KirOp::FCmpEq(a, b)
        | KirOp::FCmpNe(a, b)
        | KirOp::FCmpLt(a, b)
        | KirOp::FCmpLe(a, b)
        | KirOp::FCmpGt(a, b)
        | KirOp::FCmpGe(a, b) => {
            write_u32(output, a.raw_u32());
            write_u32(output, b.raw_u32());
        }
        KirOp::FNeg(value) | KirOp::FloatToI32Sat(value) | KirOp::BitNot(value) => {
            write_u32(output, value.raw_u32());
        }
        KirOp::Trap { code } => write_u16(output, *code),
    }
}

pub(super) fn read_op(reader: &mut Reader<'_>) -> Result<KirOp, KbcError> {
    Ok(match reader.u8()? {
        0 => KirOp::ConstInt {
            ty: read_idx(reader)?,
            value: reader.i128()?,
        },
        1 => KirOp::ConstBool(reader.u8()? != 0),
        2 => KirOp::ConstFloat {
            ty: read_idx(reader)?,
            bits: reader.u64()?,
        },
        3 => KirOp::AddExact(read_idx(reader)?, read_idx(reader)?),
        4 => KirOp::SubExact(read_idx(reader)?, read_idx(reader)?),
        5 => KirOp::MulExact(read_idx(reader)?, read_idx(reader)?),
        6 => KirOp::AddWrap(read_idx(reader)?, read_idx(reader)?),
        7 => KirOp::SubWrap(read_idx(reader)?, read_idx(reader)?),
        8 => KirOp::MulWrap(read_idx(reader)?, read_idx(reader)?),
        9 => KirOp::AddSat(read_idx(reader)?, read_idx(reader)?),
        10 => KirOp::SubSat(read_idx(reader)?, read_idx(reader)?),
        11 => KirOp::MulSat(read_idx(reader)?, read_idx(reader)?),
        12 => KirOp::CmpEq(read_idx(reader)?, read_idx(reader)?),
        13 => KirOp::CmpNe(read_idx(reader)?, read_idx(reader)?),
        14 => KirOp::CmpSlt(read_idx(reader)?, read_idx(reader)?),
        15 => KirOp::CmpSle(read_idx(reader)?, read_idx(reader)?),
        16 => KirOp::CmpSgt(read_idx(reader)?, read_idx(reader)?),
        17 => KirOp::CmpSge(read_idx(reader)?, read_idx(reader)?),
        18 => {
            let cond = read_idx(reader)?;
            let inputs = read_id_list(reader)?;
            let count = checked_cap(
                reader.u32()? as usize,
                4,
                reader.remaining(),
                "gamma branches",
            )?;
            let mut branches = Vec::with_capacity(count);
            for _ in 0..count {
                branches.push(read_idx(reader)?);
            }
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            }
        }
        19 => KirOp::Theta {
            init_args: read_id_list(reader)?,
            body: read_idx(reader)?,
            continue_cond_idx: reader.u32()? as usize,
        },
        20 => KirOp::Call {
            callee: read_idx(reader)?,
            args: read_id_list(reader)?,
        },
        21 => KirOp::StackSlot {
            elem_ty: read_idx(reader)?,
        },
        22 => KirOp::MemLoad {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
        },
        23 => KirOp::MemStore {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
            value: read_idx(reader)?,
        },
        75 => KirOp::MemCopy {
            mem: read_idx(reader)?,
            dst: read_idx(reader)?,
            src: read_idx(reader)?,
        },
        24 => KirOp::Consume(read_idx(reader)?),
        25 => KirOp::OpaqueBarrier(read_idx(reader)?),
        26 => KirOp::Trap {
            code: reader.u16()?,
        },
        27 => KirOp::FieldPtr {
            base_ptr: read_idx(reader)?,
            field_index: reader.u32()?,
            byte_offset: reader.u32()?,
        },
        28 => KirOp::DivExact(read_idx(reader)?, read_idx(reader)?),
        29 => KirOp::RemExact(read_idx(reader)?, read_idx(reader)?),
        30 => KirOp::ResultOk {
            ok_val: read_optional_idx(reader)?,
            result_ty: read_idx(reader)?,
        },
        31 => KirOp::ResultErr {
            err_val: read_idx(reader)?,
            result_ty: read_idx(reader)?,
        },
        32 => KirOp::ResultIsOk(read_idx(reader)?),
        33 => KirOp::ResultUnwrapOk(read_idx(reader)?),
        34 => KirOp::ResultUnwrapErr(read_idx(reader)?),
        35 => KirOp::OptionSome {
            val: read_idx(reader)?,
            opt_ty: read_idx(reader)?,
        },
        36 => KirOp::OptionNone {
            opt_ty: read_idx(reader)?,
        },
        37 => KirOp::OptionIsSome(read_idx(reader)?),
        38 => KirOp::OptionUnwrap(read_idx(reader)?),
        39 => KirOp::AddChecked(read_idx(reader)?, read_idx(reader)?),
        40 => KirOp::SubChecked(read_idx(reader)?, read_idx(reader)?),
        41 => KirOp::MulChecked(read_idx(reader)?, read_idx(reader)?),
        42 => KirOp::DivChecked(read_idx(reader)?, read_idx(reader)?),
        43 => KirOp::ElemPtr {
            base_ptr: read_idx(reader)?,
            index: read_idx(reader)?,
            elem_stride: reader.u32()?,
        },
        44 => KirOp::BoundsCheck {
            index: read_idx(reader)?,
            len: read_idx(reader)?,
        },
        45 => KirOp::SliceMake {
            ptr: read_idx(reader)?,
            len: read_idx(reader)?,
            slice_ty: read_idx(reader)?,
        },
        46 => KirOp::SlicePtr(read_idx(reader)?),
        47 => KirOp::SliceLen(read_idx(reader)?),
        48 => KirOp::FAdd(read_idx(reader)?, read_idx(reader)?),
        49 => KirOp::FSub(read_idx(reader)?, read_idx(reader)?),
        50 => KirOp::FMul(read_idx(reader)?, read_idx(reader)?),
        51 => KirOp::FDiv(read_idx(reader)?, read_idx(reader)?),
        52 => KirOp::FNeg(read_idx(reader)?),
        53 => KirOp::FCmpEq(read_idx(reader)?, read_idx(reader)?),
        54 => KirOp::FCmpNe(read_idx(reader)?, read_idx(reader)?),
        55 => KirOp::FCmpLt(read_idx(reader)?, read_idx(reader)?),
        56 => KirOp::FCmpLe(read_idx(reader)?, read_idx(reader)?),
        57 => KirOp::FCmpGt(read_idx(reader)?, read_idx(reader)?),
        58 => KirOp::FCmpGe(read_idx(reader)?, read_idx(reader)?),
        59 => KirOp::FloatToI32Sat(read_idx(reader)?),
        60 => KirOp::TagPtr {
            base_ptr: read_idx(reader)?,
        },
        61 => KirOp::VariantFieldPtr {
            base_ptr: read_idx(reader)?,
            variant_index: reader.u32()?,
            field_index: reader.u32()?,
            byte_offset: reader.u32()?,
        },
        62 => KirOp::ExternCall {
            callee: read_idx(reader)?,
            args: read_id_list(reader)?,
        },
        63 => KirOp::GlobalDataAddr {
            delta: read_idx(reader)?,
        },
        64 => KirOp::PtrNull {
            ptr_ty: read_idx(reader)?,
        },
        65 => KirOp::PtrIsNull(read_idx(reader)?),
        66 => KirOp::PtrCast {
            ptr: read_idx(reader)?,
            dst_ptr_ty: read_idx(reader)?,
        },
        67 => KirOp::IntCast {
            val: read_idx(reader)?,
            dst_ty: read_idx(reader)?,
        },
        68 => KirOp::BitAnd(read_idx(reader)?, read_idx(reader)?),
        69 => KirOp::BitOr(read_idx(reader)?, read_idx(reader)?),
        70 => KirOp::BitXor(read_idx(reader)?, read_idx(reader)?),
        71 => KirOp::BitNot(read_idx(reader)?),
        72 => KirOp::ShlExact(read_idx(reader)?, read_idx(reader)?),
        73 => KirOp::ShrExact(read_idx(reader)?, read_idx(reader)?),
        74 => KirOp::SliceBoundsCheck {
            start: read_idx(reader)?,
            end: read_idx(reader)?,
            len: read_idx(reader)?,
            inclusive: reader.u8()? != 0,
            state: read_idx(reader)?,
        },
        76 => KirOp::MemLoadUnaligned {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
        },
        77 => KirOp::MemStoreUnaligned {
            mem: read_idx(reader)?,
            ptr: read_idx(reader)?,
            value: read_idx(reader)?,
        },
        78 => KirOp::FuncAddr {
            callee: read_idx(reader)?,
        },
        79 => KirOp::CallIndirect {
            sig: read_idx(reader)?,
            fn_ptr: read_idx(reader)?,
            args: read_id_list(reader)?,
        },
        80 => KirOp::TailCall {
            callee: read_idx(reader)?,
            args: read_id_list(reader)?,
        },
        81 => KirOp::AtomicLoad {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            ordering: reader.u8()?,
        },
        82 => KirOp::AtomicStore {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            value: read_idx(reader)?,
            ordering: reader.u8()?,
        },
        83 => KirOp::AtomicRmw {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            value: read_idx(reader)?,
            op: reader.u8()?,
            ordering: reader.u8()?,
        },
        84 => KirOp::AtomicCas {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            expected: read_idx(reader)?,
            desired: read_idx(reader)?,
            ordering: reader.u8()?,
        },
        85 => KirOp::AtomicFence {
            state: read_idx(reader)?,
            ordering: reader.u8()?,
        },
        86 => KirOp::SimdSplat {
            simd_ty: read_idx(reader)?,
            val: read_idx(reader)?,
        },
        87 => KirOp::SimdLoad {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            simd_ty: read_idx(reader)?,
            aligned: reader.u8()? != 0,
        },
        88 => KirOp::SimdStore {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            vec: read_idx(reader)?,
            aligned: reader.u8()? != 0,
        },
        89 => KirOp::SimdUnary {
            vec: read_idx(reader)?,
            op: reader.u8()?,
        },
        90 => KirOp::SimdBinary {
            lhs: read_idx(reader)?,
            rhs: read_idx(reader)?,
            op: reader.u8()?,
        },
        91 => KirOp::SimdFma {
            a: read_idx(reader)?,
            b: read_idx(reader)?,
            c: read_idx(reader)?,
        },
        92 => KirOp::SimdCmp {
            lhs: read_idx(reader)?,
            rhs: read_idx(reader)?,
            op: reader.u8()?,
        },
        93 => KirOp::SimdSelect {
            mask: read_idx(reader)?,
            on_true: read_idx(reader)?,
            on_false: read_idx(reader)?,
        },
        94 => KirOp::SimdExtract {
            vec: read_idx(reader)?,
            lane: reader.u8()?,
        },
        95 => KirOp::SimdReplace {
            vec: read_idx(reader)?,
            val: read_idx(reader)?,
            lane: reader.u8()?,
        },
        96 => KirOp::SimdShuffle {
            lhs: read_idx(reader)?,
            rhs: read_idx(reader)?,
            mask_lo: reader.u64()?,
            mask_hi: reader.u64()?,
        },
        97 => KirOp::SimdBitmask {
            vec: read_idx(reader)?,
        },
        98 => KirOp::SimdReduce {
            vec: read_idx(reader)?,
            op: reader.u8()?,
        },
        99 => KirOp::AtomicCasWeak {
            state: read_idx(reader)?,
            ptr: read_idx(reader)?,
            expected: read_idx(reader)?,
            desired: read_idx(reader)?,
            ordering: reader.u8()?,
        },
        100 => KirOp::CpuPause {
            state: read_idx(reader)?,
        },
        101 => KirOp::ThreadYield {
            state: read_idx(reader)?,
        },
        102 => KirOp::AtomicCompilerFence {
            state: read_idx(reader)?,
        },
        _ => return Err(KbcError::MalformedHeader("invalid opcode tag".into())),
    })
}

pub(super) fn write_op_v3(output: &mut Vec<u8>, op: &KirOp) {
    let tag: u8 = match op {
        KirOp::ConstInt { .. } => 0,
        KirOp::ConstBool(_) => 1,
        KirOp::ConstFloat { .. } => 2,
        KirOp::AddExact(..) => 3,
        KirOp::SubExact(..) => 4,
        KirOp::MulExact(..) => 5,
        KirOp::AddWrap(..) => 6,
        KirOp::SubWrap(..) => 7,
        KirOp::MulWrap(..) => 8,
        KirOp::AddSat(..) => 9,
        KirOp::SubSat(..) => 10,
        KirOp::MulSat(..) => 11,
        KirOp::CmpEq(..) => 12,
        KirOp::CmpNe(..) => 13,
        KirOp::CmpSlt(..) => 14,
        KirOp::CmpSle(..) => 15,
        KirOp::CmpSgt(..) => 16,
        KirOp::CmpSge(..) => 17,
        KirOp::Gamma { .. } => 18,
        KirOp::Theta { .. } => 19,
        KirOp::Call { .. } => 20,
        KirOp::StackSlot { .. } => 21,
        KirOp::MemLoad { .. } => 22,
        KirOp::MemStore { .. } => 23,
        KirOp::MemCopy { .. } => 75,
        KirOp::Consume(_) => 24,
        KirOp::OpaqueBarrier(_) => 25,
        KirOp::Trap { .. } => 26,
        KirOp::FieldPtr { .. } => 27,
        KirOp::DivExact(..) => 28,
        KirOp::RemExact(..) => 29,
        KirOp::ResultOk { .. } => 30,
        KirOp::ResultErr { .. } => 31,
        KirOp::ResultIsOk(_) => 32,
        KirOp::ResultUnwrapOk(_) => 33,
        KirOp::ResultUnwrapErr(_) => 34,
        KirOp::OptionSome { .. } => 35,
        KirOp::OptionNone { .. } => 36,
        KirOp::OptionIsSome(_) => 37,
        KirOp::OptionUnwrap(_) => 38,
        KirOp::AddChecked(..) => 39,
        KirOp::SubChecked(..) => 40,
        KirOp::MulChecked(..) => 41,
        KirOp::DivChecked(..) => 42,
        KirOp::ElemPtr { .. } => 43,
        KirOp::BoundsCheck { .. } => 44,
        KirOp::SliceMake { .. } => 45,
        KirOp::SlicePtr(_) => 46,
        KirOp::SliceLen(_) => 47,
        KirOp::FAdd(..) => 48,
        KirOp::FSub(..) => 49,
        KirOp::FMul(..) => 50,
        KirOp::FDiv(..) => 51,
        KirOp::FNeg(_) => 52,
        KirOp::FCmpEq(..) => 53,
        KirOp::FCmpNe(..) => 54,
        KirOp::FCmpLt(..) => 55,
        KirOp::FCmpLe(..) => 56,
        KirOp::FCmpGt(..) => 57,
        KirOp::FCmpGe(..) => 58,
        KirOp::FloatToI32Sat(_) => 59,
        KirOp::TagPtr { .. } => 60,
        KirOp::VariantFieldPtr { .. } => 61,
        KirOp::ExternCall { .. } => 62,
        KirOp::GlobalDataAddr { .. } => 63,
        KirOp::PtrNull { .. } => 64,
        KirOp::PtrIsNull(_) => 65,
        KirOp::PtrCast { .. } => 66,
        KirOp::IntCast { .. } => 67,
        KirOp::BitAnd(..) => 68,
        KirOp::BitOr(..) => 69,
        KirOp::BitXor(..) => 70,
        KirOp::BitNot(_) => 71,
        KirOp::ShlExact(..) => 72,
        KirOp::ShrExact(..) => 73,
        KirOp::SliceBoundsCheck { .. } => 74,
        KirOp::MemLoadUnaligned { .. } => 76,
        KirOp::MemStoreUnaligned { .. } => 77,
        KirOp::FuncAddr { .. } => 78,
        KirOp::CallIndirect { .. } => 79,
        KirOp::TailCall { .. } => 80,
        KirOp::AtomicLoad { .. } => 81,
        KirOp::AtomicStore { .. } => 82,
        KirOp::AtomicRmw { .. } => 83,
        KirOp::AtomicCas { .. } => 84,
        KirOp::AtomicFence { .. } => 85,
        KirOp::SimdSplat { .. } => 86,
        KirOp::SimdLoad { .. } => 87,
        KirOp::SimdStore { .. } => 88,
        KirOp::SimdUnary { .. } => 89,
        KirOp::SimdBinary { .. } => 90,
        KirOp::SimdFma { .. } => 91,
        KirOp::SimdCmp { .. } => 92,
        KirOp::SimdSelect { .. } => 93,
        KirOp::SimdExtract { .. } => 94,
        KirOp::SimdReplace { .. } => 95,
        KirOp::SimdShuffle { .. } => 96,
        KirOp::SimdBitmask { .. } => 97,
        KirOp::SimdReduce { .. } => 98,
        KirOp::AtomicCasWeak { .. } => 99,
        KirOp::CpuPause { .. } => 100,
        KirOp::ThreadYield { .. } => 101,
        KirOp::AtomicCompilerFence { .. } => 102,
    };
    write_u8(output, tag);
    match op {
        KirOp::ConstInt { ty, value } => {
            write_uleb32(output, ty.raw_u32());
            write_const_int_v3(output, *value);
        }
        KirOp::ConstBool(value) => write_u8(output, u8::from(*value)),
        KirOp::ConstFloat { ty, bits } => {
            write_uleb32(output, ty.raw_u32());
            write_u64(output, *bits);
        }
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => {
            write_uleb32(output, cond.raw_u32());
            write_id_list_v3(output, inputs);
            let raw: Vec<u32> = branches.iter().map(|branch| branch.raw_u32()).collect();
            write_u32_list_v3(output, &raw);
        }
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => {
            write_id_list_v3(output, init_args);
            write_uleb32(output, body.raw_u32());
            write_uleb32(output, *continue_cond_idx as u32);
        }
        KirOp::Call { callee, args } => {
            write_uleb32(output, callee.raw_u32());
            write_id_list_v3(output, args);
        }
        KirOp::ExternCall { callee, args } => {
            write_uleb32(output, callee.raw_u32());
            write_id_list_v3(output, args);
        }
        KirOp::TailCall { callee, args } => {
            write_uleb32(output, callee.raw_u32());
            write_id_list_v3(output, args);
        }
        KirOp::AtomicLoad {
            state,
            ptr,
            ordering,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicStore {
            state,
            ptr,
            value,
            ordering,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, value.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicRmw {
            state,
            ptr,
            value,
            op,
            ordering,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, value.raw_u32());
            write_u8(output, *op);
            write_u8(output, *ordering);
        }
        KirOp::AtomicCas {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, expected.raw_u32());
            write_uleb32(output, desired.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicFence { state, ordering } => {
            write_uleb32(output, state.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::AtomicCasWeak {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, expected.raw_u32());
            write_uleb32(output, desired.raw_u32());
            write_u8(output, *ordering);
        }
        KirOp::CpuPause { state }
        | KirOp::ThreadYield { state }
        | KirOp::AtomicCompilerFence { state } => {
            write_uleb32(output, state.raw_u32());
        }
        KirOp::SimdSplat { simd_ty, val } => {
            write_uleb32(output, simd_ty.raw_u32());
            write_uleb32(output, val.raw_u32());
        }
        KirOp::SimdLoad {
            state,
            ptr,
            simd_ty,
            aligned,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, simd_ty.raw_u32());
            write_u8(output, u8::from(*aligned));
        }
        KirOp::SimdStore {
            state,
            ptr,
            vec,
            aligned,
        } => {
            write_uleb32(output, state.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, vec.raw_u32());
            write_u8(output, u8::from(*aligned));
        }
        KirOp::SimdUnary { vec, op } => {
            write_uleb32(output, vec.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdBinary { lhs, rhs, op } => {
            write_uleb32(output, lhs.raw_u32());
            write_uleb32(output, rhs.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdFma { a, b, c } => {
            write_uleb32(output, a.raw_u32());
            write_uleb32(output, b.raw_u32());
            write_uleb32(output, c.raw_u32());
        }
        KirOp::SimdCmp { lhs, rhs, op } => {
            write_uleb32(output, lhs.raw_u32());
            write_uleb32(output, rhs.raw_u32());
            write_u8(output, *op);
        }
        KirOp::SimdSelect {
            mask,
            on_true,
            on_false,
        } => {
            write_uleb32(output, mask.raw_u32());
            write_uleb32(output, on_true.raw_u32());
            write_uleb32(output, on_false.raw_u32());
        }
        KirOp::SimdExtract { vec, lane } => {
            write_uleb32(output, vec.raw_u32());
            write_u8(output, *lane);
        }
        KirOp::SimdReplace { vec, val, lane } => {
            write_uleb32(output, vec.raw_u32());
            write_uleb32(output, val.raw_u32());
            write_u8(output, *lane);
        }
        KirOp::SimdShuffle {
            lhs,
            rhs,
            mask_lo,
            mask_hi,
        } => {
            write_uleb32(output, lhs.raw_u32());
            write_uleb32(output, rhs.raw_u32());
            write_uleb64(output, *mask_lo);
            write_uleb64(output, *mask_hi);
        }
        KirOp::SimdBitmask { vec } => {
            write_uleb32(output, vec.raw_u32());
        }
        KirOp::SimdReduce { vec, op } => {
            write_uleb32(output, vec.raw_u32());
            write_u8(output, *op);
        }
        KirOp::CallIndirect { sig, fn_ptr, args } => {
            write_uleb32(output, sig.raw_u32());
            write_uleb32(output, fn_ptr.raw_u32());
            write_id_list_v3(output, args);
        }
        KirOp::Trap { code } => write_uleb32(output, u32::from(*code)),
        KirOp::ResultOk { ok_val, result_ty } => {
            write_opt_id_v3(output, *ok_val);
            write_uleb32(output, result_ty.raw_u32());
        }
        KirOp::ResultErr { err_val, result_ty } => {
            write_uleb32(output, err_val.raw_u32());
            write_uleb32(output, result_ty.raw_u32());
        }
        KirOp::SliceBoundsCheck {
            start,
            end,
            len,
            inclusive,
            state,
        } => {
            write_uleb32(output, start.raw_u32());
            write_uleb32(output, end.raw_u32());
            write_uleb32(output, len.raw_u32());
            write_u8(output, u8::from(*inclusive));
            write_uleb32(output, state.raw_u32());
        }
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => {
            write_uleb32(output, base_ptr.raw_u32());
            write_uleb32(output, *field_index);
            write_uleb32(output, *byte_offset);
        }
        KirOp::VariantFieldPtr {
            base_ptr,
            variant_index,
            field_index,
            byte_offset,
        } => {
            write_uleb32(output, base_ptr.raw_u32());
            write_uleb32(output, *variant_index);
            write_uleb32(output, *field_index);
            write_uleb32(output, *byte_offset);
        }
        KirOp::ElemPtr {
            base_ptr,
            index,
            elem_stride,
        } => {
            write_uleb32(output, base_ptr.raw_u32());
            write_uleb32(output, index.raw_u32());
            write_uleb32(output, *elem_stride);
        }
        KirOp::MemStore { mem, ptr, value } | KirOp::MemStoreUnaligned { mem, ptr, value } => {
            write_uleb32(output, mem.raw_u32());
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, value.raw_u32());
        }
        KirOp::SliceMake { ptr, len, slice_ty } => {
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, len.raw_u32());
            write_uleb32(output, slice_ty.raw_u32());
        }
        KirOp::MemCopy { mem, dst, src } => {
            write_uleb32(output, mem.raw_u32());
            write_uleb32(output, dst.raw_u32());
            write_uleb32(output, src.raw_u32());
        }
        KirOp::AddExact(a, b)
        | KirOp::SubExact(a, b)
        | KirOp::MulExact(a, b)
        | KirOp::DivExact(a, b)
        | KirOp::RemExact(a, b)
        | KirOp::AddWrap(a, b)
        | KirOp::SubWrap(a, b)
        | KirOp::MulWrap(a, b)
        | KirOp::AddSat(a, b)
        | KirOp::SubSat(a, b)
        | KirOp::MulSat(a, b)
        | KirOp::BitAnd(a, b)
        | KirOp::BitOr(a, b)
        | KirOp::BitXor(a, b)
        | KirOp::ShlExact(a, b)
        | KirOp::ShrExact(a, b)
        | KirOp::CmpEq(a, b)
        | KirOp::CmpNe(a, b)
        | KirOp::CmpSlt(a, b)
        | KirOp::CmpSle(a, b)
        | KirOp::CmpSgt(a, b)
        | KirOp::CmpSge(a, b)
        | KirOp::AddChecked(a, b)
        | KirOp::SubChecked(a, b)
        | KirOp::MulChecked(a, b)
        | KirOp::DivChecked(a, b)
        | KirOp::BoundsCheck { index: a, len: b }
        | KirOp::FAdd(a, b)
        | KirOp::FSub(a, b)
        | KirOp::FMul(a, b)
        | KirOp::FDiv(a, b)
        | KirOp::FCmpEq(a, b)
        | KirOp::FCmpNe(a, b)
        | KirOp::FCmpLt(a, b)
        | KirOp::FCmpLe(a, b)
        | KirOp::FCmpGt(a, b)
        | KirOp::FCmpGe(a, b)
        | KirOp::MemLoad { mem: a, ptr: b }
        | KirOp::MemLoadUnaligned { mem: a, ptr: b } => {
            write_uleb32(output, a.raw_u32());
            write_uleb32(output, b.raw_u32());
        }
        KirOp::StackSlot { elem_ty } => {
            write_uleb32(output, elem_ty.raw_u32());
        }
        KirOp::GlobalDataAddr { delta } => {
            write_uleb32(output, delta.raw_u32());
        }
        KirOp::PtrNull { ptr_ty } => {
            write_uleb32(output, ptr_ty.raw_u32());
        }
        KirOp::OptionNone { opt_ty } => {
            write_uleb32(output, opt_ty.raw_u32());
        }
        KirOp::FuncAddr { callee } => {
            write_uleb32(output, callee.raw_u32());
        }
        KirOp::Consume(value)
        | KirOp::OpaqueBarrier(value)
        | KirOp::PtrIsNull(value)
        | KirOp::ResultIsOk(value)
        | KirOp::ResultUnwrapOk(value)
        | KirOp::ResultUnwrapErr(value)
        | KirOp::OptionIsSome(value)
        | KirOp::OptionUnwrap(value)
        | KirOp::SlicePtr(value)
        | KirOp::SliceLen(value)
        | KirOp::FNeg(value)
        | KirOp::FloatToI32Sat(value)
        | KirOp::BitNot(value)
        | KirOp::TagPtr { base_ptr: value } => {
            write_uleb32(output, value.raw_u32());
        }
        KirOp::PtrCast { ptr, dst_ptr_ty } => {
            write_uleb32(output, ptr.raw_u32());
            write_uleb32(output, dst_ptr_ty.raw_u32());
        }
        KirOp::IntCast { val, dst_ty } => {
            write_uleb32(output, val.raw_u32());
            write_uleb32(output, dst_ty.raw_u32());
        }
        KirOp::OptionSome { val, opt_ty } => {
            write_uleb32(output, val.raw_u32());
            write_uleb32(output, opt_ty.raw_u32());
        }
    }
}

pub(super) fn read_op_v3(reader: &mut Reader<'_>) -> Result<KirOp, KbcError> {
    Ok(match reader.u8()? {
        0 => KirOp::ConstInt {
            ty: read_idx_v3(reader)?,
            value: read_const_int_v3(reader)?,
        },
        1 => KirOp::ConstBool(reader.u8()? != 0),
        2 => KirOp::ConstFloat {
            ty: read_idx_v3(reader)?,
            bits: reader.u64()?,
        },
        3 => KirOp::AddExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        4 => KirOp::SubExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        5 => KirOp::MulExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        6 => KirOp::AddWrap(read_idx_v3(reader)?, read_idx_v3(reader)?),
        7 => KirOp::SubWrap(read_idx_v3(reader)?, read_idx_v3(reader)?),
        8 => KirOp::MulWrap(read_idx_v3(reader)?, read_idx_v3(reader)?),
        9 => KirOp::AddSat(read_idx_v3(reader)?, read_idx_v3(reader)?),
        10 => KirOp::SubSat(read_idx_v3(reader)?, read_idx_v3(reader)?),
        11 => KirOp::MulSat(read_idx_v3(reader)?, read_idx_v3(reader)?),
        12 => KirOp::CmpEq(read_idx_v3(reader)?, read_idx_v3(reader)?),
        13 => KirOp::CmpNe(read_idx_v3(reader)?, read_idx_v3(reader)?),
        14 => KirOp::CmpSlt(read_idx_v3(reader)?, read_idx_v3(reader)?),
        15 => KirOp::CmpSle(read_idx_v3(reader)?, read_idx_v3(reader)?),
        16 => KirOp::CmpSgt(read_idx_v3(reader)?, read_idx_v3(reader)?),
        17 => KirOp::CmpSge(read_idx_v3(reader)?, read_idx_v3(reader)?),
        18 => {
            let cond = read_idx_v3(reader)?;
            let inputs = read_id_list_v3(reader)?;
            let mut branches = Vec::new();
            for raw in read_u32_list_v3(reader)? {
                branches.push(
                    kor_base::Idx::from_usize(raw as usize)
                        .ok_or_else(|| KbcError::MalformedHeader("invalid arena index".into()))?,
                );
            }
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            }
        }
        19 => KirOp::Theta {
            init_args: read_id_list_v3(reader)?,
            body: read_idx_v3(reader)?,
            continue_cond_idx: reader.uleb32()? as usize,
        },
        20 => KirOp::Call {
            callee: read_idx_v3(reader)?,
            args: read_id_list_v3(reader)?,
        },
        21 => KirOp::StackSlot {
            elem_ty: read_idx_v3(reader)?,
        },
        22 => KirOp::MemLoad {
            mem: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
        },
        23 => KirOp::MemStore {
            mem: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            value: read_idx_v3(reader)?,
        },
        75 => KirOp::MemCopy {
            mem: read_idx_v3(reader)?,
            dst: read_idx_v3(reader)?,
            src: read_idx_v3(reader)?,
        },
        24 => KirOp::Consume(read_idx_v3(reader)?),
        25 => KirOp::OpaqueBarrier(read_idx_v3(reader)?),
        26 => KirOp::Trap {
            code: u16::try_from(reader.uleb32()?)
                .map_err(|_| KbcError::MalformedHeader("trap code out of range".into()))?,
        },
        27 => KirOp::FieldPtr {
            base_ptr: read_idx_v3(reader)?,
            field_index: reader.uleb32()?,
            byte_offset: reader.uleb32()?,
        },
        28 => KirOp::DivExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        29 => KirOp::RemExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        30 => KirOp::ResultOk {
            ok_val: read_opt_id_v3(reader)?,
            result_ty: read_idx_v3(reader)?,
        },
        31 => KirOp::ResultErr {
            err_val: read_idx_v3(reader)?,
            result_ty: read_idx_v3(reader)?,
        },
        32 => KirOp::ResultIsOk(read_idx_v3(reader)?),
        33 => KirOp::ResultUnwrapOk(read_idx_v3(reader)?),
        34 => KirOp::ResultUnwrapErr(read_idx_v3(reader)?),
        35 => KirOp::OptionSome {
            val: read_idx_v3(reader)?,
            opt_ty: read_idx_v3(reader)?,
        },
        36 => KirOp::OptionNone {
            opt_ty: read_idx_v3(reader)?,
        },
        37 => KirOp::OptionIsSome(read_idx_v3(reader)?),
        38 => KirOp::OptionUnwrap(read_idx_v3(reader)?),
        39 => KirOp::AddChecked(read_idx_v3(reader)?, read_idx_v3(reader)?),
        40 => KirOp::SubChecked(read_idx_v3(reader)?, read_idx_v3(reader)?),
        41 => KirOp::MulChecked(read_idx_v3(reader)?, read_idx_v3(reader)?),
        42 => KirOp::DivChecked(read_idx_v3(reader)?, read_idx_v3(reader)?),
        43 => KirOp::ElemPtr {
            base_ptr: read_idx_v3(reader)?,
            index: read_idx_v3(reader)?,
            elem_stride: reader.uleb32()?,
        },
        44 => KirOp::BoundsCheck {
            index: read_idx_v3(reader)?,
            len: read_idx_v3(reader)?,
        },
        45 => KirOp::SliceMake {
            ptr: read_idx_v3(reader)?,
            len: read_idx_v3(reader)?,
            slice_ty: read_idx_v3(reader)?,
        },
        46 => KirOp::SlicePtr(read_idx_v3(reader)?),
        47 => KirOp::SliceLen(read_idx_v3(reader)?),
        48 => KirOp::FAdd(read_idx_v3(reader)?, read_idx_v3(reader)?),
        49 => KirOp::FSub(read_idx_v3(reader)?, read_idx_v3(reader)?),
        50 => KirOp::FMul(read_idx_v3(reader)?, read_idx_v3(reader)?),
        51 => KirOp::FDiv(read_idx_v3(reader)?, read_idx_v3(reader)?),
        52 => KirOp::FNeg(read_idx_v3(reader)?),
        53 => KirOp::FCmpEq(read_idx_v3(reader)?, read_idx_v3(reader)?),
        54 => KirOp::FCmpNe(read_idx_v3(reader)?, read_idx_v3(reader)?),
        55 => KirOp::FCmpLt(read_idx_v3(reader)?, read_idx_v3(reader)?),
        56 => KirOp::FCmpLe(read_idx_v3(reader)?, read_idx_v3(reader)?),
        57 => KirOp::FCmpGt(read_idx_v3(reader)?, read_idx_v3(reader)?),
        58 => KirOp::FCmpGe(read_idx_v3(reader)?, read_idx_v3(reader)?),
        59 => KirOp::FloatToI32Sat(read_idx_v3(reader)?),
        60 => KirOp::TagPtr {
            base_ptr: read_idx_v3(reader)?,
        },
        61 => KirOp::VariantFieldPtr {
            base_ptr: read_idx_v3(reader)?,
            variant_index: reader.uleb32()?,
            field_index: reader.uleb32()?,
            byte_offset: reader.uleb32()?,
        },
        62 => KirOp::ExternCall {
            callee: read_idx_v3(reader)?,
            args: read_id_list_v3(reader)?,
        },
        63 => KirOp::GlobalDataAddr {
            delta: read_idx_v3(reader)?,
        },
        64 => KirOp::PtrNull {
            ptr_ty: read_idx_v3(reader)?,
        },
        65 => KirOp::PtrIsNull(read_idx_v3(reader)?),
        66 => KirOp::PtrCast {
            ptr: read_idx_v3(reader)?,
            dst_ptr_ty: read_idx_v3(reader)?,
        },
        67 => KirOp::IntCast {
            val: read_idx_v3(reader)?,
            dst_ty: read_idx_v3(reader)?,
        },
        68 => KirOp::BitAnd(read_idx_v3(reader)?, read_idx_v3(reader)?),
        69 => KirOp::BitOr(read_idx_v3(reader)?, read_idx_v3(reader)?),
        70 => KirOp::BitXor(read_idx_v3(reader)?, read_idx_v3(reader)?),
        71 => KirOp::BitNot(read_idx_v3(reader)?),
        72 => KirOp::ShlExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        73 => KirOp::ShrExact(read_idx_v3(reader)?, read_idx_v3(reader)?),
        74 => KirOp::SliceBoundsCheck {
            start: read_idx_v3(reader)?,
            end: read_idx_v3(reader)?,
            len: read_idx_v3(reader)?,
            inclusive: reader.u8()? != 0,
            state: read_idx_v3(reader)?,
        },
        76 => KirOp::MemLoadUnaligned {
            mem: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
        },
        77 => KirOp::MemStoreUnaligned {
            mem: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            value: read_idx_v3(reader)?,
        },
        78 => KirOp::FuncAddr {
            callee: read_idx_v3(reader)?,
        },
        79 => KirOp::CallIndirect {
            sig: read_idx_v3(reader)?,
            fn_ptr: read_idx_v3(reader)?,
            args: read_id_list_v3(reader)?,
        },
        80 => KirOp::TailCall {
            callee: read_idx_v3(reader)?,
            args: read_id_list_v3(reader)?,
        },
        81 => KirOp::AtomicLoad {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            ordering: reader.u8()?,
        },
        82 => KirOp::AtomicStore {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            value: read_idx_v3(reader)?,
            ordering: reader.u8()?,
        },
        83 => KirOp::AtomicRmw {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            value: read_idx_v3(reader)?,
            op: reader.u8()?,
            ordering: reader.u8()?,
        },
        84 => KirOp::AtomicCas {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            expected: read_idx_v3(reader)?,
            desired: read_idx_v3(reader)?,
            ordering: reader.u8()?,
        },
        85 => KirOp::AtomicFence {
            state: read_idx_v3(reader)?,
            ordering: reader.u8()?,
        },
        86 => KirOp::SimdSplat {
            simd_ty: read_idx_v3(reader)?,
            val: read_idx_v3(reader)?,
        },
        87 => KirOp::SimdLoad {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            simd_ty: read_idx_v3(reader)?,
            aligned: reader.u8()? != 0,
        },
        88 => KirOp::SimdStore {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            vec: read_idx_v3(reader)?,
            aligned: reader.u8()? != 0,
        },
        89 => KirOp::SimdUnary {
            vec: read_idx_v3(reader)?,
            op: reader.u8()?,
        },
        90 => KirOp::SimdBinary {
            lhs: read_idx_v3(reader)?,
            rhs: read_idx_v3(reader)?,
            op: reader.u8()?,
        },
        91 => KirOp::SimdFma {
            a: read_idx_v3(reader)?,
            b: read_idx_v3(reader)?,
            c: read_idx_v3(reader)?,
        },
        92 => KirOp::SimdCmp {
            lhs: read_idx_v3(reader)?,
            rhs: read_idx_v3(reader)?,
            op: reader.u8()?,
        },
        93 => KirOp::SimdSelect {
            mask: read_idx_v3(reader)?,
            on_true: read_idx_v3(reader)?,
            on_false: read_idx_v3(reader)?,
        },
        94 => KirOp::SimdExtract {
            vec: read_idx_v3(reader)?,
            lane: reader.u8()?,
        },
        95 => KirOp::SimdReplace {
            vec: read_idx_v3(reader)?,
            val: read_idx_v3(reader)?,
            lane: reader.u8()?,
        },
        96 => KirOp::SimdShuffle {
            lhs: read_idx_v3(reader)?,
            rhs: read_idx_v3(reader)?,
            mask_lo: reader.uleb64()?,
            mask_hi: reader.uleb64()?,
        },
        97 => KirOp::SimdBitmask {
            vec: read_idx_v3(reader)?,
        },
        98 => KirOp::SimdReduce {
            vec: read_idx_v3(reader)?,
            op: reader.u8()?,
        },
        99 => KirOp::AtomicCasWeak {
            state: read_idx_v3(reader)?,
            ptr: read_idx_v3(reader)?,
            expected: read_idx_v3(reader)?,
            desired: read_idx_v3(reader)?,
            ordering: reader.u8()?,
        },
        100 => KirOp::CpuPause {
            state: read_idx_v3(reader)?,
        },
        101 => KirOp::ThreadYield {
            state: read_idx_v3(reader)?,
        },
        102 => KirOp::AtomicCompilerFence {
            state: read_idx_v3(reader)?,
        },
        _ => return Err(KbcError::MalformedHeader("invalid opcode tag".into())),
    })
}
