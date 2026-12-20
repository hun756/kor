#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 51 (v0.6.0): daily-language ergonomics and the unique `poly`
//! core — `for x in slice/array/list`, `with` expression form, closures
//! and `fn(...)` type constraints, and `poly<I<Err, E> forbids { ... }>`
//! existential effects on native and wasm32.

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
        let tag = format!("kor-e2e-v060-{}", std::process::id());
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

fn stage_dir(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v060-{label}-{}", std::process::id()));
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

fn run_worker(args: &[&str], cwd: &Path) -> (i32, String, String, Vec<u8>) {
    let worker = build_kor1_stage1().clone();
    let out_path = args
        .iter()
        .position(|a| *a == "-o")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let out = Command::new(&worker)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .output()
        .expect("spawn kor1 worker");
    let bytes = out_path
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        bytes,
    )
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn run_output(cmd: &mut Command) -> (i32, String, String) {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn diagnose_codes(stdout: &str, stderr: &str) -> Vec<String> {
    let mut codes: Vec<String> = stdout
        .lines()
        .chain(stderr.lines())
        .filter_map(|line| line.strip_prefix("KOR1_DIAG "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

fn run_native_and_wasm(label: &str, src: &str) -> (PathBuf, PathBuf) {
    let root = kor1_root();
    let dir = stage_dir(label);
    let entry = dir.join(format!("{label}.kr"));
    write(&entry, src);

    let exe = dir.join(format!("{label}.exe"));
    let (code, out, err, _) = run_worker(
        &[
            "build",
            entry.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "{label} native build failed: {out} {err}");
    let (code, out, err) = run_output(Command::new(&exe).current_dir(&dir));
    assert_eq!(
        code, 42,
        "{label} native main did not return 42: {out} {err}"
    );

    let wasm = dir.join(format!("{label}.wasm"));
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "{label} wasm32 build failed: {out} {err}");
    let js = dir.join(format!("{label}.js"));
    write(&js, WASM_MAIN_JS);
    let (code, out, err) = run_output(Command::new("node").arg(&js).arg(&wasm).current_dir(&dir));
    assert_eq!(code, 0, "{label} node wasm driver failed: {out} {err}");
    assert!(
        out.contains("ok main=42"),
        "{label} unexpected wasm output: {out}"
    );
    (dir, wasm)
}

const WASM_MAIN_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main=' + got); process.exit(1); }
  console.log('ok main=42');
})().catch((err) => { console.log('ERR ' + err); process.exit(2); });
"##;

const POLY_SRC: &str = r#"module main

export enum WErr { Full }

export interface IW<Err: error = never, E: effects = {}> {
    inout func write(d: u8[]): i32 ! Err uses E
}

export struct M: IW<never, {}> {
    export count: usize
    export inout func write(d: u8[]): i32 {
        this.count += d.len
        return this.count.toI32()
    }
}

export interface IWBytes<Err: error = never, E: effects = {}> {
    inout func writeBytes(data: u8[]): void ! Err uses E
}

export struct MBytes: IWBytes<never, {}> {
    export count: usize
    export inout func writeBytes(data: u8[]): void {
        this.count += data.len
    }
}

export func writeDyn<Err: error, E: effects>(inout w: poly<IW<Err, E>>, d: u8[]): i32 ! Err uses E {
    return try w.write(d)
}

func run(inout w: poly<IW<WErr, { Fs.Read }>>): i32 ! WErr uses { Fs.Read } {
    return try w.write("hi".bytes)
}

func flush(inout w: poly<IWBytes<WErr, { Fs.Read }>>, data: u8[]): void ! WErr uses { Fs.Read } {
    try w.writeBytes(data)
}

func runWiden(): i32 ! WErr uses { Fs.Read } {
    let m = MBytes { count: 40 }
    try flush(inout m, "hi".bytes)
    return m.count.toI32()
}

func clean(inout w: poly<IWBytes<never, {}> forbids { Blocking, Unbounded, Foreign, Suspend }>, data: u8[]) {
    w.writeBytes(data)
}

func main(): i32 uses { Alloc.Heap, Fs.Read } {
    let m = M { count: 40 }
    let p: poly<IW<never, {}>> = m
    let q: poly<IW<WErr, {}>> = p
    const r = run(inout q) catch 0
    if r != 42 { return -1 }

    const g = writeDyn<never, {}>(inout m, "hi".bytes) catch 0
    if g != 44 { return -2 }
    const h = writeDyn<WErr, { Fs.Read }>(inout m, "hi".bytes) catch 0
    if h != 46 { return -3 }

    const rw = runWiden() catch 0
    if rw != 42 { return -4 }

    let n = MBytes { count: 40 }
    clean(inout n, "ab".bytes)
    if n.count != 42 { return -5 }
    const w2 = flush(inout n, "cd".bytes) catch 1
    if w2 != 0 || n.count != 44 { return -6 }
    return 42
}
"#;

const POLY_BLOCKING_SRC: &str = r#"module main

import sys.rt { println }

export interface IAudioNode {
    func process(x: i32): i32
}

export struct BlockingNode: IAudioNode {
    export func process(x: i32): i32 uses { Io.Console } {
        println("x")
        return x + 1
    }
}

func run(p: poly<IAudioNode forbids { Blocking }>): i32 => p.process(1)

func main(): i32 uses { Alloc.Heap, Io.Console } {
    let n = BlockingNode {}
    return run(n)
}
"#;

const POLY_NON_OBJECT_SAFE_SRC: &str = r#"module main

export interface Bad {
    func map<T>(x: T): T
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

const CLOSURES_WITH_SRC: &str = r#"module main

import std.arena { Arena }
import std.context { ctxDepth }

enum Boom { Bang }

func apply<E: effects>(f: fn(i32): i32 uses E, x: i32): i32 uses E => f(x)
func tick(): i32 uses { Fs.Read } => 1

func boom(): void ! Boom {
    throw Boom.Bang
}

func unwindWith(): i32 ! Boom uses { Alloc.Heap } {
    let arena = Arena.withCapacity(128)
    with alloc = arena {
        if ctxDepth() != 1 { return -1 }
        try boom()
        42
    }
}

func main(): i32 uses { Alloc.Heap, Fs.Read } {
    let k: i32 = 20
    let f: fn(i32): i32 uses { Fs.Read } = (x: i32) => x + k + 2
    if apply<{ Fs.Read }>(f, 20) != 42 { return -1 }

    let arena = Arena.withCapacity(128)
    const v = with alloc = arena {
        if ctxDepth() != 1 { return -2 }
        const a: i32 = 20
        const b: i32 = 22
        a + b
    }
    if v != 42 { return -3 }
    if ctxDepth() != 0 { return -4 }

    const r = unwindWith() catch 7
    if r != 7 { return -5 }
    if ctxDepth() != 0 { return -6 }
    if tick() - 1 != 0 { return -7 }
    return 42
}
"#;

const FOR_IN_SRC: &str = r#"module main

import std.arena { Arena }
import std.list { List, UnmanagedList }

pure func sumSlice(s: i32[]): i32 {
    let acc: i32 = 0
    for x in s { acc += x }
    return acc
}

func main(): i32 uses { Alloc.Heap, Alloc.Frame } {
    let a: i32[3] = [10, 20, 12]
    if sumSlice(a) != 42 { return -1 }

    let xs = List<i32>.new()
    defer { (move xs).free() }
    xs.push(10)
    xs.push(20)
    xs.push(12)
    let acc: i32 = 0
    for x in xs { acc += x }
    if acc != 42 { return -2 }
    for inout y in xs { y += 1 }
    if xs.asSlice()[0] != 11 || xs.asSlice()[2] != 13 { return -3 }

    let arena = Arena.withCapacity(256)
    let us = UnmanagedList<i32>.new()
    if !us.pushIn(inout arena, 10) { return -4 }
    if !us.pushIn(inout arena, 20) { return -5 }
    if !us.pushIn(inout arena, 12) { return -6 }
    for inout z in us { z += 1 }
    let total: i32 = 0
    for x in us { total += x }
    if total != 45 { return -7 }
    return 42
}
"#;

const PURE_FOR_SRC: &str = r#"module main

pure func sumSlice(s: i32[]): i32 {
    let acc: i32 = 0
    for x in s { acc += x }
    return acc
}

func main(): i32 uses { Alloc.Heap } {
    let a: i32[3] = [10, 20, 12]
    return sumSlice(a)
}
"#;

#[test]
fn poly_existential_forbids_and_covariant_writer_runs_native_and_wasm32() {
    if !node_available() {
        return;
    }
    let (dir, _) = run_native_and_wasm("poly-cov", POLY_SRC);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn poly_rejects_blocking_impl_with_e0274_and_non_object_safe_with_e0289() {
    let dir = stage_dir("poly-reject");
    let blocking = dir.join("blocking.kr");
    write(&blocking, POLY_BLOCKING_SRC);
    let (code, out, err, _) = run_worker(&["check", "--machine", blocking.to_str().unwrap()], &dir);
    assert_eq!(code, 1, "blocking poly impl must be rejected: {out} {err}");
    assert_eq!(
        diagnose_codes(&out, &err),
        vec!["E0274".to_string()],
        "expected only E0274 at the existential coercion point: {out} {err}"
    );

    let non_object_safe = dir.join("generic_method.kr");
    write(&non_object_safe, POLY_NON_OBJECT_SAFE_SRC);
    let (code, out, err, _) = run_worker(
        &["check", "--machine", non_object_safe.to_str().unwrap()],
        &dir,
    );
    assert_eq!(
        code, 1,
        "generic interface method must be rejected as non-object-safe: {out} {err}"
    );
    assert_eq!(
        diagnose_codes(&out, &err),
        vec!["E0289".to_string()],
        "expected only E0289 for the generic method: {out} {err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closures_and_with_expr_preserve_effects_and_unwind_on_throw() {
    if !node_available() {
        return;
    }
    let (dir, _) = run_native_and_wasm("closures-with", CLOSURES_WITH_SRC);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn for_in_slice_and_list_runs_native_and_wasm32_zero_overhead() {
    if !node_available() {
        return;
    }
    let (dir, _) = run_native_and_wasm("for-in", FOR_IN_SRC);

    // A slice-only `for` in a pure function must not drag the heap
    // allocator into the module: emitted KIR has no alloc/free externs.
    let pure = dir.join("pure_for.kr");
    write(&pure, PURE_FOR_SRC);
    let kbc = dir.join("pure_for.kbc");
    let (code, out, err, bytes) = run_worker(
        &["emit", pure.to_str().unwrap(), "-o", kbc.to_str().unwrap()],
        &dir,
    );
    assert_eq!(code, 0, "pure for emit failed: {out} {err}");
    assert!(!bytes.is_empty(), "pure for emit produced no KBC");
    for symbol in [b"__kor_pal_alloc".as_slice(), b"__kor_pal_free".as_slice()] {
        assert!(
            !bytes.windows(symbol.len()).any(|window| window == symbol),
            "pure slice `for` emitted heap symbol {:?}",
            String::from_utf8_lossy(symbol)
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
