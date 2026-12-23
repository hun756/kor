//! RVSDG op lowering: family routing plus helpers shared across families.
//!
//! Every `KirOp` variant is routed by `lower_op` to exactly one family module.
//! The match is exhaustive with no wildcard arm, so a new `KirOp` variant fails
//! the build here instead of silently falling through.

use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use kor_kir::{KirOp, KirType, KirValId};

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal, NodeOutcome};

mod agg;
mod arith;
mod call;
mod mem;
mod simd;

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_op(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::ConstInt { .. }
            | KirOp::ConstBool(_)
            | KirOp::ConstFloat { .. }
            | KirOp::AddExact(..)
            | KirOp::SubExact(..)
            | KirOp::MulExact(..)
            | KirOp::DivExact(..)
            | KirOp::RemExact(..)
            | KirOp::AddWrap(..)
            | KirOp::SubWrap(..)
            | KirOp::MulWrap(..)
            | KirOp::AddSat(..)
            | KirOp::SubSat(..)
            | KirOp::MulSat(..)
            | KirOp::AddChecked(..)
            | KirOp::SubChecked(..)
            | KirOp::MulChecked(..)
            | KirOp::DivChecked(..)
            | KirOp::BitAnd(..)
            | KirOp::BitOr(..)
            | KirOp::BitXor(..)
            | KirOp::BitNot(..)
            | KirOp::ShlExact(..)
            | KirOp::ShrExact(..)
            | KirOp::CmpEq(..)
            | KirOp::CmpNe(..)
            | KirOp::CmpSlt(..)
            | KirOp::CmpSle(..)
            | KirOp::CmpSgt(..)
            | KirOp::CmpSge(..)
            | KirOp::IntCast { .. }
            | KirOp::FloatToI32Sat(..)
            | KirOp::FAdd(..)
            | KirOp::FSub(..)
            | KirOp::FMul(..)
            | KirOp::FDiv(..)
            | KirOp::FNeg(..)
            | KirOp::FCmpEq(..)
            | KirOp::FCmpNe(..)
            | KirOp::FCmpLt(..)
            | KirOp::FCmpLe(..)
            | KirOp::FCmpGt(..)
            | KirOp::FCmpGe(..) => self.lower_arith(op, results),
            KirOp::StackSlot { .. }
            | KirOp::FieldPtr { .. }
            | KirOp::TagPtr { .. }
            | KirOp::VariantFieldPtr { .. }
            | KirOp::GlobalDataAddr { .. }
            | KirOp::PtrNull { .. }
            | KirOp::PtrIsNull(..)
            | KirOp::PtrCast { .. }
            | KirOp::MemLoad { .. }
            | KirOp::MemLoadUnaligned { .. }
            | KirOp::MemStore { .. }
            | KirOp::MemStoreUnaligned { .. }
            | KirOp::MemCopy { .. }
            | KirOp::AtomicLoad { .. }
            | KirOp::AtomicStore { .. }
            | KirOp::AtomicRmw { .. }
            | KirOp::AtomicCas { .. }
            | KirOp::AtomicFence { .. }
            | KirOp::AtomicCasWeak { .. }
            | KirOp::CpuPause { .. }
            | KirOp::ThreadYield { .. }
            | KirOp::AtomicCompilerFence { .. }
            | KirOp::ElemPtr { .. }
            | KirOp::BoundsCheck { .. }
            | KirOp::SliceBoundsCheck { .. }
            | KirOp::SliceMake { .. }
            | KirOp::SlicePtr(..)
            | KirOp::SliceLen(..) => self.lower_mem(op, results),
            KirOp::SimdSplat { .. }
            | KirOp::SimdLoad { .. }
            | KirOp::SimdStore { .. }
            | KirOp::SimdUnary { .. }
            | KirOp::SimdBinary { .. }
            | KirOp::SimdFma { .. }
            | KirOp::SimdCmp { .. }
            | KirOp::SimdSelect { .. }
            | KirOp::SimdExtract { .. }
            | KirOp::SimdReplace { .. }
            | KirOp::SimdShuffle { .. }
            | KirOp::SimdBitmask { .. }
            | KirOp::SimdReduce { .. } => self.lower_simd(op, results),
            KirOp::ResultOk { .. }
            | KirOp::ResultErr { .. }
            | KirOp::ResultIsOk(..)
            | KirOp::ResultUnwrapOk(..)
            | KirOp::ResultUnwrapErr(..)
            | KirOp::OptionSome { .. }
            | KirOp::OptionNone { .. }
            | KirOp::OptionIsSome(..)
            | KirOp::OptionUnwrap(..) => self.lower_agg(op, results),
            KirOp::Call { .. }
            | KirOp::ExternCall { .. }
            | KirOp::FuncAddr { .. }
            | KirOp::CallIndirect { .. }
            | KirOp::TailCall { .. }
            | KirOp::Trap { .. } => self.lower_call_family(op, results),
            KirOp::Consume(value) => {
                let _ = self.value(*value)?;
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::OpaqueBarrier(value) => {
                let _ = self.single_result(results)?;
                Ok(single_lowered(self.value(*value)?))
            }
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            } => self.lower_gamma(*cond, inputs, branches, results),
            KirOp::Theta {
                init_args,
                body,
                continue_cond_idx,
            } => self.lower_theta(init_args, *body, *continue_cond_idx, results),
        }
    }

    /// Materializes a 128-bit integer constant. Cranelift's `iconst` only
    /// takes a 64-bit immediate, so the value is built as `iconcat(lo, hi)`.
    fn const_i128(&mut self, value: i128) -> Value {
        let lo = self.builder.ins().iconst(types::I64, value as u64 as i64);
        let hi = self
            .builder
            .ins()
            .iconst(types::I64, (value >> 64) as u64 as i64);
        self.builder.ins().iconcat(lo, hi)
    }

    fn zero_value(&mut self, ty: &KirType, clif: Type) -> Result<Value, CodegenError> {
        match ty {
            KirType::F32 => Ok(self.builder.ins().f32const(Ieee32::with_bits(0))),
            KirType::F64 => Ok(self.builder.ins().f64const(Ieee64::with_bits(0))),
            KirType::Bool
            | KirType::I8
            | KirType::I16
            | KirType::I32
            | KirType::I64
            | KirType::U8
            | KirType::U16
            | KirType::U32
            | KirType::U64
            | KirType::Isize
            | KirType::Usize => Ok(self.builder.ins().iconst(clif, 0)),
            KirType::I128 | KirType::U128 => Ok(self.const_i128(0)),
            KirType::Ptr { .. } => Ok(self.builder.ins().iconst(clif, 0)),
            KirType::Linear(inner) => {
                let inner_ty = self.omega.types.get(*inner).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("linear payload type is missing".into())
                })?;
                self.zero_value(&inner_ty, clif)
            }
            KirType::Simd { elem, .. } => {
                let elem_ty = self.omega.types.get(*elem).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("simd element type is missing".into())
                })?;
                let elem_clif = self.clif_type_id(*elem)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("simd element is not a runtime type".into())
                })?;
                let zero = self.zero_value(&elem_ty, elem_clif)?;
                Ok(self.builder.ins().splat(clif, zero))
            }
            _ => Err(CodegenError::UnsupportedOp(format!(
                "zero value is not defined for {ty:?}"
            ))),
        }
    }
}

fn single_scalar(value: Value) -> NodeOutcome {
    single_lowered(LoweredVal::Scalar(value))
}

fn single_lowered(value: LoweredVal) -> NodeOutcome {
    NodeOutcome {
        values: vec![value],
        terminated: false,
    }
}
