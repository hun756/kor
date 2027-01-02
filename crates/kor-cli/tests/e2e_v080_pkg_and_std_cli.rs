#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 53 (v0.0.8): multi-package `kor.pkg` projects with BLAKE3
//! `kor.lock` verification, E0572 supply-chain ceilings, E0562 cyclic
//! package rejection, and the real `std.env` / `std.cli` / `std.io` CLI
//! standard library on native binaries.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ensure_capi_staticlib() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let status = Command::new("cargo")
            .current_dir(kor1_root())
            .args(["build", "-p", "kor-kir-capi"])
            .status()
            .unwrap();
        assert!(status.success(), "failed to build kor_kir_capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v080-{}", std::process::id());
        let exe = std::env::temp_dir().join(format!("{tag}.exe"));
        let seed_exe = std::env::temp_dir().join(format!("{tag}-seed.exe"));
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_file(&seed_exe);
        let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
        let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).unwrap();
        let seed_dir = std::env::temp_dir().join(format!("{tag}-seeddir"));
        let _ = std::fs::remove_dir_all(&seed_dir);
        std::fs::create_dir_all(&seed_dir).unwrap();
        let seed_kbc = seed_dir.join("seed.kbc");
        std::fs::write(&seed_kbc, &raw).unwrap();
        let build_seed = Command::new(kor())
            .arg("ir")
            .arg("build")
            .arg(&seed_kbc)
            .arg("-o")
            .arg(&seed_exe)
            .output()
            .unwrap();
        assert!(build_seed.status.success(), "{build_seed:?}");
        let build = Command::new(&seed_exe)
            .current_dir(&root)
            .arg("build")
            .arg(root.join("kor1/main.kr"))
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let _ = std::fs::remove_dir_all(&seed_dir);
        let _ = std::fs::remove_file(&seed_exe);
        exe
    })
}

fn stage_root(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v080-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let out = Command::new(kor())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", &worker)
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .output()
        .expect("spawn kor");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn write_app_pkg(app_dir: &Path, ceilings: &str) {
    write(
        &app_dir.join("kor.pkg"),
        &format!(
            "[package]\nname = \"my_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[dependencies]\nmath_core = {{ path = \"../math_core\", ceilings = [{ceilings}] }}\n"
        ),
    );
}

fn write_math_core_pkg(core_dir: &Path, vec_body: &str) {
    write(
        &core_dir.join("kor.pkg"),
        "[package]\nname = \"math_core\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/math_core/vec.kr\"\n",
    );
    write(&core_dir.join("src/math_core/vec.kr"), vec_body);
}

const APP_MAIN: &str = r#"module main

import math_core.vec { dot }

export func main(): i32 {
    return dot(6, 7) - 2
}
"#;

const MATH_CORE_CLEAN: &str = r#"module math_core.vec

export func dot(a: i32, b: i32): i32 => a * b + 2
"#;

const MATH_CORE_BLOCKING: &str = r#"module math_core.vec

import std.fs { exists }

export func dot(a: i32, b: i32): i32 => a * b + 2

export func probe(): bool uses { Fs.Read } => exists(".")
"#;

#[test]
fn kor_pkg_multipackage_build_run_and_blake3_lock_verify() {
    let root = kor1_root();
    let dir = stage_root("pkg-lock");
    let app = dir.join("app");
    let core = dir.join("math_core");
    write_app_pkg(&app, "\"-Blocking\", \"-Foreign\", \"-Unbounded\"");
    write_math_core_pkg(&core, MATH_CORE_CLEAN);
    write(&app.join("src/main.kr"), APP_MAIN);

    let app_s = app.to_string_lossy().to_string();
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();
    let vec_path = core.join("src/math_core/vec.kr");

    let (code, out, err) = run_kor(&["pkg", "lock", &app_s], &root);
    assert_eq!(code, 0, "kor pkg lock failed: {out} {err}");
    assert!(out.contains("KOR1_PKG_LOCK_OK"), "{out}");
    let lock = std::fs::read_to_string(app.join("kor.lock")).unwrap();
    assert!(lock.contains("schema = \"kor.lock.v1\""), "{lock}");
    assert!(lock.contains("name = \"math_core\""), "{lock}");
    assert!(lock.contains("source_blake3 = \""), "{lock}");
    assert!(lock.contains("effective_effects = ["), "{lock}");

    let (code, out, err) = run_kor(&["pkg", "verify", &app_s], &root);
    assert_eq!(code, 0, "kor pkg verify failed: {out} {err}");

    let (code, out, err) = run_kor(&["run", &entry_s], &root);
    assert_eq!(code, 0, "kor run multipackage failed: {out} {err}");
    assert!(out.contains("result = 42"), "{out}");

    // One byte changes in the dependency source: BLAKE3 lock detects it.
    let mutated = format!("{MATH_CORE_CLEAN}\n");
    write(&vec_path, &mutated);
    let (code, out, err) = run_kor(&["pkg", "verify", &app_s], &root);
    assert_eq!(code, 1, "tampered dependency must fail verify: {out} {err}");
    assert!(out.contains("KOR1_PKG_VERIFY_FAIL"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_dependency_ceiling_blocks_blocking_effect_with_e0572() {
    let root = kor1_root();
    let dir = stage_root("pkg-ceiling");
    let app = dir.join("app");
    let core = dir.join("math_core");
    write_app_pkg(&app, "\"-Blocking\", \"-Foreign\"");
    write_math_core_pkg(&core, MATH_CORE_BLOCKING);
    write(&app.join("src/main.kr"), APP_MAIN);
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();
    let exe = dir.join("app.exe");
    let exe_s = exe.to_string_lossy().to_string();

    let (code, out, err) = run_kor(&["check", &entry_s], &root);
    assert_eq!(code, 1, "ceiling breach must fail check: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing E0572: {combined}");
    assert!(
        combined.contains("causal chain"),
        "missing causal chain: {combined}"
    );
    assert!(combined.contains("math_core"), "{combined}");

    let (code, out, err) = run_kor(&["build", &entry_s, "-o", &exe_s], &root);
    assert_ne!(code, 0, "ceiling breach must fail build: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(
        combined.contains("E0572"),
        "missing build E0572: {combined}"
    );
    assert!(
        combined.contains("causal chain"),
        "missing build causal chain: {combined}"
    );

    write_math_core_pkg(&core, MATH_CORE_CLEAN);
    let (code, out, err) = run_kor(&["run", &entry_s], &root);
    assert_eq!(code, 0, "clean dependency must run: {out} {err}");
    assert!(out.contains("result = 42"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_cyclic_dependency_rejected_with_e0562() {
    let root = kor1_root();
    let dir = stage_root("pkg-cycle");
    let pkg_a = dir.join("pkg_a");
    let pkg_b = dir.join("pkg_b");
    write(
        &pkg_a.join("kor.pkg"),
        "[package]\nname = \"pkg_a\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[dependencies]\npkg_b = { path = \"../pkg_b\" }\n",
    );
    write(
        &pkg_b.join("kor.pkg"),
        "[package]\nname = \"pkg_b\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/lib.kr\"\n\n[dependencies]\npkg_a = { path = \"../pkg_a\" }\n",
    );
    write(
        &pkg_a.join("src/main.kr"),
        "module main\n\nexport func main(): i32 => 42\n",
    );
    write(
        &pkg_b.join("src/lib.kr"),
        "module pkg_b.lib\n\nexport func one(): i32 => 1\n",
    );
    let entry_s = pkg_a.join("src/main.kr").to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["check", &entry_s], &root);
    assert_eq!(code, 1, "cyclic packages must be rejected: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0562"), "missing E0562: {combined}");
    assert!(
        combined.contains("cyclic package dependency"),
        "missing cycle explanation: {combined}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn std_env_and_std_cli_end_to_end_native_binary() {
    let root = kor1_root();
    let dir = stage_root("std-cli");
    let app = dir.join("demo");
    write(
        &app.join("kor.pkg"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n",
    );
    write(
        &app.join("src/main.kr"),
        r#"module main

import std.env.os { argAt, argCount, getVar }
import std.cli.core { NoConfig, NoEnv }
import std.cli.lexer { CliToken, classifySingleArg }
import std.cli.schema { AppSchema, OptionSpec, parseTokens, OPT_FLAG }
import std.list { List }
import std.io { println }

func main(): i32 uses { Alloc.Heap, Io.Console, Env } {
    const n = argCount()
    if n < 4 { return 1 }
    guard const tok = getVar("KOR_DEMO_TOKEN") else { return 2 }
    guard const a1 = argAt(1) else { return 3 }
    guard const a2 = argAt(2) else { return 4 }
    guard const a3 = argAt(3) else { return 5 }
    let argv = [a1.asStr(), a2.asStr(), a3.asStr()]
    let toks = List<CliToken>.new()
    for i in 0..argv.len {
        toks.push(classifySingleArg(argv[i], i.toU32()))
    }
    const schema = AppSchema {
        name: "demo",
        version: "0.1.0",
        description: "native cli demo",
        globalOptions: [],
        rootOptions: [
            OptionSpec.create(0, "verbose", 0, OPT_FLAG, "Verbose", "Options", null, null, 0, 0),
            OptionSpec.create(1, "boost", 0, 0, "Boost", "Options", null, null, 0, 0)
        ],
        rootArgs: [],
        subcommands: []
    }
    const env = NoEnv {}
    const cfg = NoConfig {}
    const out = parseTokens<NoEnv, NoConfig>(schema, toks.asSlice(), env, cfg) catch (e) => {
        return 6
    }
    if out.countOf(0, false) != 1 { return 6 }
    let sum: i32 = 40
    if const boost = out.lastValue(1, false) {
        if boost != "2" { return 7 }
        sum = 42
    } else {
        return 8
    }
    println($"token={tok.asStr()}, sum={sum}")
    if tok.asStr() == "40" && sum == 42 { return 42 }
    return 9
}
"#,
    );
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();
    let exe = dir.join("demo.exe");
    let exe_s = exe.to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["build", &entry_s, "-o", &exe_s], &root);
    assert_eq!(code, 0, "native build failed: {out} {err}");
    assert!(exe.is_file(), "native binary missing: {exe_s}");

    let output = Command::new(&exe)
        .args(["--boost", "2", "--verbose"])
        .env("KOR_DEMO_TOKEN", "40")
        .stdin(Stdio::null())
        .output()
        .expect("run native binary");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(
        output.status.code(),
        Some(42),
        "native CLI result wrong: {stdout} {stderr}"
    );
    assert!(
        stdout.contains("token=40, sum=42"),
        "missing formatted output: {stdout} {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_contract_and_modules_sections_valid_manifest_passes_check() {
    let root = kor1_root();
    let dir = stage_root("pkg-contract-valid");
    let app = dir.join("app");
    let core = dir.join("math_core");
    write_math_core_pkg(&core, MATH_CORE_CLEAN);
    write(
        &app.join("kor.pkg"),
        concat!(
            "[package]\n",
            "name = \"my_app\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2026\"\n",
            "entry = \"src/main.kr\"\n\n",
            "[contract]\n",
            "runtime = \"none\"\n",
            "trap = \"abort\"\n",
            "forbids = [\"Blocking\", \"Unbounded\"]\n",
            "requires = [\"simd128\"]\n\n",
            "[modules.\"my_app.main\"]\n",
            "path = \"src/main.kr\"\n",
            "interface = \"app.entry\"\n",
            "when = { feature = \"simd128\" }\n",
            "forbids = [\"Blocking\"]\n",
            "requires = [\"simd128\"]\n\n",
            "[modules.\"math_core.vec\"]\n",
            "path = \"../math_core/src/math_core/vec.kr\"\n",
            "interface = \"math.vec\"\n\n",
            "[dependencies]\n",
            "math_core = { path = \"../math_core\", ceilings = [\"-Blocking\"] }\n"
        ),
    );
    write(&app.join("src/main.kr"), APP_MAIN);
    let app_s = app.to_string_lossy().to_string();
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();

    let (code, out, err) = run_kor(&["check", &entry_s], &root);
    assert_eq!(
        code, 0,
        "valid contract/modules manifest must pass check: {out} {err}"
    );
    assert!(out.contains("KOR1_CHECK_OK"), "{out}");

    let (code, out, err) = run_kor(&["pkg", "lock", &app_s], &root);
    assert_eq!(
        code, 0,
        "valid contract/modules manifest must pass pkg lock: {out} {err}"
    );
    assert!(out.contains("KOR1_PKG_LOCK_OK"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_contract_runtime_none_rejects_hosted_imports() {
    let root = kor1_root();
    let dir = stage_root("pkg-contract-runtime-none");
    let app = dir.join("app");
    write(
        &app.join("kor.pkg"),
        "[package]\nname = \"my_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[contract]\nruntime = \"none\"\ntrap = \"abort\"\n",
    );
    write(
        &app.join("src/main.kr"),
        r#"module main

import std.io { println }

export func main(): i32 uses { Io.Console } {
    println("hosted")
    return 0
}
"#,
    );
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["check", &entry_s], &root);
    assert_eq!(
        code, 1,
        "runtime = none must reject hosted std import: {out} {err}"
    );
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing E0572: {combined}");
    assert!(combined.contains("runtime = 'none'"), "{combined}");
    assert!(combined.contains("std.io"), "{combined}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_contract_forbids_blocks_blocking_effect_with_e0572() {
    let root = kor1_root();
    let dir = stage_root("pkg-contract-forbids");
    let app = dir.join("app");
    write(
        &app.join("kor.pkg"),
        "[package]\nname = \"my_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[contract]\nruntime = \"hosted\"\ntrap = \"abort\"\nforbids = [\"Blocking\"]\n",
    );
    write(
        &app.join("src/main.kr"),
        r#"module main

import std.io { println }

export func main(): i32 uses { Io.Console } {
    println("blocked")
    return 0
}
"#,
    );
    let entry_s = app.join("src/main.kr").to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["check", &entry_s], &root);
    assert_eq!(code, 1, "forbids Blocking must fail check: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing E0572: {combined}");
    assert!(
        combined.contains("package contract forbids 'Blocking'"),
        "missing contract forbids message: {combined}"
    );
    assert!(combined.contains("transitively uses"), "{combined}");

    let exe = dir.join("app.exe");
    let exe_s = exe.to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["build", &entry_s, "-o", &exe_s], &root);
    assert_ne!(code, 0, "forbids Blocking must fail build: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(
        combined.contains("E0572"),
        "missing build E0572: {combined}"
    );
    assert!(!exe.exists(), "denied build must not produce an executable");

    // Root contract forbids are intersected into dependency package ceilings.
    let dep_app = dir.join("app_forbid_dep");
    let dep_core = dir.join("math_core_forbid");
    write_math_core_pkg(&dep_core, MATH_CORE_BLOCKING);
    write(
        &dep_app.join("kor.pkg"),
        "[package]\nname = \"my_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[contract]\nruntime = \"hosted\"\ntrap = \"abort\"\nforbids = [\"Blocking\"]\n\n[dependencies]\nmath_core = { path = \"../math_core_forbid\" }\n",
    );
    write(&dep_app.join("src/main.kr"), APP_MAIN);
    let dep_entry = dep_app.join("src/main.kr").to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["check", &dep_entry], &root);
    assert_eq!(
        code, 1,
        "contract forbids must constrain dependency ceiling: {out} {err}"
    );
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing dep E0572: {combined}");
    assert!(combined.contains("math_core"), "{combined}");
    assert!(combined.contains("Blocking"), "{combined}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_pkg_core_package_and_core_module_cannot_import_sys_pal() {
    let root = kor1_root();
    let dir = stage_root("pkg-contract-core-pal");
    let pal_import = r#"module main

import sys.pal { hostName }

export func main(): i32 {
    return 0
}
"#;
    let core_pkg = dir.join("core_pkg");
    write(
        &core_pkg.join("kor.pkg"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n",
    );
    write(&core_pkg.join("src/main.kr"), pal_import);
    let core_entry = core_pkg.join("src/main.kr").to_string_lossy().to_string();
    let (code, out, err) = run_kor(&["check", &core_entry], &root);
    assert_eq!(code, 1, "core package PAL import must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0570"), "missing E0570: {combined}");
    assert!(combined.contains("sys.pal"), "{combined}");
    assert!(combined.contains("PAL-free"), "{combined}");

    let core_mod_pkg = dir.join("core_mod");
    write(
        &core_mod_pkg.join("kor.pkg"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n",
    );
    write(
        &core_mod_pkg.join("src/main.kr"),
        &pal_import.replace("module main", "module core.child"),
    );
    let core_mod_entry = core_mod_pkg
        .join("src/main.kr")
        .to_string_lossy()
        .to_string();
    let (code, out, err) = run_kor(&["check", &core_mod_entry], &root);
    assert_eq!(code, 1, "core.* PAL import must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0570"), "missing E0570: {combined}");
    assert!(combined.contains("core.child"), "{combined}");
    assert!(combined.contains("sys.pal"), "{combined}");
    let _ = std::fs::remove_dir_all(&dir);
}
