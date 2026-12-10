//! Host-target object emission. No `unsafe` code lives here.

use cranelift_module::{Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use kor_kir::Omega;

use crate::CodegenError;
use crate::host_isa_for;
use crate::lower::{declare_lambdas, lower_module, verify_lowered};

pub(crate) fn emit_verified(omega: &Omega) -> Result<Vec<u8>, CodegenError> {
    let isa = host_isa_for(omega)?;
    let builder = ObjectBuilder::new(isa, omega.name.as_bytes().to_vec(), default_libcall_names())
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    let mut module = ObjectModule::new(builder);
    let func_ids = declare_lambdas(&mut module, omega)?;
    let lowered = lower_module(&mut module, omega, &func_ids)?;
    verify_lowered(omega, &lowered, module.isa())?;
    for function in lowered {
        let index = function.lambda.into_usize();
        let func_id = *func_ids.get(index).ok_or_else(|| {
            CodegenError::CraneliftError("object function id table is incomplete".into())
        })?;
        let mut context = module.make_context();
        context.func = function.function;
        module
            .define_function(func_id, &mut context)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    }
    let product = module.finish();
    product
        .emit()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))
}
