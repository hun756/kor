#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 48 (Faz 2): `kor build --target wasm32` end-to-end proofs —
//! the generated modules are instantiated live in Node.js (V8) and the
//! exports exercised through the JS host (BigInt i64 surface, DataView
//! over linear memory). The kor1 worker is built once from the
//! committed seed (the same way `cargo xtask bootstrap` materializes
//! it) and driven through `$KOR1_BIN`. Tests skip silently when `node`
//! is not on PATH.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let root = kor1_root();
        let tag = format!("kor-e2e-wasm32-{}", std::process::id());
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

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut command = Command::new(kor());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", &worker)
        .env("KOR1_NO_CACHE", "1");
    let out = command.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn project_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kor-e2e-wasm32-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    std::fs::write(path, content).unwrap();
}

fn run_node(script: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new("node")
        .arg(script)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const SAMPLE_LIB: &str = r#"@profile(.native)
module samplelib

@kabi
export enum EngineErr: u8 {
    None,
    DivZero,
    Overflow
}

@kabi
export enum RayErr: u8 {
    Bad,
    Miss
}

@kabi
export struct RayHit {
    export t: f64
    export n: i32
}

@kabi
export class Counter {
    v: i64
    w: i64

    export init(v: i64, w: i64) {
        this.v = v
        this.w = w
    }

    export inout func add(by: i64): i64 {
        this.v += by
        return this.v
    }

    destroy {
    }
}

@kabi
export func hit_count(s: str): u64 => s.len.toU64()

@kabi
export func hit_make(id: i32, t: f64): RayHit => RayHit { t: t, n: id }

@kabi
export func hit_bump(inout h: RayHit, by: i32) {
    h.n += by
}

@kabi
export func counter_new(initV: i64, initW: i64): Counter => Counter(initV, initW)

@kabi
export func counter_add(inout c: Counter, by: i64): i64 => c.add(by)

@kabi
export func div_maybe(a: i64, b: i64, inout acc: i64): i32 ! RayErr {
    if b == 0 {
        throw RayErr.Miss
    }
    acc = a / b
    return 0
}

@kabi
export func checked_div(a: i64, b: i64): i64 ! EngineErr {
    if b == 0 {
        throw EngineErr.DivZero
    }
    return a / b
}

@kabi
export func bump_scalar(inout x: i32, by: i32): i32 {
    x += by
    return x
}
"#;

const LIB_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
const expectedHash = BigInt(process.argv[3]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  const mem = () => new DataView(e.memory.buffer);
  const fails = [];
  const check = (name, cond, extra) => {
    console.log((cond ? 'ok   ' : 'FAIL ') + name + (extra ? ' ' + extra : ''));
    if (!cond) fails.push(name);
  };
  check('kor_abi_hash', BigInt.asUintN(64, e.kor_abi_hash()) === expectedHash);
  const alloc = (n) => Number(e.kor_wasm_alloc(BigInt(n), 8n));
  // KorStr travels as a pointer to the 16-byte {ptr, len} struct.
  const sptr = alloc(16);
  const text = 'hello';
  for (let i = 0; i < text.length; i++) mem().setUint8(sptr + i, text.charCodeAt(i));
  const kptr = alloc(16);
  mem().setBigUint64(kptr, BigInt(sptr), true);
  mem().setBigUint64(kptr + 8, 5n, true);
  check('hit_count KorStr', e.hit_count(BigInt(kptr)) === 5n);
  // RayHit through an out_result pointer, read back with DataView.
  const rptr = alloc(16);
  e.hit_make(7, 2.5, BigInt(rptr));
  const t = mem().getFloat64(rptr, true);
  const n = mem().getInt32(rptr + 8, true);
  check('hit_make DataView', t === 2.5 && n === 7, `t=${t} n=${n}`);
  e.hit_bump(BigInt(rptr), 3);
  check('hit_bump', mem().getInt32(rptr + 8, true) === 10);
  // Scalar inout writeback.
  const xptr = alloc(8);
  mem().setInt32(xptr, 10, true);
  const bumped = e.bump_scalar(BigInt(xptr), 32);
  check('bump_scalar inout', bumped === 42 && mem().getInt32(xptr, true) === 42);
  // Fallible checked_div: status + out slots.
  const optr = alloc(8);
  const eptr = alloc(8);
  mem().setInt32(eptr, -7, true);
  const st = e.checked_div(84n, 2n, BigInt(optr), BigInt(eptr));
  check('checked_div ok', st === 0 && mem().getBigInt64(optr, true) === 42n);
  mem().setInt32(eptr, -7, true);
  const st2 = e.checked_div(10n, 0n, BigInt(optr), BigInt(eptr));
  check('checked_div err', st2 !== 0 && mem().getInt32(eptr, true) === 1);
  // Counter handle lifecycle incl. destroy.
  const cptr = e.counter_new(40n, 2n);
  check('counter_new nonnull', cptr !== 0n);
  check('counter_add', e.counter_add(cptr, 2n) === 42n);
  e.Counter_destroy(cptr);
  check('Counter_destroy ran', true);
  if (fails.length) { console.log('FAILURES:', fails.join(',')); process.exit(1); }
  console.log('ALL_OK');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"##;

const SIMD_KERNEL: &str = r#"@profile(.native)
module main

import sys.simd { Simd }

func main(): i32 ! Alloc {
    let a = Simd<i32, 4>.splat(10)
    let b = Simd<i32, 4>.splat(3)
    let c = (a + b) * (a - b)
    if c.extract(0) != 91 {
        return -1
    }
    let mask = a.cmpGt(b)
    let sel = mask.select(Simd<i32, 4>.splat(111), Simd<i32, 4>.splat(222))
    if sel.extract(2) != 111 {
        return -6
    }
    let rep = Simd<i32, 4>.splat(7).replace(2, 42)
    if rep.reduceMax() != 42 {
        return -10
    }
    let f = Simd<f32, 4>.splat(1.5) + Simd<f32, 4>.splat(2.5)
    if f.extract(1) != 4.0 {
        return -12
    }
    let sh = a.shuffle4(b, 1, 2, 0, 3)
    if sh.extract(0) != 10 {
        return -13
    }
    return 42
}
"#;

const MAIN42: &str = r#"@profile(.native)
module main

func sumTo(n: i32): i32 {
    let acc: i32 = 0
    let i: i32 = 1
    while i <= n {
        acc += i
        i += 1
    }
    return acc
}

func pick(x: i32): i32 {
    if x > 10 {
        return 100
    }
    return 7
}

func main(): i32 ! Alloc {
    let s = sumTo(8)
    if s != 36 {
        return -1
    }
    if pick(42) != 100 {
        return -2
    }
    if pick(3) != 7 {
        return -3
    }
    let a: i64 = 84
    let b: i64 = 2
    if a / b != 42 {
        return -4
    }
    return 42
}
"#;

const REJECT_SRC: &str = r#"@profile(.native)
module main

export raw @trust_effects(Fs.Read) extern "C" func kor_rt_fs_list_dir(
    pathPtr: u8 ro*,
    pathLen: usize,
    outPtr: u8 ro*,
    outCap: usize
): i64 ! Fs

func main(): i32 ! Alloc + Fs {
    let n: i64 = raw {
        kor_rt_fs_list_dir(ptrNull<u8>(), 0, ptrNull<u8>(), 0)
    }
    if n < 0 {
        return 3
    }
    return 42
}
"#;

const MAIN_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main() =', got); process.exit(1); }
  console.log('ok main() === 42');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"##;

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn wasm32_kabi_library_runs_live_in_node_with_dataview() {
    if !node_available() {
        return;
    }
    let dir = project_dir("kabi-library");
    let entry = dir.join("samplelib.kr");
    write(&entry, SAMPLE_LIB);
    // Expected ABI hash from the bind model (single source of truth).
    let abi_json = dir.join("sample.kabi.json");
    let (code, out, err) = run_kor(
        &[
            "bind",
            entry.to_str().unwrap(),
            "--abi-out",
            abi_json.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(code, 0, "kor bind failed: {out} {err}");
    let abi_text = std::fs::read_to_string(&abi_json).unwrap();
    let abi: serde_json::Value = serde_json::from_str(&abi_text).unwrap();
    let hash = abi
        .get("abiHash")
        .and_then(serde_json::Value::as_str)
        .unwrap()
        .to_string();
    let wasm = dir.join("samplelib.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            "--lib",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(
        code, 0,
        "kor build --target wasm32 --lib failed: {out} {err}"
    );
    let driver = dir.join("driver.js");
    write(&driver, LIB_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[wasm.to_str().unwrap(), &hash]);
    assert_eq!(code, 0, "node driver failed: {out} {err}");
    assert!(
        out.contains("ALL_OK"),
        "driver output missing ALL_OK: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_simd128_v128_kernel_runs_live_in_node() {
    if !node_available() {
        return;
    }
    let dir = project_dir("simd-kernel");
    let entry = dir.join("simd.kr");
    write(&entry, SIMD_KERNEL);
    let wasm = dir.join("simd.wasm");
    // The kor1 worker resolves `sys.simd` against the kor1 workspace, so
    // the build runs from the repo root (entry/output stay absolute).
    let root = kor1_root();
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
    assert_eq!(
        code, 0,
        "kor build --target wasm32 (simd) failed: {out} {err}"
    );
    let bytes = std::fs::read(&wasm).unwrap();
    assert!(
        bytes.windows(2).any(|w| w[0] == 0xfd),
        "module contains no 0xFD-prefixed SIMD instruction"
    );
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[wasm.to_str().unwrap()]);
    assert_eq!(code, 0, "node SIMD kernel failed: {out} {err}");
    assert!(out.contains("ok main() === 42"), "unexpected output: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_binary_main_and_deterministic_sha256() {
    if !node_available() {
        return;
    }
    let dir = project_dir("binary-main");
    let entry = dir.join("main42.kr");
    write(&entry, MAIN42);
    let first = dir.join("main42-a.wasm");
    let second = dir.join("main42-b.wasm");
    for output in [&first, &second] {
        let (code, out, err) = run_kor(
            &[
                "build",
                "--target",
                "wasm32",
                entry.to_str().unwrap(),
                "-o",
                output.to_str().unwrap(),
            ],
            &dir,
        );
        assert_eq!(code, 0, "kor build --target wasm32 failed: {out} {err}");
    }
    let bytes_a = std::fs::read(&first).unwrap();
    let bytes_b = std::fs::read(&second).unwrap();
    assert_eq!(
        sha256_hex(&bytes_a),
        sha256_hex(&bytes_b),
        "wasm32 output is not deterministic"
    );
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let (code, out, err) = run_node(&driver, &[first.to_str().unwrap()]);
    assert_eq!(code, 0, "node binary main failed: {out} {err}");
    assert!(out.contains("ok main() === 42"), "unexpected output: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_rejects_unsupported_native_os_import_cleanly() {
    if !node_available() {
        return;
    }
    let dir = project_dir("reject-os");
    let entry = dir.join("reject.kr");
    write(&entry, REJECT_SRC);
    let wasm = dir.join("reject.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_ne!(code, 0, "build unexpectedly succeeded: {out} {err}");
    assert!(
        err.contains("unsupported") && err.contains("kor_rt_fs_list_dir"),
        "stderr must name the unsupported symbol: {out} {err}"
    );
    assert!(!wasm.exists(), "no wasm output may be written on rejection");
    let _ = std::fs::remove_dir_all(&dir);
}
