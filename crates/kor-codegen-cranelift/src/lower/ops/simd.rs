//! 128-bit SIMD lowering (Sprint 34, tags 86..98): native Cranelift
//! `v128` ops. Vector types are the signless Cranelift vector types
//! (I8X16/I16X8/I32X4/I64X2/F32X4/F64X2); signedness only selects the
//! instruction variant. `fma` falls back to `fmul`+`fadd` when the
//! target ISA lacks FMA so lowering can never panic on ISLE.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::V128Imm;
use cranelift_codegen::ir::{ConstantData, InstBuilder, MemFlags, Type, Value, types};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome};

use super::single_scalar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElemKind {
    Float,
    Signed,
    Unsigned,
}

struct Shape {
    clif: Type,
    elem_clif: Type,
    lanes: u32,
    kind: ElemKind,
}

impl FunctionLowerer<'_, '_, '_> {
    fn simd_shape(&self, ty: KirTypeId) -> Result<Shape, CodegenError> {
        let (elem, lanes) = match self.omega.types.get(ty) {
            Some(KirType::Simd { elem, lanes }) => (*elem, *lanes),
            _ => {
                return Err(CodegenError::UnsupportedOp("expected a SIMD type".into()));
            }
        };
        let clif = self
            .clif_type_id(ty)?
            .ok_or_else(|| CodegenError::UnsupportedOp("SIMD type has no Cranelift type".into()))?;
        let elem_clif = self.clif_type_id(elem)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("SIMD element has no Cranelift type".into())
        })?;
        let kind = match self.omega.types.get(elem) {
            Some(KirType::F32 | KirType::F64) => ElemKind::Float,
            Some(KirType::U8 | KirType::U16 | KirType::U32 | KirType::U64) => ElemKind::Unsigned,
            _ => ElemKind::Signed,
        };
        Ok(Shape {
            clif,
            elem_clif,
            lanes: u32::from(lanes),
            kind,
        })
    }

    fn result_shape(&self, result: KirValId) -> Result<Shape, CodegenError> {
        let ty = self
            .omega
            .value_type(result)
            .ok_or_else(|| CodegenError::UnsupportedOp("SIMD result has no type".into()))?;
        self.simd_shape(ty)
    }

    fn bitcast_to(&mut self, value: Value, target: Type) -> Value {
        // Cranelift 0.119 has no register-register bitcast instruction
        // (its `bitcast` is a memory load); round-trip through a stack
        // slot instead. All uses here are same-width reinterpretations.
        if self.builder.func.dfg.value_type(value) == target {
            return value;
        }
        let size = target.bytes();
        let align_shift = u8::try_from(size.trailing_zeros().min(31)).unwrap_or(0);
        let slot =
            self.builder
                .func
                .create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
                    cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                    size,
                    align_shift,
                ));
        let addr = self.builder.ins().stack_addr(self.pointer_type, slot, 0);
        self.builder.ins().store(MemFlags::new(), value, addr, 0);
        self.builder.ins().load(target, MemFlags::new(), addr, 0)
    }

    fn rhs_is_splat(&self, rhs: KirValId) -> bool {
        self.omega
            .values
            .get(rhs)
            .and_then(|value| value.producer)
            .and_then(|node| self.omega.nodes.get(node))
            .is_some_and(|node| matches!(&node.op, KirOp::SimdSplat { .. }))
    }

    fn lower_simd_shift(
        &mut self,
        shape: &Shape,
        lhs: Value,
        rhs: Value,
        rhs_id: KirValId,
        op: u8,
    ) -> Result<Value, CodegenError> {
        let shift_scalar =
            |this: &mut Self, value: Value, amount: Value| -> Result<Value, CodegenError> {
                match op {
                    9 => Ok(this.builder.ins().ishl(value, amount)),
                    10 => Ok(this.builder.ins().ushr(value, amount)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "invalid SimdBinary shift op".into(),
                    )),
                }
            };
        // Cranelift vector shifts take one scalar shift count per vector, so a
        // splatted amount (the BLAKE3 use) lowers to a single vector shift.
        if self.rhs_is_splat(rhs_id) {
            let amount = self.builder.ins().extractlane(rhs, 0);
            return shift_scalar(self, lhs, amount);
        }
        let mut out: Option<Value> = None;
        for lane in 0..shape.lanes {
            let lane = u8::try_from(lane)
                .map_err(|_| CodegenError::UnsupportedOp("SIMD lane count exceeds u8".into()))?;
            let lhs_lane = self.builder.ins().extractlane(lhs, lane);
            let rhs_lane = self.builder.ins().extractlane(rhs, lane);
            let shifted = shift_scalar(self, lhs_lane, rhs_lane)?;
            out = Some(match out {
                None => self.builder.ins().splat(shape.clif, shifted),
                Some(vec) => self.builder.ins().insertlane(vec, shifted, lane),
            });
        }
        out.ok_or_else(|| {
            CodegenError::UnsupportedOp("SimdBinary shift on zero-lane vector".into())
        })
    }

    pub(super) fn lower_simd(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::SimdSplat { simd_ty, val } => {
                self.single_result(results)?;
                let shape = self.simd_shape(*simd_ty)?;
                let scalar = self.eval_operand(*val)?;
                let scalar = self.bitcast_to(scalar, shape.elem_clif);
                let vec = self.builder.ins().splat(shape.clif, scalar);
                Ok(single_scalar(vec))
            }
            KirOp::SimdLoad {
                state,
                ptr,
                simd_ty,
                aligned,
            } => {
                if results.len() != 2 {
                    return Err(CodegenError::UnsupportedOp(
                        "SimdLoad must produce a vector and a state".into(),
                    ));
                }
                let _ = self.value(*state)?;
                let shape = self.simd_shape(*simd_ty)?;
                let pointer = self.eval_operand(*ptr)?;
                let flags = if *aligned {
                    MemFlags::trusted()
                } else {
                    MemFlags::new()
                };
                let value = self.builder.ins().load(shape.clif, flags, pointer, 0);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Scalar(value), LoweredVal::Void],
                    terminated: false,
                })
            }
            KirOp::SimdStore {
                state,
                ptr,
                vec,
                aligned,
            } => {
                let _ = self.value(*state)?;
                let pointer = self.eval_operand(*ptr)?;
                let value = self.eval_operand(*vec)?;
                let flags = if *aligned {
                    MemFlags::trusted()
                } else {
                    MemFlags::new()
                };
                self.builder.ins().store(flags, value, pointer, 0);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::SimdUnary { vec, op } => {
                let result = self.single_result(results)?;
                let shape = self.result_shape(result)?;
                let value = self.eval_operand(*vec)?;
                let out = match (shape.kind, *op) {
                    (_, 2) => self.builder.ins().sqrt(value),
                    (ElemKind::Float, 0) => self.builder.ins().fneg(value),
                    (_, 0) => self.builder.ins().ineg(value),
                    (ElemKind::Float, 1) => self.builder.ins().fabs(value),
                    (_, 1) => self.builder.ins().iabs(value),
                    (_, 3) => self.builder.ins().bnot(value),
                    _ => {
                        return Err(CodegenError::UnsupportedOp("invalid SimdUnary op".into()));
                    }
                };
                Ok(single_scalar(out))
            }
            KirOp::SimdBinary { lhs, rhs, op } => {
                let result = self.single_result(results)?;
                let shape = self.result_shape(result)?;
                let a = self.eval_operand(*lhs)?;
                let b = self.eval_operand(*rhs)?;
                if matches!(*op, 9 | 10) && shape.kind != ElemKind::Float {
                    let out = self.lower_simd_shift(&shape, a, b, *rhs, *op)?;
                    return Ok(single_scalar(out));
                }
                let out = match (shape.kind, *op) {
                    (ElemKind::Float, 0) => self.builder.ins().fadd(a, b),
                    (ElemKind::Float, 1) => self.builder.ins().fsub(a, b),
                    (ElemKind::Float, 2) => self.builder.ins().fmul(a, b),
                    (ElemKind::Float, 3) => self.builder.ins().fdiv(a, b),
                    (ElemKind::Float, 4) => self.builder.ins().fmin(a, b),
                    (ElemKind::Float, 5) => self.builder.ins().fmax(a, b),
                    (_, 0) => self.builder.ins().iadd(a, b),
                    (_, 1) => self.builder.ins().isub(a, b),
                    (_, 2) => self.builder.ins().imul(a, b),
                    (ElemKind::Signed, 3) => self.builder.ins().sdiv(a, b),
                    (_, 3) => self.builder.ins().udiv(a, b),
                    (ElemKind::Signed, 4) => self.builder.ins().smin(a, b),
                    (ElemKind::Signed, 5) => self.builder.ins().smax(a, b),
                    (_, 4) => self.builder.ins().umin(a, b),
                    (_, 5) => self.builder.ins().umax(a, b),
                    (_, 6) => self.builder.ins().band(a, b),
                    (_, 7) => self.builder.ins().bor(a, b),
                    (_, 8) => self.builder.ins().bxor(a, b),
                    _ => {
                        return Err(CodegenError::UnsupportedOp("invalid SimdBinary op".into()));
                    }
                };
                Ok(single_scalar(out))
            }
            KirOp::SimdFma { a, b, c } => {
                let result = self.single_result(results)?;
                let _ = self.result_shape(result)?;
                let av = self.eval_operand(*a)?;
                let bv = self.eval_operand(*b)?;
                let cv = self.eval_operand(*c)?;
                let out = if self.catalog.has_fma {
                    self.builder.ins().fma(av, bv, cv)
                } else {
                    let product = self.builder.ins().fmul(av, bv);
                    self.builder.ins().fadd(product, cv)
                };
                Ok(single_scalar(out))
            }
            KirOp::SimdCmp { lhs, rhs, op } => {
                let result = self.single_result(results)?;
                let lhs_ty = self.omega.value_type(*lhs).ok_or_else(|| {
                    CodegenError::UnsupportedOp("SimdCmp operand has no type".into())
                })?;
                let shape = self.simd_shape(lhs_ty)?;
                let a = self.eval_operand(*lhs)?;
                let b = self.eval_operand(*rhs)?;
                let result_clif = self.value_type_clif(result)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("SimdCmp result is not a runtime type".into())
                })?;
                let raw = match shape.kind {
                    ElemKind::Float => {
                        let cc = match *op {
                            0 => FloatCC::Equal,
                            1 => FloatCC::NotEqual,
                            2 => FloatCC::LessThan,
                            3 => FloatCC::LessThanOrEqual,
                            4 => FloatCC::GreaterThan,
                            5 => FloatCC::GreaterThanOrEqual,
                            _ => {
                                return Err(CodegenError::UnsupportedOp(
                                    "invalid SimdCmp op".into(),
                                ));
                            }
                        };
                        self.builder.ins().fcmp(cc, a, b)
                    }
                    signed => {
                        let cc = match (signed, *op) {
                            (ElemKind::Signed, 0) => IntCC::Equal,
                            (ElemKind::Signed, 1) => IntCC::NotEqual,
                            (ElemKind::Signed, 2) => IntCC::SignedLessThan,
                            (ElemKind::Signed, 3) => IntCC::SignedLessThanOrEqual,
                            (ElemKind::Signed, 4) => IntCC::SignedGreaterThan,
                            (ElemKind::Signed, 5) => IntCC::SignedGreaterThanOrEqual,
                            (_, 0) => IntCC::Equal,
                            (_, 1) => IntCC::NotEqual,
                            (_, 2) => IntCC::UnsignedLessThan,
                            (_, 3) => IntCC::UnsignedLessThanOrEqual,
                            (_, 4) => IntCC::UnsignedGreaterThan,
                            (_, 5) => IntCC::UnsignedGreaterThanOrEqual,
                            _ => {
                                return Err(CodegenError::UnsupportedOp(
                                    "invalid SimdCmp op".into(),
                                ));
                            }
                        };
                        self.builder.ins().icmp(cc, a, b)
                    }
                };
                let out = self.bitcast_to(raw, result_clif);
                Ok(single_scalar(out))
            }
            KirOp::SimdSelect {
                mask,
                on_true,
                on_false,
            } => {
                let result = self.single_result(results)?;
                let shape = self.result_shape(result)?;
                let m = self.eval_operand(*mask)?;
                let t = self.eval_operand(*on_true)?;
                let f = self.eval_operand(*on_false)?;
                let m = self.bitcast_to(m, shape.clif);
                let selected = self.builder.ins().bitselect(m, t, f);
                let out = self.bitcast_to(selected, shape.clif);
                Ok(single_scalar(out))
            }
            KirOp::SimdExtract { vec, lane } => {
                self.single_result(results)?;
                let value = self.eval_operand(*vec)?;
                let out = self.builder.ins().extractlane(value, *lane);
                Ok(single_scalar(out))
            }
            KirOp::SimdReplace { vec, val, lane } => {
                let result = self.single_result(results)?;
                let shape = self.result_shape(result)?;
                let base = self.eval_operand(*vec)?;
                let scalar = self.eval_operand(*val)?;
                let scalar = self.bitcast_to(scalar, shape.elem_clif);
                let out = self.builder.ins().insertlane(base, scalar, *lane);
                Ok(single_scalar(out))
            }
            KirOp::SimdShuffle {
                lhs,
                rhs,
                mask_lo,
                mask_hi,
            } => {
                let result = self.single_result(results)?;
                let shape = self.result_shape(result)?;
                let a = self.eval_operand(*lhs)?;
                let b = self.eval_operand(*rhs)?;
                let a = self.bitcast_to(a, types::I8X16);
                let b = self.bitcast_to(b, types::I8X16);
                let mut mask = [0u8; 16];
                mask[..8].copy_from_slice(&mask_lo.to_le_bytes());
                mask[8..].copy_from_slice(&mask_hi.to_le_bytes());
                let imm = self
                    .builder
                    .func
                    .dfg
                    .immediates
                    .push(ConstantData::from(V128Imm(mask)));
                let shuffled = self.builder.ins().shuffle(a, b, imm);
                let out = self.bitcast_to(shuffled, shape.clif);
                Ok(single_scalar(out))
            }
            KirOp::SimdBitmask { vec } => {
                self.single_result(results)?;
                let value = self.eval_operand(*vec)?;
                // vhigh_bits packs the TOP bit of each operand lane, so
                // the operand must keep its lane width (bitcasting a
                // U32x4 mask to I8X16 would report 16 bits, not 4).
                let out = self.builder.ins().vhigh_bits(types::I32, value);
                Ok(single_scalar(out))
            }
            KirOp::SimdReduce { vec, op } => {
                self.single_result(results)?;
                let vec_ty = self.omega.value_type(*vec).ok_or_else(|| {
                    CodegenError::UnsupportedOp("SimdReduce operand has no type".into())
                })?;
                let shape = self.simd_shape(vec_ty)?;
                let mut value = self.eval_operand(*vec)?;
                let lane_bytes = 16 / shape.lanes.max(1);
                let mut active = shape.lanes;
                let mut step = shape.lanes / 2;
                while step >= 1 {
                    let mut mask = [0u8; 16];
                    for (pos, slot) in mask.iter_mut().enumerate() {
                        let lane = (pos as u32) / lane_bytes;
                        let src_lane = if lane < active { lane + step } else { lane };
                        *slot = (src_lane * lane_bytes + (pos as u32 % lane_bytes)) as u8;
                    }
                    let imm = self
                        .builder
                        .func
                        .dfg
                        .immediates
                        .push(ConstantData::from(V128Imm(mask)));
                    let a8 = self.bitcast_to(value, types::I8X16);
                    let shuffled8 = self.builder.ins().shuffle(a8, a8, imm);
                    let shuffled = self.bitcast_to(shuffled8, shape.clif);
                    value = match (shape.kind, *op) {
                        (ElemKind::Float, 0) => self.builder.ins().fadd(value, shuffled),
                        (ElemKind::Float, 1) => self.builder.ins().fmin(value, shuffled),
                        (ElemKind::Float, 2) => self.builder.ins().fmax(value, shuffled),
                        (_, 0) => self.builder.ins().iadd(value, shuffled),
                        (ElemKind::Signed, 1) => self.builder.ins().smin(value, shuffled),
                        (ElemKind::Signed, 2) => self.builder.ins().smax(value, shuffled),
                        (_, 1) => self.builder.ins().umin(value, shuffled),
                        (_, 2) => self.builder.ins().umax(value, shuffled),
                        _ => {
                            return Err(CodegenError::UnsupportedOp(
                                "invalid SimdReduce op".into(),
                            ));
                        }
                    };
                    active /= 2;
                    if step == 1 {
                        break;
                    }
                    step /= 2;
                }
                let out = self.builder.ins().extractlane(value, 0u8);
                Ok(single_scalar(out))
            }
            _ => Err(CodegenError::UnsupportedOp("not a SIMD op".into())),
        }
    }
}
