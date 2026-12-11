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

fn timing_enabled() -> bool {
    match std::env::var_os("KOR_TIMING") {
        Some(value) => value != "0",
        None => false,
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
    let timing = timing_enabled();
    let object_started = Instant::now();
    let object_bytes = crate::emit_object(omega).map_err(|error| format!("{error:?}"))?;
    let object_ms = object_started.elapsed().as_millis();

    let shim_started = Instant::now();
    let (shim_lib, shim_hit) = cached_shim_lib()?;
    let shim_ms = shim_started.elapsed().as_millis();

    let temp = temp_dir()?;
    std::fs::create_dir_all(&temp)
        .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
    let object = temp.join("user.obj");
    let main_file = temp.join("kor_entry_main.rs");
    std::fs::write(&object, &object_bytes)
        .map_err(|error| format!("cannot write {}: {error}", object.display()))?;
    let main_source = if takes_slice_args(omega, "kor_entry_main") {
        MAIN_WITH_ARGS
    } else {
        MAIN_WITHOUT_ARGS
    };
    std::fs::write(&main_file, main_source)
        .map_err(|error| format!("cannot write {}: {error}", main_file.display()))?;

    let link_started = Instant::now();
    let mut command = Command::new("rustc");
    command
        .arg("--edition=2021")
        .arg("-O")
        .arg(&main_file)
        .arg(format!("-Clink-arg={}", shim_lib.display()))
        .arg(format!("-Clink-arg={}", object.display()));
    for argument in extra_link_args {
        command.arg(argument);
    }
    let result = command.arg("-o").arg(output).output();
    let link_ms = link_started.elapsed().as_millis();
    let _ = std::fs::remove_dir_all(&temp);
    let result = result.map_err(|error| format!("failed to run rustc: {error}"))?;
    if !result.status.success() {
        return Err(format!(
            "rustc failed to link executable:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    if timing {
        eprintln!(
            "kor-timing: object={object_ms}ms shim={shim_ms}ms shim_cache={} link={link_ms}ms",
            if shim_hit { "hit" } else { "miss" }
        );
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
