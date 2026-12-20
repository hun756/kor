#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 47 (effects/authority constitution v2, part 2): `with`
//! handler family closure (E0277), with-alloc arena region escape
//! (E0365), TLS KorContext push/pop unwind on throw with DiagCapture,
//! error/effects kind generic parameters enforcing `forbids` at the
//! callsite (E0274), and `kor audit`.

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
        let tag = format!("kor-e2e-effects-v2p2-{}", std::process::id());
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
    let dir = kor1_root().join("target").join(format!(
        "kor-e2e-effects-v2p2-{name}-{}",
        std::process::id()
    ));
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

fn kor_run(src: &Path) -> (bool, String) {
    let mut cmd = Command::new(kor());
    cmd.arg("run").arg(src);
    stage1_env(&mut cmd);
    run_output(&mut cmd)
}

const WITH_FS_BAD: &str = r#"module main

import std.fs { DirReadOnly }

func writeThrough(inout ro: DirReadOnly): i64 {
    with fs = ro {
        return ro.writeText("x", "y")
    }
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

const WITH_FS_OUTER_OK: &str = r#"module main

import std.fs { DirReadOnly }

func checkScope(inout ro: DirReadOnly): i64 {
    with fs = ro {
        const n: i64 = 1
        const m = n + 1
        if m != 2 {
            return -1
        }
    }
    return ro.writeText("x", "y")
}

func main(): i32 uses { Alloc.Heap, Fs.Write } {
    let ro = DirReadOnly.at(".")
    if checkScope(inout ro) != 0 {
        return -1
    }
    return 42
}
"#;

#[test]
fn with_family_closure_reports_e0277_without_leaking_to_outer_scope() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("withfs");

    let bad_dir = dir.join("bad");
    let bad = bad_dir.join("main.kr");
    write(&bad, WITH_FS_BAD);
    let (ok, text) = kor_check(&bad);
    assert!(!ok, "write family inside read-only with must fail: {text}");
    for needle in ["E0277", "writeText", "Fs.Write"] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }

    let ok_dir = dir.join("ok");
    let good = ok_dir.join("main.kr");
    write(&good, WITH_FS_OUTER_OK);
    let (ok, text) = kor_check(&good);
    assert!(
        ok,
        "the closed family must not leak past the with block: {text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const ARENA_ESCAPE_BAD: &str = r#"module main

import std.arena { Arena }

func leak(): str uses { Alloc.Heap } {
    let arena = Arena.withCapacity(256)
    with alloc = arena {
        return arena.allocStr("escape")
    }
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

const ARENA_COPY_OK: &str = r#"module main

import std.arena { Arena }
import std.context { ctxDepth }

func copyOut(inout outer: Arena): str uses { Alloc.Heap } {
    let local = Arena.withCapacity(256)
    with alloc = local {
        const s = local.allocStr("copy")
        return outer.allocStr(s)
    }
}

func main(): i32 uses { Alloc.Heap } {
    let outer = Arena.withCapacity(256)
    let s = copyOut(inout outer)
    if s.len != 4 {
        return -1
    }
    if ctxDepth() != 0 {
        return -2
    }
    return 42
}
"#;

#[test]
fn with_arena_escape_reports_e0365_and_valid_copy_passes() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("arenaescape");

    let bad_dir = dir.join("bad");
    let bad = bad_dir.join("main.kr");
    write(&bad, ARENA_ESCAPE_BAD);
    let (ok, text) = kor_check(&bad);
    assert!(!ok, "arena region escape must fail check: {text}");
    assert!(text.contains("E0365"), "expected E0365 in: {text}");

    let ok_dir = dir.join("ok");
    let good = ok_dir.join("main.kr");
    write(&good, ARENA_COPY_OK);
    let (ok, text) = kor_run(&good);
    assert!(ok, "copy into outer arena must run: {text}");
    assert!(
        text.contains("result = 42"),
        "unexpected run output: {text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const CONTEXT_UNWIND_PROGRAM: &str = r#"module main

import std.arena { Arena }
import std.context { DiagCapture, ctxDepth }

enum Boom {
    Bang
}

func boom(): void ! Boom {
    throw Boom.Bang
}

func risky(): i32 ! Boom uses { Alloc.Heap } {
    let arena = Arena.withCapacity(128)
    with alloc = arena {
        try boom()
    }
    return 7
}

func main(): i32 uses { Alloc.Heap } {
    let cap = DiagCapture.new()
    with diag = cap {
        diag.warn("gain", 1.5)
        diag.warnOnce("gain", 2.5)
    }
    if cap.count() != 2 {
        return -1
    }
    if ctxDepth() != 0 {
        return -2
    }
    const r = risky() catch 0
    if r != 0 {
        return -3
    }
    if ctxDepth() != 0 {
        return -4
    }
    return 42
}
"#;

#[test]
fn with_context_unwind_on_throw_and_diag_capture_runtime() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("ctxunwind");
    let src = dir.join("main.kr");
    write(&src, CONTEXT_UNWIND_PROGRAM);
    let (ok, text) = kor_run(&src);
    assert!(ok, "with context/diag program must run: {text}");
    assert!(
        text.contains("result = 42"),
        "unexpected run output: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const KIND_WRITER_OK: &str = r#"module main

export enum BufErr {
    Full
}

export interface IWriter<Err: error = never, E: effects = {}> {
    inout func writeBytes(data: u8[]): void ! Err uses E
}

export struct FixedBuf {
    export count: usize
    export inout func writeBytes(data: u8[]): void {
        this.count += data.len
    }
}

export func writeJson<W: IWriter, Err: error = never, E: effects = { Fs.Read }>(inout dst: W, msg: u8[]): void ! Err uses E {
    dst.writeBytes(msg)
}

func main(): i32 uses { Alloc.Heap, Fs.Read } {
    let fb = FixedBuf { count: 0 }
    writeJson(inout fb, "hi".bytes)
    if fb.count != 2 {
        return -1
    }
    return 42
}
"#;

const KIND_WRITER_FORBIDS_BAD: &str = r#"module main

export enum BufErr {
    Full
}

export interface IWriter<Err: error = never, E: effects = {}> {
    inout func writeBytes(data: u8[]): void ! Err uses E
}

export struct FixedBuf {
    export count: usize
    export inout func writeBytes(data: u8[]): void {
        this.count += data.len
    }
}

export func writeJson<W: IWriter, Err: error = never, E: effects = { Fs.Read }>(inout dst: W, msg: u8[]): void ! Err uses E {
    dst.writeBytes(msg)
}

func forbidden(): i32 forbids { Blocking } {
    let fb = FixedBuf { count: 0 }
    writeJson(inout fb, "hi".bytes)
    return fb.count.toI32()
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

#[test]
fn generic_error_and_effects_kind_enforces_forbids_at_callsite() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("kindwriter");

    let ok_dir = dir.join("ok");
    let good = ok_dir.join("main.kr");
    write(&good, KIND_WRITER_OK);
    let (ok, text) = kor_check(&good);
    assert!(ok, "generic kind writer must compile: {text}");

    let bad_dir = dir.join("bad");
    let bad = bad_dir.join("main.kr");
    write(&bad, KIND_WRITER_FORBIDS_BAD);
    let (ok, text) = kor_check(&bad);
    assert!(!ok, "forbids Blocking at callsite must fail: {text}");
    for needle in ["E0274", "causal chain", "forbidden", "writeJson", "Fs.Read"] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

const AUDIT_PROGRAM: &str = r#"module main

export raw extern "C" func raw_untrusted(x: i32): i32

export raw @trust_effects(Fs.Read) extern "C" func trust_read(pathPtr: u8 ro*, pathLen: usize): i64

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;

#[test]
fn kor_audit_lists_raw_and_trust_effects_json_and_deny_untrusted() {
    let _ = build_kor1_stage1();
    let dir = stage_dir("audit");
    let src = dir.join("main.kr");
    write(&src, AUDIT_PROGRAM);

    let mut cmd = Command::new(kor());
    cmd.arg("audit").arg(&src);
    stage1_env(&mut cmd);
    let (ok, text) = run_output(&mut cmd);
    assert!(ok, "kor audit must succeed on raw/trusted externs: {text}");
    for needle in ["raw_untrusted", "trust_read", "trusted=1", "untrusted=1"] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }

    let mut cmd = Command::new(kor());
    cmd.arg("audit").arg("--json").arg(&src);
    stage1_env(&mut cmd);
    let (ok, text) = run_output(&mut cmd);
    assert!(ok, "kor audit --json must succeed: {text}");
    let trimmed = text.trim();
    assert!(trimmed.starts_with('{') && trimmed.ends_with('}'), "{text}");
    for needle in [
        "\"schema\":\"kor.audit.v1\"",
        "\"name\":\"raw_untrusted\"",
        "\"trusted\":false",
        "\"name\":\"trust_read\"",
        "\"trusted\":true",
        "\"effects\":[\"Fs.Read\"]",
        "\"untrusted\":1",
    ] {
        assert!(text.contains(needle), "missing {needle} in: {text}");
    }

    let mut cmd = Command::new(kor());
    cmd.arg("audit").arg("--deny-untrusted").arg(&src);
    stage1_env(&mut cmd);
    let (ok, text) = run_output(&mut cmd);
    assert!(
        !ok,
        "audit --deny-untrusted must fail on raw extern: {text}"
    );
    assert!(text.contains("raw_untrusted"), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}
