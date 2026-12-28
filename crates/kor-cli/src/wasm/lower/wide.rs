//! 128-bit integer (`i128`/`u128`) lowering for the wasm32 backend.
//!
//! WebAssembly has no native 128-bit integer type, so every wide value is
//! represented by a pair of `i64` runtime components `(lo, hi)` in
//! little-endian order. Arithmetic, comparisons, shifts and division are
//! expanded into 64-bit operations; memory accesses use two adjacent
//! `i64.load`/`i64.store` instructions at offsets 0 and 8.

use super::*;

const I32_ADD: u8 = 0x6a;
const I32_AND: u8 = 0x71;
const I32_OR: u8 = 0x72;
const I32_XOR: u8 = 0x73;
const I32_EQZ: u8 = 0x45;

const I64_ADD: u8 = 0x7c;
const I64_SUB: u8 = 0x7d;
const I64_MUL: u8 = 0x7e;
const I64_AND: u8 = 0x83;
const I64_OR: u8 = 0x84;
const I64_XOR: u8 = 0x85;
const I64_SHL: u8 = 0x86;
const I64_SHR_S: u8 = 0x87;
const I64_SHR_U: u8 = 0x88;
const I64_EQ: u8 = 0x51;
const I64_NE: u8 = 0x52;
const I64_LT_S: u8 = 0x53;
const I64_LT_U: u8 = 0x54;
const I64_GT_U: u8 = 0x56;
const I64_LE_U: u8 = 0x58;
const I64_GE_U: u8 = 0x5a;
const I64_EXTEND_I32_U: u8 = 0xad;

impl<'a> Ctx<'a> {
    fn temp_local(&mut self, wt: ValType) -> u32 {
        let index = self.locals.len() as u32;
        self.locals.push(wt);
        index
    }

    fn emit_umulhi_call(&mut self) {
        let func = self.runtime_base + runtime::IDX_UMULHI as u32;
        call(&mut self.code, func);
    }

    fn emit_wide_trap_if_nonzero(&mut self) {
        if_(&mut self.code);
        unreachable(&mut self.code);
        end(&mut self.code);
    }

    /// Negate the 128-bit value held in local pair `(lo, hi)` in place.
    fn emit_wide_neg_locals(&mut self, lo: u32, hi: u32, borrow: u32) {
        i64_const(&mut self.code, 0);
        local_get(&mut self.code, lo);
        self.code.push(I64_SUB);
        local_set(&mut self.code, lo);
        local_get(&mut self.code, lo);
        i64_const(&mut self.code, 0);
        self.code.push(I64_NE);
        local_set(&mut self.code, borrow);
        i64_const(&mut self.code, 0);
        local_get(&mut self.code, hi);
        self.code.push(I64_SUB);
        local_get(&mut self.code, borrow);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_SUB);
        local_set(&mut self.code, hi);
    }

    pub(super) fn lower_wide_const(&mut self, result: KirValId, value: i128) -> WResult<()> {
        let bits = value as u128;
        i64_const(&mut self.code, (bits as u64) as i64);
        self.set_comp(result, 0)?;
        i64_const(&mut self.code, ((bits >> 64) as u64) as i64);
        self.set_comp(result, 1)
    }

    pub(super) fn lower_wide_load(&mut self, ptr: KirValId, result: KirValId) -> WResult<()> {
        self.push_addr(ptr)?;
        self.code.push(0x29); // i64.load
        memarg(&mut self.code, 3, 0);
        self.set_comp(result, 0)?;
        self.push_addr(ptr)?;
        self.code.push(0x29); // i64.load
        memarg(&mut self.code, 3, 8);
        self.set_comp(result, 1)
    }

    pub(super) fn lower_wide_store(&mut self, ptr: KirValId, value: KirValId) -> WResult<()> {
        self.push_addr(ptr)?;
        self.get_comp(value, 0)?;
        self.code.push(0x37); // i64.store
        memarg(&mut self.code, 3, 0);
        self.push_addr(ptr)?;
        self.get_comp(value, 1)?;
        self.code.push(0x37); // i64.store
        memarg(&mut self.code, 3, 8);
        Ok(())
    }

    fn emit_narrow_from_i64(&mut self, dst: ScalarInfo) -> WResult<()> {
        match dst.wt {
            ValType::I64 => {
                if dst.bits < 64 {
                    let shift = 64 - u32::from(dst.bits);
                    if dst.signed {
                        i64_const(&mut self.code, i64::from(shift));
                        self.code.push(I64_SHL);
                        i64_const(&mut self.code, i64::from(shift));
                        self.code.push(I64_SHR_S);
                    } else {
                        i64_const(&mut self.code, (1i64 << dst.bits) - 1);
                        self.code.push(I64_AND);
                    }
                }
                Ok(())
            }
            ValType::I32 => {
                self.code.push(0xa7); // i32.wrap_i64
                if dst.bits < 32 {
                    self.emit_narrow_i32(dst);
                }
                Ok(())
            }
            _ => Err(unsupported_op("unsupported cast combination")),
        }
    }

    pub(super) fn lower_wide_int_cast(
        &mut self,
        src: ScalarInfo,
        dst: ScalarInfo,
        val: KirValId,
        result: KirValId,
    ) -> WResult<()> {
        match (src.is_wide(), dst.is_wide()) {
            (true, true) => self.copy_comps(result, val),
            (true, false) => {
                self.get_comp(val, 0)?;
                self.emit_narrow_from_i64(dst)?;
                self.set_comp(result, 0)
            }
            (false, true) => {
                match src.wt {
                    ValType::I32 => {
                        self.push_scalar(val)?;
                        self.code.push(if src.signed { 0xac } else { 0xad });
                    }
                    ValType::I64 => {
                        self.push_scalar(val)?;
                    }
                    _ => return Err(unsupported_op("unsupported cast combination")),
                }
                self.set_comp(result, 0)?;
                if src.signed {
                    self.get_comp(result, 0)?;
                    i64_const(&mut self.code, 63);
                    self.code.push(I64_SHR_S);
                } else {
                    i64_const(&mut self.code, 0);
                }
                self.set_comp(result, 1)
            }
            (false, false) => Err(unsupported_op(
                "narrow int cast dispatched to wide lowering",
            )),
        }
    }

    fn lower_wide_add(&mut self, a: KirValId, b: KirValId, result: KirValId) -> WResult<()> {
        let carry = self.scratch(ValType::I32, 0)?;
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_ADD);
        self.set_comp(result, 0)?;
        self.get_comp(result, 0)?;
        self.get_comp(a, 0)?;
        self.code.push(I64_LT_U);
        local_set(&mut self.code, carry);
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_ADD);
        local_get(&mut self.code, carry);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_ADD);
        self.set_comp(result, 1)
    }

    fn lower_wide_sub(&mut self, a: KirValId, b: KirValId, result: KirValId) -> WResult<()> {
        let borrow = self.scratch(ValType::I32, 0)?;
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_SUB);
        self.set_comp(result, 0)?;
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_LT_U);
        local_set(&mut self.code, borrow);
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_SUB);
        local_get(&mut self.code, borrow);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_SUB);
        self.set_comp(result, 1)
    }

    fn lower_wide_mul(&mut self, a: KirValId, b: KirValId, result: KirValId) -> WResult<()> {
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_MUL);
        self.set_comp(result, 0)?;
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.emit_umulhi_call();
        self.get_comp(a, 0)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_MUL);
        self.code.push(I64_ADD);
        self.get_comp(a, 1)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_MUL);
        self.code.push(I64_ADD);
        self.set_comp(result, 1)
    }

    fn emit_add_overflow_trap(
        &mut self,
        a: KirValId,
        b: KirValId,
        result: KirValId,
        signed: bool,
    ) -> WResult<()> {
        if signed {
            // ((a.hi ^ result.hi) & (b.hi ^ result.hi)) < 0
            self.get_comp(a, 1)?;
            self.get_comp(result, 1)?;
            self.code.push(I64_XOR);
            self.get_comp(b, 1)?;
            self.get_comp(result, 1)?;
            self.code.push(I64_XOR);
            self.code.push(I64_AND);
            i64_const(&mut self.code, 0);
            self.code.push(I64_LT_S);
        } else {
            // result < a (unsigned)
            self.get_comp(result, 1)?;
            self.get_comp(a, 1)?;
            self.code.push(I64_LT_U);
            self.get_comp(result, 1)?;
            self.get_comp(a, 1)?;
            self.code.push(I64_EQ);
            self.get_comp(result, 0)?;
            self.get_comp(a, 0)?;
            self.code.push(I64_LT_U);
            self.code.push(I32_AND);
            self.code.push(I32_OR);
        }
        self.emit_wide_trap_if_nonzero();
        Ok(())
    }

    fn emit_sub_overflow_trap(
        &mut self,
        a: KirValId,
        b: KirValId,
        result: KirValId,
        signed: bool,
    ) -> WResult<()> {
        if signed {
            // ((a.hi ^ b.hi) & (a.hi ^ result.hi)) < 0
            self.get_comp(a, 1)?;
            self.get_comp(b, 1)?;
            self.code.push(I64_XOR);
            self.get_comp(a, 1)?;
            self.get_comp(result, 1)?;
            self.code.push(I64_XOR);
            self.code.push(I64_AND);
            i64_const(&mut self.code, 0);
            self.code.push(I64_LT_S);
        } else {
            // a < b (unsigned)
            self.get_comp(a, 1)?;
            self.get_comp(b, 1)?;
            self.code.push(I64_LT_U);
            self.get_comp(a, 1)?;
            self.get_comp(b, 1)?;
            self.code.push(I64_EQ);
            self.get_comp(a, 0)?;
            self.get_comp(b, 0)?;
            self.code.push(I64_LT_U);
            self.code.push(I32_AND);
            self.code.push(I32_OR);
        }
        self.emit_wide_trap_if_nonzero();
        Ok(())
    }

    fn emit_mul_overflow_trap(
        &mut self,
        a: KirValId,
        b: KirValId,
        result: KirValId,
        signed: bool,
    ) -> WResult<()> {
        // 256-bit product limbs from 64x64 partial products.
        let h00 = self.temp_local(ValType::I64);
        let l01 = self.temp_local(ValType::I64);
        let h01 = self.temp_local(ValType::I64);
        let l10 = self.temp_local(ValType::I64);
        let h10 = self.temp_local(ValType::I64);
        let l11 = self.temp_local(ValType::I64);
        let h11 = self.temp_local(ValType::I64);
        let acc = self.temp_local(ValType::I64);
        let tmp = self.temp_local(ValType::I64);
        let p2 = self.temp_local(ValType::I64);
        let p3 = self.temp_local(ValType::I64);
        let c_a = self.temp_local(ValType::I32);
        let c_b = self.temp_local(ValType::I32);
        let c_c = self.temp_local(ValType::I32);

        // All 64x64 partial products.
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.emit_umulhi_call();
        local_set(&mut self.code, h00);
        self.get_comp(a, 0)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_MUL);
        local_set(&mut self.code, l01);
        self.get_comp(a, 0)?;
        self.get_comp(b, 1)?;
        self.emit_umulhi_call();
        local_set(&mut self.code, h01);
        self.get_comp(a, 1)?;
        self.get_comp(b, 0)?;
        self.code.push(I64_MUL);
        local_set(&mut self.code, l10);
        self.get_comp(a, 1)?;
        self.get_comp(b, 0)?;
        self.emit_umulhi_call();
        local_set(&mut self.code, h10);
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_MUL);
        local_set(&mut self.code, l11);
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.emit_umulhi_call();
        local_set(&mut self.code, h11);

        // result.hi = h00 + l01 + l10, tracking the carry into p2.
        local_get(&mut self.code, h00);
        local_get(&mut self.code, l01);
        self.code.push(I64_ADD);
        local_set(&mut self.code, acc);
        local_get(&mut self.code, acc);
        local_get(&mut self.code, h00);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, c_a);
        local_get(&mut self.code, acc);
        local_get(&mut self.code, l10);
        self.code.push(I64_ADD);
        local_set(&mut self.code, tmp);
        local_get(&mut self.code, tmp);
        local_get(&mut self.code, acc);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, c_b);

        // p2 = h01 + h10 + l11 + (c_a + c_b), tracking the carry into p3.
        local_get(&mut self.code, c_a);
        local_get(&mut self.code, c_b);
        self.code.push(I32_ADD);
        local_set(&mut self.code, c_c);
        local_get(&mut self.code, h01);
        local_get(&mut self.code, h10);
        self.code.push(I64_ADD);
        local_set(&mut self.code, acc);
        local_get(&mut self.code, acc);
        local_get(&mut self.code, h01);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, c_a);
        local_get(&mut self.code, acc);
        local_get(&mut self.code, l11);
        self.code.push(I64_ADD);
        local_set(&mut self.code, tmp);
        local_get(&mut self.code, tmp);
        local_get(&mut self.code, acc);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, c_b);
        local_get(&mut self.code, tmp);
        local_set(&mut self.code, acc);
        local_get(&mut self.code, acc);
        local_get(&mut self.code, c_c);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_ADD);
        local_set(&mut self.code, tmp);
        local_get(&mut self.code, tmp);
        local_get(&mut self.code, acc);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, c_c);
        local_get(&mut self.code, tmp);
        local_set(&mut self.code, p2);

        // p3 = h11 + c_a + c_b + c_c.
        local_get(&mut self.code, h11);
        local_get(&mut self.code, c_a);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_ADD);
        local_get(&mut self.code, c_b);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_ADD);
        local_get(&mut self.code, c_c);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_ADD);
        local_set(&mut self.code, p3);

        if signed {
            // Expected high 128 bits are all-ones for negative results, else 0.
            local_get(&mut self.code, p2);
            self.get_comp(result, 1)?;
            i64_const(&mut self.code, 63);
            self.code.push(I64_SHR_S);
            self.code.push(I64_NE);
            local_get(&mut self.code, p3);
            self.get_comp(result, 1)?;
            i64_const(&mut self.code, 63);
            self.code.push(I64_SHR_S);
            self.code.push(I64_NE);
            self.code.push(I32_OR);
        } else {
            local_get(&mut self.code, p2);
            i64_const(&mut self.code, 0);
            self.code.push(I64_NE);
            local_get(&mut self.code, p3);
            i64_const(&mut self.code, 0);
            self.code.push(I64_NE);
            self.code.push(I32_OR);
        }
        self.emit_wide_trap_if_nonzero();
        Ok(())
    }

    pub(super) fn lower_wide_arith(
        &mut self,
        kind: &str,
        exact: bool,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let signed = self.info_of(a)?.signed;
        match kind {
            "add" => self.lower_wide_add(a, b, result)?,
            "sub" => self.lower_wide_sub(a, b, result)?,
            "mul" => self.lower_wide_mul(a, b, result)?,
            "and" | "or" | "xor" => {
                let opcode = match kind {
                    "and" => I64_AND,
                    "or" => I64_OR,
                    _ => I64_XOR,
                };
                for i in 0..2 {
                    self.get_comp(a, i)?;
                    self.get_comp(b, i)?;
                    self.code.push(opcode);
                    self.set_comp(result, i)?;
                }
            }
            _ => return Err(unsupported_op("unsupported 128-bit arithmetic op")),
        }
        if exact {
            match kind {
                "add" => self.emit_add_overflow_trap(a, b, result, signed)?,
                "sub" => self.emit_sub_overflow_trap(a, b, result, signed)?,
                "mul" => self.emit_mul_overflow_trap(a, b, result, signed)?,
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn lower_wide_bitnot(
        &mut self,
        value: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        for i in 0..2 {
            self.get_comp(value, i)?;
            i64_const(&mut self.code, -1);
            self.code.push(I64_XOR);
            self.set_comp(result, i)?;
        }
        Ok(())
    }

    pub(super) fn lower_wide_shift(
        &mut self,
        is_shl: bool,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let signed = self.info_of(a)?.signed;
        let rhs_info = self.info_of(b)?;
        let shift_local = self.scratch(ValType::I64, 0)?;

        // Load the shift amount into an i64 and trap when it is >= 128.
        if rhs_info.is_wide() {
            self.get_comp(b, 0)?;
            local_set(&mut self.code, shift_local);
            self.get_comp(b, 1)?;
            i64_const(&mut self.code, 0);
            self.code.push(I64_NE);
            local_get(&mut self.code, shift_local);
            i64_const(&mut self.code, 128);
            self.code.push(I64_GE_U);
            self.code.push(I32_OR);
        } else {
            self.push_scalar(b)?;
            match rhs_info.wt {
                ValType::I32 => self.code.push(I64_EXTEND_I32_U),
                ValType::I64 => {}
                _ => return Err(unsupported_op("shift amount must be integer")),
            }
            local_set(&mut self.code, shift_local);
            local_get(&mut self.code, shift_local);
            i64_const(&mut self.code, 128);
            self.code.push(I64_GE_U);
        }
        self.emit_wide_trap_if_nonzero();

        // if s >= 64 { ... } else { if s == 0 { copy } else { ... } }
        local_get(&mut self.code, shift_local);
        i64_const(&mut self.code, 64);
        self.code.push(I64_GE_U);
        if_(&mut self.code);
        if is_shl {
            i64_const(&mut self.code, 0);
            self.set_comp(result, 0)?;
            self.get_comp(a, 0)?;
            local_get(&mut self.code, shift_local);
            i64_const(&mut self.code, 64);
            self.code.push(I64_SUB);
            self.code.push(I64_SHL);
            self.set_comp(result, 1)?;
        } else if signed {
            self.get_comp(a, 1)?;
            i64_const(&mut self.code, 63);
            self.code.push(I64_SHR_S);
            self.set_comp(result, 1)?;
            self.get_comp(a, 1)?;
            local_get(&mut self.code, shift_local);
            i64_const(&mut self.code, 64);
            self.code.push(I64_SUB);
            self.code.push(I64_SHR_S);
            self.set_comp(result, 0)?;
        } else {
            i64_const(&mut self.code, 0);
            self.set_comp(result, 1)?;
            self.get_comp(a, 1)?;
            local_get(&mut self.code, shift_local);
            i64_const(&mut self.code, 64);
            self.code.push(I64_SUB);
            self.code.push(I64_SHR_U);
            self.set_comp(result, 0)?;
        }
        else_(&mut self.code);
        local_get(&mut self.code, shift_local);
        i64_const(&mut self.code, 0);
        self.code.push(I64_EQ);
        if_(&mut self.code);
        self.get_comp(a, 0)?;
        self.set_comp(result, 0)?;
        self.get_comp(a, 1)?;
        self.set_comp(result, 1)?;
        else_(&mut self.code);
        if is_shl {
            // result.lo = a.lo << s
            self.get_comp(a, 0)?;
            local_get(&mut self.code, shift_local);
            self.code.push(I64_SHL);
            self.set_comp(result, 0)?;
            // result.hi = (a.hi << s) | (a.lo >> (64 - s))
            self.get_comp(a, 1)?;
            local_get(&mut self.code, shift_local);
            self.code.push(I64_SHL);
            self.get_comp(a, 0)?;
            i64_const(&mut self.code, 64);
            local_get(&mut self.code, shift_local);
            self.code.push(I64_SUB);
            self.code.push(I64_SHR_U);
            self.code.push(I64_OR);
            self.set_comp(result, 1)?;
        } else {
            // result.lo = (a.lo >> s) | (a.hi << (64 - s))
            self.get_comp(a, 0)?;
            local_get(&mut self.code, shift_local);
            self.code.push(I64_SHR_U);
            self.get_comp(a, 1)?;
            i64_const(&mut self.code, 64);
            local_get(&mut self.code, shift_local);
            self.code.push(I64_SUB);
            self.code.push(I64_SHL);
            self.code.push(I64_OR);
            self.set_comp(result, 0)?;
            // result.hi = a.hi >> s (arithmetic for i128, logical for u128)
            self.get_comp(a, 1)?;
            local_get(&mut self.code, shift_local);
            self.code.push(if signed { I64_SHR_S } else { I64_SHR_U });
            self.set_comp(result, 1)?;
        }
        end(&mut self.code);
        end(&mut self.code);
        Ok(())
    }

    fn emit_wide_cmp_lt(
        &mut self,
        a: KirValId,
        b: KirValId,
        signed: bool,
        inclusive: bool,
    ) -> WResult<()> {
        // (a.hi < b.hi) | ((a.hi == b.hi) & (a.lo <=/< b.lo))
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.code.push(if signed { I64_LT_S } else { I64_LT_U });
        self.get_comp(a, 1)?;
        self.get_comp(b, 1)?;
        self.code.push(I64_EQ);
        self.get_comp(a, 0)?;
        self.get_comp(b, 0)?;
        self.code.push(if inclusive { I64_LE_U } else { I64_LT_U });
        self.code.push(I32_AND);
        self.code.push(I32_OR);
        Ok(())
    }

    pub(super) fn lower_wide_cmp(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let signed = self.info_of(a)?.signed;
        match op {
            KirOp::CmpEq(..) => {
                self.get_comp(a, 1)?;
                self.get_comp(b, 1)?;
                self.code.push(I64_EQ);
                self.get_comp(a, 0)?;
                self.get_comp(b, 0)?;
                self.code.push(I64_EQ);
                self.code.push(I32_AND);
            }
            KirOp::CmpNe(..) => {
                self.get_comp(a, 1)?;
                self.get_comp(b, 1)?;
                self.code.push(I64_NE);
                self.get_comp(a, 0)?;
                self.get_comp(b, 0)?;
                self.code.push(I64_NE);
                self.code.push(I32_OR);
            }
            KirOp::CmpSlt(..) => self.emit_wide_cmp_lt(a, b, signed, false)?,
            KirOp::CmpSle(..) => self.emit_wide_cmp_lt(a, b, signed, true)?,
            KirOp::CmpSgt(..) => self.emit_wide_cmp_lt(b, a, signed, false)?,
            KirOp::CmpSge(..) => self.emit_wide_cmp_lt(b, a, signed, true)?,
            _ => return Err(unsupported_op("bad wide comparison")),
        }
        self.set_comp(result, 0)
    }

    pub(super) fn lower_wide_div(
        &mut self,
        a: KirValId,
        b: KirValId,
        is_rem: bool,
        results: &[KirValId],
    ) -> WResult<()> {
        let result = single(results)?;
        let signed = self.info_of(a)?.signed;
        let d_lo = self.temp_local(ValType::I64);
        let d_hi = self.temp_local(ValType::I64);
        let v_lo = self.temp_local(ValType::I64);
        let v_hi = self.temp_local(ValType::I64);
        let r_lo = self.temp_local(ValType::I64);
        let r_hi = self.temp_local(ValType::I64);
        let counter = self.temp_local(ValType::I32);
        let borrow = self.temp_local(ValType::I32);
        let trial_lo = self.scratch(ValType::I64, 0)?;
        let trial_hi = self.scratch(ValType::I64, 1)?;
        let tmp = self.temp_local(ValType::I64);
        let flag = self.scratch(ValType::I32, 0)?;

        self.get_comp(a, 0)?;
        local_set(&mut self.code, d_lo);
        self.get_comp(a, 1)?;
        local_set(&mut self.code, d_hi);
        self.get_comp(b, 0)?;
        local_set(&mut self.code, v_lo);
        self.get_comp(b, 1)?;
        local_set(&mut self.code, v_hi);

        // Trap on division by zero.
        local_get(&mut self.code, v_hi);
        i64_const(&mut self.code, 0);
        self.code.push(I64_EQ);
        local_get(&mut self.code, v_lo);
        i64_const(&mut self.code, 0);
        self.code.push(I64_EQ);
        self.code.push(I32_AND);
        self.emit_wide_trap_if_nonzero();

        let mut lhs_neg = None;
        let mut rhs_neg = None;
        if signed {
            let neg_l = self.temp_local(ValType::I32);
            let neg_r = self.temp_local(ValType::I32);
            // Trap on i128::MIN / -1.
            local_get(&mut self.code, d_hi);
            i64_const(&mut self.code, i64::MIN);
            self.code.push(I64_EQ);
            local_get(&mut self.code, d_lo);
            i64_const(&mut self.code, 0);
            self.code.push(I64_EQ);
            self.code.push(I32_AND);
            local_get(&mut self.code, v_hi);
            i64_const(&mut self.code, -1);
            self.code.push(I64_EQ);
            local_get(&mut self.code, v_lo);
            i64_const(&mut self.code, -1);
            self.code.push(I64_EQ);
            self.code.push(I32_AND);
            self.code.push(I32_AND);
            self.emit_wide_trap_if_nonzero();

            // lhs_neg = d_hi < 0; rhs_neg = v_hi < 0.
            local_get(&mut self.code, d_hi);
            i64_const(&mut self.code, 0);
            self.code.push(I64_LT_S);
            local_set(&mut self.code, neg_l);
            local_get(&mut self.code, v_hi);
            i64_const(&mut self.code, 0);
            self.code.push(I64_LT_S);
            local_set(&mut self.code, neg_r);
            // abs(d)
            local_get(&mut self.code, neg_l);
            if_(&mut self.code);
            self.emit_wide_neg_locals(d_lo, d_hi, borrow);
            end(&mut self.code);
            // abs(v)
            local_get(&mut self.code, neg_r);
            if_(&mut self.code);
            self.emit_wide_neg_locals(v_lo, v_hi, borrow);
            end(&mut self.code);
            lhs_neg = Some(neg_l);
            rhs_neg = Some(neg_r);
        }

        // remainder and quotient start at zero.
        i64_const(&mut self.code, 0);
        local_set(&mut self.code, r_lo);
        i64_const(&mut self.code, 0);
        local_set(&mut self.code, r_hi);
        i64_const(&mut self.code, 0);
        self.set_comp(result, 0)?;
        i64_const(&mut self.code, 0);
        self.set_comp(result, 1)?;
        i32_const(&mut self.code, 128);
        local_set(&mut self.code, counter);

        block(&mut self.code);
        loop_(&mut self.code);
        local_get(&mut self.code, counter);
        self.code.push(I32_EQZ);
        br_if(&mut self.code, 1);

        // trial = (remainder << 1) | top_bit(dividend)
        local_get(&mut self.code, r_lo);
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        local_get(&mut self.code, d_hi);
        i64_const(&mut self.code, 63);
        self.code.push(I64_SHR_U);
        self.code.push(I64_OR);
        local_set(&mut self.code, trial_lo);
        local_get(&mut self.code, r_hi);
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        local_get(&mut self.code, r_lo);
        i64_const(&mut self.code, 63);
        self.code.push(I64_SHR_U);
        self.code.push(I64_OR);
        local_set(&mut self.code, trial_hi);

        // dividend <<= 1
        local_get(&mut self.code, d_hi);
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        local_get(&mut self.code, d_lo);
        i64_const(&mut self.code, 63);
        self.code.push(I64_SHR_U);
        self.code.push(I64_OR);
        local_set(&mut self.code, tmp);
        local_get(&mut self.code, d_lo);
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        local_set(&mut self.code, d_lo);
        local_get(&mut self.code, tmp);
        local_set(&mut self.code, d_hi);

        // flag = trial >= divisor (unsigned)
        local_get(&mut self.code, trial_hi);
        local_get(&mut self.code, v_hi);
        self.code.push(I64_GT_U);
        local_get(&mut self.code, trial_hi);
        local_get(&mut self.code, v_hi);
        self.code.push(I64_EQ);
        local_get(&mut self.code, trial_lo);
        local_get(&mut self.code, v_lo);
        self.code.push(I64_GE_U);
        self.code.push(I32_AND);
        self.code.push(I32_OR);
        local_set(&mut self.code, flag);

        // Update remainder.
        local_get(&mut self.code, flag);
        if_(&mut self.code);
        local_get(&mut self.code, trial_lo);
        local_get(&mut self.code, v_lo);
        self.code.push(I64_SUB);
        local_set(&mut self.code, r_lo);
        local_get(&mut self.code, trial_lo);
        local_get(&mut self.code, v_lo);
        self.code.push(I64_LT_U);
        local_set(&mut self.code, borrow);
        local_get(&mut self.code, trial_hi);
        local_get(&mut self.code, v_hi);
        self.code.push(I64_SUB);
        local_get(&mut self.code, borrow);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_SUB);
        local_set(&mut self.code, r_hi);
        else_(&mut self.code);
        local_get(&mut self.code, trial_lo);
        local_set(&mut self.code, r_lo);
        local_get(&mut self.code, trial_hi);
        local_set(&mut self.code, r_hi);
        end(&mut self.code);

        // quotient = (quotient << 1) | flag
        self.get_comp(result, 1)?;
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        self.get_comp(result, 0)?;
        i64_const(&mut self.code, 63);
        self.code.push(I64_SHR_U);
        self.code.push(I64_OR);
        local_set(&mut self.code, tmp);
        self.get_comp(result, 0)?;
        i64_const(&mut self.code, 1);
        self.code.push(I64_SHL);
        local_get(&mut self.code, flag);
        self.code.push(I64_EXTEND_I32_U);
        self.code.push(I64_OR);
        self.set_comp(result, 0)?;
        local_get(&mut self.code, tmp);
        self.set_comp(result, 1)?;

        // counter -= 1; continue.
        local_get(&mut self.code, counter);
        i32_const(&mut self.code, 1);
        self.code.push(0x6b); // i32.sub
        local_set(&mut self.code, counter);
        br(&mut self.code, 0);
        end(&mut self.code);
        end(&mut self.code);

        if signed {
            let neg_l = lhs_neg.ok_or_else(|| unsupported_op("missing signed division flag"))?;
            let neg_r = rhs_neg.ok_or_else(|| unsupported_op("missing signed division flag"))?;
            if is_rem {
                // remainder takes the sign of the dividend.
                local_get(&mut self.code, neg_l);
                if_(&mut self.code);
                self.emit_wide_neg_locals(r_lo, r_hi, borrow);
                end(&mut self.code);
            } else {
                // quotient is negative iff exactly one operand is negative.
                local_get(&mut self.code, neg_l);
                local_get(&mut self.code, neg_r);
                self.code.push(I32_XOR);
                if_(&mut self.code);
                let q_lo = self.comp_local(result, 0)?;
                let q_hi = self.comp_local(result, 1)?;
                self.emit_wide_neg_locals(q_lo, q_hi, borrow);
                end(&mut self.code);
            }
        }

        if is_rem {
            local_get(&mut self.code, r_lo);
            self.set_comp(result, 0)?;
            local_get(&mut self.code, r_hi);
            self.set_comp(result, 1)?;
        }
        Ok(())
    }
}
