#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 60 (v0.1.5): effects-module split, audited runtime trust table,
//! exact-width unary bitnot + meta-const switch, writable slice mutPtr and
//! `: never` CFG joins, eprintln newline, blake3 bounds trap, and causal-chain
//! attenuation checks.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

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

/// Builds (once) a Stage-1 kor1 worker from the committed seed and current
/// `kor1/` sources.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v015-{}", std::process::id());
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
        .join(format!("kor-e2e-v015-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture(name: &str) -> PathBuf {
    let path = kor1_root()
        .join("tests/conformance/0.0.4/positive")
        .join(name)
        .join("main.kr");
    assert!(path.is_file(), "missing fixture {}", path.display());
    path
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = Command::new(kor())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", build_kor1_stage1())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .env_remove("KOR1_JOBS")
        .env_remove("KOR_RELEASE")
        .output()
        .expect("spawn kor");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = Command::new(build_kor1_stage1())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .env_remove("KOR1_JOBS")
        .env_remove("KOR_RELEASE")
        .output()
        .expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn emit_to(src: &Path, kbc: &Path, cwd: &Path) -> Vec<u8> {
    let src_s = src.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["emit", &src_s, "-o", &kbc_s], cwd);
    assert_eq!(code, 0, "emit {} failed: {stdout} {stderr}", src.display());
    std::fs::read(kbc).expect("read emitted kbc")
}

fn build_kbc_exe(kbc: &Path, exe: &Path, cwd: &Path) {
    let kbc_s = kbc.to_string_lossy().into_owned();
    let exe_s = exe.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], cwd);
    assert_eq!(code, 0, "ir build failed: {stdout} {stderr}");
}

fn run_exe_output(exe: &Path, cwd: &Path) -> std::process::Output {
    Command::new(exe)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run built executable")
}

fn run_native_fixture(name: &str, dir: &Path) -> std::process::Output {
    let root = kor1_root();
    let src = fixture(name);
    let kbc = dir.join(format!("{name}.kbc"));
    let bytes = emit_to(&src, &kbc, &root);
    assert!(!bytes.is_empty(), "{name}: empty KBC3 emit");
    let exe = dir.join(format!("{name}.exe"));
    build_kbc_exe(&kbc, &exe, &root);
    let out = run_exe_output(&exe, &root);
    assert_eq!(
        out.status.code(),
        Some(42),
        "{name}: native run mismatch: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

const MAIN_DRIVER_JS: &str = r#"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main() =', got); process.exit(1); }
  console.log('ok main() === 42');
})().catch((err) => { console.log('ERR', err.message); process.exit(2); });
"#;

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn run_wasm_fixture(name: &str, dir: &Path) {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let src = fixture(name);
    let wasm = dir.join(format!("{name}.wasm"));
    let src_s = src.to_string_lossy().into_owned();
    let wasm_s = wasm.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(
        &["build", "--target", "wasm32", &src_s, "-o", &wasm_s],
        &root,
    );
    assert_eq!(code, 0, "{name}: wasm32 build failed: {stdout} {stderr}");
    let driver = dir.join("driver.js");
    std::fs::write(&driver, MAIN_DRIVER_JS).unwrap();
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("spawn node");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{name}: node wasm32 failed: {text}"
    );
    assert!(
        text.contains("ok main() === 42"),
        "{name}: unexpected wasm32 output: {text}"
    );
}

fn compile_source(dir: &Path, tag: &str, source: &str) -> std::process::Output {
    let root = kor1_root();
    let sub = dir.join(tag);
    std::fs::create_dir_all(&sub).unwrap();
    let src = sub.join("main.kr");
    std::fs::write(&src, source).unwrap();
    let kbc = sub.join("main.kbc");
    let bytes = emit_to(&src, &kbc, &root);
    assert!(!bytes.is_empty(), "{tag}: empty emit");
    let exe = sub.join("main.exe");
    build_kbc_exe(&kbc, &exe, &root);
    run_exe_output(&exe, &root)
}

#[test]
fn meta_const_switch_and_unary_bitnot_bit_exact_native_and_wasm32() {
    let dir = stage_root("meta-bitnot");
    let root = kor1_root();
    let name = "meta_const_switch_and_unary_bitnot_native_wasm";
    let src = fixture(name);
    let bytes_a = emit_to(&src, &dir.join("a.kbc"), &root);
    let bytes_b = emit_to(&src, &dir.join("b.kbc"), &root);
    assert_eq!(
        bytes_a, bytes_b,
        "v0.1.5 native KBC3 emit is not deterministic"
    );
    let out = run_native_fixture(name, &dir);
    assert_eq!(out.status.code(), Some(42));
    run_wasm_fixture(name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rt_eprintln_newline_and_blake3_bounds_trap_verified() {
    let dir = stage_root("rt-hygiene");
    let eprintln_src = r#"module main

import sys.rt { Str, eprintln }

export func main(): i32 uses { Io.Console } {
    eprintln("v015-err")
    return 42
}
"#;
    let out = compile_source(&dir, "eprintln", eprintln_src);
    assert_eq!(
        out.status.code(),
        Some(42),
        "eprintln program failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "v015-err\n",
        "eprintln(msg) must terminate stderr output with a newline"
    );
    let bounds_src = r#"module main

import std.hash.blake3 { blake3Digest }

export func main(): i32 {
    let data: u8[4] = [1; 4]
    let out: u8[31] = [0; 31]
    blake3Digest(data.asSlice(), inout out[0..31])
    return 42
}
"#;
    let trapped = compile_source(&dir, "blake3-bounds", bounds_src);
    let stderr = String::from_utf8_lossy(&trapped.stderr);
    assert_eq!(
        trapped.status.code(),
        Some(101),
        "blake3Digest short output must trap; stderr={stderr}"
    );
    assert!(
        stderr.contains("kor panic[T3]"),
        "blake3Digest bounds trap must report T3 bounds; stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn effects_with_strip_causal_chain_skips_attenuated_edge() {
    let dir = stage_root("effects-strip-chain");
    let root = kor1_root();
    let chain_src = r#"module main

import std.fs { DirReadOnly }

func fsLeaf(): i32 uses { Fs.Read } {
    return 1
}

func fsMiddle(): i32 uses { Fs.Read } {
    return fsLeaf()
}

func fsOther(): i32 uses { Fs.Read } {
    return fsMiddle()
}

export func broker(inout ro: DirReadOnly): i32 forbids { Blocking } {
    let v = fsOther()
    with fs = ro {
        const _a = fsMiddle()
    }
    return v
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;
    let sub = dir.join("chain");
    std::fs::create_dir_all(&sub).unwrap();
    let chain_src_path = sub.join("main.kr");
    std::fs::write(&chain_src_path, chain_src).unwrap();
    let (code, stdout, stderr) = run_worker(
        &["check", "--pretty", &chain_src_path.to_string_lossy()],
        &root,
    );
    assert_eq!(
        code, 1,
        "attenuated causal chain must reject: {stdout} {stderr}"
    );
    let text = format!("{stdout}{stderr}");
    assert!(text.contains("E0274"), "expected E0274: {text}");
    assert!(
        text.contains("fsOther"),
        "causal chain traversed the attenuated `with` edge instead of fsOther: {text}"
    );

    let legacy_src = r#"module main

func legacyClockRand(): i32 uses { Clock, Rand } {
    return 42
}

export func probe(): i32 forbids { Nondeterministic } {
    return legacyClockRand()
}

func main(): i32 uses { Alloc.Heap } {
    return 0
}
"#;
    let sub2 = dir.join("legacy");
    std::fs::create_dir_all(&sub2).unwrap();
    let legacy_path = sub2.join("main.kr");
    std::fs::write(&legacy_path, legacy_src).unwrap();
    let (code2, stdout2, stderr2) = run_worker(
        &["check", "--pretty", &legacy_path.to_string_lossy()],
        &root,
    );
    assert_eq!(
        code2, 1,
        "legacy Clock+Rand must be mapped to v2: {stdout2} {stderr2}"
    );
    let text2 = format!("{stdout2}{stderr2}");
    assert!(text2.contains("E0274"), "expected legacy E0274: {text2}");
    assert!(
        text2.contains("Clock"),
        "legacy uses {{ Clock }} collision fix must infer Clock: {text2}"
    );
    let _ = run_native_fixture("effects_legacy_clock_rand_and_with_strip_chain", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

fn collect_kr_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "kr") {
            out.push(path);
        }
    }
}

fn decl_block(source: &str, symbol: &str) -> String {
    let needle = format!("func {symbol}(");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("missing extern {symbol}"));
    let close = source[start..]
        .find(')')
        .map(|offset| start + offset)
        .unwrap_or_else(|| panic!("unclosed extern {symbol}"));
    source[start..=close].to_string()
}

#[test]
fn no_sys_rt_backdoor_zero_untrusted_rt_extern_and_modular_effects() {
    let root = kor1_root();
    let effects_dir = root.join("kor1/sema/effects");
    for name in ["mask.kr", "capture.kr", "graph.kr", "gates.kr"] {
        let path = effects_dir.join(name);
        assert!(
            path.is_file(),
            "missing modular effects file {}",
            path.display()
        );
        let lines = std::fs::read_to_string(&path).unwrap().lines().count();
        assert!(
            lines < 700,
            "{} has {lines} lines (must stay under 700)",
            path.display()
        );
    }
    let facade = root.join("kor1/sema/effects.kr");
    assert!(facade.is_file(), "missing effects facade");
    assert!(
        std::fs::read_to_string(&facade).unwrap().lines().count() < 700,
        "effects facade must be thin"
    );

    let mut sema_files = Vec::new();
    collect_kr_files(&root.join("kor1/sema"), &mut sema_files);
    assert!(!sema_files.is_empty(), "no semi files found");
    for path in &sema_files {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(
            !text.contains("sys.rt"),
            "{} still contains a sys.rt special case",
            path.display()
        );
    }

    let rt_path = root.join("kor1/sys/rt.kr");
    let rt = std::fs::read_to_string(&rt_path).unwrap();
    let mut extern_count = 0usize;
    for line in rt.lines() {
        if line.contains("extern \"C\"") {
            extern_count += 1;
            assert!(
                line.contains("@trust_effects("),
                "bare extern declaration without @trust_effects: {line}"
            );
        }
    }
    assert_eq!(
        extern_count, 0,
        "Sprint 68 moved the runtime extern table into sys.pal*; sys.rt is a pure facade"
    );
    assert!(
        !rt.contains("extern \"C\""),
        "rt.kr must contain zero extern declarations"
    );
    assert!(
        rt.contains("import sys.pal")
            && rt.contains("import rt.context")
            && rt.contains("import rt.panic"),
        "sys.rt must be a thin facade over sys.pal + rt.*"
    );

    let writable: [(&str, &str, &str); 5] = [
        ("kor_rt_fs_list_dir", "outPtr: u8*", "outPtr: u8 ro*"),
        ("kor_rt_env_get", "outPtr: u8*", "outPtr: u8 ro*"),
        ("kor_rt_argv_copy", "dst: u8*", "dst: u8 ro*"),
        ("kor_rt_cwd", "outPtr: u8*", "outPtr: u8 ro*"),
        ("kor_rt_stdin_read", "ptr: u8*", "ptr: u8 ro*"),
    ];
    for (symbol, want, old) in writable {
        let block = decl_block(&rt, symbol);
        assert!(
            block.contains(want),
            "{symbol} must accept a writable FFI target: {block}"
        );
        assert!(
            !block.contains(old),
            "{symbol} still declares read-only target: {block}"
        );
    }
    assert!(
        rt.contains("export func kor_rt_sleep_ms(ms: u64)"),
        "kor_rt_sleep_ms facade must remain available"
    );
    assert!(
        rt.contains("export func kor_rt_trap_at("),
        "kor_rt_trap_at facade must remain available"
    );
    assert!(rt.contains(": never"), "kor_rt_trap_at must return never");
    for removed in [
        "kor_rt_memset",
        "kor_rt_memmove",
        "kor_rt_blake3",
        "kor_rt_str_dup",
        "kor_rt_diag_capture_new",
        "kor_rt_diag_capture_free",
        "kor_rt_diag_capture_count",
        "kor_rt_diag_capture_slot",
    ] {
        assert!(
            !rt.contains(removed),
            "sys.rt must no longer declare {removed}"
        );
    }
    let blake3_src = std::fs::read_to_string(root.join("kor1/std/hash/blake3.kr"))
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        blake3_src.contains("export realm Blake3Realm = allow {}")
            && blake3_src
                .contains("realm Blake3Realm\npure func blake3Digest(data: u8[], inout out: u8[])"),
        "blake3Digest must be pure KOR under fail-closed Blake3Realm"
    );
    assert!(
        blake3_src.contains("BLAKE3_DIGEST_LEN"),
        "blake3Digest bounds check constant is missing"
    );
    let blake3_code = blake3_src
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !blake3_code.contains("extern \"C\"") && !blake3_code.contains("kor_rt_"),
        "std.hash.blake3 must not use FFI"
    );
    assert!(
        !blake3_src.contains("List<") && !blake3_src.contains("HeapAlloc"),
        "std.hash.blake3 must not allocate on the heap"
    );
    assert!(
        rt.contains("envCopy(name: Str, inout out: u8[])"),
        "envCopy must take an inout output slice"
    );
    assert!(
        rt.contains("tryEnvCopy(name, inout out)"),
        "envCopy must delegate to the PAL envRead path (empty buffers \
         surface as BufferTooSmall -> -2 via the PalErr channel)"
    );
}
