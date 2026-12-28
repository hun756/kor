//! Scalar and aggregate KIR op lowering plus the node dispatch
//! (`lower_node`) for the wasm32 backend (Sprint 48, Faz 1).

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OvKind {
    Add,
    Sub,
    Mul,
}

impl<'a> Ctx<'a> {
    /// Compute `a op b` into the value scratch (operand width) and the
    /// overflow flag into scratch i32[0]. Widths below 64 bits widen to
    /// i64 and range-check; 64-bit mul uses a guarded division check.
    fn emit_overflow_arith(
        &mut self,
        kind: OvKind,
        a: KirValId,
        b: KirValId,
        info: ScalarInfo,
    ) -> WResult<()> {
        if info.is_wide() {
            return Err(unsupported_op(
                "saturating/checked arithmetic is not implemented for 128-bit values",
            ));
        }
        let flag = self.scratch(ValType::I32, 0)?;
        if info.bits < 64 {
            // Widen both operands to i64.
            for v in [a, b] {
                self.push_scalar(v)?;
                self.code.push(if info.signed { 0xac } else { 0xad });
            }
            self.code.push(match kind {
                OvKind::Add => 0x7c,
                OvKind::Sub => 0x7d,
                OvKind::Mul => 0x7e,
            });
            self.set_scratch(ValType::I64, 0)?;
            // flag
            if info.signed {
                let max = (1i64 << (info.bits - 1)) - 1;
                let min = -(1i64 << (info.bits - 1));
                self.get_scratch(ValType::I64, 0)?;
                i64_const(&mut self.code, max);
                self.code.push(0x55); // i64.gt_s
                self.get_scratch(ValType::I64, 0)?;
                i64_const(&mut self.code, min);
                self.code.push(0x53); // i64.lt_s
                self.code.push(0x84); // i64.or
            } else {
                match kind {
                    OvKind::Sub => {
                        self.push_as_i64(a)?;
                        self.push_as_i64(b)?;
                        self.code.push(0x53);
                    }
                    _ => {
                        self.get_scratch(ValType::I64, 0)?;
                        i64_const(&mut self.code, (1i64 << info.bits) - 1);
                        self.code.push(0x55);
                    }
                }
            }
            self.code.push(0xa7); // i32.wrap_i64
            local_set(&mut self.code, flag);
            // value scratch (target width)
            self.get_scratch(ValType::I64, 0)?;
            self.code.push(0xa7);
            self.set_scratch(ValType::I32, 1)?;
            return Ok(());
        }
        // 64-bit path.
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        self.code.push(match kind {
            OvKind::Add => 0x7c,
            OvKind::Sub => 0x7d,
            OvKind::Mul => 0x7e,
        });
        self.set_scratch(ValType::I64, 0)?;
        match kind {
            OvKind::Add if info.signed => {
                self.push_scalar(a)?;
                self.get_scratch(ValType::I64, 0)?;
                self.code.push(0x85); // xor
                self.push_scalar(b)?;
                self.get_scratch(ValType::I64, 0)?;
                self.code.push(0x85);
                self.code.push(0x83); // and
                i64_const(&mut self.code, 0);
                self.code.push(0x53);
            }
            OvKind::Add => {
                self.get_scratch(ValType::I64, 0)?;
                self.push_scalar(a)?;
                self.code.push(0x54); // i64.lt_u
            }
            OvKind::Sub if info.signed => {
                self.push_scalar(a)?;
                self.push_scalar(b)?;
                self.code.push(0x85);
                self.push_scalar(a)?;
                self.get_scratch(ValType::I64, 0)?;
                self.code.push(0x85);
                self.code.push(0x83);
                i64_const(&mut self.code, 0);
                self.code.push(0x53);
            }
            OvKind::Sub => {
                self.push_scalar(a)?;
                self.push_scalar(b)?;
                self.code.push(0x54);
            }
            OvKind::Mul => {
                i32_const(&mut self.code, 0);
                local_set(&mut self.code, flag);
                self.push_scalar(a)?;
                i64_const(&mut self.code, 0);
                self.code.push(0x52); // i64.ne
                if_(&mut self.code);
                if info.signed {
                    // (a == MIN && b == -1) || (b == MIN && a == -1)
                    self.push_scalar(a)?;
                    i64_const(&mut self.code, i64::MIN);
                    self.code.push(0x51);
                    if_(&mut self.code);
                    self.push_scalar(b)?;
                    i64_const(&mut self.code, -1);
                    self.code.push(0x51);
                    if_(&mut self.code);
                    i32_const(&mut self.code, 1);
                    local_set(&mut self.code, flag);
                    end(&mut self.code);
                    end(&mut self.code);
                    self.push_scalar(b)?;
                    i64_const(&mut self.code, i64::MIN);
                    self.code.push(0x51);
                    if_(&mut self.code);
                    self.push_scalar(a)?;
                    i64_const(&mut self.code, -1);
                    self.code.push(0x51);
                    if_(&mut self.code);
                    i32_const(&mut self.code, 1);
                    local_set(&mut self.code, flag);
                    end(&mut self.code);
                    end(&mut self.code);
                }
                local_get(&mut self.code, flag);
                self.code.push(0x45); // eqz
                if_(&mut self.code);
                self.get_scratch(ValType::I64, 0)?;
                self.push_scalar(a)?;
                self.code.push(if info.signed { 0x7f } else { 0x80 });
                self.push_scalar(b)?;
                self.code.push(0x52);
                self.code.push(0xa7);
                local_set(&mut self.code, flag);
                end(&mut self.code);
                end(&mut self.code);
                return Ok(());
            }
        }
        self.code.push(0xa7);
        local_set(&mut self.code, flag);
        Ok(())
    }

    fn value_scratch_for(&self, info: ScalarInfo) -> WResult<u32> {
        if info.bits < 64 {
            self.scratch(ValType::I32, 1)
        } else {
            self.scratch(ValType::I64, 0)
        }
    }

    fn lower_checked(
        &mut self,
        kind: OvKind,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        self.emit_overflow_arith(kind, a, b, info)?;
        let flag = self.scratch(ValType::I32, 0)?;
        let val_scratch = self.value_scratch_for(info)?;
        // is_some = !overflow
        local_get(&mut self.code, flag);
        self.code.push(0x45);
        self.set_comp(result, 0)?;
        // val = overflow ? 0 : computed (select: [val1, val2, cond])
        self.push_const_int(info, 0);
        local_get(&mut self.code, val_scratch);
        local_get(&mut self.code, flag);
        self.code.push(0x1b); // select
        self.set_comp(result, 1)
    }

    fn lower_div_checked(&mut self, a: KirValId, b: KirValId, results: &[KirValId]) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        if info.is_wide() {
            return Err(unsupported_op(
                "checked division is not implemented for 128-bit values",
            ));
        }
        let flag = self.scratch(ValType::I32, 0)?;
        // invalid = (b == 0)
        self.push_scalar(b)?;
        self.push_const_int(info, 0);
        self.code
            .push(if info.wt == ValType::I64 { 0x51 } else { 0x46 });
        local_set(&mut self.code, flag);
        if info.signed {
            let min_value: i64 = if info.bits >= 64 {
                i64::MIN
            } else {
                -(1i64 << (info.bits - 1))
            };
            local_get(&mut self.code, flag);
            self.push_scalar(a)?;
            self.push_const_int(info, min_value);
            self.code
                .push(if info.wt == ValType::I64 { 0x51 } else { 0x46 });
            self.push_scalar(b)?;
            self.push_const_int(info, -1);
            self.code
                .push(if info.wt == ValType::I64 { 0x51 } else { 0x46 });
            self.code
                .push(if info.wt == ValType::I64 { 0x83 } else { 0x71 });
            self.code
                .push(if info.wt == ValType::I64 { 0x84 } else { 0x72 });
            local_set(&mut self.code, flag);
        }
        local_get(&mut self.code, flag);
        if_(&mut self.code);
        i32_const(&mut self.code, 0);
        self.set_comp(result, 0)?;
        self.push_const_int(info, 0);
        self.set_comp(result, 1)?;
        else_(&mut self.code);
        i32_const(&mut self.code, 1);
        self.set_comp(result, 0)?;
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        self.code.push(match (info.wt, info.signed) {
            (ValType::I64, true) => 0x7f,
            (ValType::I64, false) => 0x80,
            (_, true) => 0x6d,
            _ => 0x6e,
        });
        self.set_comp(result, 1)?;
        end(&mut self.code);
        Ok(())
    }

    fn lower_saturating(
        &mut self,
        kind: OvKind,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        if info.is_wide() {
            return Err(unsupported_op(
                "saturating arithmetic is not implemented for 128-bit values",
            ));
        }
        if info.bits == 0 {
            return Err(unsupported_op("saturating arithmetic on non-int"));
        }
        self.emit_overflow_arith(kind, a, b, info)?;
        let flag = self.scratch(ValType::I32, 0)?;
        let val_scratch = self.value_scratch_for(info)?;
        // Saturated bound staged in i64 scratch[1] (distinct from the
        // value scratch at every width).
        let sat_local = self.scratch(ValType::I64, 1)?;
        if info.signed {
            let max: i64 = if info.bits >= 64 {
                i64::MAX
            } else {
                (1i64 << (info.bits - 1)) - 1
            };
            let min: i64 = if info.bits >= 64 {
                i64::MIN
            } else {
                -(1i64 << (info.bits - 1))
            };
            i64_const(&mut self.code, min);
            i64_const(&mut self.code, max);
            self.push_scalar(a)?;
            self.push_const_int(info, 0);
            self.code
                .push(if info.wt == ValType::I64 { 0x53 } else { 0x48 });
            self.code.push(0x1b);
        } else {
            match kind {
                OvKind::Sub => i64_const(&mut self.code, 0),
                _ => {
                    let max: i64 = if info.bits >= 64 {
                        -1
                    } else {
                        (1i64 << info.bits) - 1
                    };
                    i64_const(&mut self.code, max);
                }
            }
        }
        local_set(&mut self.code, sat_local);
        local_get(&mut self.code, sat_local);
        if info.wt == ValType::I32 {
            self.code.push(0xa7); // wrap sat to result width
        }
        local_get(&mut self.code, val_scratch);
        local_get(&mut self.code, flag);
        self.code.push(0x1b);
        self.set_comp(result, 0)
    }
}

impl<'a> Ctx<'a> {
    fn load_opcode(info: ScalarInfo) -> (u8, u32) {
        match info.wt {
            ValType::I32 => match info.bits {
                8 => (if info.signed { 0x2c } else { 0x2d }, 0),
                16 => (if info.signed { 0x2e } else { 0x2f }, 1),
                _ => (0x28, 2),
            },
            ValType::I64 => match info.bits {
                8 => (if info.signed { 0x30 } else { 0x31 }, 0),
                16 => (if info.signed { 0x32 } else { 0x33 }, 1),
                32 => (if info.signed { 0x34 } else { 0x35 }, 2),
                _ => (0x29, 3),
            },
            ValType::F32 => (0x2a, 2),
            ValType::F64 => (0x2b, 3),
            ValType::V128 => (0x00, 4),
        }
    }

    fn store_opcode(info: ScalarInfo) -> (u8, u32) {
        match info.wt {
            ValType::I32 => match info.bits {
                8 => (0x3a, 0),
                16 => (0x3b, 1),
                _ => (0x36, 2),
            },
            ValType::I64 => match info.bits {
                8 => (0x3c, 0),
                16 => (0x3d, 1),
                32 => (0x3e, 2),
                _ => (0x37, 3),
            },
            ValType::F32 => (0x38, 2),
            ValType::F64 => (0x39, 3),
            ValType::V128 => (0x0b, 4),
        }
    }

    fn emit_load(&mut self, info: ScalarInfo, offset: u32) -> WResult<()> {
        let (opcode, align) = Self::load_opcode(info);
        if info.wt == ValType::V128 {
            simd(&mut self.code, 0);
        } else {
            self.code.push(opcode);
        }
        memarg(&mut self.code, align, offset);
        Ok(())
    }

    fn emit_store(&mut self, info: ScalarInfo, offset: u32) -> WResult<()> {
        let (opcode, align) = Self::store_opcode(info);
        if info.wt == ValType::V128 {
            simd(&mut self.code, 11);
        } else {
            self.code.push(opcode);
        }
        memarg(&mut self.code, align, offset);
        Ok(())
    }

    fn lower_load(&mut self, ptr: KirValId, results: &[KirValId]) -> WResult<()> {
        if results.len() != 2 {
            return Err(unsupported_op("MemLoad must produce a value and a state"));
        }
        let result_ty = self.value_ty(results[0])?;
        if matches!(self.omega.types.get(result_ty), Some(KirType::Slice { .. })) {
            self.push_addr(ptr)?;
            self.code.push(0x29); // i64.load
            memarg(&mut self.code, 3, 0);
            self.set_comp(results[0], 0)?;
            self.push_addr(ptr)?;
            self.code.push(0x29);
            memarg(&mut self.code, 3, 8);
            self.set_comp(results[0], 1)?;
            return Ok(());
        }
        let info = scalar_info(self.omega, result_ty)
            .ok_or_else(|| unsupported_op("MemLoad result is not a runtime type"))?;
        if info.is_wide() {
            return self.lower_wide_load(ptr, results[0]);
        }
        self.push_addr(ptr)?;
        self.emit_load(info, 0)?;
        self.set_comp(results[0], 0)
    }

    fn lower_store(&mut self, ptr: KirValId, value: KirValId) -> WResult<()> {
        let value_ty = self.value_ty(value)?;
        if matches!(self.omega.types.get(value_ty), Some(KirType::Slice { .. })) {
            self.push_addr(ptr)?;
            self.get_comp(value, 0)?;
            self.code.push(0x37); // i64.store
            memarg(&mut self.code, 3, 0);
            self.push_addr(ptr)?;
            self.get_comp(value, 1)?;
            self.code.push(0x37);
            memarg(&mut self.code, 3, 8);
            return Ok(());
        }
        let info = self.info_of(value)?;
        if info.is_wide() {
            return self.lower_wide_store(ptr, value);
        }
        self.push_addr(ptr)?;
        self.push_scalar(value)?;
        self.emit_store(info, 0)
    }

    fn lower_stack_slot(&mut self, elem_ty: KirTypeId, results: &[KirValId]) -> WResult<()> {
        let result = single(results)?;
        let (size, align) = match self.omega.types.get(elem_ty) {
            Some(KirType::Struct { size, align, .. }) => (*size, *align),
            Some(KirType::TaggedUnion { size, align, .. }) => (*size, *align),
            Some(KirType::Array {
                len, stride, align, ..
            }) => {
                let size = u32::try_from(*len)
                    .unwrap_or(u32::MAX)
                    .saturating_mul(*stride)
                    .max(1);
                (size, *align)
            }
            Some(KirType::Slice { .. }) => (16, 8),
            _ => {
                let info = scalar_info(self.omega, elem_ty)
                    .ok_or_else(|| unsupported_op("StackSlot element is not a runtime type"))?;
                let size = (u32::from(info.bits) / 8).max(1);
                (size, size)
            }
        };
        let alloc_size = size.max(1).div_ceil(16) * 16;
        let tmp = self.scratch(ValType::I32, 0)?;
        global_get(&mut self.code, runtime::GLOBAL_SP);
        local_set(&mut self.code, tmp);
        local_get(&mut self.code, tmp);
        i32_const(&mut self.code, i64::from(alloc_size));
        self.code.push(0x6b);
        local_set(&mut self.code, tmp);
        if align > 1 {
            local_get(&mut self.code, tmp);
            i32_const(&mut self.code, -(i64::from(align)));
            self.code.push(0x71);
            local_set(&mut self.code, tmp);
        }
        local_get(&mut self.code, tmp);
        global_set(&mut self.code, runtime::GLOBAL_SP);
        local_get(&mut self.code, tmp);
        self.code.push(0xad); // extend_u
        self.set_comp(result, 0)
    }

    fn lower_address_offset(
        &mut self,
        base: KirValId,
        byte_offset: u32,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        self.push_scalar(base)?;
        i64_const(&mut self.code, i64::from(byte_offset));
        self.code.push(0x7c);
        self.set_comp(result, 0)
    }

    fn lower_int_cast(
        &mut self,
        val: KirValId,
        dst_ty: KirTypeId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let src = self.info_of(val)?;
        let dst = scalar_info(self.omega, dst_ty)
            .ok_or_else(|| unsupported_op("int cast target is not a runtime type"))?;
        if src.is_wide() || dst.is_wide() {
            return self.lower_wide_int_cast(src, dst, val, result);
        }
        self.push_scalar(val)?;
        match (src.wt, dst.wt) {
            (ValType::F32, ValType::F64) => self.code.push(0xbb),
            (ValType::F64, ValType::F32) => self.code.push(0xb6),
            (ValType::F32, ValType::F32) | (ValType::F64, ValType::F64) => {}
            (ValType::F32, ValType::I32) => {
                misc(&mut self.code, if dst.signed { 0 } else { 1 }, &[])
            }
            (ValType::F64, ValType::I32) => {
                misc(&mut self.code, if dst.signed { 2 } else { 3 }, &[])
            }
            (ValType::F32, ValType::I64) => {
                misc(&mut self.code, if dst.signed { 4 } else { 5 }, &[])
            }
            (ValType::F64, ValType::I64) => {
                misc(&mut self.code, if dst.signed { 6 } else { 7 }, &[])
            }
            (ValType::I32, ValType::F32) => self.code.push(if src.signed { 0xb2 } else { 0xb3 }),
            (ValType::I32, ValType::F64) => self.code.push(if src.signed { 0xb7 } else { 0xb8 }),
            (ValType::I64, ValType::F32) => self.code.push(if src.signed { 0xb4 } else { 0xb5 }),
            (ValType::I64, ValType::F64) => self.code.push(if src.signed { 0xb9 } else { 0xba }),
            (ValType::I32, ValType::I64) => self.code.push(if src.signed { 0xac } else { 0xad }),
            (ValType::I64, ValType::I32) => {
                self.code.push(0xa7);
                if dst.bits < 32 {
                    self.emit_narrow_i32(dst);
                }
            }
            (ValType::I32, ValType::I32) => {
                if dst.bits < 32 {
                    self.emit_narrow_i32(dst);
                }
            }
            (ValType::I64, ValType::I64) => {
                if dst.bits < 64 {
                    let shift = 64 - u32::from(dst.bits);
                    if dst.signed {
                        i64_const(&mut self.code, i64::from(shift));
                        self.code.push(0x86); // shl
                        i64_const(&mut self.code, i64::from(shift));
                        self.code.push(0x87); // shr_s
                    } else {
                        i64_const(&mut self.code, (1i64 << dst.bits) - 1);
                        self.code.push(0x83); // and
                    }
                }
            }
            _ => return Err(unsupported_op("unsupported cast combination")),
        }
        self.set_comp(result, 0)
    }

    pub(super) fn emit_narrow_i32(&mut self, dst: ScalarInfo) {
        let shift = 32 - u32::from(dst.bits);
        if dst.signed {
            i32_const(&mut self.code, i64::from(shift));
            self.code.push(0x74); // i32.shl
            i32_const(&mut self.code, i64::from(shift));
            self.code.push(0x75); // i32.shr_s
        } else {
            i32_const(&mut self.code, (1i64 << dst.bits) - 1);
            self.code.push(0x71); // i32.and
        }
    }

    pub(super) fn bin_opcode(kind: &str, info: ScalarInfo) -> u8 {
        let i64w = info.wt == ValType::I64;
        match (kind, i64w, info.signed) {
            ("add", false, _) => 0x6a,
            ("add", true, _) => 0x7c,
            ("sub", false, _) => 0x6b,
            ("sub", true, _) => 0x7d,
            ("mul", false, _) => 0x6c,
            ("mul", true, _) => 0x7e,
            ("div", false, true) => 0x6d,
            ("div", false, false) => 0x6e,
            ("div", true, true) => 0x7f,
            ("div", true, false) => 0x80,
            ("rem", false, true) => 0x6f,
            ("rem", false, false) => 0x70,
            ("rem", true, true) => 0x81,
            ("rem", true, false) => 0x82,
            ("and", false, _) => 0x71,
            ("and", true, _) => 0x83,
            ("or", false, _) => 0x72,
            ("or", true, _) => 0x84,
            ("xor", false, _) => 0x73,
            ("xor", true, _) => 0x85,
            _ => 0x00,
        }
    }

    /// WP10: the integer comparison driving an atomic min/max. Total over
    /// (want_min, is-i64, signed); the verifier restricts atomic pointees to
    /// bool/integers/pointers, so no non-integer case can reach here.
    pub(super) fn minmax_cmp(want_min: bool, info: ScalarInfo) -> u8 {
        match (want_min, info.wt == ValType::I64, info.signed) {
            (true, false, true) => 0x48,   // i32.lt_s
            (true, false, false) => 0x49,  // i32.lt_u
            (true, true, true) => 0x53,    // i64.lt_s
            (true, true, false) => 0x54,   // i64.lt_u
            (false, false, true) => 0x4a,  // i32.gt_s
            (false, false, false) => 0x4b, // i32.gt_u
            (false, true, true) => 0x55,   // i64.gt_s
            (false, true, false) => 0x56,  // i64.gt_u
        }
    }

    fn lower_bin_int(
        &mut self,
        kind: &str,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        if info.is_wide() {
            return Err(unsupported_op("128-bit binary op reached narrow lowering"));
        }
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        self.code.push(Self::bin_opcode(kind, info));
        self.set_comp(result, 0)
    }

    fn lower_cmp_int(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        let opcode = match (op, info.wt == ValType::I64, info.signed) {
            (KirOp::CmpEq(..), false, _) => 0x46,
            (KirOp::CmpEq(..), true, _) => 0x51,
            (KirOp::CmpNe(..), false, _) => 0x47,
            (KirOp::CmpNe(..), true, _) => 0x52,
            (KirOp::CmpSlt(..), false, true) => 0x48,
            (KirOp::CmpSlt(..), false, false) => 0x49,
            (KirOp::CmpSlt(..), true, true) => 0x53,
            (KirOp::CmpSlt(..), true, false) => 0x54,
            (KirOp::CmpSgt(..), false, true) => 0x4a,
            (KirOp::CmpSgt(..), false, false) => 0x4b,
            (KirOp::CmpSgt(..), true, true) => 0x55,
            (KirOp::CmpSgt(..), true, false) => 0x56,
            (KirOp::CmpSle(..), false, true) => 0x4c,
            (KirOp::CmpSle(..), false, false) => 0x4d,
            (KirOp::CmpSle(..), true, true) => 0x57,
            (KirOp::CmpSle(..), true, false) => 0x58,
            (KirOp::CmpSge(..), false, true) => 0x4e,
            (KirOp::CmpSge(..), false, false) => 0x4f,
            (KirOp::CmpSge(..), true, true) => 0x59,
            (KirOp::CmpSge(..), true, false) => 0x5a,
            _ => return Err(unsupported_op("bad comparison")),
        };
        self.code.push(opcode);
        self.set_comp(result, 0)
    }

    pub(super) fn lower_node(&mut self, node_id: kor_kir::KirNodeId) -> WResult<bool> {
        let node = self
            .omega
            .nodes
            .get(node_id)
            .ok_or_else(|| unsupported_op("unknown node"))?
            .clone();
        let results = node.results.as_slice();
        match &node.op {
            KirOp::ConstInt { ty, value } => {
                let result = single(results)?;
                let info = scalar_info(self.omega, *ty)
                    .or_else(|| self.info_of(result).ok())
                    .ok_or_else(|| unsupported_op("ConstInt result is not a runtime type"))?;
                if info.is_wide() {
                    self.lower_wide_const(result, *value)?;
                } else {
                    self.push_const_int(info, *value as i64);
                    self.set_comp(result, 0)?;
                }
                Ok(false)
            }
            KirOp::ConstBool(value) => {
                let result = single(results)?;
                i32_const(&mut self.code, i64::from(u8::from(*value)));
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::ConstFloat { bits, .. } => {
                let result = single(results)?;
                let info = self.info_of(result)?;
                match info.wt {
                    ValType::F32 => f32_const(&mut self.code, *bits as u32),
                    ValType::F64 => f64_const(&mut self.code, *bits),
                    _ => return Err(unsupported_op("ConstFloat result is not F32 or F64")),
                }
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::AddExact(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("add", true, *a, *b, results)?;
                } else {
                    self.lower_bin_int("add", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::AddWrap(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("add", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("add", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::SubExact(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("sub", true, *a, *b, results)?;
                } else {
                    self.lower_bin_int("sub", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::SubWrap(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("sub", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("sub", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::MulExact(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("mul", true, *a, *b, results)?;
                } else {
                    self.lower_bin_int("mul", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::MulWrap(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("mul", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("mul", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::DivExact(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_div(*a, *b, false, results)?;
                } else {
                    self.lower_bin_int("div", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::RemExact(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_div(*a, *b, true, results)?;
                } else {
                    self.lower_bin_int("rem", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::AddSat(a, b) => {
                self.lower_saturating(OvKind::Add, *a, *b, results)?;
                Ok(false)
            }
            KirOp::SubSat(a, b) => {
                self.lower_saturating(OvKind::Sub, *a, *b, results)?;
                Ok(false)
            }
            KirOp::MulSat(a, b) => {
                self.lower_saturating(OvKind::Mul, *a, *b, results)?;
                Ok(false)
            }
            KirOp::AddChecked(a, b) => {
                self.lower_checked(OvKind::Add, *a, *b, results)?;
                Ok(false)
            }
            KirOp::SubChecked(a, b) => {
                self.lower_checked(OvKind::Sub, *a, *b, results)?;
                Ok(false)
            }
            KirOp::MulChecked(a, b) => {
                self.lower_checked(OvKind::Mul, *a, *b, results)?;
                Ok(false)
            }
            KirOp::DivChecked(a, b) => {
                self.lower_div_checked(*a, *b, results)?;
                Ok(false)
            }
            KirOp::BitAnd(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("and", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("and", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::BitOr(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("or", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("or", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::BitXor(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_arith("xor", false, *a, *b, results)?;
                } else {
                    self.lower_bin_int("xor", *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::BitNot(value) => {
                let result = single(results)?;
                let info = self.info_of(*value)?;
                if info.is_wide() {
                    self.lower_wide_bitnot(*value, results)?;
                    return Ok(false);
                }
                self.push_scalar(*value)?;
                if info.wt == ValType::I64 {
                    i64_const(&mut self.code, -1);
                    self.code.push(0x85);
                } else if info.wt == ValType::I32 {
                    i32_const(&mut self.code, -1);
                    self.code.push(0x73);
                } else {
                    return Err(unsupported_op("BitNot on non-int"));
                }
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::ShlExact(a, b) | KirOp::ShrExact(a, b) => {
                let result = single(results)?;
                let info = self.info_of(*a)?;
                if info.is_wide() {
                    let is_shl = matches!(&node.op, KirOp::ShlExact(..));
                    self.lower_wide_shift(is_shl, *a, *b, results)?;
                    return Ok(false);
                }
                let rhs_info = self.info_of(*b)?;
                self.push_scalar(*a)?;
                self.push_scalar(*b)?;
                if rhs_info.wt == ValType::I32 && info.wt == ValType::I64 {
                    self.code.push(0xad);
                } else if rhs_info.wt == ValType::I64 && info.wt == ValType::I32 {
                    self.code.push(0xa7);
                }
                let opcode = match (&node.op, info.wt) {
                    (KirOp::ShlExact(..), ValType::I64) => 0x86,
                    (KirOp::ShlExact(..), _) => 0x74,
                    (KirOp::ShrExact(..), ValType::I64) => {
                        if info.signed {
                            0x87
                        } else {
                            0x88
                        }
                    }
                    (KirOp::ShrExact(..), _) => {
                        if info.signed {
                            0x75
                        } else {
                            0x76
                        }
                    }
                    _ => unreachable!(),
                };
                self.code.push(opcode);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::CmpEq(a, b)
            | KirOp::CmpNe(a, b)
            | KirOp::CmpSlt(a, b)
            | KirOp::CmpSle(a, b)
            | KirOp::CmpSgt(a, b)
            | KirOp::CmpSge(a, b) => {
                if self.info_of(*a)?.is_wide() {
                    self.lower_wide_cmp(&node.op, *a, *b, results)?;
                } else {
                    self.lower_cmp_int(&node.op, *a, *b, results)?;
                }
                Ok(false)
            }
            KirOp::FAdd(a, b) => {
                self.lower_float_bin(0x92, 0xa0, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FSub(a, b) => {
                self.lower_float_bin(0x93, 0xa1, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FMul(a, b) => {
                self.lower_float_bin(0x94, 0xa2, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FDiv(a, b) => {
                self.lower_float_bin(0x95, 0xa3, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FNeg(value) => {
                let result = single(results)?;
                let info = self.info_of(*value)?;
                self.push_scalar(*value)?;
                self.code
                    .push(if info.wt == ValType::F64 { 0x9a } else { 0x8c });
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::FCmpEq(a, b) => {
                self.lower_float_cmp(0x5b, 0x61, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FCmpNe(a, b) => {
                self.lower_float_cmp(0x5c, 0x62, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FCmpLt(a, b) => {
                self.lower_float_cmp(0x5d, 0x63, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FCmpLe(a, b) => {
                self.lower_float_cmp(0x5f, 0x65, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FCmpGt(a, b) => {
                self.lower_float_cmp(0x5e, 0x64, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FCmpGe(a, b) => {
                self.lower_float_cmp(0x60, 0x66, *a, *b, results)?;
                Ok(false)
            }
            KirOp::FloatToI32Sat(value) => {
                let result = single(results)?;
                let info = self.info_of(*value)?;
                self.push_scalar(*value)?;
                misc(
                    &mut self.code,
                    match info.wt {
                        ValType::F64 => 2,
                        _ => 0,
                    },
                    &[],
                );
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::IntCast { val, dst_ty } => {
                self.lower_int_cast(*val, *dst_ty, results)?;
                Ok(false)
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
            KirOp::Call { callee, args } => {
                self.lower_call(*callee, args, results)?;
                Ok(false)
            }
            KirOp::TailCall { callee, args } => self.lower_tail_call(*callee, args),
            KirOp::CallIndirect { sig, fn_ptr, args } => {
                self.lower_call_indirect(*sig, *fn_ptr, args, results)?;
                Ok(false)
            }
            KirOp::FuncAddr { callee } => {
                let result = single(results)?;
                i32_const(&mut self.code, callee.into_usize() as i64);
                self.code.push(0xad);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::ExternCall { callee, args } => {
                self.lower_extern_call(callee.into_usize(), args, results)
            }
            KirOp::Trap { .. } => {
                unreachable(&mut self.code);
                Ok(true)
            }
            KirOp::StackSlot { elem_ty } => {
                self.lower_stack_slot(*elem_ty, results)?;
                Ok(false)
            }
            KirOp::FieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => {
                self.lower_address_offset(*base_ptr, *byte_offset, results)?;
                Ok(false)
            }
            KirOp::VariantFieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => {
                self.lower_address_offset(*base_ptr, *byte_offset, results)?;
                Ok(false)
            }
            KirOp::TagPtr { base_ptr } => {
                let result = single(results)?;
                self.copy_comps(result, *base_ptr)?;
                Ok(false)
            }
            KirOp::GlobalDataAddr { delta } => {
                let result = single(results)?;
                let offset = self
                    .delta_offsets
                    .get(delta.into_usize())
                    .copied()
                    .ok_or_else(|| unsupported_op("unknown data delta"))?;
                i64_const(&mut self.code, i64::from(RODATA_BASE + offset));
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::PtrNull { .. } => {
                let result = single(results)?;
                i64_const(&mut self.code, 0);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::PtrIsNull(value) => {
                let result = single(results)?;
                let info = self.info_of(*value)?;
                self.push_scalar(*value)?;
                self.code
                    .push(if info.wt == ValType::I64 { 0x50 } else { 0x45 });
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::PtrCast { ptr, .. } => {
                let result = single(results)?;
                self.copy_comps(result, *ptr)?;
                Ok(false)
            }
            KirOp::MemLoad { ptr, .. } | KirOp::MemLoadUnaligned { ptr, .. } => {
                self.lower_load(*ptr, results)?;
                Ok(false)
            }
            KirOp::MemStore { ptr, value, .. } | KirOp::MemStoreUnaligned { ptr, value, .. } => {
                self.lower_store(*ptr, *value)?;
                Ok(false)
            }
            KirOp::MemCopy { dst, src, .. } => {
                let dst_ty = self.value_ty(*dst)?;
                let pointee = match self.omega.types.get(dst_ty) {
                    Some(KirType::Ptr { pointee, .. }) => *pointee,
                    _ => return Err(unsupported_op("MemCopy destination is not a pointer")),
                };
                let size = layout_of(self.omega, pointee).size;
                if size > 0 {
                    self.push_addr(*dst)?;
                    self.push_addr(*src)?;
                    i32_const(&mut self.code, i64::from(size));
                    misc(&mut self.code, 10, &[0, 0]);
                }
                Ok(false)
            }
            KirOp::AtomicLoad { ptr, .. } => {
                self.lower_load(*ptr, results)?;
                Ok(false)
            }
            KirOp::AtomicStore { ptr, value, .. } => {
                self.lower_store(*ptr, *value)?;
                Ok(false)
            }
            KirOp::AtomicRmw { ptr, value, op, .. } => {
                self.lower_atomic_rmw(*ptr, *value, *op, results)?;
                Ok(false)
            }
            KirOp::AtomicCas {
                ptr,
                expected,
                desired,
                ..
            } => {
                self.lower_atomic_cas(*ptr, *expected, *desired, results)?;
                Ok(false)
            }
            KirOp::AtomicCasWeak {
                ptr,
                expected,
                desired,
                ..
            } => {
                self.lower_atomic_cas(*ptr, *expected, *desired, results)?;
                Ok(false)
            }
            // WP10 tags 100..102: wasm32 here is single-threaded, so a spin
            // hint, a thread yield and a compiler reordering barrier all have
            // nothing to do. They stay silent rather than trapping, and the
            // state chain keeps the surrounding nodes ordered.
            KirOp::CpuPause { .. } => Ok(false),
            KirOp::ThreadYield { .. } => Ok(false),
            KirOp::AtomicCompilerFence { .. } => Ok(false),
            KirOp::AtomicFence { .. } => Ok(false),
            KirOp::ElemPtr {
                base_ptr,
                index,
                elem_stride,
            } => {
                let result = single(results)?;
                self.push_scalar(*base_ptr)?;
                self.push_as_i64(*index)?;
                i64_const(&mut self.code, i64::from(*elem_stride));
                self.code.push(0x7e);
                self.code.push(0x7c);
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::BoundsCheck { index, len } => {
                self.push_as_i64(*index)?;
                self.push_as_i64(*len)?;
                self.code.push(0x5a); // i64.ge_u
                if_(&mut self.code);
                unreachable(&mut self.code);
                end(&mut self.code);
                Ok(false)
            }
            KirOp::SliceBoundsCheck {
                start,
                end: endv,
                len,
                inclusive,
                ..
            } => {
                let flag = self.scratch(ValType::I32, 0)?;
                self.push_as_i64(*start)?;
                self.push_as_i64(*endv)?;
                self.code.push(0x56); // i64.gt_u -> i32 flag
                local_set(&mut self.code, flag);
                self.push_as_i64(*endv)?;
                self.push_as_i64(*len)?;
                self.code.push(if *inclusive { 0x5a } else { 0x56 }); // ge_u / gt_u
                local_get(&mut self.code, flag);
                self.code.push(0x72); // i32.or
                local_set(&mut self.code, flag);
                local_get(&mut self.code, flag);
                if_(&mut self.code);
                unreachable(&mut self.code);
                end(&mut self.code);
                Ok(false)
            }
            KirOp::SliceMake { ptr, len, .. } => {
                let result = single(results)?;
                self.get_comp(*ptr, 0)?;
                self.set_comp(result, 0)?;
                self.get_comp(*len, 0)?;
                self.set_comp(result, 1)?;
                Ok(false)
            }
            KirOp::SlicePtr(value) => {
                let result = single(results)?;
                self.get_comp(*value, 0)?;
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::SliceLen(value) => {
                let result = single(results)?;
                self.get_comp(*value, 1)?;
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::ResultOk { ok_val, result_ty } => {
                let result = single(results)?;
                let ncomps = self.comps(result)?.len();
                i32_const(&mut self.code, 1);
                self.set_comp(result, 0)?;
                let ok_comp_count = result_ok_ty(self.omega, *result_ty)
                    .and_then(|ok_ty| scalar_info(self.omega, ok_ty))
                    .map(|info| if info.is_wide() { 2 } else { 1 })
                    .unwrap_or(0);
                if ok_comp_count > 0 && ncomps > 1 {
                    match ok_val {
                        Some(v) => {
                            for i in 0..ok_comp_count {
                                self.get_comp(*v, i)?;
                                self.set_comp(result, 1 + i)?;
                            }
                        }
                        None => {
                            for i in 0..ok_comp_count {
                                self.set_zero_comp(result, 1 + i)?;
                            }
                        }
                    }
                }
                self.set_zero_comp(result, ncomps - 1)?;
                Ok(false)
            }
            KirOp::ResultErr { err_val, .. } => {
                let result = single(results)?;
                let ncomps = self.comps(result)?.len();
                i32_const(&mut self.code, 0);
                self.set_comp(result, 0)?;
                for i in 1..ncomps - 1 {
                    self.set_zero_comp(result, i)?;
                }
                self.get_comp(*err_val, 0)?;
                self.set_comp(result, ncomps - 1)?;
                Ok(false)
            }
            KirOp::ResultIsOk(value) => {
                let result = single(results)?;
                self.get_comp(*value, 0)?;
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::ResultUnwrapOk(value) => {
                let result = single(results)?;
                let n = self.comps(result)?.len();
                if n > 0 && self.comps(*value)?.len() > n {
                    for i in 0..n {
                        self.get_comp(*value, 1 + i)?;
                        self.set_comp(result, i)?;
                    }
                }
                Ok(false)
            }
            KirOp::ResultUnwrapErr(value) => {
                let result = single(results)?;
                let n = self.comps(*value)?.len();
                self.get_comp(*value, n - 1)?;
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::OptionSome { val, .. } => {
                let result = single(results)?;
                let payload_count = self.comps(result)?.len() - 1;
                i32_const(&mut self.code, 1);
                self.set_comp(result, 0)?;
                for i in 0..payload_count {
                    self.get_comp(*val, i)?;
                    self.set_comp(result, i + 1)?;
                }
                Ok(false)
            }
            KirOp::OptionNone { .. } => {
                let result = single(results)?;
                let n = self.comps(result)?.len();
                i32_const(&mut self.code, 0);
                self.set_comp(result, 0)?;
                for i in 1..n {
                    self.set_zero_comp(result, i)?;
                }
                Ok(false)
            }
            KirOp::OptionIsSome(value) => {
                let result = single(results)?;
                self.get_comp(*value, 0)?;
                self.set_comp(result, 0)?;
                Ok(false)
            }
            KirOp::OptionUnwrap(value) => {
                let result = single(results)?;
                let payload_count = self.comps(result)?.len();
                for i in 0..payload_count {
                    self.get_comp(*value, i + 1)?;
                    self.set_comp(result, i)?;
                }
                Ok(false)
            }
            KirOp::Consume(_) => Ok(false),
            KirOp::OpaqueBarrier(value) => {
                let result = single(results)?;
                self.copy_comps(result, *value)?;
                Ok(false)
            }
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
            | KirOp::SimdReduce { .. } => self.lower_simd_node(&node.op, results),
        }
    }

    fn lower_float_bin(
        &mut self,
        op32: u8,
        op64: u8,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        self.code
            .push(if info.wt == ValType::F64 { op64 } else { op32 });
        self.set_comp(result, 0)
    }

    fn lower_float_cmp(
        &mut self,
        op32: u8,
        op64: u8,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let info = self.info_of(a)?;
        self.push_scalar(a)?;
        self.push_scalar(b)?;
        self.code
            .push(if info.wt == ValType::F64 { op64 } else { op32 });
        self.set_comp(result, 0)
    }

    fn lower_atomic_rmw(
        &mut self,
        ptr: KirValId,
        value: KirValId,
        op: u8,
        results: &[KirValId],
    ) -> WResult<()> {
        if results.len() != 2 {
            return Err(unsupported_op("AtomicRmw must produce old value and state"));
        }
        let info = self.info_of(value)?;
        let addr = self.scratch(ValType::I64, 1)?;
        let old = self.scratch(info.wt, 0)?;
        self.get_comp(ptr, 0)?;
        local_set(&mut self.code, addr);
        local_get(&mut self.code, addr);
        self.code.push(0xa7);
        self.emit_load(info, 0)?;
        local_set(&mut self.code, old);
        local_get(&mut self.code, addr);
        self.code.push(0xa7);
        if op == 5 {
            self.push_scalar(value)?;
        } else if op == 6 {
            // WP10 NAND: `~(old & value)`; the narrowing store drops the
            // high bits the complement filled in, which is the correct
            // truncated result.
            local_get(&mut self.code, old);
            self.push_scalar(value)?;
            self.code.push(Self::bin_opcode("and", info));
            if info.wt == ValType::I64 {
                i64_const(&mut self.code, -1);
            } else {
                i32_const(&mut self.code, -1);
            }
            self.code.push(Self::bin_opcode("xor", info));
        } else if op == 7 || op == 8 {
            // WP10 MIN/MAX: `select(old, value, old < value)` (or `>` for
            // max). The comparison follows the pointee's signedness, so an
            // i64 atomic of a signed type gets `i64.lt_s`.
            local_get(&mut self.code, old);
            self.push_scalar(value)?;
            local_get(&mut self.code, old);
            self.push_scalar(value)?;
            self.code.push(Self::minmax_cmp(op == 7, info));
            self.code.push(0x1b); // select
        } else {
            local_get(&mut self.code, old);
            self.push_scalar(value)?;
            self.code.push(match op {
                0 => Self::bin_opcode("add", info),
                1 => Self::bin_opcode("sub", info),
                2 => Self::bin_opcode("and", info),
                3 => Self::bin_opcode("or", info),
                _ => Self::bin_opcode("xor", info),
            });
        }
        self.emit_store(info, 0)?;
        local_get(&mut self.code, old);
        self.set_comp(results[0], 0)
    }

    fn lower_atomic_cas(
        &mut self,
        ptr: KirValId,
        expected: KirValId,
        desired: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        if results.len() != 2 {
            return Err(unsupported_op("AtomicCas must produce old value and state"));
        }
        let info = self.info_of(desired)?;
        let addr = self.scratch(ValType::I64, 0)?;
        let old = self.scratch(info.wt, 1)?;
        self.get_comp(ptr, 0)?;
        local_set(&mut self.code, addr);
        local_get(&mut self.code, addr);
        self.code.push(0xa7);
        self.emit_load(info, 0)?;
        local_set(&mut self.code, old);
        self.push_scalar(expected)?;
        local_get(&mut self.code, old);
        self.code
            .push(if info.wt == ValType::I64 { 0x51 } else { 0x46 });
        if_(&mut self.code);
        local_get(&mut self.code, addr);
        self.code.push(0xa7);
        self.push_scalar(desired)?;
        self.emit_store(info, 0)?;
        end(&mut self.code);
        local_get(&mut self.code, old);
        self.set_comp(results[0], 0)
    }
}

fn result_ok_ty(omega: &Omega, ty: KirTypeId) -> Option<KirTypeId> {
    match omega.types.get(ty) {
        Some(KirType::Result { ok, .. }) => Some(*ok),
        _ => None,
    }
}
