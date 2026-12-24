//! Constants, integer and float arithmetic, comparisons, and casts.

use cranelift_codegen::ir::condcodes::FloatCC;
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, TrapCode, Type, Value, condcodes::IntCC, types};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome};

use super::{single_lowered, single_scalar};

#[derive(Copy, Clone)]
enum SaturatingOp {
    Add,
    Sub,
}

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_arith(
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
                let value = if ty == types::I128 {
                    self.const_i128(*value)
                } else {
                    self.builder.ins().iconst(ty, *value as i64)
                };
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
            KirOp::IntCast { val, dst_ty } => self.lower_int_cast(*val, *dst_ty, results),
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
            _ => Err(CodegenError::UnsupportedOp(
                "operation outside the arithmetic family passed to arithmetic lowering".into(),
            )),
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
                self.emit_cond_trap(
                    overflow,
                    crate::lower::TRAP_CODE_OVERFLOW,
                    TrapCode::INTEGER_OVERFLOW,
                );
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
                self.emit_cond_trap(
                    overflow,
                    crate::lower::TRAP_CODE_OVERFLOW,
                    TrapCode::INTEGER_OVERFLOW,
                );
                value
            }
            KirOp::MulExact(..) => {
                if matches!(ty, KirType::I128 | KirType::U128) {
                    let signed = is_signed(&ty);
                    let (value, overflow) = self.mul_overflow_i128(lhs, rhs, signed)?;
                    self.emit_cond_trap(
                        overflow,
                        crate::lower::TRAP_CODE_OVERFLOW,
                        TrapCode::INTEGER_OVERFLOW,
                    );
                    value
                } else {
                    let (value, overflow) = if is_signed(&ty) {
                        self.builder.ins().smul_overflow(lhs, rhs)
                    } else if is_unsigned(&ty) {
                        self.builder.ins().umul_overflow(lhs, rhs)
                    } else {
                        return Err(unsupported_integer_op("MulExact", &ty));
                    };
                    self.emit_cond_trap(
                        overflow,
                        crate::lower::TRAP_CODE_OVERFLOW,
                        TrapCode::INTEGER_OVERFLOW,
                    );
                    value
                }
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
                if matches!(ty, KirType::I128 | KirType::U128) {
                    self.mul_overflow_i128(lhs, rhs, matches!(ty, KirType::I128))?
                } else if is_signed(&ty) {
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

    /// Checked/exact multiplication overflow detection for I128/U128. Cranelift
    /// has no `smul_overflow`/`umul_overflow` for I128 on x64, so the
    /// 256-bit product is reconstructed from 64-bit halves using `umulhi`.
    /// Returns `(low 128 bits of the product, overflow flag)` where overflow
    /// is an I8 (0 = no overflow).
    fn mul_overflow_i128(
        &mut self,
        lhs: Value,
        rhs: Value,
        signed: bool,
    ) -> Result<(Value, Value), CodegenError> {
        let value = self.builder.ins().imul(lhs, rhs);

        // Constants.
        let c64 = self.const_i128(64);
        let c127 = self.const_i128(127);
        let c1 = self.const_i128(1);
        let zero128 = self.const_i128(0);
        let all_ones = self.const_i128(-1);

        // Extract 64-bit halves.
        let a_lo = self.builder.ins().ireduce(types::I64, lhs);
        let a_hi_shifted = self.builder.ins().ushr(lhs, c64);
        let a_hi = self.builder.ins().ireduce(types::I64, a_hi_shifted);
        let b_lo = self.builder.ins().ireduce(types::I64, rhs);
        let b_hi_shifted = self.builder.ins().ushr(rhs, c64);
        let b_hi = self.builder.ins().ireduce(types::I64, b_hi_shifted);

        // 64x64 -> 128 products.
        let hi0 = self.builder.ins().umulhi(a_lo, b_lo);
        let hi1 = self.builder.ins().umulhi(a_lo, b_hi);
        let hi2 = self.builder.ins().umulhi(a_hi, b_lo);
        let hi3 = self.builder.ins().umulhi(a_hi, b_hi);
        let lo1 = self.builder.ins().imul(a_lo, b_hi);
        let lo2 = self.builder.ins().imul(a_hi, b_lo);
        let lo3 = self.builder.ins().imul(a_hi, b_hi);

        // q = (lo2 + lo1 + hi0) >> 64  (carry into the high 128 bits).
        let lo2_128 = self.builder.ins().uextend(types::I128, lo2);
        let lo1_128 = self.builder.ins().uextend(types::I128, lo1);
        let hi0_128 = self.builder.ins().uextend(types::I128, hi0);
        let middle_sum = self.builder.ins().iadd(lo2_128, lo1_128);
        let middle_sum = self.builder.ins().iadd(middle_sum, hi0_128);
        let q = self.builder.ins().ushr(middle_sum, c64);

        // high 128 bits of the full 256-bit product.
        let hi3_128 = self.builder.ins().uextend(types::I128, hi3);
        let hi3_shifted = self.builder.ins().ishl(hi3_128, c64);
        let lo3_128 = self.builder.ins().uextend(types::I128, lo3);
        let hi2_128 = self.builder.ins().uextend(types::I128, hi2);
        let hi1_128 = self.builder.ins().uextend(types::I128, hi1);
        let high = self.builder.ins().iadd(hi3_shifted, lo3_128);
        let high = self.builder.ins().iadd(high, hi2_128);
        let high = self.builder.ins().iadd(high, hi1_128);
        let high = self.builder.ins().iadd(high, q);

        let overflow = if signed {
            // Adjust the unsigned high half for signed operands:
            // P_signed = P_unsigned - (a<0 ? b : 0) - (b<0 ? a : 0) (mod 2^128).
            let lhs_neg = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero128);
            let rhs_neg = self.builder.ins().icmp(IntCC::SignedLessThan, rhs, zero128);
            let high_minus_rhs = self.builder.ins().isub(high, rhs);
            let high = self.builder.ins().select(lhs_neg, high_minus_rhs, high);
            let high_minus_lhs = self.builder.ins().isub(high, lhs);
            let high = self.builder.ins().select(rhs_neg, high_minus_lhs, high);
            let sign_bit = self.builder.ins().ushr(value, c127);
            let is_neg = self.builder.ins().icmp(IntCC::Equal, sign_bit, c1);
            let expected = self.builder.ins().select(is_neg, all_ones, zero128);
            self.builder.ins().icmp(IntCC::NotEqual, high, expected)
        } else {
            self.builder.ins().icmp(IntCC::NotEqual, high, zero128)
        };

        Ok((value, overflow))
    }

    fn lower_div_checked(
        &mut self,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        if matches!(ty, KirType::I128 | KirType::U128) {
            return Err(CodegenError::UnsupportedOp(format!(
                "checked division is not implemented for {ty:?}"
            )));
        }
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

    fn lower_div_exact(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
        remainder: bool,
    ) -> Result<Value, CodegenError> {
        if matches!(ty, KirType::I128 | KirType::U128) {
            return self.lower_wide_div_exact(lhs, rhs, ty, remainder);
        }
        let zero_clif = self.builder.ins().iconst(clif, 0);
        let rhs_zero = self.builder.ins().icmp(IntCC::Equal, rhs, zero_clif);
        self.emit_cond_trap(
            rhs_zero,
            crate::lower::TRAP_CODE_DIV_ZERO,
            TrapCode::INTEGER_DIVISION_BY_ZERO,
        );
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
                self.emit_cond_trap(
                    overflow,
                    crate::lower::TRAP_CODE_OVERFLOW,
                    TrapCode::INTEGER_OVERFLOW,
                );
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

    /// 128-bit signed/unsigned division and remainder. Cranelift's x64
    /// backend only legalizes `udiv`/`sdiv`/`urem`/`srem` up to 64 bits, so
    /// the 128-bit case is a shift-subtract long division expressed with the
    /// I128 ops the backend does support. Division by zero and the signed
    /// `MIN / -1` overflow trap exactly like the narrow path.
    fn lower_wide_div_exact(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        remainder: bool,
    ) -> Result<Value, CodegenError> {
        let signed = is_signed(ty);
        let zero = self.const_i128(0);
        let rhs_zero = self.builder.ins().icmp(IntCC::Equal, rhs, zero);
        self.emit_cond_trap(
            rhs_zero,
            crate::lower::TRAP_CODE_DIV_ZERO,
            TrapCode::INTEGER_DIVISION_BY_ZERO,
        );
        let (dividend, divisor, lhs_negative, rhs_negative) = if signed {
            let min = self.const_i128(i128::MIN);
            let neg_one = self.const_i128(-1);
            let lhs_min = self.builder.ins().icmp(IntCC::Equal, lhs, min);
            let rhs_neg_one = self.builder.ins().icmp(IntCC::Equal, rhs, neg_one);
            let overflow = self.builder.ins().band(lhs_min, rhs_neg_one);
            self.emit_cond_trap(
                overflow,
                crate::lower::TRAP_CODE_OVERFLOW,
                TrapCode::INTEGER_OVERFLOW,
            );
            let lhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let rhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let negated_lhs = self.builder.ins().ineg(lhs);
            let negated_rhs = self.builder.ins().ineg(rhs);
            let abs_lhs = self.builder.ins().select(lhs_negative, negated_lhs, lhs);
            let abs_rhs = self.builder.ins().select(rhs_negative, negated_rhs, rhs);
            (abs_lhs, abs_rhs, Some(lhs_negative), Some(rhs_negative))
        } else {
            (lhs, rhs, None, None)
        };
        let (quotient, wide_remainder) = self.lower_u128_divrem(dividend, divisor)?;
        match (lhs_negative, rhs_negative) {
            (Some(lhs_negative), Some(rhs_negative)) => {
                let quotient_negative = self.builder.ins().bxor(lhs_negative, rhs_negative);
                let negated_quotient = self.builder.ins().ineg(quotient);
                let signed_quotient =
                    self.builder
                        .ins()
                        .select(quotient_negative, negated_quotient, quotient);
                let negated_remainder = self.builder.ins().ineg(wide_remainder);
                let signed_remainder =
                    self.builder
                        .ins()
                        .select(lhs_negative, negated_remainder, wide_remainder);
                Ok(if remainder {
                    signed_remainder
                } else {
                    signed_quotient
                })
            }
            _ => Ok(if remainder { wide_remainder } else { quotient }),
        }
    }

    /// Unsigned 128-bit `(quotient, remainder)` as a 128-iteration
    /// shift-subtract loop over I128 values.
    fn lower_u128_divrem(
        &mut self,
        dividend: Value,
        divisor: Value,
    ) -> Result<(Value, Value), CodegenError> {
        let header = self.builder.create_block();
        let exit = self.builder.create_block();
        self.builder.append_block_param(header, types::I128);
        self.builder.append_block_param(header, types::I128);
        self.builder.append_block_param(header, types::I32);
        self.builder.append_block_param(exit, types::I128);
        self.builder.append_block_param(exit, types::I128);
        let zero = self.const_i128(0);
        let one = self.const_i128(1);
        let start = self.builder.ins().iconst(types::I32, 127);
        self.builder.ins().jump(header, &[zero, zero, start]);

        self.builder.switch_to_block(header);
        let params = self.builder.block_params(header).to_vec();
        let [quotient, remainder, index] = params[..] else {
            return Err(CodegenError::UnsupportedOp(
                "128-bit division loop lost its parameters".into(),
            ));
        };
        let index_wide = self.builder.ins().uextend(types::I128, index);
        let bit = self.builder.ins().ushr(dividend, index_wide);
        let bit = self.builder.ins().band(bit, one);
        let shifted = self.builder.ins().ishl(remainder, one);
        let trial = self.builder.ins().bor(shifted, bit);
        let at_least_divisor =
            self.builder
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, trial, divisor);
        let reduced = self.builder.ins().isub(trial, divisor);
        let next_remainder = self.builder.ins().select(at_least_divisor, reduced, trial);
        let mask = self.builder.ins().ishl(one, index_wide);
        let marked = self.builder.ins().bor(quotient, mask);
        let next_quotient = self
            .builder
            .ins()
            .select(at_least_divisor, marked, quotient);
        let next_index = self.builder.ins().iadd_imm(index, -1);
        let done = self
            .builder
            .ins()
            .icmp_imm(IntCC::SignedLessThan, next_index, 0);
        self.builder.ins().brif(
            done,
            exit,
            &[next_quotient, next_remainder],
            header,
            &[next_quotient, next_remainder, next_index],
        );
        self.builder.switch_to_block(exit);
        let exit_params = self.builder.block_params(exit).to_vec();
        let [quotient, remainder] = exit_params[..] else {
            return Err(CodegenError::UnsupportedOp(
                "128-bit division loop lost its results".into(),
            ));
        };
        Ok((quotient, remainder))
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
        let wide = matches!(ty, KirType::I128 | KirType::U128);
        if is_signed(ty) {
            let (value, overflow) = match operation {
                SaturatingOp::Add => self.builder.ins().sadd_overflow(lhs, rhs),
                SaturatingOp::Sub => self.builder.ins().ssub_overflow(lhs, rhs),
            };
            let (max, min) = if wide {
                (self.const_i128(i128::MAX), self.const_i128(i128::MIN))
            } else {
                (
                    self.builder.ins().iconst(clif, signed_max(bits)),
                    self.builder.ins().iconst(clif, signed_min(bits)),
                )
            };
            let zero = self.zero_value(ty, clif)?;
            let negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow, saturated) = match operation {
                SaturatingOp::Add => {
                    let (value, overflow) = self.builder.ins().uadd_overflow(lhs, rhs);
                    let bound = if wide {
                        self.const_i128(-1)
                    } else {
                        self.builder.ins().iconst(clif, unsigned_max(bits))
                    };
                    (value, overflow, bound)
                }
                SaturatingOp::Sub => {
                    let (value, overflow) = self.builder.ins().usub_overflow(lhs, rhs);
                    (value, overflow, self.zero_value(ty, clif)?)
                }
            };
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
        let wide = matches!(ty, KirType::I128 | KirType::U128);
        if is_signed(ty) {
            let (value, overflow) = if wide {
                self.mul_overflow_i128(lhs, rhs, true)?
            } else {
                self.builder.ins().smul_overflow(lhs, rhs)
            };
            let (max, min) = if wide {
                (self.const_i128(i128::MAX), self.const_i128(i128::MIN))
            } else {
                (
                    self.builder.ins().iconst(clif, signed_max(bits)),
                    self.builder.ins().iconst(clif, signed_min(bits)),
                )
            };
            let zero = self.zero_value(ty, clif)?;
            let lhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let rhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let negative = self
                .builder
                .ins()
                .icmp(IntCC::NotEqual, lhs_negative, rhs_negative);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow) = if wide {
                self.mul_overflow_i128(lhs, rhs, false)?
            } else {
                self.builder.ins().umul_overflow(lhs, rhs)
            };
            let max = if wide {
                self.const_i128(-1)
            } else {
                self.builder.ins().iconst(clif, unsigned_max(bits))
            };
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
        let width = clif.bits();
        let out_of_range = if clif == types::I128 {
            let width = self.const_i128(i128::from(width));
            self.builder
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, rhs, width)
        } else {
            self.builder
                .ins()
                .icmp_imm(IntCC::UnsignedGreaterThanOrEqual, rhs, i64::from(width))
        };
        self.emit_cond_trap(
            out_of_range,
            crate::lower::TRAP_CODE_OVERFLOW,
            TrapCode::INTEGER_OVERFLOW,
        );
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
}

pub(super) fn is_signed(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::I8 | KirType::I16 | KirType::I32 | KirType::I64 | KirType::I128 | KirType::Isize
    )
}

pub(super) fn is_unsigned(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::U8 | KirType::U16 | KirType::U32 | KirType::U64 | KirType::U128 | KirType::Usize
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
