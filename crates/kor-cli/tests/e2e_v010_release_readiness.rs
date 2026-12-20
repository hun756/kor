#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 55 (v0.1.0): release-readiness — modern `kor new` templates,
//! `kor build --release` dbg(...) erasure to zero KIR nodes on native and
//! wasm32, the unified `kor test` runner (`kor.test.v1`, deterministic
//! seed/filter), and the frozen six-schema machine-interface gate.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::Value;

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ensure_capi_staticlib() {
    static ONCE: OnceLock<()> = OnceLock::new();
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
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v010-{}", std::process::id());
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
        .join(format!("kor-e2e-v010-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    kor_lsp::snapshot::normalize_path(&dir)
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = Command::new(kor())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", build_kor1_stage1())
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

fn run_worker(args: &[&str], cwd: &Path, release: bool) -> (i32, String, String) {
    run_worker_env(args, cwd, release, &[])
}

fn run_worker_env(
    args: &[&str],
    cwd: &Path,
    release: bool,
    extra_env: &[(&str, &str)],
) -> (i32, String, String) {
    let mut command = Command::new(build_kor1_stage1());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1");
    if release {
        command.env("KOR_RELEASE", "1");
    } else {
        command.env_remove("KOR_RELEASE");
    }
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let out = command.output().expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success())
}

fn run_node_main(wasm: &Path, dir: &Path) -> i64 {
    let driver = dir.join("driver.js");
    write(
        &driver,
        "const fs = require('fs');\n\
         (async () => {\n\
           const bytes = fs.readFileSync(process.argv[2]);\n\
           const { instance } = await WebAssembly.instantiate(bytes, {});\n\
           console.log(instance.exports.main());\n\
         })();\n",
    );
    let output = Command::new("node")
        .arg(&driver)
        .arg(wasm)
        .stdin(Stdio::null())
        .output()
        .expect("run node");
    assert!(
        output.status.success(),
        "node failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<i64>()
        .expect("node main result")
}

#[test]
fn kor_new_bin_and_lib_templates_pass_full_v010_toolchain() {
    let parent = stage_root("new");
    let (code, out, err) = run_kor(&["new", "demo_bin"], &parent);
    assert_eq!(code, 0, "kor new demo_bin failed: {out} {err}");
    let (code, out, err) = run_kor(&["new", "demo_lib", "--lib"], &parent);
    assert_eq!(code, 0, "kor new demo_lib failed: {out} {err}");

    let bin = parent.join("demo_bin");
    assert!(bin.join("kor.pkg").is_file(), "bin kor.pkg missing");
    let bin_pkg = std::fs::read_to_string(bin.join("kor.pkg")).unwrap();
    assert!(bin_pkg.contains("edition = \"2026\""), "{bin_pkg}");
    let bin_entry = bin.join("src/main.kr");
    let (code, out, err) = run_kor(&["check", bin_entry.to_str().unwrap()], &parent);
    assert_eq!(code, 0, "bin kor check failed: {out} {err}");
    let (code, out, err) = run_kor(&["test", bin_entry.to_str().unwrap(), "--json"], &parent);
    assert_eq!(code, 0, "bin kor test failed: {out} {err}");
    let test_doc: Value = serde_json::from_str(out.trim()).expect("kor.test.v1 json");
    assert_eq!(test_doc["schema"], "kor.test.v1");
    assert_eq!(test_doc["passed"], 1);
    assert_eq!(test_doc["failed"], 0);
    let (code, out, err) = run_kor(&["run", bin_entry.to_str().unwrap()], &parent);
    assert_eq!(code, 0, "bin kor run failed: {out} {err}");
    assert!(out.contains("hello from demo_bin"), "{out}");
    assert!(out.contains("result = 42"), "{out}");
    let (code, out, err) = run_kor(
        &["audit", bin_entry.to_str().unwrap(), "--deny-untrusted"],
        &parent,
    );
    assert_eq!(
        code, 0,
        "bin kor audit --deny-untrusted failed: {out} {err}"
    );
    let (code, out, err) = run_kor(&["doc", bin.to_str().unwrap(), "--md"], &parent);
    assert_eq!(code, 0, "bin kor doc --md failed: {out} {err}");
    assert!(out.contains("func add(a: i32, b: i32): i32"), "{out}");
    assert!(out.contains("- forbids: "), "{out}");
    assert!(out.contains("Blocking"), "{out}");
    assert!(out.contains("Unbounded"), "{out}");
    assert!(out.contains("Foreign"), "{out}");
    let app_exe = bin.join("app.exe");
    let app_s = app_exe.to_string_lossy().to_string();
    let (code, out, err) = run_kor(
        &[
            "build",
            bin_entry.to_str().unwrap(),
            "-o",
            &app_s,
            "--release",
        ],
        &parent,
    );
    assert_eq!(code, 0, "bin kor build --release failed: {out} {err}");
    let run = Command::new(&app_exe)
        .stdin(Stdio::null())
        .output()
        .expect("run bin app");
    assert_eq!(run.status.code(), Some(42), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("hello from demo_bin"),
        "{}",
        String::from_utf8_lossy(&run.stdout)
    );

    let lib = parent.join("demo_lib");
    assert!(lib.join("kor.pkg").is_file(), "lib kor.pkg missing");
    let lib_entry = lib.join("src/lib.kr");
    let dll = lib.join("demo_lib.dll");
    let dll_s = dll.to_string_lossy().to_string();
    let (code, out, err) = run_kor(
        &[
            "build",
            lib_entry.to_str().unwrap(),
            "-o",
            &dll_s,
            "--shared",
        ],
        &parent,
    );
    assert_eq!(code, 0, "lib kor build --shared failed: {out} {err}");
    assert!(dll.is_file(), "shared library missing");
    let wasm = lib.join("demo_lib.wasm");
    let wasm_s = wasm.to_string_lossy().to_string();
    let (code, out, err) = run_kor(
        &[
            "build",
            lib_entry.to_str().unwrap(),
            "-o",
            &wasm_s,
            "--target",
            "wasm32",
            "--shared",
        ],
        &parent,
    );
    assert_eq!(
        code, 0,
        "lib kor build --target wasm32 --shared failed: {out} {err}"
    );
    assert!(wasm.is_file(), "wasm library missing");
    let header = lib.join("bindings.h");
    let header_s = header.to_string_lossy().to_string();
    let (code, out, err) = run_kor(
        &["bind", lib_entry.to_str().unwrap(), "--c", &header_s],
        &parent,
    );
    assert_eq!(code, 0, "lib kor bind --c failed: {out} {err}");
    let header_text = std::fs::read_to_string(&header).unwrap();
    assert!(header_text.contains("answer"), "{header_text}");
    assert!(header_text.contains("sum_point"), "{header_text}");
    assert!(header_text.contains("Point"), "{header_text}");
    let ts = lib.join("bindings.ts");
    let ts_s = ts.to_string_lossy().to_string();
    let (code, out, err) = run_kor(
        &["bind", lib_entry.to_str().unwrap(), "--ts", &ts_s],
        &parent,
    );
    assert_eq!(code, 0, "lib kor bind --ts failed: {out} {err}");
    let _ = std::fs::remove_dir_all(&parent);
}

const DBG_COUNTER_PROGRAM: &str = r#"@profile(.native)
module main

export struct Counter {
    export n: i32
}

func bump(inout c: Counter): i32 {
    c.n += 1
    return c.n
}

export func main(): i32 ! Alloc {
    let c = Counter { n: 0 }
    dbg("probe", bump(inout c))
    return c.n
}
"#;

const DBG_FORBIDDEN_PROGRAM: &str = r#"@profile(.native)
module main

func secret(key: i32): i32 forbids { Observability } {
    dbg("secret", key)
    return key
}

export func main(): i32 {
    return secret(42)
}
"#;

fn kbc_contains(path: &Path, needle: &[u8]) -> bool {
    let bytes = std::fs::read(path).unwrap();
    bytes.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn kor_build_release_erases_dbg_to_zero_nodes_native_and_wasm32() {
    let dir = stage_root("release-dbg");
    write(&dir.join("main.kr"), DBG_COUNTER_PROGRAM);
    let entry = dir.join("main.kr");
    let entry_s = entry.to_string_lossy().to_string();
    let debug_kbc = dir.join("debug.kbc");
    let release_kbc = dir.join("release.kbc");

    let (code, out, err) = run_worker(
        &["emit", &entry_s, "-o", debug_kbc.to_str().unwrap()],
        &dir,
        false,
    );
    assert_eq!(code, 0, "debug emit failed: {out} {err}");
    let (code, out, err) = run_worker(
        &["emit", &entry_s, "-o", release_kbc.to_str().unwrap()],
        &dir,
        true,
    );
    assert_eq!(code, 0, "release emit failed: {out} {err}");
    assert!(
        kbc_contains(&debug_kbc, b"rt_context__dbgEmit"),
        "debug KBC must call rt_context__dbgEmit"
    );
    assert!(
        !kbc_contains(&release_kbc, b"rt_context__dbgEmit"),
        "release KBC must contain zero rt_context__dbgEmit references"
    );

    for (label, kbc, want) in [("debug", &debug_kbc, 1), ("release", &release_kbc, 0)] {
        let exe = dir.join(format!("{label}.exe"));
        let exe_s = exe.to_string_lossy().to_string();
        let (code, out, err) = run_kor(&["ir", "build", kbc.to_str().unwrap(), "-o", &exe_s], &dir);
        assert_eq!(code, 0, "{label} ir build failed: {out} {err}");
        let run = Command::new(&exe)
            .stdin(Stdio::null())
            .output()
            .expect("run native binary");
        assert_eq!(
            run.status.code(),
            Some(want),
            "{label} native exit (dbg arg side effect): {run:?}"
        );
    }

    assert!(node_available(), "node is required for the wasm32 check");
    for (label, release, want) in [("debug", false, 1i64), ("release", true, 0i64)] {
        // Sprint 68: PAL selection happens during emit (kor.ws target
        // mapping), so a wasm32 image needs a wasm32-targeted KBC emit.
        let wasm_kbc = dir.join(format!("{label}_wasm.kbc"));
        let (code, out, err) = run_worker_env(
            &["emit", &entry_s, "-o", wasm_kbc.to_str().unwrap()],
            &dir,
            release,
            &[("KOR_TARGET", "wasm32")],
        );
        assert_eq!(code, 0, "{label} wasm emit failed: {out} {err}");
        if release {
            assert!(
                !kbc_contains(&wasm_kbc, b"rt_context__dbgEmit"),
                "release wasm KBC must contain zero rt_context__dbgEmit references"
            );
        } else {
            assert!(
                kbc_contains(&wasm_kbc, b"rt_context__dbgEmit"),
                "debug wasm KBC must call rt_context__dbgEmit"
            );
        }
        let wasm = dir.join(format!("{label}.wasm"));
        let wasm_s = wasm.to_string_lossy().to_string();
        let (code, out, err) = run_kor(
            &[
                "ir",
                "build",
                wasm_kbc.to_str().unwrap(),
                "-o",
                &wasm_s,
                "--target",
                "wasm32",
            ],
            &dir,
        );
        assert_eq!(code, 0, "{label} wasm build failed: {out} {err}");
        assert_eq!(run_node_main(&wasm, &dir), want, "{label} wasm result");
    }

    // kor build --release end to end on a kor.pkg project.
    let proj = dir.join("pkgapp");
    write(
        &proj.join("kor.pkg"),
        "[package]\nname = \"pkgapp\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n",
    );
    write(&proj.join("src/main.kr"), DBG_COUNTER_PROGRAM);
    let pkg_exe = proj.join("pkgapp.exe");
    let pkg_exe_s = pkg_exe.to_string_lossy().to_string();
    let pkg_entry = proj.join("src/main.kr");
    let (code, out, err) = run_kor(
        &[
            "build",
            pkg_entry.to_str().unwrap(),
            "-o",
            &pkg_exe_s,
            "--release",
        ],
        &dir,
    );
    assert_eq!(code, 0, "kor build --release failed: {out} {err}");
    let run = Command::new(&pkg_exe)
        .stdin(Stdio::null())
        .output()
        .expect("run release pkg binary");
    assert_eq!(run.status.code(), Some(0), "release pkg exit: {run:?}");

    // forbids { Observability } rejects dbg even in debug mode.
    let forbidden = dir.join("forbidden.kr");
    write(&forbidden, DBG_FORBIDDEN_PROGRAM);
    let (code, out, err) = run_kor(&["check", forbidden.to_str().unwrap()], &dir);
    assert_eq!(
        code, 1,
        "forbids Observability must fail check: {out} {err}"
    );
    assert!(
        format!("{out}{err}").contains("E0274"),
        "missing E0274: {out} {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const TEST_RUNNER_PROGRAM: &str = r#"@profile(.native)
module main

enum MyErr {
    Boom
}

@test
func test_pass_two() {
    assert(true)
}

@test
func test_fail_one() ! MyErr {
    throw MyErr.Boom
}

@test
func test_pass_one() {
    expectEq(20 + 22, 42)
}

func main(): i32 ! Alloc {
    return 42
}
"#;

#[test]
fn kor_test_discovers_at_test_honors_seed_filter_and_failure_exit() {
    let dir = stage_root("test-runner");
    write(&dir.join("main.kr"), TEST_RUNNER_PROGRAM);
    let entry = dir.join("main.kr");
    let entry_s = entry.to_string_lossy().to_string();

    let (code, out, err) = run_kor(
        &[
            "test", &entry_s, "--filter", "pass", "--seed", "12345", "--json",
        ],
        &dir,
    );
    assert_eq!(code, 0, "filtered kor test failed: {out} {err}");
    let doc: Value = serde_json::from_str(out.trim()).expect("filtered kor.test.v1");
    assert_eq!(doc["schema"], "kor.test.v1");
    assert_eq!(doc["seed"], 12345);
    assert_eq!(doc["passed"], 2);
    assert_eq!(doc["failed"], 0);
    let tests = doc["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["module"], "main");
    assert_eq!(tests[0]["name"], "test_pass_one");
    assert_eq!(tests[0]["status"], "pass");
    assert_eq!(tests[1]["name"], "test_pass_two");

    let (code, out, err) = run_kor(&["test", &entry_s, "--json"], &dir);
    assert_eq!(code, 1, "failing kor test must exit 1: {out} {err}");
    let doc: Value = serde_json::from_str(out.trim()).expect("full kor.test.v1");
    assert_eq!(doc["schema"], "kor.test.v1");
    assert_eq!(doc["seed"], 828_927_516_710u64);
    assert_eq!(doc["passed"], 2);
    assert_eq!(doc["failed"], 1);
    let tests = doc["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 3);
    assert_eq!(tests[0]["name"], "test_fail_one");
    assert_eq!(tests[0]["status"], "fail");
    assert_eq!(tests[1]["name"], "test_pass_one");
    assert_eq!(tests[2]["name"], "test_pass_two");
    let _ = std::fs::remove_dir_all(&dir);
}

const SCHEMA_APP_PKG: &str = r#"[package]
name = "schema_app"
version = "0.1.0"
edition = "2026"
entry = "src/main.kr"

[dependencies]
math_core = { path = "../math_core", ceilings = ["-Blocking", "-Foreign", "-Unbounded"] }
"#;

const SCHEMA_CORE_PKG: &str = r#"[package]
name = "math_core"
version = "0.1.0"
edition = "2026"
entry = "src/math_core/vec.kr"
"#;

const SCHEMA_CORE_SRC: &str = r#"@profile(.native)
module math_core.vec

/// Dot product of two scalars, exported to C.
@kabi
export func dot(a: i32, b: i32): i32 => a * b + 2
"#;

const SCHEMA_APP_SRC: &str = r#"@profile(.native)
module main

import math_core.vec { dot }

/// Compute the final answer.
export pure func answer(): i32 forbids { Blocking } {
    return dot(6, 7) - 2
}

@test
func test_answer() {
    assert(answer() == 42)
}

export func main(): i32 {
    return answer()
}
"#;

#[test]
fn v010_all_machine_schemas_frozen_and_deterministic() {
    let dir = stage_root("schemas");
    let app = dir.join("app");
    let core = dir.join("math_core");
    write(&app.join("kor.pkg"), SCHEMA_APP_PKG);
    write(&core.join("kor.pkg"), SCHEMA_CORE_PKG);
    write(&core.join("src/math_core/vec.kr"), SCHEMA_CORE_SRC);
    write(&app.join("src/main.kr"), SCHEMA_APP_SRC);
    let entry = app.join("src/main.kr");
    let entry_s = entry.to_string_lossy().to_string();
    let app_s = app.to_string_lossy().to_string();

    // kor.context.v1 (deterministic across runs).
    let (code, ctx1, err) = run_kor(&["context", "--for-agent", &entry_s], &dir);
    assert_eq!(code, 0, "kor context failed: {err}");
    let (code, ctx2, err) = run_kor(&["context", "--for-agent", &entry_s], &dir);
    assert_eq!(code, 0, "kor context (2) failed: {err}");
    assert_eq!(ctx1, ctx2, "kor.context.v1 must be deterministic");
    let ctx_doc: Value = serde_json::from_str(ctx1.trim()).unwrap();
    assert_eq!(ctx_doc["schema"], "kor.context.v1");
    assert!(ctx_doc["modules"].as_array().unwrap().len() >= 2);

    // kor.audit.v1 + kor.audit.diff.v1 against its own baseline.
    let (code, audit1, err) = run_kor(&["audit", "--json", &entry_s], &dir);
    assert_eq!(code, 0, "kor audit failed: {err}");
    let (code, audit2, err) = run_kor(&["audit", "--json", &entry_s], &dir);
    assert_eq!(code, 0, "kor audit (2) failed: {err}");
    assert_eq!(audit1, audit2, "kor.audit.v1 must be deterministic");
    let audit_doc: Value = serde_json::from_str(audit1.trim()).unwrap();
    assert_eq!(audit_doc["schema"], "kor.audit.v1");
    assert!(audit_doc["entries"].is_array());
    assert!(audit_doc["abi_hash"].is_string() || audit_doc["abi_hash"].is_null());
    let baseline = dir.join("baseline.json");
    write(&baseline, audit1.trim());
    let baseline_s = baseline.to_string_lossy().to_string();
    let (code, diff_out, err) =
        run_kor(&["audit", "--diff", &baseline_s, "--json", &entry_s], &dir);
    assert_eq!(code, 0, "kor audit --diff failed: {diff_out} {err}");
    let diff_doc: Value = serde_json::from_str(diff_out.trim()).unwrap();
    assert_eq!(diff_doc["schema"], "kor.audit.diff.v1");
    assert_eq!(diff_doc["breaking"], false);

    // kor.doc.v1 (deterministic across runs).
    let (code, doc1, err) = run_kor(&["doc", &entry_s, "--json"], &dir);
    assert_eq!(code, 0, "kor doc failed: {err}");
    let (code, doc2, err) = run_kor(&["doc", &entry_s, "--json"], &dir);
    assert_eq!(code, 0, "kor doc (2) failed: {err}");
    assert_eq!(doc1, doc2, "kor.doc.v1 must be deterministic");
    let doc_doc: Value = serde_json::from_str(doc1.trim()).unwrap();
    assert_eq!(doc_doc["schema"], "kor.doc.v1");
    let core_mod = doc_doc["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|module| module["name"] == "math_core.vec")
        .expect("math_core.vec module card");
    assert!(core_mod["abi_hash"].is_string(), "{core_mod}");
    let dot = core_mod["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|func| func["name"] == "dot")
        .expect("dot fact card");
    assert_eq!(dot["kabi"], true);
    assert!(
        dot["doc"].as_str().unwrap().contains("Dot product"),
        "{dot}"
    );

    // kor.lsp.v1 via the worker snapshot.
    let (code, snap_out, snap_err) = run_worker(&["lsp-snapshot", &entry_s], &dir, false);
    assert_eq!(code, 0, "lsp-snapshot failed: {snap_out} {snap_err}");
    let snap_doc: Value = serde_json::from_str(snap_out.trim()).unwrap();
    assert_eq!(snap_doc["schema"], "kor.lsp.v1");
    assert!(snap_doc["symbols"].is_array());
    assert!(
        snap_doc["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|symbol| symbol["name"] == "dot" && symbol["kind"] == "function"),
        "{snap_doc}"
    );

    // kor.lock.v1.
    let (code, out, err) = run_kor(&["pkg", "lock", &app_s], &dir);
    assert_eq!(code, 0, "kor pkg lock failed: {out} {err}");
    let lock = std::fs::read_to_string(app.join("kor.lock")).unwrap();
    assert!(lock.contains("schema = \"kor.lock.v1\""), "{lock}");
    assert!(lock.contains("name = \"math_core\""), "{lock}");
    assert!(lock.contains("source_blake3 = \""), "{lock}");
    let (code, out, err) = run_kor(&["pkg", "verify", &app_s], &dir);
    assert_eq!(code, 0, "kor pkg verify failed: {out} {err}");

    // kor.test.v1.
    let (code, out, err) = run_kor(&["test", &entry_s, "--json"], &dir);
    assert_eq!(code, 0, "kor test failed: {out} {err}");
    let test_doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(test_doc["schema"], "kor.test.v1");
    assert_eq!(test_doc["passed"], 1);
    assert_eq!(test_doc["failed"], 0);
    let _ = std::fs::remove_dir_all(&dir);
}
