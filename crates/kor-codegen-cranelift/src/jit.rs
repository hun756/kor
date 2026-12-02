#![allow(unsafe_code)]

//! The only module allowed to execute JIT function pointers.

use std::fmt;

use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncOrDataId, Module, default_libcall_names};
use kor_kir::Omega;

use crate::lower::{declare_lambdas, lower_module};
use crate::{CodegenError, host_isa};

/// A finalized in-memory module. Keep it alive while calling its functions.
pub struct JitCompiledModule {
    module: JITModule,
}

impl fmt::Debug for JitCompiledModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JitCompiledModule")
            .finish_non_exhaustive()
    }
}

pub(crate) fn compile_verified(omega: &Omega) -> Result<JitCompiledModule, CodegenError> {
    let isa = host_isa()?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol("kor_rt_alloc", kor_rt_alloc as *const () as *const u8);
    builder.symbol("kor_rt_realloc", kor_rt_realloc as *const () as *const u8);
    builder.symbol("kor_rt_free", kor_rt_free as *const () as *const u8);
    builder.symbol(
        "kor_rt_write_stdout",
        kor_rt_write_stdout as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_print_i32",
        kor_rt_print_i32 as *const () as *const u8,
    );
    let mut module = JITModule::new(builder);
    let func_ids = declare_lambdas(&mut module, omega)?;
    let lowered = lower_module(&mut module, omega, &func_ids)?;
    for function in lowered {
        let index = function.lambda.into_usize();
        let func_id = *func_ids.get(index).ok_or_else(|| {
            CodegenError::CraneliftError("JIT function id table is incomplete".into())
        })?;
        let mut context = module.make_context();
        context.func = function.function;
        module
            .define_function(func_id, &mut context)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    }
    module
        .finalize_definitions()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    Ok(JitCompiledModule { module })
}

fn allocation_layout(bytes: usize, align: usize) -> Option<std::alloc::Layout> {
    let align = align.max(1).next_power_of_two();
    std::alloc::Layout::from_size_align(bytes.max(1), align).ok()
}

unsafe extern "C" fn kor_rt_alloc(bytes: usize, align: usize) -> *mut u8 {
    let Some(layout) = allocation_layout(bytes, align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has a non-zero size and a power-of-two alignment.
    unsafe { std::alloc::alloc(layout) }
}

unsafe extern "C" fn kor_rt_realloc(
    ptr: *mut u8,
    old_bytes: usize,
    new_bytes: usize,
    align: usize,
) -> *mut u8 {
    if ptr.is_null() || old_bytes == 0 {
        // SAFETY: the caller is forwarding a valid allocation request.
        return unsafe { kor_rt_alloc(new_bytes, align) };
    }
    if new_bytes == 0 {
        // SAFETY: the pointer and size describe the live allocation.
        unsafe { kor_rt_free(ptr, old_bytes, align) };
        return std::ptr::null_mut();
    }
    let Some(layout) = allocation_layout(old_bytes, align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `ptr` was allocated with the same layout and is still live.
    unsafe { std::alloc::realloc(ptr, layout, new_bytes) }
}

unsafe extern "C" fn kor_rt_free(ptr: *mut u8, bytes: usize, align: usize) {
    if ptr.is_null() || bytes == 0 {
        return;
    }
    let Some(layout) = allocation_layout(bytes, align) else {
        return;
    };
    // SAFETY: `ptr` was allocated with `layout` and is not used afterwards.
    unsafe { std::alloc::dealloc(ptr, layout) };
}

unsafe extern "C" fn kor_rt_write_stdout(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes a readable buffer for exactly `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    let _ = std::io::Write::write_all(&mut stdout, bytes);
    let _ = std::io::Write::flush(&mut stdout);
}

unsafe extern "C" fn kor_rt_print_i32(value: i32) {
    println!("{value}");
}

impl JitCompiledModule {
    /// Returns the finalized machine-code address for a declared lambda.
    ///
    /// The caller must transmute the pointer to the exact ABI signature of the
    /// lambda before calling it.
    pub fn get_fn_ptr(&self, name: &str) -> Result<*const u8, CodegenError> {
        let func_id = match self.module.get_name(name) {
            Some(FuncOrDataId::Func(func_id)) => func_id,
            _ => return Err(CodegenError::SymbolNotFound(name.into())),
        };
        let pointer = self.module.get_finalized_function(func_id);
        if pointer.is_null() {
            Err(CodegenError::SymbolNotFound(name.into()))
        } else {
            Ok(pointer)
        }
    }

    /// Calls a zero-argument to one-`i32` lambda.
    pub fn call_i32_0(&self, name: &str) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls a two-`i32` to one-`i32` lambda.
    pub fn call_i32_i32(&self, name: &str, a: i32, b: i32) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I32, I32) -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a, b))
    }

    /// Calls a one-`i32` to one-`i32` lambda.
    pub fn call_i32(&self, name: &str, a: i32) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I32) -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn(i32) -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a))
    }

    /// Calls a zero-argument to one-`f64` lambda.
    pub fn call_f64_0(&self, name: &str) -> Result<f64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> F64, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> f64 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls a zero-argument to one-`i64` lambda.
    pub fn call_i64_0(&self, name: &str) -> Result<i64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> I64, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> i64 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls a one-`i64` to one-`i64` lambda.
    pub fn call_i64(&self, name: &str, a: i64) -> Result<i64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I64) -> I64, and Cranelift finalized that exact function.
        let function: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a))
    }
}
