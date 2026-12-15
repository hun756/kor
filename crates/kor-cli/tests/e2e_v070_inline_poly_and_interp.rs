#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 52 (v0.07.0): zero-heap owning `poly<I, inline: N>` and
//! `std.list.PolyList<I>` storage plus zero-allocation `$"..."` / `$$"..."`
//! interpolation through `std.io.FixedStringSink` on native and wasm32.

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
        let tag = format!("kor-e2e-v070-{}", std::process::id());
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
        .join(format!("kor-e2e-v070-{label}-{}", std::process::id()));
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

fn run_native_and_wasm(label: &str, src: &str) -> PathBuf {
    let root = kor1_root();
    let dir = stage_dir(label);
    let entry = dir.join("main.kr");
    write(&entry, src);

    let (code, out, err) = run_kor(&["run", entry.to_str().unwrap()], &root);
    assert_eq!(code, 0, "{label} native kor run failed: {out} {err}");
    assert!(
        out.contains("result = 42"),
        "{label} native kor run did not return 42: {out} {err}"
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
    dir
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

const INLINE_POLY_POLYLIST_SRC: &str = r#"@profile(.native)
module main

import std.arena { Arena }
import std.list { PolyList }

export interface INode {
    func value(): i32
    inout func bump(): i32
}

export class Gain: INode {
    export v: i32
    export logs: i32[]

    export func value(): i32 => this.v

    export inout func bump(): i32 {
        this.v += 1
        return this.v
    }

    destroy {
        this.logs[0] += 1
    }
}

export struct Bias: INode {
    export x: i32

    export func value(): i32 => this.x

    export inout func bump(): i32 {
        this.x += 1
        return this.x
    }
}

func graph(inout arena: Arena, inout logs: i32[]): i32 uses { Alloc.Frame } forbids { Blocking, Unbounded, Foreign } {
    let total = 0
    {
        let nodes = PolyList<INode forbids { Blocking, Unbounded, Foreign }, inline: 32>.new()
        let g = Gain { v: 10, logs: logs }
        let b = Bias { x: 9 }
        if !nodes.pushIn(inout arena, move g) { return -1 }
        if !nodes.pushIn(inout arena, move b) { return -2 }
        if nodes.len() != 2 { return -3 }
        for inout node in nodes {
            total += node.bump()
        }
    }
    if logs[0] != 1 { return -4 }
    {
        let g2 = Gain { v: 10, logs: logs }
        let p: poly<INode forbids { Blocking, Unbounded, Foreign }, inline: 32> = move g2
        let q = move p
        const a = q.value()
        const c = (move q).bump()
        total += a + c
        if logs[0] != 1 { return -5 }
    }
    if logs[0] != 1 { return -6 }
    if total != 42 { return -7 }
    return 42
}

func main(): i32 ! Alloc {
    let arena = Arena.withCapacity(1024)
    let logs = [0]
    const r = graph(inout arena, inout logs)
    if r != 42 { return 100 + r }
    return 42
}
"#;

const POLY_INLINE_OVERFLOW_SRC: &str = r#"@profile(.native)
module main

export interface I {
    func read(): i32
}

export struct BigNode: I {
    export a: u64
    export b: u64
    export c: u64
    export d: u64
    export e: u64
    export f: u64

    export func read(): i32 => 1
}

func main(): i32 ! Alloc {
    let b = BigNode { a: 0, b: 0, c: 0, d: 0, e: 0, f: 0 }
    let p: poly<I, inline: 32> = move b
    return p.read()
}
"#;

const INTERP_SINK_SRC: &str = r#"@profile(.native)
module main

import std.io { FixedStringSink }

func fill(inout sink: FixedStringSink, id: i32, a: i32, b: i32, ok: bool) forbids { Unbounded, Blocking, Foreign } {
    sink.writeFmt($"id={id}, sum={a + b}")
    sink.writeFmt($$"{\"code\": {{id}}, \"ok\": {{ok}}}")
}

func main(): i32 ! Alloc {
    let sink = FixedStringSink.new()
    fill(inout sink, 42, 20, 22, true)
    if sink.asStr() != "id=42, sum=42{\"code\": 42, \"ok\": true}" { return -1 }
    if sink.len() != 37 { return -2 }
    sink.reset()
    if sink.len() != 0 { return -3 }
    return 42
}
"#;

const INTERP_FORBIDS_BAD_SRC: &str = r#"@profile(.native)
module main

import std.string { String }

func constrained(x: i32): String forbids { Unbounded } {
    const s: String = $"x={x}"
    return s
}

func main(): i32 ! Alloc {
    return 42
}
"#;

const INTERP_SINK_ALLOWED_SRC: &str = r#"@profile(.native)
module main

import std.io { FixedStringSink }

func fill(inout sink: FixedStringSink, x: i32) forbids { Unbounded } {
    sink.writeFmt($"x={x}")
}

func main(): i32 ! Alloc {
    let sink = FixedStringSink.new()
    fill(inout sink, 42)
    if sink.asStr() != "x=42" { return -1 }
    return 42
}
"#;

#[test]
fn inline_poly_and_poly_list_run_bit_exact_native_and_wasm32() {
    if !node_available() {
        return;
    }
    let dir = run_native_and_wasm("inline-poly-polylist", INLINE_POLY_POLYLIST_SRC);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn poly_inline_overflow_reports_e0290_with_sizes() {
    let root = kor1_root();
    let dir = stage_dir("inline-overflow");
    let entry = dir.join("overflow").join("main.kr");
    write(&entry, POLY_INLINE_OVERFLOW_SRC);
    let (code, out, err) = run_kor(&["check", entry.to_str().unwrap()], &root);
    assert_eq!(
        code, 1,
        "inline poly overflow must be rejected: {out} {err}"
    );
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0290"), "missing E0290: {combined}");
    assert!(
        combined.contains("48 B"),
        "missing concrete size: {combined}"
    );
    assert!(
        combined.contains("32 B"),
        "missing inline capacity: {combined}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interp_zero_alloc_sink_and_multidollar_runs_native_and_wasm32() {
    if !node_available() {
        return;
    }
    let dir = run_native_and_wasm("interp-sink", INTERP_SINK_SRC);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interp_owned_string_enforces_forbids_unbounded_with_e0274() {
    let root = kor1_root();
    let dir = stage_dir("interp-forbids");
    let bad = dir.join("bad").join("main.kr");
    write(&bad, INTERP_FORBIDS_BAD_SRC);
    let (code, out, err) = run_kor(&["check", bad.to_str().unwrap()], &root);
    assert_eq!(
        code, 1,
        "owned String interpolation under forbids must fail: {out} {err}"
    );
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0274"), "missing E0274: {combined}");

    let good = dir.join("good").join("main.kr");
    write(&good, INTERP_SINK_ALLOWED_SRC);
    let (code, out, err) = run_kor(&["check", good.to_str().unwrap()], &root);
    assert_eq!(
        code, 0,
        "FixedStringSink interpolation must pass under forbids: {out} {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
