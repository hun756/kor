//! Independent native executable linking through a generated `rustc` shim.

use std::path::{Path, PathBuf};
use std::process::Command;

use kor_kir::{KirType, Omega};

use crate::link_error;

const RUNTIME_SHIM: &str = r#"use std::io::Write;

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

//__KOR_MAIN__
"#;

pub(crate) fn takes_slice_args(omega: &Omega, symbol: &str) -> bool {
    let Some(lambda) = omega
        .lambdas
        .iter()
        .map(|(_, lambda)| lambda)
        .find(|lambda| lambda.name == symbol)
    else {
        return false;
    };
    match omega.types.get(lambda.sig) {
        Some(KirType::FnSig { params, .. }) => {
            let mut values = params
                .iter()
                .filter(|param| !matches!(omega.types.get(**param), Some(KirType::State(_))));
            let takes_args = values.next().is_some_and(|param| {
                matches!(omega.types.get(*param), Some(KirType::Slice { .. }))
            });
            takes_args && values.next().is_none()
        }
        _ => false,
    }
}

const MAIN_WITHOUT_ARGS: &str = r#"
unsafe extern "C" {
    fn kor_entry_main() -> i32;
}

fn main() {
    let code = unsafe { kor_entry_main() };
    std::process::exit(code);
}
"#;

const MAIN_WITH_ARGS: &str = r#"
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

pub(crate) fn build_executable(omega: &Omega, output: &Path) -> Result<(), String> {
    let object_bytes = kor_codegen_cranelift::emit_object(omega).map_err(link_error)?;
    let temp = temp_dir()?;
    std::fs::create_dir_all(&temp)
        .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
    let object = temp.join("user.obj");
    let shim = temp.join("kor_entry_shim.rs");
    std::fs::write(&object, &object_bytes)
        .map_err(|error| format!("cannot write {}: {error}", object.display()))?;
    let shim_source = if takes_slice_args(omega, "kor_entry_main") {
        RUNTIME_SHIM.replace("//__KOR_MAIN__", MAIN_WITH_ARGS)
    } else {
        RUNTIME_SHIM.replace("//__KOR_MAIN__", MAIN_WITHOUT_ARGS)
    };
    std::fs::write(&shim, shim_source)
        .map_err(|error| format!("cannot write {}: {error}", shim.display()))?;

    let link_arg = format!("-Clink-arg={}", object.display());
    let status = Command::new("rustc")
        .arg("--edition=2021")
        .arg("-O")
        .arg(&shim)
        .arg(&link_arg)
        .arg("-o")
        .arg(output)
        .output()
        .map_err(|error| format!("failed to run rustc: {error}"))?;
    let _ = std::fs::remove_dir_all(&temp);
    if !status.status.success() {
        return Err(format!(
            "rustc failed to link executable:\n{}",
            String::from_utf8_lossy(&status.stderr)
        ));
    }
    Ok(())
}

fn temp_dir() -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("clock error: {error}"))?
        .as_nanos();
    Ok(std::env::temp_dir().join(format!("kor-link-{}-{stamp}", std::process::id())))
}
