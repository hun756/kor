//! Host-target object emission. No `unsafe` code lives here.

use std::time::Instant;

use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kor_kir::Omega;

use crate::CodegenError;
use crate::host_isa_for;
use crate::lower::{
    compile_parallel, declare_lambdas, define_compiled, lower_module, verify_lowered,
};

/// Per-phase wall times (milliseconds) for one object emission, collected
/// for the `KOR_TIMING=1` ten-phase breakdown. All zero when timing is off
/// is impossible to distinguish cheaply, so phases are always measured
/// (Instant reads are negligible next to the phases themselves).
#[derive(Debug, Default, Clone, Copy)]
pub struct ObjectTimings {
    pub declare_ms: u64,
    pub lower_ms: u64,
    pub verify_ms: u64,
    pub compile_ms: u64,
    pub define_ms: u64,
    pub emit_ms: u64,
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

pub(crate) fn emit_verified(omega: &Omega) -> Result<Vec<u8>, CodegenError> {
    Ok(emit_verified_timed(omega)?.0)
}

pub(crate) fn emit_verified_timed(omega: &Omega) -> Result<(Vec<u8>, ObjectTimings), CodegenError> {
    let mut timings = ObjectTimings::default();
    let isa = host_isa_for(omega)?;
    let builder = ObjectBuilder::new(isa, omega.name.as_bytes().to_vec(), default_libcall_names())
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let started = Instant::now();
    let declared = declare_lambdas(&mut module, omega)?;
    let (func_ids, signatures, tail_set) = (
        declared.func_ids,
        declared.signatures,
        declared.tail_set,
    );
    timings.declare_ms = elapsed_ms(started);
    let started = Instant::now();
    let mut lowered = lower_module(&mut module, omega, &func_ids, &signatures, &tail_set)?;
    timings.lower_ms = elapsed_ms(started);
    let started = Instant::now();
    verify_lowered(omega, &mut lowered, module.isa())?;
    timings.verify_ms = elapsed_ms(started);
    let order: Vec<_> = lowered.iter().map(|function| function.lambda).collect();
    let started = Instant::now();
    let compiled = compile_parallel(module.isa(), lowered, &func_ids)?;
    timings.compile_ms = elapsed_ms(started);
    let started = Instant::now();
    define_compiled(&mut module, &order, &compiled, &func_ids)?;
    timings.define_ms = elapsed_ms(started);
    let started = Instant::now();
    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    timings.emit_ms = elapsed_ms(started);
    Ok((bytes, timings))
}
