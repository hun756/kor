#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Cranelift Tier-1 backend for verified KOR-0 RVSDG modules.
//!
//! Every public entry point verifies the module before it reaches Cranelift.
//! Machine-code execution is isolated in `jit.rs`; object emission is pure.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use kor_kir::{KirVerifyError, Omega, verify_module};

mod jit;
mod link;
mod lower;
mod object;

pub use jit::JitCompiledModule;
pub use link::{
    LinkTimings, link_executable, link_executable_preverified_timed, link_executable_timed,
    link_library, takes_slice_args,
};
pub use object::ObjectTimings;

/// Sprint 55: release mode for `kor build --release`. Set through
/// [`set_release_mode`] by the CLI (the process env var `KOR_RELEASE`
/// is honoured as well for library callers).
static RELEASE_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_release_mode(on: bool) {
    RELEASE_MODE.store(on, Ordering::Relaxed);
}

fn release_mode_on() -> bool {
    RELEASE_MODE.load(Ordering::Relaxed)
        || std::env::var_os("KOR_RELEASE").is_some_and(|value| value != "0")
}

/// Host symbols contributed from outside this crate, addressed by name.
///
/// `kor-kir-capi` owns the C-ABI entry points but cannot be a dependency of the
/// backend (it depends on this crate). It registers its exported functions here
/// instead, and every JIT module built afterwards resolves them.
static EXTRA_JIT_SYMBOLS: OnceLock<Mutex<Vec<(&'static str, usize)>>> = OnceLock::new();

fn extra_jit_symbols() -> &'static Mutex<Vec<(&'static str, usize)>> {
    EXTRA_JIT_SYMBOLS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registers (or replaces) one host symbol for later JIT compilations.
///
/// `address` must stay valid for the rest of the process, which is true for
/// exported functions of a linked library.
pub fn register_jit_symbol(name: &'static str, address: *const u8) {
    let address = address as usize;
    let mut symbols = extra_jit_symbols()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(slot) = symbols.iter_mut().find(|(existing, _)| *existing == name) {
        slot.1 = address;
    } else {
        symbols.push((name, address));
    }
}

pub(crate) fn registered_jit_symbols() -> Vec<(&'static str, *const u8)> {
    extra_jit_symbols()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|(name, address)| (*name, *address as *const u8))
        .collect()
}

/// Errors produced before or during Cranelift lowering.
#[derive(Debug)]
pub enum CodegenError {
    /// The structural/linear verifier rejected the module.
    VerificationFailed(Vec<KirVerifyError>),
    /// The module uses an operation the Tier-1 backend does not lower yet.
    UnsupportedOp(String),
    /// Cranelift rejected a signature, function, or machine-code request.
    CraneliftError(String),
    /// A JIT symbol was not declared or finalized.
    SymbolNotFound(String),
}

impl fmt::Display for CodegenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VerificationFailed(errors) => {
                write!(
                    formatter,
                    "KIR verification failed with {} error(s)",
                    errors.len()
                )
            }
            Self::UnsupportedOp(message) => {
                write!(formatter, "unsupported KIR operation: {message}")
            }
            Self::CraneliftError(message) => write!(formatter, "Cranelift error: {message}"),
            Self::SymbolNotFound(name) => write!(formatter, "JIT symbol not found: {name}"),
        }
    }
}

impl std::error::Error for CodegenError {}

/// Verifies and compiles every lambda into an executable JIT module.
pub fn compile_jit(omega: &Omega) -> Result<JitCompiledModule, CodegenError> {
    verify(omega)?;
    jit::compile_verified(omega)
}

/// Verifies and compiles every lambda with the given process-local argv.
pub fn compile_jit_with_args(
    omega: &Omega,
    args: Vec<String>,
) -> Result<JitCompiledModule, CodegenError> {
    verify(omega)?;
    jit::set_jit_args(args);
    jit::compile_verified(omega)
}

/// Verifies and emits a host-target object file (ELF, COFF, or Mach-O).
pub fn emit_object(omega: &Omega) -> Result<Vec<u8>, CodegenError> {
    verify(omega)?;
    object::emit_verified(omega)
}

/// Emits an object for an already-verified module and reports per-phase
/// timings (Sprint 32A ten-phase breakdown). Crate-internal: the public
/// linking entry points decide whether the caller-side verification counts.
pub(crate) fn emit_object_preverified_timed(
    omega: &Omega,
) -> Result<(Vec<u8>, ObjectTimings), CodegenError> {
    object::emit_verified_timed(omega)
}

fn verify(omega: &Omega) -> Result<(), CodegenError> {
    verify_module(omega, u64::MAX)
        .map(|_| ())
        .map_err(CodegenError::VerificationFailed)
}

/// Builds the host ISA, preserving frame pointers when the module uses
/// guaranteed tail calls (x64 tail-call emission requires them).
pub(crate) fn host_isa_for(omega: &Omega) -> Result<OwnedTargetIsa, CodegenError> {
    host_isa_for_module(omega_has_tail_call(omega), false)
}

/// Object emission needs position-independent code on Unix so the same
/// generated objects can be linked into PIE executables and shared libraries;
/// the JIT always requires `is_pic = false`.
pub(crate) fn host_isa_for_object(omega: &Omega) -> Result<OwnedTargetIsa, CodegenError> {
    host_isa_for_module(omega_has_tail_call(omega), cfg!(unix))
}

fn omega_has_tail_call(omega: &Omega) -> bool {
    omega
        .nodes
        .iter()
        .any(|(_, node)| matches!(node.op, kor_kir::KirOp::TailCall { .. }))
}

fn host_isa_for_module(
    preserve_frame_pointers: bool,
    is_pic: bool,
) -> Result<OwnedTargetIsa, CodegenError> {
    let mut flags = settings::builder();
    flags
        .set("use_colocated_libcalls", "false")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    // Sprint 32A: verify_lowered already verifies every function explicitly
    // (in parallel, with named errors); Cranelift's internal verifier would
    // just re-verify the same CLIF a second time inside compile.
    flags
        .set("enable_verifier", "false")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    flags
        .set("is_pic", if is_pic { "true" } else { "false" })
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    // 128-bit scalars appear in signatures as one I128 value. Without the
    // LLVM ABI extensions Cranelift's x64 ABI panics on any I128 argument or
    // return; with them it splits the value into two I64 registers, which is
    // exactly the SysV `__int128` convention and a well-defined KOR
    // convention on Windows (where the MS C ABI passes it indirectly).
    flags
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    if preserve_frame_pointers {
        flags
            .set("preserve_frame_pointers", "true")
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    }
    // Always compile at the speed optimization level: opt_level=none
    // miscompiles large theta loops in the kor1 lowering (verified
    // differential on identical IR: init-default stores dropped after
    // the first iteration at none, correct at speed). The release flag
    // no longer changes the optimization level.
    let _release = release_mode_on();
    flags
        .set("opt_level", "speed")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let builder = cranelift_native::builder()
        .map_err(|message| CodegenError::CraneliftError(message.to_string()))?;
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))
}
