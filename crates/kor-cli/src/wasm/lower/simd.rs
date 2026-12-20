//! 128-bit SIMD (`0xFD`) lowering for the wasm32 backend
//! (Sprint 48, Faz 1).

use super::*;

#[derive(Debug, Clone, Copy)]
struct SimdShape {
    elem_bits: u16,
    elem_wt: ValType,
    lanes: u32,
    signed: bool,
    float: bool,
}

fn simd_shape(omega: &Omega, ty: KirTypeId) -> WResult<SimdShape> {
    match omega.types.get(ty) {
        Some(KirType::Simd { elem, lanes }) => {
            let info = scalar_info(omega, *elem)
                .ok_or_else(|| unsupported_op("SIMD element is not a scalar type"))?;
            Ok(SimdShape {
                elem_bits: info.bits,
                elem_wt: info.wt,
                lanes: u32::from(*lanes),
                signed: info.signed,
                float: info.float,
            })
        }
        _ => Err(unsupported_op("expected a SIMD type")),
    }
}

impl SimdShape {
    fn elem_info(&self) -> ScalarInfo {
        ScalarInfo {
            wt: self.elem_wt,
            bits: self.elem_bits,
            signed: self.signed,
            float: self.float,
        }
    }
}

impl<'a> Ctx<'a> {
    fn value_simd_shape(&self, v: KirValId) -> WResult<SimdShape> {
        simd_shape(self.omega, self.value_ty(v)?)
    }

    fn result_simd_shape(&self, v: KirValId) -> WResult<SimdShape> {
        self.value_simd_shape(v)
    }

    fn extract_opcode(shape: &SimdShape) -> WResult<u32> {
        Ok(match (shape.elem_bits, shape.float, shape.signed) {
            (32, true, _) => 31,
            (64, true, _) => 33,
            (8, false, true) => 21,
            (8, false, false) => 22,
            (16, false, true) => 24,
            (16, false, false) => 25,
            (32, false, _) => 27,
            (64, false, _) => 29,
            _ => return Err(unsupported_op("invalid SIMD extract shape")),
        })
    }

    fn replace_opcode(shape: &SimdShape) -> WResult<u32> {
        Ok(match (shape.elem_bits, shape.float) {
            (32, true) => 32,
            (64, true) => 34,
            (8, false) => 23,
            (16, false) => 26,
            (32, false) => 28,
            (64, false) => 30,
            _ => return Err(unsupported_op("invalid SIMD replace shape")),
        })
    }

    fn lower_simd_splat(
        &mut self,
        simd_ty: KirTypeId,
        val: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let shape = simd_shape(self.omega, simd_ty)?;
        let info = self.info_of(val)?;
        self.push_scalar(val)?;
        match (info.wt, shape.elem_wt) {
            (a, b) if a == b => {}
            (ValType::I32, ValType::I64) => self.code.push(0xad),
            (ValType::I64, ValType::I32) => self.code.push(0xa7),
            (ValType::I32, ValType::F32) => self.code.push(0xbe),
            (ValType::F32, ValType::I32) => self.code.push(0xbc),
            (ValType::I64, ValType::F64) => self.code.push(0xbf),
            (ValType::F64, ValType::I64) => self.code.push(0xbd),
            (ValType::F32, ValType::F64) => self.code.push(0xbb),
            (ValType::F64, ValType::F32) => self.code.push(0xb6),
            _ => return Err(unsupported_op("splat scalar width mismatch")),
        }
        let opcode = match (shape.elem_bits, shape.float) {
            (8, false) => 15,
            (16, false) => 16,
            (32, false) => 17,
            (64, false) => 18,
            (32, true) => 19,
            (64, true) => 20,
            _ => return Err(unsupported_op("invalid SIMD splat shape")),
        };
        simd(&mut self.code, opcode);
        self.set_comp(result, 0)
    }

    fn lower_simd_unary(&mut self, vec: KirValId, op: u8, results: &[KirValId]) -> WResult<()> {
        let result = single(results)?;
        let shape = self.result_simd_shape(result)?;
        self.push_scalar(vec)?;
        let opcode = match (op, shape.float, shape.elem_bits) {
            (2, true, 32) => 227,
            (2, true, 64) => 239,
            (0, true, 32) => 225,
            (0, true, 64) => 237,
            (0, false, 8) => 97,
            (0, false, 16) => 129,
            (0, false, 32) => 161,
            (0, false, 64) => 193,
            (1, true, 32) => 224,
            (1, true, 64) => 236,
            (1, false, 8) => 96,
            (1, false, 16) => 128,
            (1, false, 32) => 160,
            (1, false, 64) => 192,
            (3, _, _) => 77,
            _ => return Err(unsupported_op("invalid SimdUnary op")),
        };
        simd(&mut self.code, opcode);
        self.set_comp(result, 0)
    }

    fn simd_binary_opcode(shape: &SimdShape, op: u8) -> Option<u32> {
        let b = shape.elem_bits;
        Some(match op {
            0 => match (b, shape.float) {
                (8, false) => 110,
                (16, false) => 142,
                (32, false) => 174,
                (64, false) => 206,
                (32, true) => 228,
                (64, true) => 240,
                _ => return None,
            },
            1 => match (b, shape.float) {
                (8, false) => 113,
                (16, false) => 145,
                (32, false) => 177,
                (64, false) => 209,
                (32, true) => 229,
                (64, true) => 241,
                _ => return None,
            },
            2 => match (b, shape.float) {
                (16, false) => 149,
                (32, false) => 181,
                (64, false) => 213,
                (32, true) => 230,
                (64, true) => 242,
                _ => return None,
            },
            3 => match (b, shape.float) {
                (32, true) => 231,
                (64, true) => 243,
                _ => return None,
            },
            4 => match (b, shape.float, shape.signed) {
                (8, false, true) => 118,
                (8, false, false) => 119,
                (16, false, true) => 150,
                (16, false, false) => 151,
                (32, false, true) => 182,
                (32, false, false) => 183,
                (32, true, _) => 232,
                (64, true, _) => 244,
                _ => return None,
            },
            5 => match (b, shape.float, shape.signed) {
                (8, false, true) => 120,
                (8, false, false) => 121,
                (16, false, true) => 152,
                (16, false, false) => 153,
                (32, false, true) => 184,
                (32, false, false) => 185,
                (32, true, _) => 233,
                (64, true, _) => 245,
                _ => return None,
            },
            _ => return None,
        })
    }

    fn rhs_is_splat(&self, rhs: KirValId) -> bool {
        self.omega
            .values
            .get(rhs)
            .and_then(|value| value.producer)
            .and_then(|node| self.omega.nodes.get(node))
            .is_some_and(|node| matches!(node.op, KirOp::SimdSplat { .. }))
    }

    fn simd_shift_opcode(shape: &SimdShape, op: u8) -> WResult<u32> {
        if shape.float {
            return Err(unsupported_op("SIMD shift on float vector"));
        }
        Ok(match (shape.elem_bits, op) {
            (8, 9) => 107,
            (8, 10) => 109,
            (16, 9) => 139,
            (16, 10) => 141,
            (32, 9) => 171,
            (32, 10) => 173,
            (64, 9) => 203,
            (64, 10) => 205,
            _ => return Err(unsupported_op("invalid SIMD shift shape or op")),
        })
    }

    fn lower_simd_shift(
        &mut self,
        shape: &SimdShape,
        lhs: KirValId,
        rhs: KirValId,
        op: u8,
        result: KirValId,
    ) -> WResult<()> {
        let opcode = Self::simd_shift_opcode(shape, op)?;
        // Wasm SIMD shifts take one i32 shift count per vector, so a splatted
        // amount (the BLAKE3 use) lowers to a single vector shift. Lane 0 of a
        // splat carries the count; i64 counts are wrapped to i32 and wasm masks
        // the count modulo the lane width.
        if self.rhs_is_splat(rhs) {
            let extract_op = Self::extract_opcode(shape)?;
            self.push_scalar(lhs)?;
            self.push_scalar(rhs)?;
            simd_lane(&mut self.code, extract_op, 0);
            if shape.elem_wt == ValType::I64 {
                self.code.push(0xa7); // i32.wrap_i64
            }
            simd(&mut self.code, opcode);
            return self.set_comp(result, 0);
        }
        self.simd_binary_scalarized(shape, op, lhs, rhs, result)
    }

    fn lower_simd_binary(
        &mut self,
        lhs: KirValId,
        rhs: KirValId,
        op: u8,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let shape = self.result_simd_shape(result)?;
        if matches!(op, 9 | 10) {
            return self.lower_simd_shift(&shape, lhs, rhs, op, result);
        }
        self.push_scalar(lhs)?;
        self.push_scalar(rhs)?;
        if (6..=8).contains(&op) {
            let opcode = match op {
                6 => 78,
                7 => 80,
                _ => 81,
            };
            simd(&mut self.code, opcode);
            return self.set_comp(result, 0);
        }
        if let Some(opcode) = Self::simd_binary_opcode(&shape, op) {
            simd(&mut self.code, opcode);
            return self.set_comp(result, 0);
        }
        // No lane op in wasm (i8x16.mul, integer div, i64x2 min/max):
        drop_(&mut self.code);
        drop_(&mut self.code);
        self.simd_binary_scalarized(&shape, op, lhs, rhs, result)
    }

    fn simd_binary_scalarized(
        &mut self,
        shape: &SimdShape,
        op: u8,
        lhs: KirValId,
        rhs: KirValId,
        result: KirValId,
    ) -> WResult<()> {
        let extract_op = Self::extract_opcode(shape)?;
        let replace_op = Self::replace_opcode(shape)?;
        self.get_comp(lhs, 0)?;
        self.set_comp(result, 0)?;
        for lane in 0..shape.lanes {
            let lane_byte = lane as u8;
            self.get_comp(lhs, 0)?;
            simd_lane(&mut self.code, extract_op, lane_byte);
            self.set_scratch(shape.elem_wt, 0)?;
            self.get_comp(rhs, 0)?;
            simd_lane(&mut self.code, extract_op, lane_byte);
            self.set_scratch(shape.elem_wt, 1)?;
            self.emit_simd_scalar_op(shape, op)?;
            self.get_comp(result, 0)?;
            self.get_scratch(shape.elem_wt, 0)?;
            simd_lane(&mut self.code, replace_op, lane_byte);
            self.set_comp(result, 0)?;
        }
        Ok(())
    }

    /// Scalar lane combine: inputs in scratch[elem][0..2], result to [0].
    fn emit_simd_scalar_op(&mut self, shape: &SimdShape, op: u8) -> WResult<()> {
        let wt = shape.elem_wt;
        if shape.float {
            self.get_scratch(wt, 0)?;
            self.get_scratch(wt, 1)?;
            self.code.push(match (op, wt) {
                (0, ValType::F32) => 0x92,
                (0, _) => 0xa0,
                (1, ValType::F32) => 0x93,
                (1, _) => 0xa1,
                (2, ValType::F32) => 0x94,
                (2, _) => 0xa2,
                (3, ValType::F32) => 0x95,
                (3, _) => 0xa3,
                (4, ValType::F32) => 0x96,
                (4, _) => 0xa4,
                (5, ValType::F32) => 0x97,
                _ => 0xa5,
            });
            return self.set_scratch(wt, 0);
        }
        let info = shape.elem_info();
        match op {
            0 => {
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.code.push(Self::bin_opcode("add", info));
                self.set_scratch(wt, 0)
            }
            1 => {
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.code.push(Self::bin_opcode("sub", info));
                self.set_scratch(wt, 0)
            }
            2 => {
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.code.push(Self::bin_opcode("mul", info));
                self.set_scratch(wt, 0)
            }
            3 => {
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.code.push(Self::bin_opcode("div", info));
                self.set_scratch(wt, 0)
            }
            4 | 5 => {
                // select: [a, b, flag]; flag = (a < b) min / (a > b) max.
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                self.code
                    .push(match (op, wt == ValType::I64, shape.signed) {
                        (4, false, true) => 0x48,
                        (4, false, false) => 0x49,
                        (4, true, true) => 0x53,
                        (4, true, false) => 0x54,
                        (5, false, true) => 0x4a,
                        (5, false, false) => 0x4b,
                        (5, true, true) => 0x55,
                        _ => 0x56,
                    });
                self.code.push(0x1b);
                self.set_scratch(wt, 0)
            }
            9 | 10 => {
                let shift_op = match (wt, op) {
                    (ValType::I64, 9) => 0x86, // i64.shl
                    (ValType::I64, _) => 0x88, // i64.shr_u
                    (_, 9) => 0x74,            // i32.shl
                    _ => 0x76,                 // i32.shr_u
                };
                self.get_scratch(wt, 0)?;
                self.get_scratch(wt, 1)?;
                // Scalar i32 shifts mask modulo 32, so narrow lanes need
                // their shift count reduced modulo the lane width.
                match shape.elem_bits {
                    8 => {
                        i32_const(&mut self.code, 7);
                        self.code.push(0x71); // i32.and
                    }
                    16 => {
                        i32_const(&mut self.code, 15);
                        self.code.push(0x71); // i32.and
                    }
                    _ => {}
                }
                self.code.push(shift_op);
                self.set_scratch(wt, 0)
            }
            _ => Err(unsupported_op("invalid scalarized SIMD op")),
        }
    }

    fn lower_simd_cmp(
        &mut self,
        lhs: KirValId,
        rhs: KirValId,
        op: u8,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let shape = self.value_simd_shape(lhs)?;
        let opcode: u32 = if shape.float {
            let base: u32 = if shape.elem_bits == 32 { 65 } else { 71 };
            base + u32::from(op)
        } else if shape.elem_bits == 64 {
            if !shape.signed {
                return self.simd_cmp_scalarized(&shape, op, lhs, rhs, result);
            }
            214 + u32::from(op)
        } else {
            let base: u32 = match shape.elem_bits {
                8 => 35,
                16 => 45,
                _ => 55,
            };
            if shape.signed {
                base + [0, 1, 2, 6, 4, 8][op as usize]
            } else {
                base + [0, 1, 3, 7, 5, 9][op as usize]
            }
        };
        self.push_scalar(lhs)?;
        self.push_scalar(rhs)?;
        simd(&mut self.code, opcode);
        self.set_comp(result, 0)
    }

    fn simd_cmp_scalarized(
        &mut self,
        shape: &SimdShape,
        op: u8,
        lhs: KirValId,
        rhs: KirValId,
        result: KirValId,
    ) -> WResult<()> {
        // i64x2 unsigned comparisons: extract lanes, scalar unsigned
        // compare, expand the 0/1 flag to a 0/-1 mask lane.
        let extract_op = Self::extract_opcode(shape)?;
        let replace_op = Self::replace_opcode(shape)?;
        self.get_comp(lhs, 0)?;
        self.set_comp(result, 0)?;
        for lane in 0..shape.lanes {
            let lane_byte = lane as u8;
            self.get_comp(lhs, 0)?;
            simd_lane(&mut self.code, extract_op, lane_byte);
            self.set_scratch(shape.elem_wt, 0)?;
            self.get_comp(rhs, 0)?;
            simd_lane(&mut self.code, extract_op, lane_byte);
            self.set_scratch(shape.elem_wt, 1)?;
            self.get_scratch(shape.elem_wt, 0)?;
            self.get_scratch(shape.elem_wt, 1)?;
            self.code.push(match op {
                0 => 0x51,
                1 => 0x52,
                2 => 0x54,
                3 => 0x56,
                4 => 0x58,
                _ => 0x5a,
            });
            // mask = -flag (i64)
            i64_const(&mut self.code, 0);
            self.code.push(0xad);
            self.code.push(0x7d); // i64.sub: 0 - ext
            self.set_scratch(shape.elem_wt, 0)?;
            self.get_comp(result, 0)?;
            self.get_scratch(shape.elem_wt, 0)?;
            simd_lane(&mut self.code, replace_op, lane_byte);
            self.set_comp(result, 0)?;
        }
        Ok(())
    }

    fn lower_simd_bitmask(&mut self, vec: KirValId, results: &[KirValId]) -> WResult<()> {
        let result = single(results)?;
        let shape = self.value_simd_shape(vec)?;
        if !shape.float {
            let opcode = match shape.elem_bits {
                8 => 100,
                16 => 132,
                32 => 164,
                _ => 196,
            };
            self.push_scalar(vec)?;
            simd(&mut self.code, opcode);
            return self.set_comp(result, 0);
        }
        // Float lanes have no bitmask op: sign bits via reinterpret.
        i32_const(&mut self.code, 0);
        self.set_comp(result, 0)?;
        let extract_op = Self::extract_opcode(&shape)?;
        for lane in 0..shape.lanes {
            self.get_comp(vec, 0)?;
            simd_lane(&mut self.code, extract_op, lane as u8);
            if shape.elem_bits == 32 {
                self.code.push(0xbc); // i32.reinterpret_f32
            } else {
                self.code.push(0xbd); // i64.reinterpret_f64
                self.code.push(0xa7);
            }
            i32_const(&mut self.code, 0);
            self.code.push(0x48); // i32.lt_s
            if_(&mut self.code);
            self.get_comp(result, 0)?;
            i32_const(&mut self.code, 1i64 << lane);
            self.code.push(0x72);
            self.set_comp(result, 0)?;
            end(&mut self.code);
        }
        Ok(())
    }

    fn lower_simd_reduce(&mut self, vec: KirValId, op: u8, results: &[KirValId]) -> WResult<()> {
        let result = single(results)?;
        let shape = self.value_simd_shape(vec)?;
        if shape.lanes == 0 {
            return Err(unsupported_op("reduce of empty vector"));
        }
        let extract_op = Self::extract_opcode(&shape)?;
        self.get_comp(vec, 0)?;
        simd_lane(&mut self.code, extract_op, 0);
        self.set_comp(result, 0)?;
        for lane in 1..shape.lanes {
            self.get_comp(vec, 0)?;
            simd_lane(&mut self.code, extract_op, lane as u8);
            self.set_scratch(shape.elem_wt, 1)?;
            self.get_comp(result, 0)?;
            self.set_scratch(shape.elem_wt, 0)?;
            let scalar_op = match op {
                0 => 0,
                1 => 4,
                2 => 5,
                _ => return Err(unsupported_op("invalid SimdReduce op")),
            };
            self.emit_simd_scalar_op(&shape, scalar_op)?;
            self.get_scratch(shape.elem_wt, 0)?;
            self.set_comp(result, 0)?;
        }
        Ok(())
    }
}

impl<'a> Ctx<'a> {
    pub(super) fn lower_simd_node(&mut self, op: &KirOp, results: &[KirValId]) -> WResult<bool> {
        match op {
            KirOp::SimdSplat { simd_ty, val } => {
                self.lower_simd_splat(*simd_ty, *val, results)?;
                Ok(false)
            }
            KirOp::SimdLoad { ptr, simd_ty, .. } => {
                let result = single(&results[..1])?;
                let _ = simd_ty;
                self.push_addr(*ptr)?;
                simd(&mut self.code, 0);
                memarg(&mut self.code, 4, 0);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdStore { ptr, vec, .. } => {
                self.push_addr(*ptr)?;
                self.push_scalar(*vec)?;
                simd(&mut self.code, 11);
                memarg(&mut self.code, 4, 0);
                Ok(false)
            }
            KirOp::SimdUnary { vec, op } => {
                self.lower_simd_unary(*vec, *op, results)?;
                Ok(false)
            }
            KirOp::SimdBinary { lhs, rhs, op } => {
                self.lower_simd_binary(*lhs, *rhs, *op, results)?;
                Ok(false)
            }
            KirOp::SimdFma { a, b, c } => {
                let result = single(results)?;
                let shape = self.result_simd_shape(result)?;
                if !shape.float {
                    return Err(unsupported_op("SimdFma on non-float vector"));
                }
                let (mul_op, add_op) = if shape.elem_bits == 32 {
                    (230, 228)
                } else {
                    (242, 240)
                };
                self.push_scalar(*a)?;
                self.push_scalar(*b)?;
                simd(&mut self.code, mul_op);
                self.push_scalar(*c)?;
                simd(&mut self.code, add_op);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdCmp { lhs, rhs, op } => {
                self.lower_simd_cmp(*lhs, *rhs, *op, results)?;
                Ok(false)
            }
            KirOp::SimdSelect {
                mask,
                on_true,
                on_false,
            } => {
                let result = single(results)?;
                self.push_scalar(*on_true)?;
                self.push_scalar(*on_false)?;
                self.push_scalar(*mask)?;
                simd(&mut self.code, 82);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdExtract { vec, lane } => {
                let result = single(results)?;
                let shape = self.value_simd_shape(*vec)?;
                self.push_scalar(*vec)?;
                simd_lane(&mut self.code, Self::extract_opcode(&shape)?, *lane);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdReplace { vec, val, lane } => {
                let result = single(results)?;
                let shape = self.result_simd_shape(result)?;
                self.push_scalar(*vec)?;
                self.push_scalar(*val)?;
                simd_lane(&mut self.code, Self::replace_opcode(&shape)?, *lane);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdShuffle {
                lhs,
                rhs,
                mask_lo,
                mask_hi,
            } => {
                let result = single(results)?;
                self.push_scalar(*lhs)?;
                self.push_scalar(*rhs)?;
                simd(&mut self.code, 13);
                self.code.extend_from_slice(&mask_lo.to_le_bytes());
                self.code.extend_from_slice(&mask_hi.to_le_bytes());
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SimdBitmask { vec } => {
                self.lower_simd_bitmask(*vec, results)?;
                Ok(false)
            }
            KirOp::SimdReduce { vec, op } => {
                self.lower_simd_reduce(*vec, *op, results)?;
                Ok(false)
            }
            _ => Err(unsupported_op("operation is not a SIMD op")),
        }
    }
}
