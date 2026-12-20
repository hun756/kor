#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 46 (effects constitution v2): multi-hop causal-chain
//! diagnostics (E0274/E0573), Foreign vs audited
//! `raw @trust_effects` externs, and Diag/dbg runtime behaviour
//! under Stage-1 defaults.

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
        let tag = format!("kor-e2e-effects-v2-{}", std::process::id());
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

fn stage1_env(cmd: &mut Command) {
    cmd.env("KOR1_BIN", build_kor1_stage1().as_os_str())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
}

fn stage_dir(name: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-effects-{name}-{}", std::process::id()));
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

fn run_output(cmd: &mut Command) -> (bool, String) {
    let out = cmd.stdin(Stdio::null()).output().expect("spawn command");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn kor_check(src: &Path) -> (bool, String) {
    let mut cmd = Command::new(kor());
    cmd.arg("check").arg(src);
    stage1_env(&mut cmd);
    run_output(&mut cmd)
}

const CHAIN_PROGRAM: &str = r#"module main

import sys.rt { println }

func dumpLog(): void uses { Io.Console } {
    println("log")
}

func resample(): i32 uses { Io.Console } {
    dumpLog()
    return 1
}

export func mixAudio(): i32 forbids { Blocking } {
    return resample()
}

func main(): i32 uses { Alloc.Heap } {
    return mixAudio()
}
"#;

#[test]
fn effects_v2_forbids_prints_multi_hop_causal_chain() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("chain");
    let src = dir.join("main.kr");
    write(&src, CHAIN_PROGRAM);
    let (ok, text) = kor_check(&src);
    assert!(!ok, "forbids violation must fail check, got: {text}");
    for needle in [
        "E0274",
        "causal chain",
        "mixAudio",
        "resample",
        "dumpLog",
        "Io.Console",
        "[property: Blocking]",
    ] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }
    assert!(
        text.lines()
            .any(|l| l.contains("(main:") && l.contains(')')),
        "chain steps must carry (module:line) spans, got: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const CEILING_PROGRAM: &str = r#"module main uses { Alloc.Heap }

import std.fs { writeText }

func helper(): i64 uses { Fs.Read, Fs.Write } {
    return writeText("fxceil_e2e.txt", "x")
}

export func pub(): i64 uses { Alloc.Heap, Fs.Read, Fs.Write } {
    return helper()
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

#[test]
fn effects_v2_export_ceiling_violation_reports_e0573_with_chain() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("ceiling");
    let src = dir.join("main.kr");
    write(&src, CEILING_PROGRAM);
    let (ok, text) = kor_check(&src);
    assert!(!ok, "ceiling violation must fail check, got: {text}");
    for needle in ["E0573", "causal chain", "helper", "Fs.Read"] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const FOREIGN_BARE_PROGRAM: &str = r#"module main

raw extern "C" func __kor_pal_file_size(pathPtr: u8 ro*, pathLen: usize): i64

export func probe(): i64 forbids { Foreign } {
    let path: str = "x.txt"
    return raw {
        __kor_pal_file_size(path.ptr, path.len)
    }
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

const FOREIGN_TRUSTED_FOREIGN_OK: &str = r#"module main

export raw @trust_effects(Fs.Read) extern "C" func __kor_pal_file_size(
    pathPtr: u8 ro*,
    pathLen: usize
): i64 uses { Fs.Read, Fs.Write }

export func probe(): i64 forbids { Foreign } {
    let path: str = "x.txt"
    let size = raw {
        __kor_pal_file_size(path.ptr, path.len)
    }
    return size
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

const FOREIGN_TRUSTED_BLOCKING_BAD: &str = r#"module main

export raw @trust_effects(Fs.Read) extern "C" func __kor_pal_file_size(
    pathPtr: u8 ro*,
    pathLen: usize
): i64 uses { Fs.Read, Fs.Write }

export func probe(): i64 forbids { Blocking } {
    let path: str = "x.txt"
    let size = raw {
        __kor_pal_file_size(path.ptr, path.len)
    }
    return size
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

#[test]
fn effects_v2_foreign_extern_blocked_unless_raw_trust_effects() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("foreign");

    let bare = dir.join("bare.kr");
    write(&bare, FOREIGN_BARE_PROGRAM);
    let (ok, text) = kor_check(&bare);
    assert!(!ok, "bare extern under forbids Foreign must fail: {text}");
    assert!(text.contains("E0274"), "expected E0274 in: {text}");
    assert!(text.contains("Foreign"), "expected Foreign in: {text}");

    let trusted = dir.join("trusted.kr");
    write(&trusted, FOREIGN_TRUSTED_FOREIGN_OK);
    let (ok, text) = kor_check(&trusted);
    assert!(ok, "trusted extern must pass forbids Foreign: {text}");

    let blocking = dir.join("blocking.kr");
    write(&blocking, FOREIGN_TRUSTED_BLOCKING_BAD);
    let (ok, text) = kor_check(&blocking);
    assert!(!ok, "Fs.Read trust must trip forbids Blocking: {text}");
    assert!(text.contains("E0274"), "expected E0274 in: {text}");
    assert!(
        text.contains("Fs.Read"),
        "expected Fs.Read in chain, got: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const DIAG_DBG_PROGRAM: &str = r#"module main

import sys.rt { println, printI32 }

export pure func answer(): i32 {
    dbg("answer", 42)
    return 42
}

export func noted(): i32 forbids { Blocking, Unbounded, Foreign, Nondeterministic } {
    diag.warnOnce("note", 1.5)
    return answer()
}

func main(): i32 uses { Alloc.Heap, Io.Console } {
    let v = noted()
    printI32(v)
    println("")
    if v != 42 {
        return -1
    }
    return 42
}
"#;

#[test]
fn effects_v2_diag_ring_and_pure_dbg_run_cleanly() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("diagrun");
    let src = dir.join("main.kr");
    write(&src, DIAG_DBG_PROGRAM);
    let mut cmd = Command::new(kor());
    cmd.arg("run").arg(&src);
    stage1_env(&mut cmd);
    let (ok, text) = run_output(&mut cmd);
    assert!(ok, "diag/dbg program must run cleanly: {text}");
    assert!(text.contains("42"), "expected result 42 in: {text}");
    assert!(
        text.contains("[kor-dbg]"),
        "expected dbg stderr line in: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
