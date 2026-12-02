//! Independent native executable linking through a generated `rustc` shim.

use std::path::{Path, PathBuf};
use std::process::Command;

use kor_kir::Omega;

use crate::link_error;

const RUNTIME_SHIM: &str = r#"use std::io::Write;

unsafe extern "C" {
    fn kor_entry_main() -> i32;
}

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

fn main() {
    let code = unsafe { kor_entry_main() };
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
    std::fs::write(&shim, RUNTIME_SHIM)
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
