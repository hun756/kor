//! RVSDG (`Omega`) → WebAssembly lowering (Sprint 48, Faz 1).
//!
//! The lowering mirrors the Cranelift backend's component model
//! (`crates/kor-codegen-cranelift/src/lower`): every KIR value is a row
//! of *runtime components* (scalars; `[tag, ok?, err]` for `Result`,
//! `[flag, val]` for `Option`, `[ptr, len]` for slices), materialised
//! as wasm locals. Function boundaries use the ABI packing instead
//! (`Result` travels as `[i64 tag, ok?]` with the error bits packed
//! above the ok bit), exactly like the native C ABI surface, so the
//! `__kabi_export__` thunks keep their contracted signatures and
//! `kor_abi_hash()` is bit-identical to the native build. Gamma becomes
//! `if`/`else`, Theta becomes `block`/`loop` (do-while, matching the
//! Cranelift block structure), and SIMD ops map onto `0xFD` prefixed
//! instructions with scalarised fallbacks where wasm has no lane op.

use std::collections::HashMap;
use std::fmt;

use kor_kir::{KirLambdaId, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega, layout_of};

use super::encode::*;
use super::runtime;

fn single(results: &[KirValId]) -> WResult<KirValId> {
    if results.len() != 1 {
        return Err(unsupported_op("operation expected exactly one result"));
    }
    Ok(results[0])
}

mod ops;
mod simd;
mod wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WasmMode {
    Binary,
    Library,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WasmError(pub String);

impl fmt::Display for WasmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WasmError {}

fn unsupported_symbol(name: &str) -> WasmError {
    WasmError(format!(
        "error[wasm32]: unsupported native host symbol '{name}'"
    ))
}

fn unsupported_op(message: &str) -> WasmError {
    WasmError(format!("error[wasm32]: unsupported operation: {message}"))
}

type WResult<T> = Result<T, WasmError>;

// ---------------------------------------------------------------------------
// Type helpers (mirroring kor-codegen-cranelift `signature::clif_type` and
// `abi::runtime_component_types`/`abi_component_types`).

#[derive(Debug, Clone, Copy)]
struct ScalarInfo {
    wt: ValType,
    bits: u16,
    signed: bool,
    float: bool,
}

impl ScalarInfo {
    /// 128-bit integers are represented by a pair of `i64` components
    /// `(lo, hi)` in the wasm32 backend.
    fn is_wide(self) -> bool {
        self.wt == ValType::I64 && self.bits == 128
    }
}

/// Wasm value types of one scalar. 128-bit integers expand to `(lo, hi)`.
fn scalar_components(info: ScalarInfo) -> Vec<ValType> {
    if info.is_wide() {
        vec![ValType::I64, ValType::I64]
    } else {
        vec![info.wt]
    }
}

fn scalar_info(omega: &Omega, ty: KirTypeId) -> Option<ScalarInfo> {
    match omega.types.get(ty) {
        Some(KirType::Bool) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 8,
            signed: true,
            float: false,
        }),
        Some(KirType::I8) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 8,
            signed: true,
            float: false,
        }),
        Some(KirType::U8) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 8,
            signed: false,
            float: false,
        }),
        Some(KirType::I16) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 16,
            signed: true,
            float: false,
        }),
        Some(KirType::U16) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 16,
            signed: false,
            float: false,
        }),
        Some(KirType::I32) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 32,
            signed: true,
            float: false,
        }),
        Some(KirType::U32) => Some(ScalarInfo {
            wt: ValType::I32,
            bits: 32,
            signed: false,
            float: false,
        }),
        Some(KirType::I64) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 64,
            signed: true,
            float: false,
        }),
        Some(KirType::U64) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 64,
            signed: false,
            float: false,
        }),
        Some(KirType::I128) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 128,
            signed: true,
            float: false,
        }),
        Some(KirType::U128) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 128,
            signed: false,
            float: false,
        }),
        Some(KirType::Isize) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 64,
            signed: true,
            float: false,
        }),
        Some(KirType::Usize) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 64,
            signed: false,
            float: false,
        }),
        Some(KirType::Ptr { .. }) => Some(ScalarInfo {
            wt: ValType::I64,
            bits: 64,
            signed: false,
            float: false,
        }),
        Some(KirType::F32) => Some(ScalarInfo {
            wt: ValType::F32,
            bits: 32,
            signed: false,
            float: true,
        }),
        Some(KirType::F64) => Some(ScalarInfo {
            wt: ValType::F64,
            bits: 64,
            signed: false,
            float: true,
        }),
        Some(KirType::Simd { .. }) => Some(ScalarInfo {
            wt: ValType::V128,
            bits: 128,
            signed: false,
            float: false,
        }),
        Some(KirType::Linear(inner)) => scalar_info(omega, *inner),
        _ => None,
    }
}

fn is_state(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::State(_)))
}

fn is_void(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::Void))
}

fn agg_error(omega: &Omega, ty: KirTypeId) -> Option<WasmError> {
    match omega.types.get(ty) {
        Some(KirType::Struct { .. }) => Some(unsupported_op(
            "aggregate values must be accessed through FieldPtr",
        )),
        Some(KirType::TaggedUnion { .. }) => Some(unsupported_op(
            "tagged union values must be accessed through VariantFieldPtr",
        )),
        Some(KirType::Array { .. }) => Some(unsupported_op(
            "array values must be accessed through ElemPtr",
        )),
        Some(KirType::FnSig { .. }) => {
            Some(unsupported_op("function-pointer values are not lowered"))
        }
        _ => None,
    }
}

/// Runtime (internal-flow) component types of a KIR type.
fn runtime_components(omega: &Omega, ty: KirTypeId) -> WResult<Vec<ValType>> {
    match omega.types.get(ty) {
        Some(KirType::Void | KirType::State(_)) => Ok(Vec::new()),
        Some(KirType::Result { ok, err }) => {
            let mut out = vec![ValType::I32];
            if let Some(info) = scalar_info(omega, *ok) {
                out.extend(scalar_components(info));
            }
            let err_info = scalar_info(omega, *err)
                .ok_or_else(|| unsupported_op("Result error type is not a runtime type"))?;
            if err_info.is_wide() {
                return Err(unsupported_op(
                    "128-bit Result error types are not supported on wasm32",
                ));
            }
            out.push(err_info.wt);
            Ok(out)
        }
        Some(KirType::Option(inner)) => {
            let mut out = vec![ValType::I32];
            out.extend(option_payload_components(omega, *inner)?);
            Ok(out)
        }
        Some(KirType::Slice { .. }) => Ok(vec![ValType::I64, ValType::I64]),
        Some(KirType::Linear(inner)) => runtime_components(omega, *inner),
        _ => {
            if let Some(err) = agg_error(omega, ty) {
                return Err(err);
            }
            match scalar_info(omega, ty) {
                Some(info) => Ok(scalar_components(info)),
                None => Err(unsupported_op("type is not a runtime type")),
            }
        }
    }
}

/// Component types of an Option payload: slices expand into pointer and
/// length, linear wrappers recurse, and scalars stay one component.
fn option_payload_components(omega: &Omega, inner: KirTypeId) -> WResult<Vec<ValType>> {
    match omega.types.get(inner) {
        Some(KirType::Slice { .. }) => Ok(vec![ValType::I64, ValType::I64]),
        Some(KirType::Linear(nested)) => option_payload_components(omega, *nested),
        _ => {
            let info = scalar_info(omega, inner)
                .ok_or_else(|| unsupported_op("Option payload is not a runtime type"))?;
            Ok(scalar_components(info))
        }
    }
}

/// ABI (function-boundary) component types of a KIR type.
fn abi_components(omega: &Omega, ty: KirTypeId) -> WResult<Vec<ValType>> {
    match omega.types.get(ty) {
        Some(KirType::Void | KirType::State(_)) => Ok(Vec::new()),
        Some(KirType::Result { ok, .. }) => {
            let mut out = vec![ValType::I64];
            if let Some(info) = scalar_info(omega, *ok) {
                out.extend(scalar_components(info));
            }
            Ok(out)
        }
        Some(KirType::Option(inner)) => {
            let mut out = vec![ValType::I32];
            out.extend(option_payload_components(omega, *inner)?);
            Ok(out)
        }
        Some(KirType::Slice { .. }) => Ok(vec![ValType::I64, ValType::I64]),
        Some(KirType::Linear(inner)) => abi_components(omega, *inner),
        _ => {
            if let Some(err) = agg_error(omega, ty) {
                return Err(err);
            }
            match scalar_info(omega, ty) {
                Some(info) => Ok(scalar_components(info)),
                None => Err(unsupported_op("type is not a runtime type")),
            }
        }
    }
}

fn fn_sig_parts(omega: &Omega, sig: KirTypeId) -> WResult<(Vec<KirTypeId>, Vec<KirTypeId>)> {
    match omega.types.get(sig) {
        Some(KirType::FnSig { params, results }) => Ok((params.clone(), results.clone())),
        _ => Err(unsupported_op("signature type is not a FnSig")),
    }
}

fn sig_components(
    omega: &Omega,
    params: &[KirTypeId],
    results: &[KirTypeId],
) -> WResult<(Vec<ValType>, Vec<ValType>)> {
    let mut p = Vec::new();
    for ty in params {
        p.extend(abi_components(omega, *ty)?);
    }
    let mut r = Vec::new();
    for ty in results {
        r.extend(abi_components(omega, *ty)?);
    }
    Ok((p, r))
}

// ---------------------------------------------------------------------------
// Extern classification.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExternKind {
    Alloc,
    Free,
    Realloc,
    CtxPush,
    CtxPop,
    CtxCur,
    Redirect,
    TrapAt,
    TrapIf,
    IntrinMemCopy,
    IntrinMemMove,
    IntrinMemSet,
    IntrinWasmMemorySize,
    IntrinWasmMemoryGrow,
    Stub,
}

// Sprint 49: strict runtime allowlist. Every accepted host symbol is
// spelled out here; any other `kor_rt_*` (or unknown extern) is rejected
// with `unsupported native host symbol` instead of silently returning 0.
fn classify_extern(name: &str) -> WResult<ExternKind> {
    Ok(match name {
        "kor_rt_alloc" | "kor_kabi_alloc" | "kor_wasm_alloc" => ExternKind::Alloc,
        "kor_rt_free" | "kor_kabi_free" | "kor_wasm_free" => ExternKind::Free,
        "kor_rt_realloc" => ExternKind::Realloc,
        "kor_rt_trap_at" => ExternKind::TrapAt,
        "kor_rt_trap_if" | "kor_rt_trap_if2" => ExternKind::TrapIf,
        "__kor_intrin_mem_copy" => ExternKind::IntrinMemCopy,
        "__kor_intrin_mem_move" => ExternKind::IntrinMemMove,
        "__kor_intrin_mem_set" => ExternKind::IntrinMemSet,
        "__kor_intrin_wasm_memory_size" => ExternKind::IntrinWasmMemorySize,
        "__kor_intrin_wasm_memory_grow" => ExternKind::IntrinWasmMemoryGrow,
        // Sprint 51: real fixed-depth KorContext stack in linear memory.
        "kor_rt_ctx_push_ptr" => ExternKind::CtxPush,
        "kor_rt_ctx_pop" => ExternKind::CtxPop,
        "kor_rt_ctx_cur" => ExternKind::CtxCur,
        "pal_wasm_alloc" => ExternKind::Alloc,
        "pal_wasm_free" => ExternKind::Free,
        "pal_wasm_realloc" => ExternKind::Realloc,
        "pal_wasm_stdout_write"
        | "pal_wasm_stderr_write"
        | "pal_wasm_stdin_read"
        | "pal_wasm_panic_write"
        | "kor_wasm_fd_write"
        | "kor_wasm_fd_read"
        | "kor_wasm_panic_write" => ExternKind::Stub,
        "pal_wasm_exit" | "pal_wasm_trap" => ExternKind::TrapAt,
        _ => return Err(unsupported_symbol(name)),
    })
}

/// Wasm signature of a direct extern call: state/void params and results
/// filtered out (mirroring the Cranelift extern lowering), slices travel
/// as (ptr, len) component pairs.
fn extern_call_sigs(omega: &Omega, sig: KirTypeId) -> WResult<(Vec<ValType>, Vec<ValType>)> {
    let (params, results) = fn_sig_parts(omega, sig)?;
    let flat = |tys: &[KirTypeId]| -> WResult<Vec<ValType>> {
        let mut out = Vec::new();
        for ty in tys {
            if is_state(omega, *ty) || is_void(omega, *ty) {
                continue;
            }
            match omega.types.get(*ty) {
                Some(KirType::Slice { .. }) => out.extend([ValType::I64, ValType::I64]),
                _ => {
                    let info = scalar_info(omega, *ty)
                        .ok_or_else(|| unsupported_op("extern signature type is not scalar"))?;
                    out.extend(scalar_components(info));
                }
            }
        }
        Ok(out)
    };
    Ok((flat(&params)?, flat(&results)?))
}

// ---------------------------------------------------------------------------
// Per-lambda lowering context.

const SCRATCH_TYPES: [ValType; 5] = [
    ValType::I32,
    ValType::I64,
    ValType::F32,
    ValType::F64,
    ValType::V128,
];

struct Ctx<'a> {
    omega: &'a Omega,
    code: Vec<u8>,
    locals: Vec<ValType>,
    value_locals: HashMap<KirValId, Vec<u32>>,
    frame: u32,
    scratch: HashMap<ValType, [u32; 2]>,
    extern_funcs: &'a HashMap<usize, u32>,
    extern_kinds: &'a [ExternKind],
    extern_lambdas: &'a [Option<usize>],
    delta_offsets: &'a [u32],
    indirect_sigs: &'a HashMap<KirTypeId, u32>,
    runtime_base: u32,
}

impl<'a> Ctx<'a> {
    fn value_ty(&self, v: KirValId) -> WResult<KirTypeId> {
        self.omega
            .value_type(v)
            .ok_or_else(|| unsupported_op("value has no KIR type"))
    }

    fn info_of(&self, v: KirValId) -> WResult<ScalarInfo> {
        let ty = self.value_ty(v)?;
        scalar_info(self.omega, ty)
            .ok_or_else(|| unsupported_op("operand is not a scalar runtime type"))
    }

    fn comps(&self, v: KirValId) -> WResult<&[u32]> {
        Ok(self.value_locals.get(&v).map(Vec::as_slice).unwrap_or(&[]))
    }

    fn comp_local(&self, v: KirValId, index: usize) -> WResult<u32> {
        self.comps(v)?
            .get(index)
            .copied()
            .ok_or_else(|| unsupported_op("value component out of range"))
    }

    fn get_comp(&mut self, v: KirValId, index: usize) -> WResult<()> {
        let local = self.comp_local(v, index)?;
        local_get(&mut self.code, local);
        Ok(())
    }

    fn set_comp(&mut self, v: KirValId, index: usize) -> WResult<()> {
        let local = self.comp_local(v, index)?;
        local_set(&mut self.code, local);
        Ok(())
    }

    /// Push the single scalar component of a value (errors for
    /// state/aggregate operands, mirroring `eval_operand`).
    fn push_scalar(&mut self, v: KirValId) -> WResult<()> {
        if self.comps(v)?.len() != 1 {
            return Err(unsupported_op("value used as a scalar operand"));
        }
        self.get_comp(v, 0)
    }

    /// Push every runtime component of a value in component order.
    fn push_all_comps(&mut self, v: KirValId) -> WResult<()> {
        let n = self.comps(v)?.len();
        if n == 0 {
            return Err(unsupported_op("value has no runtime components"));
        }
        for i in 0..n {
            self.get_comp(v, i)?;
        }
        Ok(())
    }

    /// Pop every runtime component of a value in reverse component order.
    fn pop_all_comps(&mut self, v: KirValId) -> WResult<()> {
        let n = self.comps(v)?.len();
        if n == 0 {
            return Err(unsupported_op("value has no runtime components"));
        }
        for i in (0..n).rev() {
            self.set_comp(v, i)?;
        }
        Ok(())
    }

    fn copy_comps(&mut self, dst: KirValId, src: KirValId) -> WResult<()> {
        let n = self.comps(dst)?.len();
        if n != self.comps(src)?.len() {
            return Err(unsupported_op("component copy arity mismatch"));
        }
        for i in 0..n {
            self.get_comp(src, i)?;
            self.set_comp(dst, i)?;
        }
        Ok(())
    }

    /// Staged multi-value copy (theta carried update): all sources are
    /// pushed first so permutations cannot clobber each other.
    fn copy_pairs_staged(&mut self, pairs: &[(KirValId, KirValId)]) -> WResult<()> {
        for &(dst, src) in pairs {
            if self.comps(dst)?.len() != self.comps(src)?.len() {
                return Err(unsupported_op("theta carried arity mismatch"));
            }
            for i in 0..self.comps(src)?.len() {
                self.get_comp(src, i)?;
            }
        }
        for (dst, _) in pairs.iter().rev() {
            for i in (0..self.comps(*dst)?.len()).rev() {
                self.set_comp(*dst, i)?;
            }
        }
        Ok(())
    }

    fn scratch(&self, ty: ValType, slot: usize) -> WResult<u32> {
        self.scratch
            .get(&ty)
            .and_then(|pair| pair.get(slot).copied())
            .ok_or_else(|| unsupported_op("missing scratch local"))
    }

    fn get_scratch(&mut self, ty: ValType, slot: usize) -> WResult<()> {
        let local = self.scratch(ty, slot)?;
        local_get(&mut self.code, local);
        Ok(())
    }

    fn set_scratch(&mut self, ty: ValType, slot: usize) -> WResult<()> {
        let local = self.scratch(ty, slot)?;
        local_set(&mut self.code, local);
        Ok(())
    }

    fn push_const_int(&mut self, info: ScalarInfo, value: i64) {
        match info.wt {
            ValType::I64 => i64_const(&mut self.code, value),
            ValType::F32 => f32_const(&mut self.code, 0),
            ValType::F64 => f64_const(&mut self.code, 0),
            _ => i32_const(&mut self.code, value),
        }
    }

    fn set_zero_comp(&mut self, v: KirValId, index: usize) -> WResult<()> {
        let local = self.comp_local(v, index)?;
        let ty = self.locals[local as usize];
        const_zero(&mut self.code, ty);
        local_set(&mut self.code, local);
        Ok(())
    }

    /// Push a scalar value widened to i64 (extend per its signedness).
    fn push_as_i64(&mut self, v: KirValId) -> WResult<()> {
        let info = self.info_of(v)?;
        self.push_scalar(v)?;
        match info.wt {
            ValType::I64 => {}
            ValType::I32 => {
                self.code.push(if info.signed { 0xac } else { 0xad });
            }
            _ => return Err(unsupported_op("not an integer operand")),
        }
        Ok(())
    }

    /// Push a pointer component wrapped to i32 for memory addressing.
    fn push_addr(&mut self, v: KirValId) -> WResult<()> {
        let info = self.info_of(v)?;
        self.push_scalar(v)?;
        if info.wt == ValType::I64 {
            self.code.push(0xa7); // i32.wrap_i64
        }
        Ok(())
    }

    fn alloc_value(&mut self, v: KirValId) -> WResult<()> {
        if self.value_locals.contains_key(&v) {
            return Ok(());
        }
        let ty = self.value_ty(v)?;
        let comps = runtime_components(self.omega, ty)?;
        let mut idxs = Vec::with_capacity(comps.len());
        for wt in comps {
            idxs.push(self.locals.len() as u32);
            self.locals.push(wt);
        }
        self.value_locals.insert(v, idxs);
        Ok(())
    }

    fn collect_region(&mut self, region_id: KirRegionId) -> WResult<()> {
        let region = self
            .omega
            .regions
            .get(region_id)
            .ok_or_else(|| unsupported_op("unknown region"))?;
        for p in &region.params {
            self.alloc_value(*p)?;
        }
        let nodes = region.nodes.clone();
        for nid in nodes {
            let node = self
                .omega
                .nodes
                .get(nid)
                .ok_or_else(|| unsupported_op("unknown node"))?;
            for r in &node.results {
                self.alloc_value(*r)?;
            }
            match &node.op {
                KirOp::Gamma { branches, .. } => {
                    let branches = branches.clone();
                    for b in branches {
                        self.collect_region(b)?;
                    }
                }
                KirOp::Theta { body, .. } => {
                    let body = *body;
                    self.collect_region(body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    // -- ABI pack/unpack -----------------------------------------------------

    /// Push the ABI components of a value (Result packed as `[tag, ok?]`).
    fn push_abi(&mut self, v: KirValId) -> WResult<()> {
        let ty = self.value_ty(v)?;
        match self.omega.types.get(ty).cloned() {
            Some(KirType::Result { err, .. }) => {
                let err_info = scalar_info(self.omega, err)
                    .ok_or_else(|| unsupported_op("result error type is not scalar"))?;
                // tag = (err64 << 1) | (is_ok & 1)
                let err_comps = runtime_components(self.omega, ty)?;
                let err_idx = err_comps.len() - 1;
                self.get_comp(v, err_idx)?;
                match err_info.wt {
                    ValType::I64 => {}
                    ValType::I32 => self.code.push(0xad), // extend_u
                    _ => return Err(unsupported_op("result error packing needs int")),
                }
                i64_const(&mut self.code, 1);
                self.code.push(0x86); // i64.shl
                self.get_comp(v, 0)?;
                self.code.push(0xad);
                i64_const(&mut self.code, 1);
                self.code.push(0x83); // i64.and
                self.code.push(0x84); // i64.or
                for i in 1..err_idx {
                    self.get_comp(v, i)?;
                }
                Ok(())
            }
            _ => {
                for i in 0..self.comps(v)?.len() {
                    self.get_comp(v, i)?;
                }
                Ok(())
            }
        }
    }

    /// Pop ABI components from the stack into a value's components
    /// (reverse order; Result tag unpacked into is_ok/err).
    fn pop_abi(&mut self, v: KirValId) -> WResult<()> {
        let ty = self.value_ty(v)?;
        match self.omega.types.get(ty).cloned() {
            Some(KirType::Result { err, .. }) => {
                // tag in scratch i64[0]
                let err_idx = self.comps(v)?.len() - 1;
                for i in (1..err_idx).rev() {
                    self.set_comp(v, i)?;
                }
                self.set_scratch(ValType::I64, 0)?;
                let err_info = scalar_info(self.omega, err)
                    .ok_or_else(|| unsupported_op("result error type is not scalar"))?;
                // is_ok = wrap(tag & 1)
                self.get_scratch(ValType::I64, 0)?;
                i64_const(&mut self.code, 1);
                self.code.push(0x83);
                self.code.push(0xa7);
                self.set_comp(v, 0)?;
                // err = convert(tag >> 1)
                self.get_scratch(ValType::I64, 0)?;
                i64_const(&mut self.code, 1);
                self.code.push(0x88); // i64.shr_u
                match err_info.wt {
                    ValType::I64 => {}
                    ValType::I32 => self.code.push(0xa7),
                    _ => return Err(unsupported_op("result error unpack needs int")),
                }
                self.set_comp(v, err_idx)
            }
            Some(KirType::Slice { .. }) => {
                self.set_comp(v, 1)?;
                self.set_comp(v, 0)
            }
            _ => {
                for i in (0..self.comps(v)?.len()).rev() {
                    self.set_comp(v, i)?;
                }
                Ok(())
            }
        }
    }

    fn push_abi_args(&mut self, args: &[KirValId]) -> WResult<()> {
        for arg in args {
            self.push_abi(*arg)?;
        }
        Ok(())
    }

    fn pop_abi_results(&mut self, results: &[KirValId]) -> WResult<()> {
        for r in results.iter().rev() {
            self.pop_abi(*r)?;
        }
        Ok(())
    }
}

impl<'a> Ctx<'a> {
    /// Lower a region's nodes; returns `true` when the region terminated
    /// (trap/tail-call), mirroring the Cranelift `terminated` flag.
    fn lower_region(&mut self, region_id: KirRegionId) -> WResult<bool> {
        let nodes = self
            .omega
            .regions
            .get(region_id)
            .ok_or_else(|| unsupported_op("unknown region"))?
            .nodes
            .clone();
        for nid in nodes {
            if self.lower_node(nid)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn lower_gamma(
        &mut self,
        cond: KirValId,
        inputs: &[KirValId],
        branches: &[KirRegionId],
        results: &[KirValId],
    ) -> WResult<bool> {
        if branches.len() != 2 {
            return Err(unsupported_op("Gamma requires exactly two branches"));
        }
        for branch in branches {
            let params = self
                .omega
                .regions
                .get(*branch)
                .ok_or_else(|| unsupported_op("unknown Gamma branch"))?
                .params
                .clone();
            if params.len() != inputs.len() {
                return Err(unsupported_op("Gamma branch parameter arity mismatch"));
            }
            for (param, input) in params.iter().zip(inputs.iter()) {
                self.copy_comps(*param, *input)?;
            }
        }
        self.push_scalar(cond)?;
        if_(&mut self.code);
        let term_then = self.lower_region(branches[0])?;
        self.copy_region_results(branches[0], results)?;
        else_(&mut self.code);
        let term_else = self.lower_region(branches[1])?;
        self.copy_region_results(branches[1], results)?;
        end(&mut self.code);
        Ok(term_then && term_else)
    }

    fn copy_region_results(&mut self, region_id: KirRegionId, results: &[KirValId]) -> WResult<()> {
        let region_results = self
            .omega
            .regions
            .get(region_id)
            .ok_or_else(|| unsupported_op("unknown region"))?
            .results
            .clone();
        if region_results.len() != results.len() {
            return Err(unsupported_op("Gamma branch result arity mismatch"));
        }
        for (dst, src) in results.iter().zip(region_results.iter()) {
            self.copy_comps(*dst, *src)?;
        }
        Ok(())
    }

    fn lower_theta(
        &mut self,
        init_args: &[KirValId],
        body: KirRegionId,
        continue_cond_idx: usize,
        results: &[KirValId],
    ) -> WResult<bool> {
        let body_region = self
            .omega
            .regions
            .get(body)
            .ok_or_else(|| unsupported_op("unknown Theta body"))?
            .clone();
        if body_region.params.len() != init_args.len() {
            return Err(unsupported_op("Theta body parameter arity mismatch"));
        }
        if continue_cond_idx >= body_region.results.len() {
            return Err(unsupported_op(
                "Theta continue condition index out of range",
            ));
        }
        for (param, init) in body_region.params.iter().zip(init_args.iter()) {
            self.copy_comps(*param, *init)?;
        }
        let cond_val = body_region.results[continue_cond_idx];
        let carried: Vec<KirValId> = body_region
            .results
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != continue_cond_idx)
            .map(|(_, v)| *v)
            .collect();
        if carried.len() != body_region.params.len() || carried.len() != results.len() {
            return Err(unsupported_op("Theta carried value arity mismatch"));
        }
        block(&mut self.code);
        loop_(&mut self.code);
        let terminated = self.lower_region(body)?;
        let pairs: Vec<(KirValId, KirValId)> = body_region
            .params
            .iter()
            .copied()
            .zip(carried.iter().copied())
            .collect();
        self.copy_pairs_staged(&pairs)?;
        self.push_scalar(cond_val)?;
        self.code.push(0x45); // i32.eqz
        br_if(&mut self.code, 1);
        br(&mut self.code, 0);
        end(&mut self.code);
        end(&mut self.code);
        for (result, param) in results.iter().zip(body_region.params.iter()) {
            self.copy_comps(*result, *param)?;
        }
        Ok(terminated)
    }

    fn lower_call(
        &mut self,
        callee: KirLambdaId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> WResult<()> {
        self.push_abi_args(args)?;
        call(&mut self.code, callee.into_usize() as u32);
        self.pop_abi_results(results)
    }

    fn lower_tail_call(&mut self, callee: KirLambdaId, args: &[KirValId]) -> WResult<bool> {
        self.push_abi_args(args)?;
        call(&mut self.code, callee.into_usize() as u32);
        return_(&mut self.code);
        Ok(true)
    }

    fn lower_call_indirect(
        &mut self,
        sig: KirTypeId,
        fn_ptr: KirValId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> WResult<()> {
        let type_index = self
            .indirect_sigs
            .get(&sig)
            .copied()
            .ok_or_else(|| unsupported_op("unknown indirect signature"))?;
        self.push_abi_args(args)?;
        let info = self.info_of(fn_ptr)?;
        self.push_scalar(fn_ptr)?;
        if info.wt == ValType::I64 {
            self.code.push(0xa7); // i32.wrap_i64
        }
        self.code.push(0x11); // call_indirect
        uleb(&mut self.code, u64::from(type_index));
        uleb(&mut self.code, 0); // table 0
        self.pop_abi_results(results)
    }

    fn lower_extern_call(
        &mut self,
        callee: usize,
        args: &[KirValId],
        results: &[KirValId],
    ) -> WResult<bool> {
        let kind = self
            .extern_kinds
            .get(callee)
            .copied()
            .ok_or_else(|| unsupported_op("unknown extern callee"))?;
        if let Some(lambda_idx) = self.extern_lambdas.get(callee).copied().flatten() {
            let ext_id = kor_kir::KirExternId::from_usize(callee)
                .ok_or_else(|| unsupported_op("unknown extern callee"))?;
            let ext = self
                .omega
                .externs
                .get(ext_id)
                .ok_or_else(|| unsupported_op("unknown extern callee"))?;
            let (params, sig_results) = fn_sig_parts(self.omega, ext.sig)?;
            if params.len() != args.len() || sig_results.len() != results.len() {
                return Err(unsupported_op("redirect extern call arity mismatch"));
            }
            for (param_ty, arg) in params.iter().zip(args.iter()) {
                if is_state(self.omega, *param_ty) || is_void(self.omega, *param_ty) {
                    continue;
                }
                match self.omega.types.get(*param_ty) {
                    Some(KirType::Slice { .. }) => {
                        for i in 0..2 {
                            self.get_comp(*arg, i)?;
                        }
                    }
                    _ => self.push_all_comps(*arg)?,
                }
            }
            call(&mut self.code, lambda_idx as u32);
            for (result, result_ty) in results.iter().zip(sig_results.iter()).rev() {
                if is_state(self.omega, *result_ty) || is_void(self.omega, *result_ty) {
                    continue;
                }
                match self.omega.types.get(*result_ty) {
                    Some(KirType::Slice { .. }) => {
                        self.set_comp(*result, 1)?;
                        self.set_comp(*result, 0)?;
                    }
                    _ => self.pop_all_comps(*result)?,
                }
            }
            return Ok(false);
        }
        match kind {
            ExternKind::TrapAt => {
                unreachable(&mut self.code);
                return Ok(true);
            }
            ExternKind::TrapIf => {
                // `kor_rt_trap_if(cond, ...)` / `kor_rt_trap_if2(cond, ...)`:
                // the runtime trips only when the leading condition is true,
                // otherwise it returns and lowering continues.
                let cond = args
                    .first()
                    .ok_or_else(|| unsupported_op("conditional trap missing condition"))?;
                self.push_scalar(*cond)?;
                if_(&mut self.code);
                unreachable(&mut self.code);
                end(&mut self.code);
                return Ok(false);
            }
            ExternKind::IntrinMemCopy | ExternKind::IntrinMemMove => {
                if args.len() < 3 {
                    return Err(unsupported_op("memory intrinsic arity mismatch"));
                }
                self.push_addr(args[0])?;
                self.push_addr(args[1])?;
                self.push_addr(args[2])?;
                misc(&mut self.code, 10, &[0, 0]); // memory.copy dst src len
                return Ok(false);
            }
            ExternKind::IntrinMemSet => {
                if args.len() < 3 {
                    return Err(unsupported_op("memory intrinsic arity mismatch"));
                }
                self.push_addr(args[0])?;
                self.push_scalar(args[1])?;
                self.push_addr(args[2])?;
                misc(&mut self.code, 11, &[0]); // memory.fill dst val len
                return Ok(false);
            }
            ExternKind::IntrinWasmMemorySize => {
                self.code.push(0x3f);
                self.code.push(0x00); // memory.size 0 -> i32 pages
                self.code.push(0xad); // i64.extend_i32_u -> KOR usize
                if let Some(first) = results.first() {
                    self.set_comp(*first, 0)?;
                }
                return Ok(false);
            }
            ExternKind::IntrinWasmMemoryGrow => {
                let Some(delta) = args.first() else {
                    return Err(unsupported_op("memory.grow intrinsic missing delta"));
                };
                self.push_scalar(*delta)?;
                self.code.push(0xa7); // i32.wrap_i64
                self.code.push(0x40);
                self.code.push(0x00); // memory.grow 0 -> i32 pages or -1
                self.code.push(0xac); // i64.extend_i32_s -> KOR isize
                if let Some(first) = results.first() {
                    self.set_comp(*first, 0)?;
                }
                return Ok(false);
            }
            _ => {}
        }
        let func_index = self
            .extern_funcs
            .get(&callee)
            .copied()
            .ok_or_else(|| unsupported_op("extern callee has no wasm implementation"))?;
        let ext_id = kor_kir::KirExternId::from_usize(callee)
            .ok_or_else(|| unsupported_op("unknown extern callee"))?;
        let ext = self
            .omega
            .externs
            .get(ext_id)
            .ok_or_else(|| unsupported_op("unknown extern callee"))?;
        let (params, sig_results) = fn_sig_parts(self.omega, ext.sig)?;
        if params.len() != args.len() || sig_results.len() != results.len() {
            return Err(unsupported_op("extern call arity mismatch"));
        }
        let mut arg_iter = args.iter();
        for (param_ty, arg) in params.iter().zip(args.iter()) {
            if is_state(self.omega, *param_ty) {
                let _ = arg_iter.next();
                continue;
            }
            if is_void(self.omega, *param_ty) {
                continue;
            }
            match self.omega.types.get(*param_ty) {
                Some(KirType::Slice { .. }) => {
                    for i in 0..2 {
                        self.get_comp(*arg, i)?;
                    }
                }
                _ => {
                    self.push_all_comps(*arg)?;
                }
            }
        }
        call(&mut self.code, func_index);
        // Distribute results in reverse (state/void produce nothing).
        for (result, result_ty) in results.iter().zip(sig_results.iter()).rev() {
            if is_state(self.omega, *result_ty) || is_void(self.omega, *result_ty) {
                continue;
            }
            match self.omega.types.get(*result_ty) {
                Some(KirType::Slice { .. }) => {
                    self.set_comp(*result, 1)?;
                    self.set_comp(*result, 0)?;
                }
                _ => {
                    self.pop_all_comps(*result)?;
                }
            }
        }
        Ok(false)
    }
}

/// Shared, read-only lowering inputs for one lambda.
struct Shared<'a> {
    extern_funcs: &'a HashMap<usize, u32>,
    extern_kinds: &'a [ExternKind],
    extern_lambdas: &'a [Option<usize>],
    delta_offsets: &'a [u32],
    indirect_sigs: &'a HashMap<KirTypeId, u32>,
    runtime_base: u32,
}

fn lower_lambda(omega: &Omega, lambda_id: KirLambdaId, shared: &Shared<'_>) -> WResult<Vec<u8>> {
    let lambda = &omega.lambdas[lambda_id];
    let (sig_params, sig_results) = fn_sig_parts(omega, lambda.sig)?;
    let (param_comps, _result_comps) = sig_components(omega, &sig_params, &sig_results)?;
    let root = omega
        .regions
        .get(lambda.root_region)
        .ok_or_else(|| unsupported_op("lambda root region is missing"))?
        .clone();
    if root.params.len() != sig_params.len() {
        return Err(unsupported_op(
            "root parameter count exceeds ABI parameters",
        ));
    }
    if root.results.len() != sig_results.len() {
        return Err(unsupported_op("root result count mismatches signature"));
    }

    let mut ctx = Ctx {
        omega,
        code: Vec::new(),
        locals: param_comps.clone(),
        value_locals: HashMap::new(),
        frame: 0,
        scratch: HashMap::new(),
        extern_funcs: shared.extern_funcs,
        extern_kinds: shared.extern_kinds,
        extern_lambdas: shared.extern_lambdas,
        delta_offsets: shared.delta_offsets,
        indirect_sigs: shared.indirect_sigs,
        runtime_base: shared.runtime_base,
    };
    ctx.collect_region(lambda.root_region)?;
    ctx.frame = ctx.locals.len() as u32;
    ctx.locals.push(ValType::I32);
    for wt in SCRATCH_TYPES {
        let a = ctx.locals.len() as u32;
        ctx.locals.push(wt);
        let b = ctx.locals.len() as u32;
        ctx.locals.push(wt);
        ctx.scratch.insert(wt, [a, b]);
    }

    // Frame save: $sp := saved base.
    global_get(&mut ctx.code, runtime::GLOBAL_SP);
    local_set(&mut ctx.code, ctx.frame);

    // Unpack ABI parameters into root-parameter components.
    let mut cursor = 0usize;
    for rval in &root.params {
        let ty = ctx.value_ty(*rval)?;
        match omega.types.get(ty).cloned() {
            Some(KirType::Result { ok, err }) => {
                let tag_local = cursor as u32;
                cursor += 1;
                let ok_count = scalar_info(omega, ok)
                    .map(|info| if info.is_wide() { 2 } else { 1 })
                    .unwrap_or(0);
                for i in 0..ok_count {
                    local_get(&mut ctx.code, cursor as u32);
                    cursor += 1;
                    ctx.set_comp(*rval, 1 + i)?;
                }
                local_get(&mut ctx.code, tag_local);
                ctx.set_scratch(ValType::I64, 0)?;
                ctx.get_scratch(ValType::I64, 0)?;
                i64_const(&mut ctx.code, 1);
                ctx.code.push(0x83);
                ctx.code.push(0xa7);
                ctx.set_comp(*rval, 0)?;
                let err_info = scalar_info(omega, err)
                    .ok_or_else(|| unsupported_op("result error type is not scalar"))?;
                let err_idx = ctx.comps(*rval)?.len() - 1;
                ctx.get_scratch(ValType::I64, 0)?;
                i64_const(&mut ctx.code, 1);
                ctx.code.push(0x88);
                match err_info.wt {
                    ValType::I64 => {}
                    ValType::I32 => ctx.code.push(0xa7),
                    _ => return Err(unsupported_op("result error unpack needs int")),
                }
                ctx.set_comp(*rval, err_idx)?;
            }
            _ => {
                for i in 0..ctx.comps(*rval)?.len() {
                    local_get(&mut ctx.code, cursor as u32);
                    cursor += 1;
                    ctx.set_comp(*rval, i)?;
                }
            }
        }
    }

    let terminated = ctx.lower_region(lambda.root_region)?;
    if !terminated {
        local_get(&mut ctx.code, ctx.frame);
        global_set(&mut ctx.code, runtime::GLOBAL_SP);
        for r in &root.results {
            ctx.push_abi(*r)?;
        }
    }
    let param_count = param_comps.len();
    Ok(function_body(&ctx.locals[param_count..], &ctx.code))
}

const RODATA_BASE: u32 = 1024;
const STACK_BYTES: u32 = 64 * 1024;

fn align_up(value: u32, align: u32) -> u32 {
    let a = align.max(1);
    value.div_ceil(a) * a
}

fn type_index(
    types: &mut Vec<(Vec<ValType>, Vec<ValType>)>,
    params: &[ValType],
    results: &[ValType],
) -> u32 {
    if let Some(pos) = types.iter().position(|(p, r)| p == params && r == results) {
        return pos as u32;
    }
    types.push((params.to_vec(), results.to_vec()));
    (types.len() - 1) as u32
}

fn kabi_export_symbol(name: &str) -> Option<&str> {
    let marker = "__kabi_export__";
    let pos = name.rfind(marker)?;
    let suffix = &name[pos + marker.len()..];
    if suffix.is_empty()
        || !suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(suffix)
}

fn collect_indirect_sigs(omega: &Omega, root: KirRegionId, out: &mut Vec<KirTypeId>) {
    let mut stack = vec![root];
    let mut visited: Vec<KirRegionId> = Vec::new();
    while let Some(region_id) = stack.pop() {
        if visited.contains(&region_id) {
            continue;
        }
        visited.push(region_id);
        let Some(region) = omega.regions.get(region_id) else {
            continue;
        };
        for node_id in &region.nodes {
            let Some(node) = omega.nodes.get(*node_id) else {
                continue;
            };
            match &node.op {
                KirOp::CallIndirect { sig, .. } => {
                    if !out.contains(sig) {
                        out.push(*sig);
                    }
                }
                KirOp::Gamma { branches, .. } => stack.extend(branches.iter().copied()),
                KirOp::Theta { body, .. } => stack.push(*body),
                _ => {}
            }
        }
    }
}

/// Build a complete wasm module from a decoded KBC3 `Omega` graph.
pub(crate) fn build_wasm(omega: &Omega, mode: WasmMode) -> WResult<Vec<u8>> {
    // 1. Classify externs (unsupported native host symbols fail here).
    // Synthetic runtime externs whose names match a KIR lambda redirect to
    // that lambda directly (no host import, no shim symbol).
    let mut lambda_names: HashMap<&str, usize> = HashMap::new();
    for (lambda_id, lambda) in omega.lambdas.iter() {
        lambda_names
            .entry(lambda.name.as_str())
            .or_insert(lambda_id.into_usize());
    }
    let mut extern_kinds: Vec<ExternKind> = Vec::new();
    let mut extern_lambdas: Vec<Option<usize>> = Vec::new();
    for (_, ext) in omega.externs.iter() {
        if let Some(&lambda_idx) = lambda_names.get(ext.name.as_str()) {
            extern_kinds.push(ExternKind::Redirect);
            extern_lambdas.push(Some(lambda_idx));
        } else {
            extern_kinds.push(classify_extern(&ext.name)?);
            extern_lambdas.push(None);
        }
    }

    // 2. Rodata layout with delta relocations patched to table indices.
    let mut delta_offsets = vec![0u32; omega.deltas.len()];
    let mut rodata: Vec<u8> = Vec::new();
    for (delta_id, delta) in omega.deltas.iter() {
        let pal_state = delta.bytes.starts_with(b"__kor_pal_state_v1__");
        let align = if pal_state {
            delta.align.max(16)
        } else {
            delta.align.max(1)
        };
        let start = align_up(rodata.len() as u32, align);
        rodata.resize(start as usize, 0);
        delta_offsets[delta_id.into_usize()] = start;
        // The PAL state marker string is a compile-time sentinel for a
        // writable zero-initialized state block (argv/TLS slots); keep the
        // same shape as the native lowerer.
        if pal_state {
            rodata.resize(rodata.len() + delta.bytes.len(), 0);
        } else {
            rodata.extend_from_slice(&delta.bytes);
        }
        for (byte_offset, lambda) in &delta.relocs {
            let pos = (start + *byte_offset) as usize;
            if rodata.len() < pos + 4 {
                rodata.resize(pos + 4, 0);
            }
            rodata[pos..pos + 4].copy_from_slice(&(lambda.into_usize() as u32).to_le_bytes());
        }
    }
    let stack_top = align_up(RODATA_BASE + rodata.len() as u32, 16) + STACK_BYTES;
    let heap_base = stack_top;
    let min_pages = heap_base.div_ceil(65536).max(1);

    // 3. Signature table (deterministic insertion order).
    let mut types: Vec<(Vec<ValType>, Vec<ValType>)> = Vec::new();
    let lambda_count = omega.lambdas.len();
    let mut lambda_type_idx: Vec<u32> = Vec::with_capacity(lambda_count);
    for (_, lambda) in omega.lambdas.iter() {
        let (params, results) = fn_sig_parts(omega, lambda.sig)?;
        let (p, r) = sig_components(omega, &params, &results)?;
        lambda_type_idx.push(type_index(&mut types, &p, &r));
    }
    let runtime_sigs = runtime::runtime_signatures();
    let mut runtime_type_idx: Vec<u32> = Vec::new();
    for (p, r) in &runtime_sigs {
        runtime_type_idx.push(type_index(&mut types, p, r));
    }
    // Stub sigs in extern order.
    let mut stub_type_idx: HashMap<usize, u32> = HashMap::new();
    let mut stub_results: HashMap<usize, Vec<ValType>> = HashMap::new();
    for (ext_id, ext) in omega.externs.iter() {
        let idx = ext_id.into_usize();
        if extern_kinds[idx] == ExternKind::Stub {
            let (p, r) = extern_call_sigs(omega, ext.sig)?;
            stub_type_idx.insert(idx, type_index(&mut types, &p, &r));
            stub_results.insert(idx, r);
        }
    }
    assert_eq!(runtime_type_idx.len(), runtime_sigs.len());
    // Indirect-call signatures.
    let mut indirect_sig_tys: Vec<KirTypeId> = Vec::new();
    for (_, lambda) in omega.lambdas.iter() {
        collect_indirect_sigs(omega, lambda.root_region, &mut indirect_sig_tys);
    }
    let mut indirect_sigs: HashMap<KirTypeId, u32> = HashMap::new();
    for sig in &indirect_sig_tys {
        let (params, results) = fn_sig_parts(omega, *sig)?;
        let (p, r) = sig_components(omega, &params, &results)?;
        let idx = type_index(&mut types, &p, &r);
        indirect_sigs.insert(*sig, idx);
    }

    // 4. Function indices: lambdas (arena order), runtime block, stubs,
    //    entry wrapper.
    let runtime_base = lambda_count as u32;
    let mut extern_funcs: HashMap<usize, u32> = HashMap::new();
    let mut next_stub = runtime_base + runtime_sigs.len() as u32;
    for (ext_id, _) in omega.externs.iter() {
        let idx = ext_id.into_usize();
        let func = match extern_kinds[idx] {
            ExternKind::Alloc => runtime_base + runtime::IDX_ALLOC as u32,
            ExternKind::Free => runtime_base + runtime::IDX_FREE as u32,
            ExternKind::Realloc => runtime_base + runtime::IDX_REALLOC as u32,
            ExternKind::CtxPush => runtime_base + runtime::IDX_CTX_PUSH as u32,
            ExternKind::CtxPop => runtime_base + runtime::IDX_CTX_POP as u32,
            ExternKind::CtxCur => runtime_base + runtime::IDX_CTX_CUR as u32,
            ExternKind::Redirect
            | ExternKind::TrapAt
            | ExternKind::TrapIf
            | ExternKind::IntrinMemCopy
            | ExternKind::IntrinMemMove
            | ExternKind::IntrinMemSet
            | ExternKind::IntrinWasmMemorySize
            | ExternKind::IntrinWasmMemoryGrow => u32::MAX,
            ExternKind::Stub => {
                let f = next_stub;
                next_stub += 1;
                f
            }
        };
        if func != u32::MAX {
            extern_funcs.insert(idx, func);
        }
    }

    // Entry point for binary mode.
    let entry_export: Option<u32> = if mode == WasmMode::Binary {
        let entry = omega
            .lambdas
            .iter()
            .find(|(_, l)| l.name == "kor_entry_main")
            .or_else(|| omega.lambdas.iter().find(|(_, l)| l.name == "main"));
        let Some((entry_id, entry_lambda)) = entry else {
            return Err(unsupported_op("no program entry point (main)"));
        };
        let (params, results) = fn_sig_parts(omega, entry_lambda.sig)?;
        let (p, r) = sig_components(omega, &params, &results)?;
        if p.is_empty() && r == [ValType::I32] {
            Some(entry_id.into_usize() as u32)
        } else if p.iter().all(|t| *t == ValType::I64) && r == [ValType::I32] {
            Some(next_stub) // wrapper appended after stubs
        } else {
            return Err(unsupported_op(
                "unsupported entry signature for wasm32 main",
            ));
        }
    } else {
        None
    };
    let wrapper_index = if mode == WasmMode::Binary {
        entry_export.filter(|idx| *idx == next_stub)
    } else {
        None
    };
    if let Some(wrapper) = wrapper_index {
        let _ = type_index(&mut types, &[], &[ValType::I32]);
        let _ = wrapper;
    }

    // 5. Bodies.
    let shared = Shared {
        extern_funcs: &extern_funcs,
        extern_kinds: &extern_kinds,
        extern_lambdas: &extern_lambdas,
        delta_offsets: &delta_offsets,
        indirect_sigs: &indirect_sigs,
        runtime_base,
    };
    let mut bodies: Vec<Vec<u8>> = Vec::new();
    for (lambda_id, _) in omega.lambdas.iter() {
        bodies.push(lower_lambda(omega, lambda_id, &shared)?);
    }
    bodies.extend(runtime::runtime_bodies(runtime_base));
    // Stubs in extern order (matching func-index assignment order).
    let mut stub_bodies: Vec<Vec<u8>> = Vec::new();
    for (ext_id, _) in omega.externs.iter() {
        let idx = ext_id.into_usize();
        if extern_kinds[idx] == ExternKind::Stub {
            let results = stub_results.get(&idx).cloned().unwrap_or_default();
            stub_bodies.push(runtime::stub_body(&results));
        }
    }
    bodies.extend(stub_bodies);
    if let Some(wrapper) = wrapper_index {
        let entry = omega
            .lambdas
            .iter()
            .find(|(_, l)| l.name == "kor_entry_main")
            .or_else(|| omega.lambdas.iter().find(|(_, l)| l.name == "main"))
            .ok_or_else(|| unsupported_op("no program entry point (main)"))?;
        let (params, results) = fn_sig_parts(omega, entry.1.sig)?;
        let (p, r) = sig_components(omega, &params, &results)?;
        bodies.push(runtime::entry_wrapper_body(
            entry.0.into_usize() as u32,
            p.len(),
            r.len(),
        ));
        let _ = wrapper;
    }

    // Function type indices in function-index order.
    let mut func_types: Vec<u32> = lambda_type_idx.clone();
    func_types.extend(runtime_type_idx.iter().copied());
    for (ext_id, _) in omega.externs.iter() {
        let idx = ext_id.into_usize();
        if extern_kinds[idx] == ExternKind::Stub {
            func_types.push(
                *stub_type_idx
                    .get(&idx)
                    .ok_or_else(|| unsupported_op("missing stub signature"))?,
            );
        }
    }
    if wrapper_index.is_some() {
        func_types.push(types.len() as u32 - 1);
    }

    // 6. Exports.
    let alloc_idx = runtime_base + runtime::IDX_ALLOC as u32;
    let free_idx = runtime_base + runtime::IDX_FREE as u32;
    let mut exports: Vec<(String, u8, u32)> = vec![
        ("memory".to_string(), 0x02, 0),
        ("kor_wasm_alloc".to_string(), 0x00, alloc_idx),
        ("kor_wasm_free".to_string(), 0x00, free_idx),
        ("kor_kabi_alloc".to_string(), 0x00, alloc_idx),
        ("kor_kabi_free".to_string(), 0x00, free_idx),
    ];
    match mode {
        WasmMode::Binary => {
            let idx = entry_export.ok_or_else(|| unsupported_op("no program entry point"))?;
            exports.push(("main".to_string(), 0x00, idx));
        }
        WasmMode::Library => {
            for (lambda_id, lambda) in omega.lambdas.iter() {
                if let Some(sym) = kabi_export_symbol(&lambda.name) {
                    exports.push((sym.to_string(), 0x00, lambda_id.into_usize() as u32));
                }
            }
        }
    }

    // 7. Assemble sections.
    let mut out: Vec<u8> = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, types.len() as u64);
        for (params, results) in &types {
            payload.push(0x60);
            uleb(&mut payload, params.len() as u64);
            for t in params {
                payload.push(t.byte());
            }
            uleb(&mut payload, results.len() as u64);
            for t in results {
                payload.push(t.byte());
            }
        }
        section(&mut out, 1, &payload);
    }
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, func_types.len() as u64);
        for t in &func_types {
            uleb(&mut payload, u64::from(*t));
        }
        section(&mut out, 3, &payload);
    }
    if lambda_count > 0 {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, 1);
        payload.push(0x70); // funcref
        payload.push(0x00); // limits: min only
        uleb(&mut payload, lambda_count as u64);
        section(&mut out, 4, &payload);
    }
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, 1);
        payload.push(0x00);
        uleb(&mut payload, u64::from(min_pages));
        section(&mut out, 5, &payload);
    }
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, 3);
        for init in [stack_top, heap_base, 0u32] {
            payload.push(0x7f); // i32
            payload.push(0x01); // mutable
            payload.push(0x41);
            sleb(&mut payload, i64::from(init as i32));
            payload.push(0x0b);
        }
        section(&mut out, 6, &payload);
    }
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, exports.len() as u64);
        for (export_name, kind, index) in &exports {
            name(&mut payload, export_name);
            payload.push(*kind);
            uleb(&mut payload, u64::from(*index));
        }
        section(&mut out, 7, &payload);
    }
    if lambda_count > 0 {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, 1);
        payload.push(0x00); // active, table 0
        payload.push(0x41);
        payload.push(0x00);
        payload.push(0x0b);
        uleb(&mut payload, lambda_count as u64);
        for i in 0..lambda_count {
            uleb(&mut payload, i as u64);
        }
        section(&mut out, 9, &payload);
    }
    {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, bodies.len() as u64);
        for body in &bodies {
            payload.extend_from_slice(body);
        }
        section(&mut out, 10, &payload);
    }
    if !rodata.is_empty() {
        let mut payload: Vec<u8> = Vec::new();
        uleb(&mut payload, 1);
        payload.push(0x00);
        payload.push(0x41);
        sleb(&mut payload, i64::from(RODATA_BASE));
        payload.push(0x0b);
        uleb(&mut payload, rodata.len() as u64);
        payload.extend_from_slice(&rodata);
        section(&mut out, 11, &payload);
    }
    Ok(out)
}
