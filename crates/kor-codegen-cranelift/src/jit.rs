#![allow(unsafe_code)]

//! The only module allowed to execute JIT function pointers.

use std::fmt;
use std::sync::{Mutex, OnceLock};

use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncOrDataId, Module, default_libcall_names};
use kor_kir::Omega;

use crate::lower::{declare_lambdas, lower_module, verify_lowered};
use crate::{CodegenError, host_isa_for};

/// A finalized in-memory module. Keep it alive while calling its functions.
#[repr(C)]
struct KorSlice {
    ptr: *const u8,
    len: usize,
}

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
    let isa = host_isa_for(omega)?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol("kor_rt_alloc", kor_rt_alloc as *const () as *const u8);
    builder.symbol("kor_rt_realloc", kor_rt_realloc as *const () as *const u8);
    builder.symbol("kor_rt_free", kor_rt_free as *const () as *const u8);
    builder.symbol(
        "kor_alloc_aligned",
        kor_alloc_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_realloc_aligned",
        kor_realloc_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_free_aligned",
        kor_free_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_write_stdout",
        kor_rt_write_stdout as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_print_i32",
        kor_rt_print_i32 as *const () as *const u8,
    );
    builder.symbol("kor_rt_argc", kor_rt_argc as *const () as *const u8);
    builder.symbol("kor_rt_argv_len", kor_rt_argv_len as *const () as *const u8);
    builder.symbol(
        "kor_rt_argv_copy",
        kor_rt_argv_copy as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_file_size",
        kor_rt_file_size as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_file_read_into",
        kor_rt_file_read_into as *const () as *const u8,
    );
    // Registered ahead of its first `.kr` declaration: `kor1/sys/fs.kr` exposes
    // only size/read_into today, and the AOT link shim already exports this
    // symbol, so the JIT must match it to keep both backends interchangeable.
    builder.symbol(
        "kor_rt_file_write",
        kor_rt_file_write as *const () as *const u8,
    );
    builder.symbol("kor_rt_is_dir", kor_rt_is_dir as *const () as *const u8);
    builder.symbol(
        "kor_rt_list_kr_files",
        kor_rt_list_kr_files as *const () as *const u8,
    );
    for (name, address) in crate::registered_jit_symbols() {
        builder.symbol(name, address);
    }
    let mut module = JITModule::new(builder);
    let func_ids = declare_lambdas(&mut module, omega)?;
    let lowered = lower_module(&mut module, omega, &func_ids)?;
    verify_lowered(omega, &lowered, module.isa())?;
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

/// Aligned-allocation aliases with the `(size, align)` ABI. `std::alloc::Layout`
/// guarantees the alignment on every host OS (including Windows MSVC targets,
/// where it does not go through `_aligned_malloc`).
unsafe extern "C" fn kor_alloc_aligned(size: usize, align: usize) -> *mut u8 {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_alloc(size, align) }
}

unsafe extern "C" fn kor_realloc_aligned(
    ptr: *mut u8,
    old_size: usize,
    new_size: usize,
    align: usize,
) -> *mut u8 {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_realloc(ptr, old_size, new_size, align) }
}

unsafe extern "C" fn kor_free_aligned(ptr: *mut u8, size: usize, align: usize) {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_free(ptr, size, align) }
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

static JIT_ARGS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn args_store() -> &'static Mutex<Vec<String>> {
    JIT_ARGS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn set_jit_args(args: Vec<String>) {
    if let Ok(mut stored) = args_store().lock() {
        *stored = args;
    }
}

unsafe extern "C" fn kor_rt_argc() -> usize {
    args_store().lock().map(|args| args.len()).unwrap_or(0)
}

unsafe extern "C" fn kor_rt_argv_len(idx: usize) -> usize {
    args_store()
        .lock()
        .ok()
        .and_then(|args| args.get(idx).map(String::len))
        .unwrap_or(0)
}

unsafe extern "C" fn kor_rt_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    if dst.is_null() {
        return 0;
    }
    let Ok(args) = args_store().lock() else {
        return 0;
    };
    let Some(arg) = args.get(idx) else {
        return 0;
    };
    let len = arg.len().min(cap);
    // SAFETY: the caller guarantees `dst` is writable for `cap` bytes and
    // the copy is bounded by `len <= cap`.
    unsafe { std::ptr::copy_nonoverlapping(arg.as_ptr(), dst, len) };
    len
}

fn raw_path(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a readable buffer of at least `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).ok()?;
    Some(std::path::PathBuf::from(text))
}

unsafe extern "C" fn kor_rt_file_size(path_ptr: *const u8, path_len: usize) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -2;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => i64::try_from(metadata.len()).unwrap_or(-2),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

unsafe extern "C" fn kor_rt_file_read_into(
    path_ptr: *const u8,
    path_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -2;
    };
    if dst.is_null() {
        return -2;
    }
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= cap => {
            // SAFETY: `dst` is writable for `cap` bytes and `bytes.len() <= cap`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
            i64::try_from(bytes.len()).unwrap_or(-2)
        }
        Ok(_) => -3,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

unsafe extern "C" fn kor_rt_file_write(
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -1;
    };
    let bytes = if data_len == 0 {
        &[][..]
    } else {
        if data_ptr.is_null() {
            return -1;
        }
        // SAFETY: the caller passes a readable buffer of exactly `data_len` bytes.
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    match std::fs::write(path, bytes) {
        Ok(()) => i64::try_from(data_len).unwrap_or(-1),
        Err(_) => -1,
    }
}

fn collect_kr_files(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "kr") {
                out.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files
}

unsafe extern "C" fn kor_rt_is_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return 0;
    };
    if path.is_dir() { 1 } else { 0 }
}

/// Writes the sorted, newline-separated `.kr` paths under `dir` into `dst`.
/// A null `dst` is a size query and returns the needed byte count; `-1` means
/// the path is not a directory, `-2` an invalid path, `-3` a short buffer.
unsafe extern "C" fn kor_rt_list_kr_files(
    dir_ptr: *const u8,
    dir_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(dir) = raw_path(dir_ptr, dir_len) else {
        return -2;
    };
    if !dir.is_dir() {
        return -1;
    }
    let text = collect_kr_files(&dir).join("\n").into_bytes();
    if dst.is_null() {
        return i64::try_from(text.len()).unwrap_or(-2);
    }
    if cap < text.len() {
        return -3;
    }
    // SAFETY: `dst` is writable for `cap` bytes and `text.len() <= cap`.
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, text.len()) };
    i64::try_from(text.len()).unwrap_or(-2)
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

    /// Calls `main(args: Str[])` with a freshly materialized fat-pointer array.
    pub fn call_main_with_args(&self, args: &[String]) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr("main")?;
        let slices = args
            .iter()
            .map(|argument| KorSlice {
                ptr: argument.as_ptr(),
                len: argument.len(),
            })
            .collect::<Vec<_>>();
        // SAFETY: the entry lambda was verified with a single `Slice<Slice<U8>>`
        // parameter, and Cranelift lowered it to `(ptr, len) -> i32`.
        let function: extern "C" fn(*const KorSlice, usize) -> i32 =
            unsafe { std::mem::transmute(pointer) };
        Ok(function(slices.as_ptr(), slices.len()))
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

// The runtime shim is emitted as Rust source, so it necessarily contains
// `unsafe` text. Keeping it in the crate's one unsafe-allowed module keeps
// `link.rs` free of any unsafe marker for the layer policy check.
pub(crate) const RUNTIME_SHIM: &str = r#"use std::io::Write;

#[no_mangle]
pub unsafe extern "C" fn kor_rt_alloc(bytes: usize, align: usize) -> *mut u8 {
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(bytes.max(1), align) else {
        return std::ptr::null_mut();
    };
    unsafe { std::alloc::alloc(layout) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_realloc(
    ptr: *mut u8,
    old_bytes: usize,
    new_bytes: usize,
    align: usize,
) -> *mut u8 {
    if ptr.is_null() || old_bytes == 0 {
        return unsafe { kor_rt_alloc(new_bytes, align) };
    }
    if new_bytes == 0 {
        unsafe { kor_rt_free(ptr, old_bytes, align) };
        return std::ptr::null_mut();
    }
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(old_bytes.max(1), align) else {
        return std::ptr::null_mut();
    };
    unsafe { std::alloc::realloc(ptr, layout, new_bytes) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_free(ptr: *mut u8, bytes: usize, align: usize) {
    if ptr.is_null() || bytes == 0 {
        return;
    }
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(bytes.max(1), align) else {
        return;
    };
    unsafe { std::alloc::dealloc(ptr, layout) };
}

#[no_mangle]
pub unsafe extern "C" fn kor_alloc_aligned(size: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_alloc(size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_realloc_aligned(
    ptr: *mut u8,
    old_size: usize,
    new_size: usize,
    align: usize,
) -> *mut u8 {
    unsafe { kor_rt_realloc(ptr, old_size, new_size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_free_aligned(ptr: *mut u8, size: usize, align: usize) {
    unsafe { kor_rt_free(ptr, size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_write_stdout(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_print_i32(value: i32) {
    println!("{value}");
}

#[no_mangle]
pub extern "C" fn kor_rt_argc() -> usize {
    std::env::args_os().count()
}

#[no_mangle]
pub extern "C" fn kor_rt_argv_len(idx: usize) -> usize {
    std::env::args_os()
        .nth(idx)
        .map(|argument| argument.to_string_lossy().len())
        .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn kor_rt_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    if dst.is_null() {
        return 0;
    }
    let Some(argument) = std::env::args_os().nth(idx) else {
        return 0;
    };
    let text = argument.to_string_lossy();
    let len = text.len().min(cap);
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, len) };
    len
}

fn shim_path(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).ok()?;
    Some(std::path::PathBuf::from(text))
}

#[no_mangle]
pub extern "C" fn kor_rt_file_size(path_ptr: *const u8, path_len: usize) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -2;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => i64::try_from(metadata.len()).unwrap_or(-2),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_file_read_into(
    path_ptr: *const u8,
    path_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -2;
    };
    if dst.is_null() {
        return -2;
    }
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= cap => {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
            i64::try_from(bytes.len()).unwrap_or(-2)
        }
        Ok(_) => -3,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_file_write(
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -1;
    };
    let bytes = if data_len == 0 {
        &[][..]
    } else {
        if data_ptr.is_null() {
            return -1;
        }
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    match std::fs::write(path, bytes) {
        Ok(()) => i64::try_from(data_len).unwrap_or(-1),
        Err(_) => -1,
    }
}

fn shim_collect_kr_files(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "kr") {
                out.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files
}

#[no_mangle]
pub extern "C" fn kor_rt_is_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return 0;
    };
    if path.is_dir() { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn kor_rt_list_kr_files(
    dir_ptr: *const u8,
    dir_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(dir) = shim_path(dir_ptr, dir_len) else {
        return -2;
    };
    if !dir.is_dir() {
        return -1;
    }
    let text = shim_collect_kr_files(&dir).join("\n").into_bytes();
    if dst.is_null() {
        return i64::try_from(text.len()).unwrap_or(-2);
    }
    if cap < text.len() {
        return -3;
    }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, text.len()) };
    i64::try_from(text.len()).unwrap_or(-2)
}

//__KOR_MAIN__
"#;

pub(crate) const MAIN_WITHOUT_ARGS: &str = r#"
unsafe extern "C" {
    fn kor_entry_main() -> i32;
}

fn main() {
    let code = unsafe { kor_entry_main() };
    std::process::exit(code);
}
"#;

pub(crate) const MAIN_WITH_ARGS: &str = r#"
#[repr(C)]
struct KorSlice {
    ptr: *const u8,
    len: usize,
}

unsafe extern "C" {
    fn kor_entry_main(args_ptr: *const KorSlice, args_len: usize) -> i32;
}

fn main() {
    let owned: Vec<String> = std::env::args().collect();
    let slices: Vec<KorSlice> = owned
        .iter()
        .map(|argument| KorSlice {
            ptr: argument.as_ptr(),
            len: argument.len(),
        })
        .collect();
    let code = unsafe { kor_entry_main(slices.as_ptr(), slices.len()) };
    std::process::exit(code);
}
"#;
