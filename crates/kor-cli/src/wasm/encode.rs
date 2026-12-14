//! Minimal WebAssembly binary encoding helpers (Sprint 48, Faz 1):
//! LEB128 scalars, section framing, and the instruction-byte primitives
//! shared by the runtime bodies and the RVSDG lowering in `lower.rs`.
//! Everything here is a pure function of its inputs so module bytes are
//! deterministic for a given KBC.

/// WebAssembly value types used by the kor1 → wasm32 lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
}

impl ValType {
    pub(crate) fn byte(self) -> u8 {
        match self {
            ValType::I32 => 0x7f,
            ValType::I64 => 0x7e,
            ValType::F32 => 0x7d,
            ValType::F64 => 0x7c,
            ValType::V128 => 0x7b,
        }
    }
}

pub(crate) fn uleb(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

pub(crate) fn sleb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign_bit = byte & 0x40 != 0;
        if (value == 0 && !sign_bit) || (value == -1 && sign_bit) {
            out.push(byte);
            break;
        }
        byte |= 0x80;
        out.push(byte);
    }
}

pub(crate) fn section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    uleb(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

pub(crate) fn name(out: &mut Vec<u8>, value: &str) {
    uleb(out, value.len() as u64);
    out.extend_from_slice(value.as_bytes());
}

/// Signed LEB128 i32 constant (value truncated to 32 bits first).
pub(crate) fn i32_const(code: &mut Vec<u8>, value: i64) {
    code.push(0x41);
    sleb(code, i64::from(value as i32));
}

pub(crate) fn i64_const(code: &mut Vec<u8>, value: i64) {
    code.push(0x42);
    sleb(code, value);
}

pub(crate) fn f32_const(code: &mut Vec<u8>, bits: u32) {
    code.push(0x43);
    code.extend_from_slice(&bits.to_le_bytes());
}

pub(crate) fn f64_const(code: &mut Vec<u8>, bits: u64) {
    code.push(0x44);
    code.extend_from_slice(&bits.to_le_bytes());
}

pub(crate) fn local_get(code: &mut Vec<u8>, index: u32) {
    code.push(0x20);
    uleb(code, u64::from(index));
}

pub(crate) fn local_set(code: &mut Vec<u8>, index: u32) {
    code.push(0x21);
    uleb(code, u64::from(index));
}

pub(crate) fn global_get(code: &mut Vec<u8>, index: u32) {
    code.push(0x23);
    uleb(code, u64::from(index));
}

pub(crate) fn global_set(code: &mut Vec<u8>, index: u32) {
    code.push(0x24);
    uleb(code, u64::from(index));
}

/// Memory operand: alignment exponent + offset (both LEB128).
pub(crate) fn memarg(code: &mut Vec<u8>, align_exp: u32, offset: u32) {
    uleb(code, u64::from(align_exp));
    uleb(code, u64::from(offset));
}

pub(crate) fn call(code: &mut Vec<u8>, func_index: u32) {
    code.push(0x10);
    uleb(code, u64::from(func_index));
}

/// `0xFC`-prefixed misc instruction with a u32 LEB128 sub-opcode and the
/// given trailing immediates (e.g. memory indices).
pub(crate) fn misc(code: &mut Vec<u8>, sub_op: u32, trailing: &[u8]) {
    code.push(0xfc);
    uleb(code, u64::from(sub_op));
    code.extend_from_slice(trailing);
}

/// `0xFD`-prefixed SIMD instruction.
pub(crate) fn simd(code: &mut Vec<u8>, opcode: u32) {
    code.push(0xfd);
    uleb(code, u64::from(opcode));
}

/// `0xFD` SIMD instruction with a single lane-index immediate.
pub(crate) fn simd_lane(code: &mut Vec<u8>, opcode: u32, lane: u8) {
    simd(code, opcode);
    code.push(lane);
}

/// Block type byte for empty (void) blocks.
pub(crate) const BLOCK_VOID: u8 = 0x40;

pub(crate) fn block(code: &mut Vec<u8>) {
    code.push(0x02);
    code.push(BLOCK_VOID);
}

pub(crate) fn loop_(code: &mut Vec<u8>) {
    code.push(0x03);
    code.push(BLOCK_VOID);
}

pub(crate) fn if_(code: &mut Vec<u8>) {
    code.push(0x04);
    code.push(BLOCK_VOID);
}

pub(crate) fn else_(code: &mut Vec<u8>) {
    code.push(0x05);
}

pub(crate) fn end(code: &mut Vec<u8>) {
    code.push(0x0b);
}

pub(crate) fn br(code: &mut Vec<u8>, depth: u32) {
    code.push(0x0c);
    uleb(code, u64::from(depth));
}

pub(crate) fn br_if(code: &mut Vec<u8>, depth: u32) {
    code.push(0x0d);
    uleb(code, u64::from(depth));
}

pub(crate) fn unreachable(code: &mut Vec<u8>) {
    code.push(0x00);
}

pub(crate) fn return_(code: &mut Vec<u8>) {
    code.push(0x0f);
}

pub(crate) fn drop_(code: &mut Vec<u8>) {
    code.push(0x1a);
}

/// Push a zero constant of the given value type.
pub(crate) fn const_zero(code: &mut Vec<u8>, ty: ValType) {
    match ty {
        ValType::I32 => i32_const(code, 0),
        ValType::I64 => i64_const(code, 0),
        ValType::F32 => f32_const(code, 0),
        ValType::F64 => f64_const(code, 0),
        ValType::V128 => {
            simd(code, 12);
            code.extend_from_slice(&[0u8; 16]);
        }
    }
}

/// Function body framing: locals declaration (run-length groups) followed
/// by `code` and the terminating `end`, prefixed with the u32 body size.
pub(crate) fn function_body(locals: &[ValType], code: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    // Group consecutive equal types into (count, type) runs.
    let mut groups: Vec<(u32, ValType)> = Vec::new();
    for ty in locals {
        match groups.last_mut() {
            Some((count, last)) if *last == *ty => *count += 1,
            _ => groups.push((1, *ty)),
        }
    }
    uleb(&mut body, groups.len() as u64);
    for (count, ty) in &groups {
        uleb(&mut body, u64::from(*count));
        body.push(ty.byte());
    }
    body.extend_from_slice(code);
    body.push(0x0b);
    let mut framed = Vec::new();
    uleb(&mut framed, body.len() as u64);
    framed.extend_from_slice(&body);
    framed
}
