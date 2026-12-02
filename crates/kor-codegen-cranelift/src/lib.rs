#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Cranelift Tier-1 backend for verified KOR-0 RVSDG modules.
//!
//! Every public entry point verifies the module before it reaches Cranelift.
//! Machine-code execution is isolated in `jit.rs`; object emission is pure.

use std::fmt;

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use kor_kir::{KirVerifyError, Omega, verify_module};

mod jit;
mod lower;
mod object;

pub use jit::JitCompiledModule;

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

fn verify(omega: &Omega) -> Result<(), CodegenError> {
    verify_module(omega, u64::MAX)
        .map(|_| ())
        .map_err(CodegenError::VerificationFailed)
}

pub(crate) fn host_isa() -> Result<OwnedTargetIsa, CodegenError> {
    let mut flags = settings::builder();
    flags
        .set("use_colocated_libcalls", "false")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    flags
        .set("is_pic", "false")
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let builder = cranelift_native::builder()
        .map_err(|message| CodegenError::CraneliftError(message.to_string()))?;
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))
}
