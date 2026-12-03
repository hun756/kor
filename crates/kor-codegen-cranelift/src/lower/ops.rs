//! Scalar arithmetic, comparisons, and Result construction.

use cranelift_codegen::ir::condcodes::FloatCC;
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, TrapCode, Type, Value, condcodes::IntCC, types};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal, NodeOutcome};

#[derive(Copy, Clone)]
enum SaturatingOp {
    Add,
    Sub,
}

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_op(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::ConstInt { value, .. } => {
                let result = self.single_result(results)?;
                let ty = self.value_type_clif(result)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("ConstInt result is not a runtime type".into())
                })?;
                let value = self.builder.ins().iconst(ty, *value as i64);
                Ok(single_scalar(value))
            }
            KirOp::ConstBool(value) => {
                let _ = self.single_result(results)?;
                let value = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(u8::from(*value)));
                Ok(single_scalar(value))
            }
            KirOp::ConstFloat { bits, .. } => {
                let result = self.single_result(results)?;
                let ty = self.value_type_clif(result)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("ConstFloat result is not a runtime type".into())
                })?;
                let value = match ty {
                    types::F32 => self.builder.ins().f32const(Ieee32::with_bits(*bits as u32)),
                    types::F64 => self.builder.ins().f64const(Ieee64::with_bits(*bits)),
                    _ => {
                        return Err(CodegenError::UnsupportedOp(
                            "ConstFloat result is not F32 or F64".into(),
                        ));
                    }
                };
                Ok(single_scalar(value))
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
            | KirOp::MulSat(a, b) => self.lower_arithmetic(op, *a, *b, results),
            KirOp::BitAnd(a, b) | KirOp::BitOr(a, b) | KirOp::BitXor(a, b) => {
                self.lower_bitwise(op, *a, *b, results)
            }
            KirOp::BitNot(value) => {
                let _ = self.single_result(results)?;
                let value = self.eval_operand(*value)?;
                Ok(single_scalar(self.builder.ins().bnot(value)))
            }
            KirOp::ShlExact(a, b) | KirOp::ShrExact(a, b) => self.lower_shift(op, *a, *b, results),
            KirOp::AddChecked(a, b) | KirOp::SubChecked(a, b) | KirOp::MulChecked(a, b) => {
                self.lower_checked(op, *a, *b, results)
            }
            KirOp::DivChecked(a, b) => self.lower_div_checked(*a, *b, results),
            KirOp::CmpEq(a, b)
            | KirOp::CmpNe(a, b)
            | KirOp::CmpSlt(a, b)
            | KirOp::CmpSle(a, b)
            | KirOp::CmpSgt(a, b)
            | KirOp::CmpSge(a, b) => self.lower_comparison(op, *a, *b, results),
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
            KirOp::Call { callee, args } => self.lower_call(*callee, args, results),
            KirOp::StackSlot { elem_ty } => self.lower_stack_slot(*elem_ty, results),
            KirOp::FieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => self.lower_field_ptr(*base_ptr, *byte_offset, results),
            KirOp::TagPtr { base_ptr } => self.lower_tag_ptr(*base_ptr, results),
            KirOp::VariantFieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => self.lower_variant_field_ptr(*base_ptr, *byte_offset, results),
            KirOp::ExternCall { callee, args } => self.lower_extern_call(*callee, args, results),
            KirOp::GlobalDataAddr { delta } => self.lower_global_data(*delta, results),
            KirOp::PtrNull { ptr_ty } => self.lower_ptr_null(*ptr_ty, results),
            KirOp::PtrIsNull(value) => self.lower_ptr_is_null(*value, results),
            KirOp::PtrCast { ptr, .. } => {
                let _ = self.single_result(results)?;
                Ok(single_lowered(self.value(*ptr)?))
            }
            KirOp::IntCast { val, dst_ty } => self.lower_int_cast(*val, *dst_ty, results),
            KirOp::MemLoad { mem, ptr } => self.lower_load(*mem, *ptr, results),
            KirOp::MemStore { mem, ptr, value } => self.lower_store(*mem, *ptr, *value, results),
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
            KirOp::ResultOk { ok_val, result_ty } => {
                self.lower_result_ok(*ok_val, *result_ty, results)
            }
            KirOp::ResultErr { err_val, result_ty } => {
                self.lower_result_err(*err_val, *result_ty, results)
            }
            KirOp::ResultIsOk(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { is_ok, .. } => Ok(single_scalar(is_ok)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultIsOk operand is not a result value".into(),
                    )),
                }
            }
            KirOp::ResultUnwrapOk(value) => {
                let result = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { ok_val, .. } => {
                        Ok(single_lowered(self.scalar_or_void(result, ok_val)?))
                    }
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultUnwrapOk operand is not a result value".into(),
                    )),
                }
            }
            KirOp::ResultUnwrapErr(value) => {
                let result = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { err_val, .. } => {
                        Ok(single_lowered(self.scalar_or_void(result, Some(err_val))?))
                    }
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultUnwrapErr operand is not a result value".into(),
                    )),
                }
            }
            KirOp::ElemPtr {
                base_ptr,
                index,
                elem_stride,
            } => {
                let _ = self.single_result(results)?;
                let base = self.eval_operand(*base_ptr)?;
                let index = self.eval_operand(*index)?;
                let offset = self.builder.ins().imul_imm(index, i64::from(*elem_stride));
                let ptr = self.builder.ins().iadd(base, offset);
                Ok(single_scalar(ptr))
            }
            KirOp::BoundsCheck { index, len } => {
                let index = self.eval_operand(*index)?;
                let len = self.eval_operand(*len)?;
                let out_of_bounds =
                    self.builder
                        .ins()
                        .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
                self.builder
                    .ins()
                    .trapnz(out_of_bounds, TrapCode::HEAP_OUT_OF_BOUNDS);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::SliceBoundsCheck {
                start,
                end,
                len,
                inclusive,
                state,
            } => {
                let _ = state;
                let start = self.eval_operand(*start)?;
                let end = self.eval_operand(*end)?;
                let len = self.eval_operand(*len)?;
                let bad_order = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThan, start, end);
                let end_cc = if *inclusive {
                    IntCC::UnsignedGreaterThanOrEqual
                } else {
                    IntCC::UnsignedGreaterThan
                };
                let bad_end = self.builder.ins().icmp(end_cc, end, len);
                let out_of_bounds = self.builder.ins().bor(bad_order, bad_end);
                self.builder
                    .ins()
                    .trapnz(out_of_bounds, TrapCode::HEAP_OUT_OF_BOUNDS);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::SliceMake { ptr, len, .. } => {
                let _ = self.single_result(results)?;
                let ptr = self.eval_operand(*ptr)?;
                let len = self.eval_operand(*len)?;
                Ok(single_lowered(LoweredVal::Slice { ptr, len }))
            }
            KirOp::SlicePtr(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Slice { ptr, .. } => Ok(single_scalar(ptr)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "SlicePtr operand is not a slice".into(),
                    )),
                }
            }
            KirOp::SliceLen(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Slice { len, .. } => Ok(single_scalar(len)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "SliceLen operand is not a slice".into(),
                    )),
                }
            }
            KirOp::FloatToI32Sat(value) => {
                let _ = self.single_result(results)?;
                let value = self.eval_operand(*value)?;
                let converted = self.builder.ins().fcvt_to_sint_sat(types::I32, value);
                Ok(single_scalar(converted))
            }
            KirOp::FAdd(a, b) => self.lower_float_binary(*a, *b, "fadd", results),
            KirOp::FSub(a, b) => self.lower_float_binary(*a, *b, "fsub", results),
            KirOp::FMul(a, b) => self.lower_float_binary(*a, *b, "fmul", results),
            KirOp::FDiv(a, b) => self.lower_float_binary(*a, *b, "fdiv", results),
            KirOp::FNeg(value) => {
                let _ = self.single_result(results)?;
                let value = self.eval_operand(*value)?;
                Ok(single_scalar(self.builder.ins().fneg(value)))
            }
            KirOp::FCmpEq(a, b) => self.lower_float_cmp(*a, *b, FloatCC::Equal, results),
            KirOp::FCmpNe(a, b) => self.lower_float_cmp(*a, *b, FloatCC::NotEqual, results),
            KirOp::FCmpLt(a, b) => self.lower_float_cmp(*a, *b, FloatCC::LessThan, results),
            KirOp::FCmpLe(a, b) => self.lower_float_cmp(*a, *b, FloatCC::LessThanOrEqual, results),
            KirOp::FCmpGt(a, b) => self.lower_float_cmp(*a, *b, FloatCC::GreaterThan, results),
            KirOp::FCmpGe(a, b) => {
                self.lower_float_cmp(*a, *b, FloatCC::GreaterThanOrEqual, results)
            }
            KirOp::Trap { code } => {
                let trap_code = u8::try_from(*code)
                    .ok()
                    .and_then(TrapCode::user)
                    .unwrap_or(TrapCode::INTEGER_OVERFLOW);
                self.builder.ins().trap(trap_code);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: true,
                })
            }
            KirOp::OptionSome { val, opt_ty } => {
                let _ = opt_ty;
                let _ = self.single_result(results)?;
                let payload = self.eval_operand(*val)?;
                let is_some = self.builder.ins().iconst(types::I8, 1);
                Ok(single_lowered(LoweredVal::Option {
                    is_some,
                    val: payload,
                }))
            }
            KirOp::OptionNone { opt_ty } => {
                let _ = self.single_result(results)?;
                let Some(KirType::Option(inner)) = self.omega.types.get(*opt_ty) else {
                    return Err(CodegenError::UnsupportedOp(
                        "OptionNone type is not an option".into(),
                    ));
                };
                let inner = *inner;
                let inner_ty = self.omega.types.get(inner).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload type is missing".into())
                })?;
                let clif = self.clif_type_id(inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                let is_some = self.builder.ins().iconst(types::I8, 0);
                let val = self.zero_value(&inner_ty, clif)?;
                Ok(single_lowered(LoweredVal::Option { is_some, val }))
            }
            KirOp::OptionIsSome(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Option { is_some, .. } => Ok(single_scalar(is_some)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "OptionIsSome operand is not an option".into(),
                    )),
                }
            }
            KirOp::OptionUnwrap(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Option { val, .. } => Ok(single_scalar(val)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "OptionUnwrap operand is not an option".into(),
                    )),
                }
            }
        }
    }

    fn lower_arithmetic(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let value = match op {
            KirOp::AddExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().sadd_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().uadd_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("AddExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::SubExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().ssub_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().usub_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("SubExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::MulExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().smul_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().umul_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("MulExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::AddWrap(..) => self.builder.ins().iadd(lhs, rhs),
            KirOp::SubWrap(..) => self.builder.ins().isub(lhs, rhs),
            KirOp::MulWrap(..) => self.builder.ins().imul(lhs, rhs),
            KirOp::DivExact(..) => self.lower_div_exact(lhs, rhs, &ty, clif, false)?,
            KirOp::RemExact(..) => self.lower_div_exact(lhs, rhs, &ty, clif, true)?,
            KirOp::AddSat(..) => self.lower_saturating(lhs, rhs, &ty, clif, SaturatingOp::Add)?,
            KirOp::SubSat(..) => self.lower_saturating(lhs, rhs, &ty, clif, SaturatingOp::Sub)?,
            KirOp::MulSat(..) => self.lower_mul_sat(lhs, rhs, &ty, clif)?,
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-arithmetic operation passed to arithmetic lowering".into(),
                ));
            }
        };
        let _ = self.single_result(results)?;
        Ok(single_scalar(value))
    }

    fn lower_checked(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let (value, overflow) = match op {
            KirOp::AddChecked(..) => {
                if is_signed(&ty) {
                    self.builder.ins().sadd_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().uadd_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("AddChecked", &ty));
                }
            }
            KirOp::SubChecked(..) => {
                if is_signed(&ty) {
                    self.builder.ins().ssub_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().usub_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("SubChecked", &ty));
                }
            }
            KirOp::MulChecked(..) => {
                if is_signed(&ty) {
                    self.builder.ins().smul_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().umul_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("MulChecked", &ty));
                }
            }
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-checked operation passed to checked lowering".into(),
                ));
            }
        };
        let zero_flag = self.builder.ins().iconst(types::I8, 0);
        let is_some = self.builder.ins().icmp(IntCC::Equal, overflow, zero_flag);
        let zero = self.zero_value(&ty, clif)?;
        let val = self.builder.ins().select(overflow, zero, value);
        let _ = self.single_result(results)?;
        Ok(single_lowered(LoweredVal::Option { is_some, val }))
    }

    fn lower_div_checked(
        &mut self,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let zero = self.zero_value(&ty, clif)?;
        let divided_by_zero = self.builder.ins().icmp(IntCC::Equal, rhs, zero);
        let mut invalid = divided_by_zero;
        if is_signed(&ty) {
            let bits = self.bits_for_type(&ty);
            if bits > 0 {
                let min = if bits >= 64 {
                    i64::MIN
                } else {
                    -(1i64 << (bits - 1))
                };
                let min_value = self.builder.ins().iconst(clif, min);
                let neg_one = self.builder.ins().iconst(clif, -1);
                let lhs_min = self.builder.ins().icmp(IntCC::Equal, lhs, min_value);
                let rhs_neg_one = self.builder.ins().icmp(IntCC::Equal, rhs, neg_one);
                let overflow = self.builder.ins().band(lhs_min, rhs_neg_one);
                invalid = self.builder.ins().bor(invalid, overflow);
            }
        }
        let div_block = self.builder.create_block();
        let none_block = self.builder.create_block();
        let merge_block = self.builder.create_block();
        self.builder.append_block_param(merge_block, types::I8);
        self.builder.append_block_param(merge_block, clif);
        self.builder
            .ins()
            .brif(invalid, none_block, &[], div_block, &[]);
        self.builder.switch_to_block(div_block);
        let quotient = if is_signed(&ty) {
            self.builder.ins().sdiv(lhs, rhs)
        } else {
            self.builder.ins().udiv(lhs, rhs)
        };
        let some_flag = self.builder.ins().iconst(types::I8, 1);
        self.builder.ins().jump(merge_block, &[some_flag, quotient]);
        self.builder.switch_to_block(none_block);
        let none_flag = self.builder.ins().iconst(types::I8, 0);
        self.builder.ins().jump(merge_block, &[none_flag, zero]);
        self.builder.switch_to_block(merge_block);
        let params = self.builder.block_params(merge_block).to_vec();
        let _ = self.single_result(results)?;
        let (Some(is_some), Some(val)) = (params.first().copied(), params.get(1).copied()) else {
            return Err(CodegenError::UnsupportedOp(
                "checked division merge block lost its results".into(),
            ));
        };
        Ok(single_lowered(LoweredVal::Option { is_some, val }))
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
            KirType::Ptr { .. } => Ok(self.builder.ins().iconst(clif, 0)),
            KirType::Linear(inner) => {
                let inner_ty = self.omega.types.get(*inner).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("linear payload type is missing".into())
                })?;
                self.zero_value(&inner_ty, clif)
            }
            _ => Err(CodegenError::UnsupportedOp(format!(
                "zero value is not defined for {ty:?}"
            ))),
        }
    }

    fn lower_div_exact(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
        remainder: bool,
    ) -> Result<Value, CodegenError> {
        self.builder
            .ins()
            .trapz(rhs, TrapCode::INTEGER_DIVISION_BY_ZERO);
        if is_signed(ty) {
            let bits = self.bits_for_type(ty);
            if bits > 0 {
                let min = if bits >= 64 {
                    i64::MIN
                } else {
                    -(1i64 << (bits - 1))
                };
                let min_value = self.builder.ins().iconst(clif, min);
                let neg_one = self.builder.ins().iconst(clif, -1);
                let lhs_min = self.builder.ins().icmp(IntCC::Equal, lhs, min_value);
                let rhs_neg_one = self.builder.ins().icmp(IntCC::Equal, rhs, neg_one);
                let overflow = self.builder.ins().band(lhs_min, rhs_neg_one);
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
            }
            Ok(if remainder {
                self.builder.ins().srem(lhs, rhs)
            } else {
                self.builder.ins().sdiv(lhs, rhs)
            })
        } else if is_unsigned(ty) {
            Ok(if remainder {
                self.builder.ins().urem(lhs, rhs)
            } else {
                self.builder.ins().udiv(lhs, rhs)
            })
        } else {
            Err(unsupported_integer_op("DivExact", ty))
        }
    }

    fn lower_saturating(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
        operation: SaturatingOp,
    ) -> Result<Value, CodegenError> {
        let bits = self.bits_for_type(ty);
        if bits == 0 {
            return Err(CodegenError::UnsupportedOp(format!(
                "saturating arithmetic does not support {ty:?}"
            )));
        }
        if is_signed(ty) {
            let (value, overflow) = match operation {
                SaturatingOp::Add => self.builder.ins().sadd_overflow(lhs, rhs),
                SaturatingOp::Sub => self.builder.ins().ssub_overflow(lhs, rhs),
            };
            let max = self.builder.ins().iconst(clif, signed_max(bits));
            let min = self.builder.ins().iconst(clif, signed_min(bits));
            let zero = self.builder.ins().iconst(clif, 0);
            let negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow, bound) = match operation {
                SaturatingOp::Add => {
                    let (value, overflow) = self.builder.ins().uadd_overflow(lhs, rhs);
                    (value, overflow, unsigned_max(bits))
                }
                SaturatingOp::Sub => {
                    let (value, overflow) = self.builder.ins().usub_overflow(lhs, rhs);
                    (value, overflow, 0)
                }
            };
            let saturated = self.builder.ins().iconst(clif, bound);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else {
            Err(CodegenError::UnsupportedOp(format!(
                "saturating arithmetic does not support {ty:?}"
            )))
        }
    }

    fn lower_mul_sat(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
    ) -> Result<Value, CodegenError> {
        let bits = self.bits_for_type(ty);
        if bits == 0 {
            return Err(unsupported_integer_op("MulSat", ty));
        }
        if is_signed(ty) {
            let (value, overflow) = self.builder.ins().smul_overflow(lhs, rhs);
            let max = self.builder.ins().iconst(clif, signed_max(bits));
            let min = self.builder.ins().iconst(clif, signed_min(bits));
            let zero = self.builder.ins().iconst(clif, 0);
            let lhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let rhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let negative = self
                .builder
                .ins()
                .icmp(IntCC::NotEqual, lhs_negative, rhs_negative);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow) = self.builder.ins().umul_overflow(lhs, rhs);
            let max = self.builder.ins().iconst(clif, unsigned_max(bits));
            Ok(self.builder.ins().select(overflow, max, value))
        } else {
            Err(unsupported_integer_op("MulSat", ty))
        }
    }

    fn lower_comparison(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, _) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let signed = is_signed(&ty) || matches!(ty, KirType::Bool);
        let cc = match op {
            KirOp::CmpEq(..) => IntCC::Equal,
            KirOp::CmpNe(..) => IntCC::NotEqual,
            KirOp::CmpSlt(..) if signed => IntCC::SignedLessThan,
            KirOp::CmpSlt(..) => IntCC::UnsignedLessThan,
            KirOp::CmpSle(..) if signed => IntCC::SignedLessThanOrEqual,
            KirOp::CmpSle(..) => IntCC::UnsignedLessThanOrEqual,
            KirOp::CmpSgt(..) if signed => IntCC::SignedGreaterThan,
            KirOp::CmpSgt(..) => IntCC::UnsignedGreaterThan,
            KirOp::CmpSge(..) if signed => IntCC::SignedGreaterThanOrEqual,
            KirOp::CmpSge(..) => IntCC::UnsignedGreaterThanOrEqual,
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-comparison operation passed to comparison lowering".into(),
                ));
            }
        };
        let value = self.builder.ins().icmp(cc, lhs, rhs);
        let _ = self.single_result(results)?;
        Ok(single_scalar(value))
    }

    fn lower_bitwise(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, _ty, _clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let value = match op {
            KirOp::BitAnd(..) => self.builder.ins().band(lhs, rhs),
            KirOp::BitOr(..) => self.builder.ins().bor(lhs, rhs),
            KirOp::BitXor(..) => self.builder.ins().bxor(lhs, rhs),
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-bitwise operation passed to bitwise lowering".into(),
                ));
            }
        };
        let _ = self.single_result(results)?;
        Ok(single_scalar(value))
    }

    fn lower_shift(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let rhs_clif = self.builder.func.dfg.value_type(rhs);
        let rhs = if rhs_clif.bits() < clif.bits() {
            self.builder.ins().uextend(clif, rhs)
        } else if rhs_clif.bits() > clif.bits() {
            self.builder.ins().ireduce(clif, rhs)
        } else {
            rhs
        };
        let width = i64::from(clif.bits());
        let out_of_range =
            self.builder
                .ins()
                .icmp_imm(IntCC::UnsignedGreaterThanOrEqual, rhs, width);
        self.builder
            .ins()
            .trapnz(out_of_range, TrapCode::INTEGER_OVERFLOW);
        let value = match op {
            KirOp::ShlExact(..) => self.builder.ins().ishl(lhs, rhs),
            KirOp::ShrExact(..) if is_signed(&ty) => self.builder.ins().sshr(lhs, rhs),
            KirOp::ShrExact(..) => self.builder.ins().ushr(lhs, rhs),
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-shift operation passed to shift lowering".into(),
                ));
            }
        };
        let _ = self.single_result(results)?;
        Ok(single_scalar(value))
    }

    fn lower_result_ok(
        &mut self,
        ok_val: Option<KirValId>,
        result_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let Some(KirType::Result { ok, err }) = self.omega.types.get(result_ty).cloned() else {
            return Err(CodegenError::UnsupportedOp(
                "ResultOk result type is not a result".into(),
            ));
        };
        let _ = ok;
        let is_ok = self.builder.ins().iconst(types::I8, 1);
        let ok_value = match ok_val {
            Some(value) => Some(self.eval_operand(value)?),
            None => None,
        };
        let err_ty = self.clif_type_id(err)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
        })?;
        let err_val = self.builder.ins().iconst(err_ty, 0);
        Ok(single_lowered(LoweredVal::Result {
            is_ok,
            ok_val: ok_value,
            err_val,
        }))
    }

    fn lower_result_err(
        &mut self,
        err_val: KirValId,
        result_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let Some(KirType::Result { ok, .. }) = self.omega.types.get(result_ty).cloned() else {
            return Err(CodegenError::UnsupportedOp(
                "ResultErr result type is not a result".into(),
            ));
        };
        let is_ok = self.builder.ins().iconst(types::I8, 0);
        let ok_value = match self.clif_type_id(ok)? {
            Some(ok_ty) => Some(self.builder.ins().iconst(ok_ty, 0)),
            None => None,
        };
        let err_runtime = self.eval_operand(err_val)?;
        Ok(single_lowered(LoweredVal::Result {
            is_ok,
            ok_val: ok_value,
            err_val: err_runtime,
        }))
    }
    fn lower_float_binary(
        &mut self,
        lhs: KirValId,
        rhs: KirValId,
        mnemonic: &str,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let lhs = self.eval_operand(lhs)?;
        let rhs = self.eval_operand(rhs)?;
        let value = match mnemonic {
            "fadd" => self.builder.ins().fadd(lhs, rhs),
            "fsub" => self.builder.ins().fsub(lhs, rhs),
            "fmul" => self.builder.ins().fmul(lhs, rhs),
            _ => self.builder.ins().fdiv(lhs, rhs),
        };
        Ok(single_scalar(value))
    }

    fn lower_float_cmp(
        &mut self,
        lhs: KirValId,
        rhs: KirValId,
        condition: FloatCC,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let lhs = self.eval_operand(lhs)?;
        let rhs = self.eval_operand(rhs)?;
        let value = self.builder.ins().fcmp(condition, lhs, rhs);
        Ok(single_scalar(value))
    }

    fn lower_extern_call(
        &mut self,
        callee: kor_kir::KirExternId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let extern_func = self
            .omega
            .externs
            .get(callee)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown extern callee".into()))?;
        let Some(KirType::FnSig {
            params,
            results: sig_results,
        }) = self.omega.types.get(extern_func.sig)
        else {
            return Err(CodegenError::UnsupportedOp(
                "extern callee has no signature".into(),
            ));
        };
        let func_ref = *self
            .extern_refs
            .get(&callee)
            .ok_or_else(|| CodegenError::UnsupportedOp("missing extern func ref".into()))?;
        let mut call_args = Vec::new();
        let mut state_arg = None;
        for (arg, param) in args.iter().zip(params.iter()) {
            if matches!(self.omega.types.get(*param), Some(KirType::State(_))) {
                state_arg = Some(self.value(*arg)?);
            } else {
                call_args.push(self.eval_operand(*arg)?);
            }
        }
        let call = self.builder.ins().call(func_ref, &call_args);
        let returned = self.builder.inst_results(call).to_vec();
        let mut returned = returned.into_iter();
        let mut values = Vec::with_capacity(sig_results.len());
        for result in sig_results {
            match self.omega.types.get(*result) {
                Some(KirType::State(_)) => values.push(state_arg.unwrap_or(LoweredVal::Void)),
                Some(KirType::Void) => values.push(LoweredVal::Void),
                _ => {
                    let value = returned.next().ok_or_else(|| {
                        CodegenError::UnsupportedOp("extern call returned too few values".into())
                    })?;
                    values.push(LoweredVal::Scalar(value));
                }
            }
        }
        if values.len() != results.len() {
            return Err(CodegenError::UnsupportedOp(
                "extern call result arity mismatch".into(),
            ));
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_int_cast(
        &mut self,
        val: KirValId,
        dst_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let src_ty = self
            .omega
            .value_type(val)
            .and_then(|ty| self.omega.types.get(ty))
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown int cast operand".into()))?;
        let source_is_signed = is_signed(src_ty);
        let src = self.eval_operand(val)?;
        let dst = self.clif_type_id(dst_ty)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("int cast target is not a runtime type".into())
        })?;
        let src_clif = self.builder.func.dfg.value_type(src);
        let value = if src_clif.bits() < dst.bits() {
            if source_is_signed {
                self.builder.ins().sextend(dst, src)
            } else {
                self.builder.ins().uextend(dst, src)
            }
        } else if src_clif.bits() > dst.bits() {
            self.builder.ins().ireduce(dst, src)
        } else {
            src
        };
        Ok(single_scalar(value))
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

fn is_signed(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::I8 | KirType::I16 | KirType::I32 | KirType::I64 | KirType::Isize
    )
}

fn is_unsigned(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::U8 | KirType::U16 | KirType::U32 | KirType::U64 | KirType::Usize
    )
}

fn unsupported_integer_op(op: &str, ty: &KirType) -> CodegenError {
    CodegenError::UnsupportedOp(format!("{op} does not support {ty:?}"))
}

fn signed_max(bits: u16) -> i64 {
    if bits >= 64 {
        i64::MAX
    } else {
        (1i64 << (bits - 1)) - 1
    }
}

fn signed_min(bits: u16) -> i64 {
    if bits >= 64 {
        i64::MIN
    } else {
        -(1i64 << (bits - 1))
    }
}

fn unsigned_max(bits: u16) -> i64 {
    if bits >= 64 {
        -1
    } else {
        ((1u64 << bits) - 1) as i64
    }
}
