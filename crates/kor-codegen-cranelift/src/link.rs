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

use kor_kir::{
    CallingConv, KirLambda, KirLambdaId, KirNode, KirOp, KirRegion, KirType, KirTypeId, KirValue,
    Omega, StateKind,
};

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

/// Sprint 39 Faz 2.3: linker selection. `KOR_LINKER` wins; on Windows
/// `lld-link` is auto-detected; on Unix the rustc default C compiler driver
/// stays selected because invoking raw `lld`/`mold` bypasses distro
/// multiarch system-library search paths.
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
        &[]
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

fn legacy_shim_required(omega: &Omega) -> bool {
    runtime_helper_ops_present(omega)
        || crate::lower::result_err_needs_heap(omega)
        || omega.externs.iter().any(|(_, function)| {
            let name = function.name.as_str();
            name.starts_with("kor_rt_")
                || name.starts_with("__kor_pal_")
                || name.starts_with("kor_capi_")
                || name.starts_with("kor_kabi_")
                || name.starts_with("kor_alloc")
                || name.starts_with("kor_realloc")
                || name.starts_with("kor_free")
                || name == "kor_test_write_stdout"
        })
}

/// WP10: `CpuPause` and `ThreadYield` lower to calls into shim-provided PAL
/// helpers that are never declared as KIR externs. Without this the extern
/// name scan would miss them, the zero-shim direct link would be selected,
/// and the executable would carry undefined `__kor_pal_*` references.
fn runtime_helper_ops_present(omega: &Omega) -> bool {
    omega
        .nodes
        .iter()
        .any(|(_, node)| matches!(node.op, KirOp::CpuPause { .. } | KirOp::ThreadYield { .. }))
}

fn find_lambda(omega: &Omega, name: &str) -> Option<KirLambdaId> {
    omega
        .lambdas
        .iter()
        .find(|(_, lambda)| lambda.name == name)
        .map(|(id, _)| id)
}

fn fn_sig_parts(omega: &Omega, sig: KirTypeId) -> Option<(Vec<KirTypeId>, Vec<KirTypeId>)> {
    match omega.types.get(sig) {
        Some(KirType::FnSig { params, results }) => Some((params.clone(), results.clone())),
        _ => None,
    }
}

fn is_state_ty(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::State(_)))
}

fn is_slice_ty(omega: &Omega, ty: KirTypeId) -> bool {
    matches!(omega.types.get(ty), Some(KirType::Slice { .. }))
}

fn non_state_params(omega: &Omega, params: &[KirTypeId]) -> Vec<KirTypeId> {
    params
        .iter()
        .copied()
        .filter(|ty| !is_state_ty(omega, *ty))
        .collect()
}

/// Synthesizes the C-ABI `main(argc, argv)` wrapper lambda over the KOR entry
/// lambda (`kor_entry_main`, which the CLI/bridge rename records) so a direct
/// system-linker build needs only the KOR object and OS libraries.
fn with_direct_entry_wrapper(omega: &Omega) -> Result<Omega, String> {
    let mut wrapped = omega.clone();
    let entry_id = if let Some(id) = find_lambda(&wrapped, "kor_entry_main") {
        id
    } else if let Some(id) = find_lambda(&wrapped, "main") {
        wrapped.lambdas[id].name = "kor_entry_main".into();
        id
    } else {
        return Err("no main entry lambda for direct link".into());
    };
    let entry_sig = wrapped.lambdas[entry_id].sig;
    let (entry_params, entry_results) =
        fn_sig_parts(&wrapped, entry_sig).ok_or_else(|| "entry lambda has no FnSig".to_string())?;
    let main_non_state = non_state_params(&wrapped, &entry_params);
    let takes_args = match main_non_state.as_slice() {
        [] => false,
        [ty] if is_slice_ty(&wrapped, *ty) => true,
        _ => return Err("unsupported entry parameter list for direct link".into()),
    };
    let main_ret_ty = entry_results
        .iter()
        .copied()
        .find(|ty| !is_state_ty(&wrapped, *ty))
        .ok_or_else(|| "entry lambda has no scalar result".to_string())?;
    if !matches!(wrapped.types.get(main_ret_ty), Some(KirType::I32)) {
        return Err("entry lambda result is not i32".into());
    }
    let main_has_state_param = entry_params.iter().any(|ty| is_state_ty(&wrapped, *ty));
    let main_has_state_result = entry_results.iter().any(|ty| is_state_ty(&wrapped, *ty));

    let prep_id = find_lambda(&wrapped, "rt_start__prepareArgs");
    if takes_args && prep_id.is_none() {
        return Err("missing rt.start prepareArgs runtime lambda".into());
    }
    let prep_parts = match prep_id {
        Some(id) => Some(
            fn_sig_parts(&wrapped, wrapped.lambdas[id].sig)
                .ok_or_else(|| "prepareArgs lambda has no FnSig".to_string())?,
        ),
        None => None,
    };

    let i32_ty = if let Some(id) = wrapped
        .types
        .iter()
        .find(|(_, ty)| matches!(ty, KirType::I32))
        .map(|(id, _)| id)
    {
        id
    } else {
        wrapped.types.alloc(KirType::I32)
    };
    let u8_ty = if let Some(id) = wrapped
        .types
        .iter()
        .find(|(_, ty)| matches!(ty, KirType::U8))
        .map(|(id, _)| id)
    {
        id
    } else {
        wrapped.types.alloc(KirType::U8)
    };
    let state_ty = if let Some(id) = wrapped
        .types
        .iter()
        .find(|(_, ty)| matches!(ty, KirType::State(_)))
        .map(|(id, _)| id)
    {
        id
    } else {
        wrapped.types.alloc(KirType::State(StateKind::Mem))
    };
    let argv_ptr_ty = if let Some((prep_params, _)) = prep_parts.as_ref() {
        prep_params
            .get(1)
            .copied()
            .filter(|ty| matches!(wrapped.types.get(*ty), Some(KirType::Ptr { .. })))
            .unwrap_or_else(|| {
                wrapped.types.alloc(KirType::Ptr {
                    pointee: u8_ty,
                    mutable: true,
                })
            })
    } else {
        wrapped.types.alloc(KirType::Ptr {
            pointee: u8_ty,
            mutable: true,
        })
    };
    let use_state =
        takes_args || prep_id.is_some() || main_has_state_param || main_has_state_result;

    // Wrapper params: argc, argv, [state]. Results: main_ret, [state].
    let mut wrapper_params = vec![i32_ty, argv_ptr_ty];
    let mut root_param_vals = Vec::new();
    let argc_val = wrapped.values.alloc(KirValue {
        ty: i32_ty,
        producer: None,
    });
    root_param_vals.push(argc_val);
    let argv_val = wrapped.values.alloc(KirValue {
        ty: argv_ptr_ty,
        producer: None,
    });
    root_param_vals.push(argv_val);
    if use_state {
        wrapper_params.push(state_ty);
        root_param_vals.push(wrapped.values.alloc(KirValue {
            ty: state_ty,
            producer: None,
        }));
    }
    let initial_state = root_param_vals.get(2).copied();

    let mut nodes = Vec::new();
    let mut region_results = Vec::new();
    let mut current_state = initial_state;

    let call_node = |omega: &mut Omega,
                     callee: KirLambdaId,
                     args: Vec<kor_kir::KirValId>,
                     result_types: Vec<KirTypeId>,
                     nodes: &mut Vec<kor_kir::KirNodeId>|
     -> Vec<kor_kir::KirValId> {
        let values: Vec<kor_kir::KirValId> = result_types
            .iter()
            .map(|ty| {
                omega.values.alloc(KirValue {
                    ty: *ty,
                    producer: None,
                })
            })
            .collect();
        let node_id = omega.nodes.alloc(KirNode {
            op: KirOp::Call { callee, args },
            results: values.clone(),
        });
        for value in &values {
            omega.values[*value].producer = Some(node_id);
        }
        nodes.push(node_id);
        values
    };

    let mut prepared_slice: Option<kor_kir::KirValId> = None;
    if let Some(prep) = prep_id {
        let (prep_params, prep_results) = prep_parts
            .clone()
            .ok_or_else(|| "prepareArgs sig missing".to_string())?;
        if prep_params.len() != 3
            || prep_results.is_empty()
            || !is_slice_ty(&wrapped, prep_results[0])
        {
            return Err("unexpected prepareArgs signature".into());
        }
        let mut prep_args = Vec::new();
        prep_args.push(root_param_vals[0]);
        prep_args.push(root_param_vals[1]);
        let st = current_state.ok_or_else(|| "missing state for prepareArgs call".to_string())?;
        prep_args.push(st);
        let prep_res = call_node(
            &mut wrapped,
            prep,
            prep_args,
            prep_results.clone(),
            &mut nodes,
        );
        prepared_slice = Some(prep_res[0]);
        let prep_state = prep_res.get(1).copied();
        current_state = prep_state.or(current_state);
    }
    let main_args: Vec<kor_kir::KirValId>;
    if takes_args {
        let slice_val = prepared_slice.ok_or_else(|| "missing prepareArgs".to_string())?;
        let mut args = Vec::new();
        let mut consumed_slice = false;
        for param in &entry_params {
            if is_state_ty(&wrapped, *param) {
                let st_val =
                    current_state.ok_or_else(|| "missing state for entry call".to_string())?;
                args.push(st_val);
                current_state = None;
            } else if is_slice_ty(&wrapped, *param) && !consumed_slice {
                args.push(slice_val);
                consumed_slice = true;
            } else {
                return Err("unsupported entry params".into());
            }
        }
        main_args = args;
    } else {
        let mut args = Vec::new();
        for param in &entry_params {
            if is_state_ty(&wrapped, *param) {
                let st_val =
                    current_state.ok_or_else(|| "missing state for entry call".to_string())?;
                args.push(st_val);
                current_state = None;
            } else {
                return Err("unsupported no-arg entry params".into());
            }
        }
        main_args = args;
    }
    let main_res_vals = call_node(
        &mut wrapped,
        entry_id,
        main_args,
        entry_results.clone(),
        &mut nodes,
    );
    let mut main_ret_val: Option<kor_kir::KirValId> = None;
    for (val, ty) in main_res_vals.iter().zip(entry_results.iter()) {
        if is_state_ty(&wrapped, *ty) {
            current_state = Some(*val);
        } else if main_ret_val.is_none() {
            main_ret_val = Some(*val);
        }
    }
    let main_ret = main_ret_val.ok_or_else(|| "entry call returned no value".to_string())?;
    region_results.push(main_ret);
    if use_state {
        let st = current_state.ok_or_else(|| "entry call returned no state".to_string())?;
        region_results.push(st);
    }
    let mut wrapper_results = vec![main_ret_ty];
    if use_state {
        wrapper_results.push(state_ty);
    }
    let wrapper_sig = wrapped.types.alloc(KirType::FnSig {
        params: wrapper_params,
        results: wrapper_results,
    });
    let root_region = wrapped.regions.alloc(KirRegion {
        params: root_param_vals,
        nodes,
        results: region_results,
    });
    wrapped.lambdas.alloc(KirLambda {
        name: "main".into(),
        sig: wrapper_sig,
        calling_conv: CallingConv::Kor,
        root_region,
    });
    kor_kir::verify_module(&wrapped, u64::MAX)
        .map_err(|errors| format!("direct entry wrapper failed verification: {errors:?}"))?;
    Ok(wrapped)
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

#[cfg(windows)]
fn find_msvc_toolchain() -> Option<(PathBuf, PathBuf)> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(vc) = std::env::var("VCToolsInstallDir") {
        let root = PathBuf::from(vc);
        let exe = root
            .join("bin")
            .join("Hostx64")
            .join("x64")
            .join("link.exe");
        if exe.is_file() && root.join("lib").join("x64").is_dir() {
            return Some((exe, root.join("lib").join("x64")));
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(value) = std::env::var(var) {
            roots.push(PathBuf::from(value));
        }
    }
    roots.push(PathBuf::from("C:/Program Files (x86)"));
    roots.push(PathBuf::from("C:/Program Files"));
    for root in roots {
        let vs_root = root.join("Microsoft Visual Studio");
        let Ok(years) = std::fs::read_dir(&vs_root) else {
            continue;
        };
        for year in years.flatten() {
            let Ok(editions) = std::fs::read_dir(year.path()) else {
                continue;
            };
            for edition in editions.flatten() {
                let msvc = edition.path().join("VC").join("Tools").join("MSVC");
                let Ok(versions) = std::fs::read_dir(&msvc) else {
                    continue;
                };
                for version in versions.flatten() {
                    let exe = version
                        .path()
                        .join("bin")
                        .join("Hostx64")
                        .join("x64")
                        .join("link.exe");
                    let lib = version.path().join("lib").join("x64");
                    if exe.is_file() && lib.is_dir() {
                        candidates.push(exe);
                    }
                }
            }
        }
    }
    candidates.sort();
    candidates.reverse();
    for exe in candidates {
        if let Some(root) = exe
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            let lib = root.join("lib").join("x64");
            if lib.is_dir() {
                return Some((exe, lib));
            }
        }
    }
    None
}

#[cfg(windows)]
fn find_windows_kits_libs() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(sdk) = std::env::var("WindowsSdkDir") {
        roots.push(PathBuf::from(sdk));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(value) = std::env::var(var) {
            roots.push(PathBuf::from(value).join("Windows Kits").join("10"));
        }
    }
    roots.push(PathBuf::from("C:/Program Files (x86)/Windows Kits/10"));
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let lib_root = root.join("Lib");
        let Ok(versions) = std::fs::read_dir(&lib_root) else {
            continue;
        };
        let mut version_dirs: Vec<PathBuf> = versions.flatten().map(|e| e.path()).collect();
        version_dirs.sort();
        version_dirs.reverse();
        for vdir in version_dirs {
            let ucrt = vdir.join("ucrt").join("x64");
            let um = vdir.join("um").join("x64");
            if ucrt.is_dir() {
                out.push(ucrt);
                if um.is_dir() {
                    out.push(um);
                }
                return out;
            }
        }
    }
    out
}

fn link_direct(objects: &[PathBuf], output: &Path) -> Result<(String, u64), String> {
    let started = Instant::now();
    #[cfg(windows)]
    {
        let (linker, msvc_lib) = if let Ok(explicit) = std::env::var("KOR_LINKER") {
            let path = PathBuf::from(explicit);
            if path.is_file() {
                let lib = if let Some(tc) = find_msvc_toolchain() {
                    tc.1
                } else {
                    PathBuf::new()
                };
                (path, lib)
            } else if let Some(tc) = find_msvc_toolchain() {
                tc
            } else {
                return Err(
                    "cannot locate MSVC link.exe (set KOR_LINKER or install MSVC Build Tools)"
                        .into(),
                );
            }
        } else if let Some(tc) = find_msvc_toolchain() {
            tc
        } else if let Some(path) = find_in_path("lld-link.exe").or_else(|| find_in_path("lld-link"))
        {
            (path, PathBuf::new())
        } else {
            return Err("cannot locate MSVC link.exe or lld-link (set KOR_LINKER)".into());
        };
        let mut command = Command::new(&linker);
        command
            .arg("/NOLOGO")
            .arg(format!("/OUT:{}", output.display()))
            .arg("/SUBSYSTEM:CONSOLE")
            .arg("/Brepro")
            .arg("/TIMESTAMP:0")
            .arg("/DEBUG:NONE");
        if !msvc_lib.as_os_str().is_empty() && msvc_lib.is_dir() {
            command.arg(format!("/LIBPATH:{}", msvc_lib.display()));
        }
        for lib in find_windows_kits_libs() {
            command.arg(format!("/LIBPATH:{}", lib.display()));
        }
        command.arg("/DEFAULTLIB:msvcrt");
        for object in objects {
            command.arg(object);
        }
        let result = command
            .output()
            .map_err(|error| format!("failed to run linker {}: {error}", linker.display()))?;
        let link_ms = started.elapsed().as_millis() as u64;
        if !result.status.success() {
            return Err(format!(
                "direct link failed ({}):\n{}",
                linker.display(),
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        Ok((linker.display().to_string(), link_ms))
    }
    #[cfg(not(windows))]
    {
        let linker = if let Ok(explicit) = std::env::var("KOR_LINKER") {
            explicit
        } else if find_in_path("cc").is_some() {
            "cc".to_string()
        } else if find_in_path("gcc").is_some() {
            "gcc".to_string()
        } else if find_in_path("clang").is_some() {
            "clang".to_string()
        } else {
            return Err("cannot locate a C linker driver (cc/gcc/clang)".into());
        };
        let mut command = Command::new(&linker);
        command.arg("-no-pie").arg("-o").arg(output);
        for object in objects {
            command.arg(object);
        }
        command
            .arg("-lpthread")
            .arg("-ldl")
            .arg("-lm")
            .arg("-Wl,--build-id=none");
        let result = command
            .output()
            .map_err(|error| format!("failed to run linker {linker}: {error}"))?;
        let link_ms = started.elapsed().as_millis() as u64;
        if !result.status.success() {
            return Err(format!(
                "direct link failed ({linker}):\n{}",
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        Ok((linker, link_ms))
    }
}

fn link_inner(
    omega: &Omega,
    output: &Path,
    extra_link_args: &[String],
    preverified: bool,
) -> Result<LinkTimings, String> {
    let use_cgu = std::env::var_os("KOR_NO_OBJ_CACHE").is_none();
    // Sprint 68: zero-shim direct link for user binaries. Compiler binaries
    // (kor_capi_* externs) and legacy KBC (kor_rt_* externs) keep the Rust
    // shim; new target-PAL user binaries synthesize a C-ABI `main` wrapper
    // lambda and link directly against system libraries.
    let has_trap_lambda = omega
        .lambdas
        .iter()
        .any(|(_, lambda)| lambda.name == "rt_panic__trapAtR");
    let direct_omega =
        if !legacy_shim_required(omega) && has_trap_lambda && extra_link_args.is_empty() {
            Some(with_direct_entry_wrapper(omega)?)
        } else {
            None
        };
    let codegen_omega: &Omega = direct_omega.as_ref().unwrap_or(omega);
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
        let (paths, report) =
            crate::object::emit_object_cgus(codegen_omega, &cache_dir, preverified)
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
            crate::emit_object_preverified_timed(codegen_omega)
                .map_err(|error| format!("{error:?}"))?
        } else {
            // Sprint 40: keep the timed breakdown honest on this path
            // too (verify here instead of inside emit_object).
            let verify_started = Instant::now();
            kor_kir::verify_module(codegen_omega, u64::MAX)
                .map_err(|errors| format!("verification failed: {errors:?}"))?;
            kir_verify_ms = verify_started.elapsed().as_millis() as u64;
            crate::emit_object_preverified_timed(codegen_omega)
                .map_err(|error| format!("{error:?}"))?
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

    if direct_omega.is_some() {
        let (linker, link_ms) = match link_direct(&object_files, output) {
            Ok(result) => result,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&temp);
                return Err(error);
            }
        };
        let _ = std::fs::remove_dir_all(&temp);
        return Ok(LinkTimings {
            object: object_timings,
            shim_ms: 0,
            shim_hit: true,
            link_ms,
            cgu_total,
            cgu_hits,
            cgu_compiled,
            cgu_hash_ms,
            kir_verify_ms,
            cgu_verify_ms,
            cgu_compile_ms,
            linker,
            exports: 0,
        });
    }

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
    #[cfg(not(unix))]
    let crate_name: String = output
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "korlib".to_string())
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
        #[cfg(unix)]
        {
            let driver = std::env::var("CC")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| {
                    if find_in_path("cc").is_some() {
                        "cc".to_string()
                    } else if find_in_path("clang").is_some() {
                        "clang".to_string()
                    } else {
                        "gcc".to_string()
                    }
                });
            let mut command = Command::new(driver);
            if cfg!(target_os = "macos") {
                command.arg("-dynamiclib");
            } else {
                command.arg("-shared");
                command.arg("-Wl,--build-id=none");
            }
            command.arg("-o").arg(output);
            for object in &object_files {
                command.arg(object);
            }
            command.arg(&shim_lib);
            #[cfg(not(target_os = "macos"))]
            {
                let map_file = temp.join("exports.map");
                let mut map = String::from("{\n  global:\n");
                for sym in &exports {
                    map.push_str("    ");
                    map.push_str(sym);
                    map.push_str(";\n");
                }
                map.push_str("  local: *;\n};\n");
                std::fs::write(&map_file, map)
                    .map_err(|error| format!("cannot write {}: {error}", map_file.display()))?;
                command.arg(format!("-Wl,--version-script={}", map_file.display()));
            }
            command
                .arg("-lpthread")
                .arg("-ldl")
                .arg("-lm")
                .arg("-lrt")
                .arg("-lutil")
                .output()
        }
        #[cfg(not(unix))]
        {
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
        }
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
    #[cfg(not(windows))]
    let _ = dummy_file;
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
        // GNU ar's command-line form nests a static archive argument as an
        // opaque member instead of merging its objects. Use an MRI script so
        // the runtime shim members are flattened into the output archive.
        use std::io::Write as _;
        use std::process::Stdio;
        let _ = std::fs::remove_file(output);
        let mut script = String::new();
        script.push_str("CREATE ");
        script.push_str(&output.display().to_string());
        script.push('\n');
        for object in object_files {
            script.push_str("ADDMOD ");
            script.push_str(&object.display().to_string());
            script.push('\n');
        }
        script.push_str("ADDLIB ");
        script.push_str(&shim_lib.display().to_string());
        script.push('\n');
        script.push_str("SAVE\nEND\n");
        let mut command = Command::new("ar");
        command
            .arg("-M")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(script.as_bytes())?;
        }
        return child.wait_with_output();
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
