//! Native executable linking through a generated `rustc` shim.
//!
//! `rustc` is used only as the linker driver: it knows how to reach the host
//! linker (`link.exe` on MSVC, `cc` elsewhere) and how to resolve the Rust
//! standard library the runtime shim is written against. No shell is involved;
//! the child process receives an argument vector directly.
//!
//! The runtime shim (everything in `RUNTIME_SHIM` except the `main` entry
//! point) is compiled once into a cached static library keyed by the shim
//! source and the `rustc` version, so repeat executable links only pay for
//! the tiny generated `main` crate plus the host linker. The cache publish
//! step is atomic (temp file + rename), so concurrent builds never observe a
//! partial library. Set `KOR_TIMING=1` to print per-phase timings to stderr;
//! with the variable unset there is no extra output.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

use kor_kir::{KirType, Omega};

use crate::jit::{MAIN_WITH_ARGS, MAIN_WITHOUT_ARGS, RUNTIME_SHIM};

/// True when `symbol` takes exactly one non-state parameter of slice type.
pub fn takes_slice_args(omega: &Omega, symbol: &str) -> bool {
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

fn rustc_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        Command::new("rustc")
            .arg("--version")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_else(|_| "unknown".to_owned())
    })
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn shim_lib_name() -> &'static str {
    if cfg!(windows) {
        "kor_shim.lib"
    } else {
        "libkor_shim.a"
    }
}

/// Returns the cached shim static library, compiling it on first use.
/// The bool reports a cache hit (no compiler invocation was needed).
fn cached_shim_lib() -> Result<(PathBuf, bool), String> {
    let lib_source = RUNTIME_SHIM.replace("//__KOR_MAIN__", "");
    let mut key_material = rustc_version().as_bytes().to_vec();
    key_material.extend_from_slice(b"\n");
    key_material.extend_from_slice(lib_source.as_bytes());
    let key = format!("{:016x}", fnv1a64(&key_material));
    let cache_dir = std::env::temp_dir()
        .join("kor-runtime-shim-cache")
        .join(key);
    let final_lib = cache_dir.join(shim_lib_name());
    if final_lib.exists() {
        return Ok((final_lib, true));
    }
    std::fs::create_dir_all(&cache_dir)
        .map_err(|error| format!("cannot create {}: {error}", cache_dir.display()))?;
    if final_lib.exists() {
        return Ok((final_lib, true));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("clock error: {error}"))?
        .as_nanos();
    let unique = format!("{}-{stamp}", std::process::id());
    let source = cache_dir.join(format!("kor_entry_shim-{unique}.rs"));
    let temp_lib = cache_dir.join(format!("kor_shim-{unique}.lib"));
    std::fs::write(&source, &lib_source)
        .map_err(|error| format!("cannot write {}: {error}", source.display()))?;
    let mut command = Command::new("rustc");
    command
        .arg("--edition=2021")
        .arg("-O")
        .arg("--crate-type")
        .arg("staticlib")
        .arg(&source)
        .arg("-o")
        .arg(&temp_lib);
    let output = command
        .output()
        .map_err(|error| format!("failed to run rustc: {error}"))?;
    let _ = std::fs::remove_file(&source);
    if !output.status.success() {
        let _ = std::fs::remove_file(&temp_lib);
        return Err(format!(
            "rustc failed to compile runtime shim:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    match std::fs::rename(&temp_lib, &final_lib) {
        Ok(()) => Ok((final_lib, false)),
        Err(_) => {
            if final_lib.exists() {
                let _ = std::fs::remove_file(&temp_lib);
                Ok((final_lib, true))
            } else {
                Ok((temp_lib, false))
            }
        }
    }
}

/// Per-phase timings for one executable link (Sprint 32A ten-phase view).
#[derive(Debug, Default, Clone)]
pub struct LinkTimings {
    pub object: crate::ObjectTimings,
    pub shim_ms: u64,
    pub shim_hit: bool,
    pub link_ms: u64,
    pub cgu_total: usize,
    pub cgu_hits: usize,
    pub cgu_compiled: usize,
    pub cgu_hash_ms: u64,
    pub kir_verify_ms: u64,
    pub cgu_verify_ms: u64,
    pub cgu_compile_ms: u64,
    pub linker: String,
    /// Sprint 43: number of `__kabi_export__` C symbols exported.
    pub exports: usize,
}

/// Sprint 39 Faz 2.3: linker selection. `KOR_LINKER` wins;
/// otherwise `lld-link` (Windows) / `mold` then `lld` (Unix) from
/// PATH when present; `None` keeps the rustc-driver default.
fn choose_linker() -> Option<String> {
    if let Ok(value) = std::env::var("KOR_LINKER") {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["lld-link.exe", "lld-link"]
    } else {
        &["mold", "lld", "ld.lld"]
    };
    for cand in candidates {
        if find_in_path(cand).is_some() {
            return Some((*cand).to_string());
        }
    }
    None
}

fn find_in_path(prog: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(prog);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn default_linker_name() -> &'static str {
    if cfg!(windows) { "link.exe" } else { "cc" }
}

/// Emits a host object for `omega` and links it into a native executable.
///
/// `extra_link_args` are forwarded to the linker driver verbatim, e.g.
/// `-Clink-arg=<staticlib>` plus the platform libraries that static library
/// needs. An empty slice produces the plain, minimal runtime-shim binary.
pub fn link_executable(
    omega: &Omega,
    output: &Path,
    extra_link_args: &[String],
) -> Result<(), String> {
    link_inner(omega, output, extra_link_args, false).map(|_| ())
}

/// Like [`link_executable`], but for callers that already ran
/// `verify_module` on `omega` (the CLI build paths): the object emission
/// skips its second full verification. Returns the per-phase timings.
pub fn link_executable_preverified_timed(
    omega: &Omega,
    output: &Path,
    extra_link_args: &[String],
) -> Result<LinkTimings, String> {
    link_inner(omega, output, extra_link_args, true)
}

/// Timed link with caller-controlled preverification. Sprint 40 Faz 0.1:
/// the CGU path verifies KIR inside `emit_object_cgus` only when a
/// cache miss actually compiles, so `ir build` can decode without
/// verifying and skip the verify entirely on a full cache hit.
pub fn link_executable_timed(
    omega: &Omega,
    output: &Path,
    extra_link_args: &[String],
    preverified: bool,
) -> Result<LinkTimings, String> {
    link_inner(omega, output, extra_link_args, preverified)
}

fn link_inner(
    omega: &Omega,
    output: &Path,
    extra_link_args: &[String],
    preverified: bool,
) -> Result<LinkTimings, String> {
    let use_cgu = std::env::var_os("KOR_NO_OBJ_CACHE").is_none();
    // Sprint 39 Faz 2: CGU object-cache path (skipped entirely
    // under KOR_NO_OBJ_CACHE, e.g. during promote-seed/bootstrap).
    let mut cgu_total: usize = 1;
    let mut cgu_hits: usize = 0;
    let mut cgu_compiled: usize = 1;
    let cgu_hash_ms: u64;
    let kir_verify_ms: u64;
    let cgu_verify_ms: u64;
    let cgu_compile_ms: u64;
    let temp = temp_dir()?;
    std::fs::create_dir_all(&temp)
        .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
    let mut object_timings = crate::ObjectTimings::default();
    let object_files: Vec<PathBuf> = if use_cgu {
        let cache_dir = std::env::current_dir()
            .map_err(|error| format!("cannot read current dir: {error}"))?
            .join(".kor-cache")
            .join("obj");
        let (paths, report) = crate::object::emit_object_cgus(omega, &cache_dir, preverified)
            .map_err(|error| format!("{error:?}"))?;
        cgu_total = report.total;
        cgu_hits = report.hits;
        cgu_compiled = report.compiled;
        cgu_hash_ms = report.hash_ms;
        kir_verify_ms = report.kir_verify_ms;
        cgu_verify_ms = report.verify_ms;
        cgu_compile_ms = report.compile_ms;
        paths
    } else {
        let (object_bytes, timings) = if preverified {
            kir_verify_ms = 0;
            crate::emit_object_preverified_timed(omega).map_err(|error| format!("{error:?}"))?
        } else {
            // Sprint 40: keep the timed breakdown honest on this path
            // too (verify here instead of inside emit_object).
            let verify_started = Instant::now();
            kor_kir::verify_module(omega, u64::MAX)
                .map_err(|errors| format!("verification failed: {errors:?}"))?;
            kir_verify_ms = verify_started.elapsed().as_millis() as u64;
            crate::emit_object_preverified_timed(omega).map_err(|error| format!("{error:?}"))?
        };
        object_timings = timings;
        cgu_hash_ms = 0;
        cgu_verify_ms = object_timings.verify_ms;
        cgu_compile_ms = object_timings.compile_ms;
        let object = temp.join("user.obj");
        std::fs::write(&object, &object_bytes)
            .map_err(|error| format!("cannot write {}: {error}", object.display()))?;
        vec![object]
    };

    let shim_started = Instant::now();
    let (shim_lib, shim_hit) = cached_shim_lib()?;
    let shim_ms = shim_started.elapsed().as_millis() as u64;

    let main_file = temp.join("kor_entry_main.rs");
    let main_source = if takes_slice_args(omega, "kor_entry_main") {
        MAIN_WITH_ARGS
    } else {
        MAIN_WITHOUT_ARGS
    };
    std::fs::write(&main_file, main_source)
        .map_err(|error| format!("cannot write {}: {error}", main_file.display()))?;

    let chosen_linker = choose_linker();
    let linker_name = chosen_linker
        .clone()
        .unwrap_or_else(|| default_linker_name().to_string());
    let link_started = Instant::now();
    let mut command = Command::new("rustc");
    command
        .arg("--edition=2021")
        .arg("-O")
        .arg(&main_file)
        .arg(format!("-Clink-arg={}", shim_lib.display()));
    for object in &object_files {
        command.arg(format!("-Clink-arg={}", object.display()));
    }
    if let Some(linker) = &chosen_linker {
        command.arg(format!("-Clinker={linker}"));
    }
    // Sprint 39 determinism lock: /Brepro zeroes the PE timestamp and
    // makes the PDB GUID content-derived, so repeated links of the
    // same objects are bit-identical (MSVC link.exe and lld-link both
    // honour it). GNU ld gets --build-id=none via the same slot shape
    // on non-Windows targets through SOURCE_DATE_EPOCH-independent
    // defaults; Windows is the Sprint 39 target.
    if cfg!(windows) {
        command.arg("-Clink-arg=/Brepro");
        command.arg("-Clink-arg=/TIMESTAMP:0");
    }
    // No PDB: lld-link's PDB GUID stays non-deterministic even under
    // /Brepro, which would break bit-identical relinks. Debug info is
    // not part of the kor binary contract.
    if cfg!(windows) {
        command.arg("-Clink-arg=/DEBUG:NONE");
    }
    for argument in extra_link_args {
        command.arg(argument);
    }
    let result = command.arg("-o").arg(output).output();
    let link_ms = link_started.elapsed().as_millis() as u64;
    let _ = std::fs::remove_dir_all(&temp);
    let result = result.map_err(|error| format!("failed to run rustc: {error}"))?;
    if !result.status.success() {
        return Err(format!(
            "rustc failed to link executable:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    Ok(LinkTimings {
        object: object_timings,
        shim_ms,
        shim_hit,
        link_ms,
        cgu_total,
        cgu_hits,
        cgu_compiled,
        cgu_hash_ms,
        kir_verify_ms,
        cgu_verify_ms,
        cgu_compile_ms,
        linker: linker_name,
        exports: 0,
    })
}

/// Sprint 43: link a native shared library (`.dll`/`.so`/`.dylib`,
/// plus the Windows import `.lib` rustc emits beside it) or a static
/// archive (`.lib`/`.a`) from `omega`'s objects + the runtime shim.
/// `__kabi_export__` thunks carry `Linkage::Export` with real C
/// symbols; on Windows each is also named via `/EXPORT:` because
/// MSVC-flavoured lld-link does not auto-export object globals. The
/// returned timings count exported C symbols in `exports`.
pub fn link_library(
    omega: &Omega,
    output: &Path,
    shared: bool,
    preverified: bool,
) -> Result<LinkTimings, String> {
    let use_cgu = std::env::var_os("KOR_NO_OBJ_CACHE").is_none();
    let mut cgu_total: usize = 1;
    let mut cgu_hits: usize = 0;
    let mut cgu_compiled: usize = 1;
    let cgu_hash_ms: u64;
    let kir_verify_ms: u64;
    let cgu_verify_ms: u64;
    let cgu_compile_ms: u64;
    let exports: Vec<String>;
    let temp = temp_dir()?;
    std::fs::create_dir_all(&temp)
        .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
    let mut object_timings = crate::ObjectTimings::default();
    let object_files: Vec<PathBuf> = if use_cgu {
        let cache_dir = std::env::current_dir()
            .map_err(|error| format!("cannot read current dir: {error}"))?
            .join(".kor-cache")
            .join("obj");
        let (paths, report) = crate::object::emit_object_cgus(omega, &cache_dir, preverified)
            .map_err(|error| format!("{error:?}"))?;
        cgu_total = report.total;
        cgu_hits = report.hits;
        cgu_compiled = report.compiled;
        cgu_hash_ms = report.hash_ms;
        kir_verify_ms = report.kir_verify_ms;
        cgu_verify_ms = report.verify_ms;
        cgu_compile_ms = report.compile_ms;
        exports = report.exports;
        paths
    } else {
        let (object_bytes, timings) = if preverified {
            kir_verify_ms = 0;
            crate::emit_object_preverified_timed(omega).map_err(|error| format!("{error:?}"))?
        } else {
            let verify_started = Instant::now();
            kor_kir::verify_module(omega, u64::MAX)
                .map_err(|errors| format!("verification failed: {errors:?}"))?;
            kir_verify_ms = verify_started.elapsed().as_millis() as u64;
            crate::emit_object_preverified_timed(omega).map_err(|error| format!("{error:?}"))?
        };
        object_timings = timings;
        cgu_hash_ms = 0;
        cgu_verify_ms = object_timings.verify_ms;
        cgu_compile_ms = object_timings.compile_ms;
        exports = crate::object::kabi_export_symbols(omega);
        let object = temp.join("user.obj");
        std::fs::write(&object, &object_bytes)
            .map_err(|error| format!("cannot write {}: {error}", object.display()))?;
        vec![object]
    };
    let export_count = exports.len();

    let shim_started = Instant::now();
    let (shim_lib, shim_hit) = cached_shim_lib()?;
    let shim_ms = shim_started.elapsed().as_millis() as u64;

    let dummy_file = temp.join("kor_lib_anchor.rs");
    std::fs::write(&dummy_file, "pub fn kor_lib_anchor() {}\n")
        .map_err(|error| format!("cannot write {}: {error}", dummy_file.display()))?;
    let crate_stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "korlib".to_string());
    let crate_name: String = crate_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    let chosen_linker = choose_linker();
    let linker_name = chosen_linker
        .clone()
        .unwrap_or_else(|| default_linker_name().to_string());
    let link_started = Instant::now();
    let result = if shared {
        let mut command = Command::new("rustc");
        command
            .arg("--edition=2021")
            .arg("-O")
            .arg("--crate-type")
            .arg("cdylib")
            .arg(format!("--crate-name={crate_name}"))
            .arg(&dummy_file)
            .arg(format!("-Clink-arg={}", shim_lib.display()));
        for object in &object_files {
            command.arg(format!("-Clink-arg={}", object.display()));
        }
        if let Some(linker) = &chosen_linker {
            command.arg(format!("-Clinker={linker}"));
        }
        if cfg!(windows) {
            command.arg("-Clink-arg=/Brepro");
            command.arg("-Clink-arg=/TIMESTAMP:0");
            command.arg("-Clink-arg=/DEBUG:NONE");
            // MSVC-flavoured lld-link does not auto-export regular
            // object globals into a DLL; name each thunk explicitly.
            for sym in &exports {
                command.arg(format!("-Clink-arg=/EXPORT:{sym}"));
            }
        }
        command.arg("-o").arg(output).output()
    } else {
        link_static_archive(output, &object_files, &shim_lib, &dummy_file)
    };
    let link_ms = link_started.elapsed().as_millis() as u64;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(format!("failed to run linker driver: {error}"));
        }
    };
    let _ = std::fs::remove_dir_all(&temp);
    if !result.status.success() {
        return Err(format!(
            "linking {} library failed:\n{}",
            if shared { "shared" } else { "static" },
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    if shared && cfg!(windows) {
        // rustc names the import lib `<stem>.dll.lib`; MSVC-link
        // consumers (`-l <stem>`) look for `<stem>.lib`. Mirror it.
        let stem_lib = output.with_extension("lib");
        let dll_lib = output.with_extension("dll.lib");
        if dll_lib.is_file() && stem_lib != dll_lib {
            let _ = std::fs::copy(&dll_lib, &stem_lib);
        }
    }
    Ok(LinkTimings {
        object: object_timings,
        shim_ms,
        shim_hit,
        link_ms,
        cgu_total,
        cgu_hits,
        cgu_compiled,
        cgu_hash_ms,
        kir_verify_ms,
        cgu_verify_ms,
        cgu_compile_ms,
        linker: linker_name,
        exports: export_count,
    })
}

fn link_static_archive(
    output: &Path,
    object_files: &[PathBuf],
    shim_lib: &Path,
    dummy_file: &Path,
) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    {
        if let Some(llvm_lib) = find_in_path("llvm-lib.exe").or_else(|| find_in_path("llvm-lib")) {
            let mut command = Command::new(llvm_lib);
            command.arg(format!("/OUT:{}", output.display()));
            for object in object_files {
                command.arg(object);
            }
            command.arg(shim_lib);
            return command.output();
        }
        if let Some(lib_exe) = find_in_path("lib.exe") {
            let mut command = Command::new(lib_exe);
            command.arg(format!("/OUT:{}", output.display()));
            for object in object_files {
                command.arg(object);
            }
            command.arg(shim_lib);
            return command.output();
        }
    }
    #[cfg(unix)]
    {
        let mut command = Command::new("ar");
        command.arg("rcs").arg(output);
        for object in object_files {
            command.arg(object);
        }
        command.arg(shim_lib);
        return command.output();
    }
    #[allow(unreachable_code)]
    {
        let mut command = Command::new("rustc");
        command
            .arg("--edition=2021")
            .arg("-O")
            .arg("--crate-type")
            .arg("staticlib")
            .arg("--crate-name=korlib")
            .arg(dummy_file)
            .arg("-o")
            .arg(output);
        for object in object_files {
            command.arg(object);
        }
        command.arg(shim_lib);
        command.output()
    }
}

fn temp_dir() -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("clock error: {error}"))?
        .as_nanos();
    Ok(std::env::temp_dir().join(format!("kor-link-{}-{stamp}", std::process::id())))
}
