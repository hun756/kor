//! Sprint 48 (Faz 1): zero-dependency KBC3 (RVSDG `Omega`) → WebAssembly
//! (`wasm32` + SIMD128) compiler backend for `kor build --target wasm32`
//! and `kor ir build --target wasm32`.
//!
//! The module layout mirrors the native `.kabi` 64-bit pointer model so
//! `kor_abi_hash()` is bit-identical to the Cranelift build: one linear
//! memory with a null guard page, rodata at offset 1024, a descending
//! 64 KiB shadow stack, and a bump+freelist heap above it. All load/store
//! addresses are narrowed with `i32.wrap_i64` at the memory boundary.

pub(crate) mod encode;
pub(crate) mod lower;
pub(crate) mod runtime;

pub(crate) use lower::{WasmMode, build_wasm};
