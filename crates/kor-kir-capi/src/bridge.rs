//! Process-level C ABI: verify, JIT-run and AOT-build a KBC2 image.
//!
//! `kor1/sys/backend.kr` declares exactly these three symbols, so a `kor1`
//! binary is the only KOR program that pulls in `kor_kir_capi` when it is
//! linked. Every entry point is null-checked, wrapped in `catch_unwind`, and
//! reports a stable integer status instead of unwinding across the C boundary.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use kor_codegen_cranelift::{compile_jit, link_executable_timed, takes_slice_args};
use kor_kir::Omega;

/// Prefix that marks an extern declaration as belonging to this bridge.
const CAPI_SYMBOL_PREFIX: &str = "kor_capi_";

/// Registers the three bridge entry points in the Cranelift JIT symbol table.
///
/// The backend cannot depend on this crate, so the registration is push-based:
/// Stage-0 calls this before JIT-compiling `kor1/main.kr`.
pub fn register_capi_jit_symbols() {
    kor_codegen_cranelift::register_jit_symbol(
        "kor_capi_verify_kbc",
        kor_capi_verify_kbc as *const () as *const u8,
    );
    kor_codegen_cranelift::register_jit_symbol(
        "kor_capi_jit_run_kbc",
        kor_capi_jit_run_kbc as *const () as *const u8,
    );
    kor_codegen_cranelift::register_jit_symbol(
        "kor_capi_aot_build_kbc",
        kor_capi_aot_build_kbc as *const () as *const u8,
    );
}

/// Decodes and verifies a KBC2 image.
///
/// Returns `0` when valid, `1` for a null argument, `2` for a decode error,
/// `3` for a verification error and `-1` when the call panicked.
// The C ABI surface stays safe Rust: every pointer is null-checked before use
// and the body is catch_unwind-guarded. The pointee contract is owned by the
// KOR extern declaration that calls this function.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[unsafe(no_mangle)]
pub extern "C" fn kor_capi_verify_kbc(kbc_ptr: *const u8, kbc_len: usize) -> i32 {
    if kbc_ptr.is_null() {
        eprintln!("kor-capi: verify received a null KBC2 pointer");
        return 1;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the pointer is non-null and the C caller guarantees it is
        // readable for `kbc_len` bytes for the duration of this call.
        let bytes = unsafe { std::slice::from_raw_parts(kbc_ptr, kbc_len) };
        match decode_and_verify(bytes) {
            Ok(_) => 0,
            Err(code) => code,
        }
    }));
    match outcome {
        Ok(code) => code,
        Err(_) => {
            eprintln!("kor-capi: verify panicked");
            -1
        }
    }
}

/// Decodes, verifies and JIT-executes `main` from a KBC2 image.
///
/// When `out_result` is non-null the `main` return value is written to it.
/// Returns `0` on success, `1` for invalid arguments, `2` for a decode error,
/// `3` for a verification error, `4` for a JIT/execution error and `-1` on panic.
// See `kor_capi_verify_kbc`: the raw pointers are validated at the boundary.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[unsafe(no_mangle)]
pub extern "C" fn kor_capi_jit_run_kbc(
    kbc_ptr: *const u8,
    kbc_len: usize,
    out_result: *mut i64,
) -> i32 {
    if kbc_ptr.is_null() {
        eprintln!("kor-capi: jit_run received a null KBC2 pointer");
        return 1;
    }
    register_capi_jit_symbols();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the pointer is non-null and the C caller guarantees it is
        // readable for `kbc_len` bytes for the duration of this call.
        let bytes = unsafe { std::slice::from_raw_parts(kbc_ptr, kbc_len) };
        let omega = match decode_and_verify(bytes) {
            Ok(omega) => omega,
            Err(code) => return code,
        };
        let jit = match compile_jit(&omega) {
            Ok(jit) => jit,
            Err(error) => {
                eprintln!("kor-capi: JIT compilation failed: {error}");
                return 4;
            }
        };
        let result = if takes_slice_args(&omega, "main") {
            // A real process always has argv[0]; kor1's own CLI branches on
            // `args.len`, and conformance fixtures print their marker when at
            // least one argument is present, exactly like `kor run`.
            jit.call_main_with_args(&["kor1".to_string()])
        } else {
            jit.call_i32_0("main")
        };
        match result {
            Ok(value) => {
                if !out_result.is_null() {
                    // SAFETY: null was checked and the C caller guarantees
                    // `out_result` points to writable `i64` storage.
                    unsafe { *out_result = i64::from(value) };
                }
                0
            }
            Err(error) => {
                eprintln!("kor-capi: JIT execution failed: {error}");
                4
            }
        }
    }));
    match outcome {
        Ok(code) => code,
        Err(_) => {
            eprintln!("kor-capi: jit_run panicked");
            -1
        }
    }
}

/// Decodes, verifies and AOT-compiles a KBC2 image to a native executable.
///
/// The output is linked with `kor_kir_capi` when the module declares a
/// `kor_capi_*` extern (that is, when the output is itself a `kor1` binary).
/// Returns `0` on success, `1` for invalid arguments, `2` for a decode error,
/// `3` for a verification error, `4` for an AOT/link error and `-1` on panic.
// See `kor_capi_verify_kbc`: the raw pointers are validated at the boundary.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[unsafe(no_mangle)]
pub extern "C" fn kor_capi_aot_build_kbc(
    kbc_ptr: *const u8,
    kbc_len: usize,
    out_path_ptr: *const u8,
    out_path_len: usize,
) -> i32 {
    if kbc_ptr.is_null() || out_path_ptr.is_null() {
        eprintln!("kor-capi: aot_build received a null pointer");
        return 1;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: both pointers are non-null and the C caller guarantees each is
        // readable for its paired length for the duration of this call.
        let (bytes, path_bytes) = unsafe {
            (
                std::slice::from_raw_parts(kbc_ptr, kbc_len),
                std::slice::from_raw_parts(out_path_ptr, out_path_len),
            )
        };
        let Ok(path) = std::str::from_utf8(path_bytes) else {
            eprintln!("kor-capi: output path is not valid UTF-8");
            return 1;
        };
        if path.is_empty() {
            eprintln!("kor-capi: output path is empty");
            return 1;
        }
        let mut omega = match decode_and_verify(bytes) {
            Ok(omega) => omega,
            Err(code) => return code,
        };
        let entry_ids = omega
            .lambdas
            .iter()
            .filter(|(_, lambda)| lambda.name == "main")
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for id in entry_ids {
            omega.lambdas[id].name = "kor_entry_main".into();
        }
        let extra = match capi_link_args(&omega) {
            Ok(extra) => extra,
            Err(message) => {
                eprintln!("kor-capi: {message}");
                return 4;
            }
        };
        let started = std::time::Instant::now();
        match link_executable_timed(&omega, Path::new(path), &extra, false) {
            Ok(timings) => {
                if std::env::var_os("KOR_TIMING").is_some_and(|value| value != "0") {
                    let _total_ms = started.elapsed().as_millis() as u64;
                    eprintln!(
                        "[kor-cgu] total={} hits={} compiled={} decode_ms=0 hash_ms={} verify_ms={} compile_ms={} link_ms={} linker={}",
                        timings.cgu_total,
                        timings.cgu_hits,
                        timings.cgu_compiled,
                        timings.cgu_hash_ms,
                        timings.cgu_verify_ms,
                        timings.cgu_compile_ms,
                        timings.link_ms,
                        timings.linker,
                    );
                }
                0
            }
            Err(message) => {
                eprintln!("kor-capi: AOT link failed: {message}");
                4
            }
        }
    }));
    match outcome {
        Ok(code) => code,
        Err(_) => {
            eprintln!("kor-capi: aot_build panicked");
            -1
        }
    }
}

/// Extra linker arguments for a module that declares `kor_capi_*` externs.
///
/// Ordinary KOR programs get an empty vector, so they keep linking only the
/// small runtime shim. A `kor1` binary additionally gets the static library and
/// the host system libraries the Rust standard library inside it needs.
pub fn capi_link_args(omega: &Omega) -> Result<Vec<String>, String> {
    let uses_capi = omega
        .externs
        .iter()
        .any(|(_, function)| function.name.starts_with(CAPI_SYMBOL_PREFIX));
    if !uses_capi {
        return Ok(Vec::new());
    }
    let staticlib = locate_capi_staticlib().ok_or_else(|| {
        "cannot locate the kor_kir_capi static library; build the workspace or set KOR_CAPI_LIB"
            .to_string()
    })?;
    let mut args = vec![format!("-Clink-arg={}", staticlib.display())];
    args.extend(
        platform_system_libs()
            .iter()
            .map(|library| format!("-Clink-arg={library}")),
    );
    Ok(args)
}

/// Finds `kor_kir_capi.lib` / `libkor_kir_capi.a` in a stable search order:
/// `KOR_CAPI_LIB`, the target directory (runtime then compile-time), the
/// workspace target, and finally the running executable's directory ancestors.
pub fn locate_capi_staticlib() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("KOR_CAPI_LIB") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
        if path.is_dir()
            && let Some(found) = find_staticlib_in(&path)
        {
            return Some(found);
        }
    }
    let mut roots = Vec::new();
    if let Some(target) = std::env::var_os("CARGO_TARGET_DIR") {
        roots.push(PathBuf::from(target));
    }
    if let Some(target) = option_env!("CARGO_TARGET_DIR") {
        roots.push(PathBuf::from(target));
    }
    roots.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("target"),
    );
    if let Ok(exe) = std::env::current_exe() {
        let mut current = exe.parent().map(Path::to_path_buf);
        while let Some(directory) = current {
            roots.push(directory.join("target"));
            roots.push(directory.clone());
            current = directory.parent().map(Path::to_path_buf);
        }
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    for root in roots {
        for directory in [root.join(profile), root] {
            if let Some(found) = find_staticlib_in(&directory) {
                return Some(found);
            }
        }
    }
    None
}

fn find_staticlib_in(directory: &Path) -> Option<PathBuf> {
    staticlib_names()
        .iter()
        .map(|name| directory.join(name))
        .find(|candidate| candidate.is_file())
}

fn staticlib_names() -> [&'static str; 2] {
    if cfg!(windows) {
        ["kor_kir_capi.lib", "libkor_kir_capi.a"]
    } else {
        ["libkor_kir_capi.a", "kor_kir_capi.lib"]
    }
}

fn platform_system_libs() -> &'static [&'static str] {
    if cfg!(all(target_os = "windows", target_env = "msvc")) {
        &[
            "ws2_32.lib",
            "bcrypt.lib",
            "ntdll.lib",
            "userenv.lib",
            "advapi32.lib",
            "kernel32.lib",
            "legacy_stdio_definitions.lib",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "-lws2_32",
            "-lbcrypt",
            "-lntdll",
            "-luserenv",
            "-ladvapi32",
            "-lkernel32",
        ]
    } else {
        &["-lpthread", "-ldl", "-lm"]
    }
}

fn decode_and_verify(bytes: &[u8]) -> Result<Omega, i32> {
    let decoded = match kor_kir::decode_kbc(bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            eprintln!("kor-capi: KBC2 decode failed: {error:?}");
            return Err(2);
        }
    };
    if let Err(errors) = kor_kir::verify_module(&decoded.omega, decoded.allowed_cap_mask) {
        let first = errors
            .first()
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "unknown verification error".into());
        eprintln!(
            "kor-capi: KIR verification failed with {} error(s); first: {first}",
            errors.len()
        );
        return Err(3);
    }
    Ok(decoded.omega)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_rejects_bad_input_without_unwinding() {
        assert_eq!(kor_capi_verify_kbc(std::ptr::null(), 0), 1);
        let garbage = [0u8; 8];
        assert_eq!(kor_capi_verify_kbc(garbage.as_ptr(), garbage.len()), 2);
    }

    #[test]
    fn plain_modules_need_no_capi_staticlib() {
        let omega = Omega::new("plain");
        assert_eq!(
            capi_link_args(&omega).unwrap_or_default(),
            Vec::<String>::new()
        );
    }
}
