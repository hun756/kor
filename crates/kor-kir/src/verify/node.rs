//! Per-opcode typing checks for the RVSDG verifier.
//!
//! [`check_node`] is a dispatcher only: it builds the [`NodeCheckCtx`] for one
//! node and routes every [`KirOp`] variant to the single opcode-family module
//! that owns it. The match stays exhaustive so that adding a variant for a new
//! dialect (RFC-0014) fails the build until it is assigned a family.

use super::ctx::NodeCheckCtx;
use super::{KirNodeId, KirRegionId, KirValId, KirVerifyError, Omega};
use super::{ops_agg, ops_arith, ops_call, ops_cf, ops_mem, ops_simd};
use crate::ir::KirOp;

pub(super) fn check_node(
    omega: &Omega,
    region: KirRegionId,
    node_id: KirNodeId,
    op: &KirOp,
    results: &[KirValId],
    errors: &mut Vec<KirVerifyError>,
) {
    let mut ctx = NodeCheckCtx::new(omega, region, node_id, results, errors);
    match op {
        KirOp::ConstInt { ty, .. } => ops_arith::const_int(&mut ctx, *ty),
        KirOp::ConstBool(_) => ops_arith::const_bool(&mut ctx),
        KirOp::ConstFloat { ty, .. } => ops_arith::const_float(&mut ctx, *ty),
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
        | KirOp::RemExact(a, b) => ops_arith::same_binary(&mut ctx, *a, *b),
        KirOp::BitAnd(a, b) | KirOp::BitOr(a, b) | KirOp::BitXor(a, b) => {
            ops_arith::bitwise_binary(&mut ctx, *a, *b)
        }
        KirOp::BitNot(value) => ops_arith::bit_not(&mut ctx, *value),
        KirOp::ShlExact(a, b) | KirOp::ShrExact(a, b) => ops_arith::shift(&mut ctx, *a, *b),
        KirOp::CmpEq(a, b)
        | KirOp::CmpNe(a, b)
        | KirOp::CmpSlt(a, b)
        | KirOp::CmpSle(a, b)
        | KirOp::CmpSgt(a, b)
        | KirOp::CmpSge(a, b) => ops_arith::compare(&mut ctx, *a, *b),
        KirOp::Gamma {
            cond,
            inputs,
            branches,
        } => ops_cf::gamma(&mut ctx, *cond, inputs, branches),
        KirOp::Theta {
            init_args,
            body,
            continue_cond_idx,
        } => ops_cf::theta(&mut ctx, init_args, *body, *continue_cond_idx),
        KirOp::Call { callee, args } => ops_call::call(&mut ctx, *callee, args),
        KirOp::CallIndirect { sig, fn_ptr, args } => {
            ops_call::call_indirect(&mut ctx, *sig, *fn_ptr, args)
        }
        KirOp::TailCall { callee, args } => ops_call::tail_call(&mut ctx, *callee, args),
        KirOp::FuncAddr { callee } => ops_mem::func_addr(&mut ctx, *callee),
        KirOp::StackSlot { elem_ty } => ops_mem::stack_slot(&mut ctx, *elem_ty),
        KirOp::FieldPtr {
            base_ptr,
            field_index,
            byte_offset,
        } => ops_agg::field_ptr(&mut ctx, *base_ptr, *field_index, *byte_offset),
        KirOp::TagPtr { base_ptr } => ops_agg::tag_ptr(&mut ctx, *base_ptr),
        KirOp::VariantFieldPtr {
            base_ptr,
            variant_index,
            field_index,
            byte_offset,
        } => ops_agg::variant_field_ptr(
            &mut ctx,
            *base_ptr,
            *variant_index,
            *field_index,
            *byte_offset,
        ),
        KirOp::ExternCall { callee, args } => ops_call::extern_call(&mut ctx, *callee, args),
        KirOp::GlobalDataAddr { delta } => ops_mem::global_data_addr(&mut ctx, *delta),
        KirOp::PtrNull { ptr_ty } => ops_mem::ptr_null(&mut ctx, *ptr_ty),
        KirOp::PtrIsNull(value) => ops_mem::ptr_is_null(&mut ctx, *value),
        KirOp::PtrCast { ptr, dst_ptr_ty } => ops_mem::ptr_cast(&mut ctx, *ptr, *dst_ptr_ty),
        KirOp::IntCast { val, dst_ty } => ops_arith::int_cast(&mut ctx, *val, *dst_ty),
        KirOp::MemLoad { mem, ptr } => ops_mem::mem_load(&mut ctx, *mem, *ptr),
        KirOp::MemLoadUnaligned { mem, ptr } => ops_mem::mem_load(&mut ctx, *mem, *ptr),
        KirOp::MemStore { mem, ptr, value } => ops_mem::mem_store(&mut ctx, *mem, *ptr, *value),
        KirOp::MemStoreUnaligned { mem, ptr, value } => {
            ops_mem::mem_store(&mut ctx, *mem, *ptr, *value)
        }
        KirOp::MemCopy { mem, dst, src } => ops_mem::mem_copy(&mut ctx, *mem, *dst, *src),
        KirOp::AtomicLoad {
            state,
            ptr,
            ordering,
        } => ops_mem::atomic_load(&mut ctx, *state, *ptr, *ordering),
        KirOp::AtomicStore {
            state,
            ptr,
            value,
            ordering,
        } => ops_mem::atomic_store(&mut ctx, *state, *ptr, *value, *ordering),
        KirOp::AtomicRmw {
            state,
            ptr,
            value,
            op,
            ordering,
        } => ops_mem::atomic_rmw(&mut ctx, *state, *ptr, *value, *op, *ordering),
        KirOp::AtomicCas {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => ops_mem::atomic_cas(&mut ctx, *state, *ptr, *expected, *desired, *ordering),
        KirOp::AtomicFence { state, ordering } => {
            ops_mem::atomic_fence(&mut ctx, *state, *ordering)
        }
        KirOp::AtomicCasWeak {
            state,
            ptr,
            expected,
            desired,
            ordering,
        } => ops_mem::atomic_cas_weak(&mut ctx, *state, *ptr, *expected, *desired, *ordering),
        KirOp::CpuPause { state } => ops_mem::cpu_pause(&mut ctx, *state),
        KirOp::ThreadYield { state } => ops_mem::thread_yield(&mut ctx, *state),
        KirOp::AtomicCompilerFence { state } => ops_mem::atomic_compiler_fence(&mut ctx, *state),
        KirOp::SimdSplat { simd_ty, val } => ops_simd::simd_splat(&mut ctx, *simd_ty, *val),
        KirOp::SimdLoad {
            state,
            ptr,
            simd_ty,
            aligned,
        } => ops_simd::simd_load(&mut ctx, *state, *ptr, *simd_ty, *aligned),
        KirOp::SimdStore {
            state,
            ptr,
            vec,
            aligned,
        } => ops_simd::simd_store(&mut ctx, *state, *ptr, *vec, *aligned),
        KirOp::SimdUnary { vec, op } => ops_simd::simd_unary(&mut ctx, *vec, *op),
        KirOp::SimdBinary { lhs, rhs, op } => ops_simd::simd_binary(&mut ctx, *lhs, *rhs, *op),
        KirOp::SimdFma { a, b, c } => ops_simd::simd_fma(&mut ctx, *a, *b, *c),
        KirOp::SimdCmp { lhs, rhs, op } => ops_simd::simd_cmp(&mut ctx, *lhs, *rhs, *op),
        KirOp::SimdSelect {
            mask,
            on_true,
            on_false,
        } => ops_simd::simd_select(&mut ctx, *mask, *on_true, *on_false),
        KirOp::SimdExtract { vec, lane } => ops_simd::simd_extract(&mut ctx, *vec, *lane),
        KirOp::SimdReplace { vec, val, lane } => {
            ops_simd::simd_replace(&mut ctx, *vec, *val, *lane)
        }
        KirOp::SimdShuffle {
            lhs,
            rhs,
            mask_lo,
            mask_hi,
        } => ops_simd::simd_shuffle(&mut ctx, *lhs, *rhs, *mask_lo, *mask_hi),
        KirOp::SimdBitmask { vec } => ops_simd::simd_bitmask(&mut ctx, *vec),
        KirOp::SimdReduce { vec, op } => ops_simd::simd_reduce(&mut ctx, *vec, *op),
        KirOp::Consume(value) => ops_call::consume(&mut ctx, *value),
        KirOp::OpaqueBarrier(_) => {}
        KirOp::ResultOk { ok_val, result_ty } => ops_cf::result_ok(&mut ctx, *ok_val, *result_ty),
        KirOp::ResultErr { err_val, result_ty } => {
            ops_cf::result_err(&mut ctx, *err_val, *result_ty)
        }
        KirOp::ResultIsOk(value) => ops_cf::result_is_ok(&mut ctx, *value),
        KirOp::ResultUnwrapOk(value) => ops_cf::result_unwrap_ok(&mut ctx, *value),
        KirOp::ResultUnwrapErr(value) => ops_cf::result_unwrap_err(&mut ctx, *value),
        KirOp::OptionSome { val, opt_ty } => ops_agg::option_some(&mut ctx, *val, *opt_ty),
        KirOp::OptionNone { opt_ty } => ops_agg::option_none(&mut ctx, *opt_ty),
        KirOp::OptionIsSome(value) => ops_agg::option_is_some(&mut ctx, *value),
        KirOp::OptionUnwrap(value) => ops_agg::option_unwrap(&mut ctx, *value),
        KirOp::AddChecked(a, b)
        | KirOp::SubChecked(a, b)
        | KirOp::MulChecked(a, b)
        | KirOp::DivChecked(a, b) => ops_arith::checked_arith(&mut ctx, *a, *b),
        KirOp::FAdd(a, b) | KirOp::FSub(a, b) | KirOp::FMul(a, b) | KirOp::FDiv(a, b) => {
            ops_arith::float_arith(&mut ctx, *a, *b)
        }
        KirOp::FNeg(value) => ops_arith::float_neg(&mut ctx, *value),
        KirOp::FCmpEq(a, b)
        | KirOp::FCmpNe(a, b)
        | KirOp::FCmpLt(a, b)
        | KirOp::FCmpLe(a, b)
        | KirOp::FCmpGt(a, b)
        | KirOp::FCmpGe(a, b) => ops_arith::float_compare(&mut ctx, *a, *b),
        KirOp::FloatToI32Sat(value) => ops_arith::float_to_i32_sat(&mut ctx, *value),
        KirOp::Trap { .. } => ops_cf::trap(&mut ctx),
        KirOp::ElemPtr {
            base_ptr,
            index,
            elem_stride,
        } => ops_mem::elem_ptr(&mut ctx, *base_ptr, *index, *elem_stride),
        KirOp::BoundsCheck { index, len } => ops_mem::bounds_check(&mut ctx, *index, *len),
        KirOp::SliceBoundsCheck {
            start,
            end,
            len,
            state,
            ..
        } => ops_mem::slice_bounds_check(&mut ctx, *start, *end, *len, *state),
        KirOp::SliceMake { ptr, len, slice_ty } => {
            ops_mem::slice_make(&mut ctx, *ptr, *len, *slice_ty)
        }
        KirOp::SlicePtr(value) => ops_mem::slice_ptr(&mut ctx, *value),
        KirOp::SliceLen(value) => ops_mem::slice_len(&mut ctx, *value),
    }
}
