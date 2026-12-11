//! Host-target object emission. No `unsafe` code lives here.

use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kor_kir::Omega;

use crate::CodegenError;
use crate::host_isa_for;
use crate::lower::{compile_and_define, declare_lambdas, lower_module, verify_lowered};

pub(crate) fn emit_verified(omega: &Omega) -> Result<Vec<u8>, CodegenError> {
    let isa = host_isa_for(omega)?;
    let builder = ObjectBuilder::new(isa, omega.name.as_bytes().to_vec(), default_libcall_names())
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let func_ids = declare_lambdas(&mut module, omega)?;
    let mut lowered = lower_module(&mut module, omega, &func_ids)?;
    verify_lowered(omega, &mut lowered, module.isa())?;
    compile_and_define(&mut module, lowered, &func_ids)?;
    let product = module.finish();
    product
        .emit()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))
}
