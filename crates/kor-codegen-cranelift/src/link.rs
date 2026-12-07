//! Native executable linking through a generated `rustc` shim.
//!
//! `rustc` is used only as the linker driver: it knows how to reach the host
//! linker (`link.exe` on MSVC, `cc` elsewhere) and how to resolve the Rust
//! standard library the runtime shim is written against. No shell is involved;
//! the child process receives an argument vector directly.

use std::path::{Path, PathBuf};
use std::process::Command;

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
    let object_bytes = crate::emit_object(omega).map_err(|error| format!("{error:?}"))?;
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
    let mut command = Command::new("rustc");
    command
        .arg("--edition=2021")
        .arg("-O")
        .arg(&shim)
        .arg(&link_arg);
    for argument in extra_link_args {
        command.arg(argument);
    }
    let result = command.arg("-o").arg(output).output();
    let _ = std::fs::remove_dir_all(&temp);
    let result = result.map_err(|error| format!("failed to run rustc: {error}"))?;
    if !result.status.success() {
        return Err(format!(
            "rustc failed to link executable:\n{}",
            String::from_utf8_lossy(&result.stderr)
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
