#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 44: runtime panic/trap diagnostics (file:line:col on
//! stderr for JIT and AOT) and the zero-link `kor test` runner
//! (`@test`, `--filter`, `--seed`, `--aot`). The kor1 worker is
//! built once from the committed seed, like e2e_kabi_runtime.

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
        let tag = format!("kor-e2e-testpanic-{}", std::process::id());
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

fn run_output(cmd: &mut Command) -> (i32, String, String) {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn project(label: &str, file_name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir = kor1_root().join(format!(
        "target/e2e-testpanic-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join(file_name);
    std::fs::write(&entry, source).unwrap();
    (dir, entry)
}

fn kor1_cmd(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut cmd = Command::new(&worker);
    cmd.args(args).current_dir(cwd).env("KOR1_NO_CACHE", "1");
    run_output(&mut cmd)
}

fn kor_cmd(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let mut cmd = Command::new(kor());
    cmd.args(args).current_dir(cwd).env("KOR1_NO_CACHE", "1");
    run_output(&mut cmd)
}

fn kor_test_cmd(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut cmd = Command::new(kor());
    cmd.args(args)
        .current_dir(cwd)
        .env("KOR1_NO_CACHE", "1")
        .env("KOR1_BIN", &worker);
    run_output(&mut cmd)
}

/// Emits `source` with kor1, then runs it under both JIT (`kor ir
/// run`) and AOT (`kor ir build` + execute), returning both
/// (exit code, stdout, stderr) triples.
fn run_jit_and_aot(dir: &Path, entry: &Path) -> ((i32, String, String), (i32, String, String)) {
    let kbc = dir.join("prog.kbc");
    let (code, out, err) = kor1_cmd(
        &["emit", entry.to_str().unwrap(), "-o", kbc.to_str().unwrap()],
        dir,
    );
    assert_eq!(code, 0, "kor1 emit failed: {out} {err}");
    let jit = kor_cmd(&["ir", "run", kbc.to_str().unwrap()], dir);
    let exe = dir.join("prog.exe");
    let (code, out, err) = kor_cmd(
        &[
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ],
        dir,
    );
    assert_eq!(code, 0, "kor ir build failed: {out} {err}");
    let aot = run_output(Command::new(&exe).current_dir(dir));
    (jit, aot)
}

const ASSERT_SRC: &str = r#"module main

func compute(x: i32): i32 {
    assert(x > 100)
    return x
}

func main(): i32 uses { Alloc.Heap } {
    return compute(1)
}
"#;

const UNWRAP_SRC: &str = r#"module main

import std.map { IntMap }

func main(): i32 uses { Alloc.Heap } {
    let m = IntMap<i32>.new()
    let key: u64 = 424242
    let got = m.get(key)
    let out = got.unwrap()
    (move m).free()
    return out
}
"#;

const BOUNDS_SRC: &str = r#"module main

func pick(xs: i32[], i: usize): i32 {
    return xs[i]
}

func main(): i32 uses { Alloc.Heap } {
    let xs = [10, 20, 30]
    return pick(xs, 9)
}
"#;

#[test]
fn panic_assert_and_unwrap_report_exact_file_line_in_jit_and_aot() {
    // assert: line 4 in compute; unwrap: line 9 in main; bounds:
    // line 4 in pick. Both JIT and AOT must print the exact
    // `<file>:<line>:` location plus the enclosing function.
    let cases: [(&str, &str, &str, &str, &str); 3] = [
        (
            "tassert",
            "tassert.kr",
            ASSERT_SRC,
            "tassert.kr:4:",
            "in compute",
        ),
        (
            "tunwarp",
            "tunwarp.kr",
            UNWRAP_SRC,
            "tunwarp.kr:9:",
            "in main",
        ),
        (
            "tbounds",
            "tbounds.kr",
            BOUNDS_SRC,
            "tbounds.kr:4:",
            "in pick",
        ),
    ];
    for (label, file_name, source, needle, fn_needle) in cases {
        let (dir, entry) = project(label, file_name, source);
        let (jit, aot) = run_jit_and_aot(&dir, &entry);
        for (mode, (code, stdout, stderr)) in [("jit", &jit), ("aot", &aot)] {
            assert_ne!(
                *code, 0,
                "{label} {mode} must exit nonzero: {stdout} {stderr}"
            );
            assert!(
                stderr.contains("kor panic["),
                "{label} {mode} stderr missing panic prefix: {stderr}"
            );
            assert!(
                stderr.contains(needle),
                "{label} {mode} stderr missing exact location {needle}: {stderr}"
            );
            assert!(
                stderr.contains(fn_needle),
                "{label} {mode} stderr missing function {fn_needle}: {stderr}"
            );
        }
    }
}

const MULTI_TEST_SRC: &str = r#"module main

@test
func test_alpha() {
    assert(1 < 2)
}

@test
func test_beta() {
    expectEq(20 + 22, 42)
}

@test
func test_gamma() {
    assertMsg("kor".len == 3, "len")
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

#[test]
fn kor_test_runs_multiple_tests_with_filter_and_zero_link_jit() {
    let (dir, entry) = project("multi", "multi.kr", MULTI_TEST_SRC);
    let (code, out, err) = kor_test_cmd(&["test", entry.to_str().unwrap()], &dir);
    assert_eq!(code, 0, "kor test failed: {out} {err}");
    assert!(out.contains("3 passed; 0 failed"), "missing summary: {out}");
    assert!(
        out.contains("test test_alpha ... ok"),
        "missing alpha line: {out}"
    );
    let (code, out, err) = kor_test_cmd(
        &["test", entry.to_str().unwrap(), "--filter", "alpha"],
        &dir,
    );
    assert_eq!(code, 0, "kor test --filter failed: {out} {err}");
    assert!(
        out.contains("1 passed; 0 failed; 2 filtered"),
        "missing filtered summary: {out}"
    );
}

const FAILING_TEST_SRC: &str = r#"module main

enum MyErr {
    Boom
}

@test
func test_ok() {
    assert(true)
}

@test
func test_throws() ! MyErr {
    throw MyErr.Boom
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

const ASSERT_FAIL_SRC: &str = r#"module main

@test
func test_asserts() {
    assert(1 > 2)
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

#[test]
fn kor_test_reports_failure_and_nonzero_exit_on_throw_or_assert() {
    let (dir, entry) = project("failing", "failing.kr", FAILING_TEST_SRC);
    let (code, out, err) = kor_test_cmd(&["test", entry.to_str().unwrap()], &dir);
    assert_ne!(code, 0, "throwing test must fail the run: {out} {err}");
    assert!(
        out.contains("FAILED (threw error)"),
        "missing throw report: {out}"
    );
    assert!(out.contains("1 passed; 1 failed"), "missing counts: {out}");

    let (dir, entry) = project("assertfail", "assertfail.kr", ASSERT_FAIL_SRC);
    let (code, out, err) = kor_test_cmd(&["test", entry.to_str().unwrap()], &dir);
    assert_ne!(code, 0, "asserting test must fail the run: {out} {err}");
    assert!(out.contains("FAILED"), "missing FAILED report: {out} {err}");
}

const SEED_TEST_SRC: &str = r#"module main

import std.sim { SimRuntime }
import sys.rt { envCopy, println, print, printI32 }

func readSeed(): u64 {
    let buf: u8[32] = [0; 32]
    let n = envCopy("KOR_TEST_SEED", buf)
    if n <= 0 {
        return 9001
    }
    let code: u64 = 0
    for i in 0..n.toUsize() {
        let b = buf[i]
        if b >= b'0' && b <= b'9' {
            code = code * 10 + (b - b'0').toU64()
        }
    }
    return code
}

@test
func test_seed_hash() uses { Alloc.Heap, Io.Console, Env } {
    let seed = readSeed()
    let rt = SimRuntime.seeded(seed)
    let a = rt.randU64()
    let b = rt.randU64()
    print("hash=")
    printI32(((a ^ b ^ rt.traceHash()) % 1000000007).toI32())
    println("")
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

fn hash_of(stdout: &str) -> String {
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("hash=") {
            return rest.trim().to_string();
        }
    }
    panic!("no hash= line in output: {stdout}");
}

#[test]
fn kor_test_sim_seed_flag_drives_deterministic_sim_runtime() {
    let (dir, entry) = project("seeded", "seeded.kr", SEED_TEST_SRC);
    let run = |seed: &str| {
        let (code, out, err) = kor_test_cmd(
            &["test", entry.to_str().unwrap(), "--sim", "--seed", seed],
            &dir,
        );
        assert_eq!(code, 0, "seeded kor test failed ({seed}): {out} {err}");
        hash_of(&out)
    };
    let h1 = run("0xCAFEBABE");
    let h2 = run("0xCAFEBABE");
    assert_eq!(h1, h2, "same seed must reproduce the same traceHash");
    let h3 = run("0x1234");
    assert_ne!(h1, h3, "different seeds must diverge");
}

#[test]
fn kor_test_sim_runtime_requires_sim_target() {
    // Without --sim the host PAL answers `simControl` with a no-op, so the
    // magic check in `SimRuntime.reset` must trap (or emit must reject the
    // program): the run can never silently succeed on the host target.
    let (dir, entry) = project("seeded-host", "seeded.kr", SEED_TEST_SRC);
    let (code, out, err) = kor_test_cmd(
        &["test", entry.to_str().unwrap(), "--seed", "0xCAFEBABE"],
        &dir,
    );
    assert_ne!(
        code, 0,
        "SimRuntime must not run on the host target: {out} {err}"
    );
}
