#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 64 (v0.1.9): compiler dogfooding of Wave-1 collections and
//! RFC-0005 features (`FlatMap`/`FrozenMap`, `SmallList`/`FixedList`,
//! `Deque`, named/default args, partial receivers, and method-form
//! `yield inout` accessors) across the self-host compiler, plus the
//! gen76 nested-receiver and partial-receiver regression locks.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use kor_kir::{Omega, decode_kbc, verify_module};
use sha2::{Digest, Sha256};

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
        assert!(status.success(), "failed to build kor-kir-capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 worker from the committed seed and the
/// current `kor1/` tree.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let suffix = std::env::consts::EXE_SUFFIX;
        let tag = format!("kor-e2e-v019-{}", std::process::id());
        let exe = std::env::temp_dir().join(format!("{tag}{suffix}"));
        let seed_exe = std::env::temp_dir().join(format!("{tag}-seed{suffix}"));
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
        .join(format!("kor-e2e-v019-{label}-{}", std::process::id()));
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

fn positive_fixture(name: &str) -> PathBuf {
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

fn run_worker_with_jobs(args: &[&str], cwd: &Path, jobs: Option<&str>) -> (i32, String, String) {
    let mut command = Command::new(build_kor1_stage1());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .env_remove("KOR_RELEASE");
    if let Some(jobs) = jobs {
        command.env("KOR1_JOBS", jobs);
    } else {
        command.env_remove("KOR1_JOBS");
    }
    let out = command.output().expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker(args: &[&str], cwd: &Path) -> (i32, String, String) {
    run_worker_with_jobs(args, cwd, None)
}

fn emit_to(src: &Path, kbc: &Path, cwd: &Path) -> Vec<u8> {
    let src_s = src.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["emit", &src_s, "-o", &kbc_s], cwd);
    assert_eq!(code, 0, "emit {} failed: {stdout} {stderr}", src.display());
    std::fs::read(kbc).expect("read emitted KBC3")
}

fn decode_verified(bytes: &[u8]) -> Omega {
    let decoded = decode_kbc(bytes).expect("decode emitted KBC3");
    verify_module(&decoded.omega, decoded.allowed_cap_mask).expect("verify emitted KBC3");
    decoded.omega
}

/// Emits the self-host compiler once with `KOR1_JOBS=auto`; shared by the
/// node-count and determinism assertions.
fn compiler_kbc_bytes() -> &'static [u8] {
    static ONCE: OnceLock<Vec<u8>> = OnceLock::new();
    ONCE.get_or_init(|| {
        let root = kor1_root();
        let dir = stage_root("compiler-emit");
        let kbc = dir.join("kor1-auto.kbc");
        let kbc_s = kbc.to_string_lossy().into_owned();
        let (code, stdout, stderr) =
            run_worker_with_jobs(&["emit", "kor1/main.kr", "-o", &kbc_s], &root, Some("auto"));
        assert_eq!(
            code, 0,
            "emit kor1/main.kr with KOR1_JOBS=auto failed: {stdout}\n{stderr}"
        );
        let bytes = std::fs::read(&kbc).expect("read emitted compiler KBC3");
        let _ = std::fs::remove_dir_all(&dir);
        bytes
    })
}

fn build_kbc_exe(kbc: &Path, exe: &Path, cwd: &Path) {
    let kbc_s = kbc.to_string_lossy().into_owned();
    let exe_s = exe.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], cwd);
    assert_eq!(code, 0, "ir build failed: {stdout} {stderr}");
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

fn run_native_source(label: &str, dir: &Path, source: &str) -> Vec<u8> {
    let root = kor1_root();
    let sub = dir.join(label);
    let src = sub.join("main.kr");
    write(&src, source);
    let kbc = sub.join("main.kbc");
    let bytes = emit_to(&src, &kbc, &root);
    let _omega = decode_verified(&bytes);
    let exe = sub.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    build_kbc_exe(&kbc, &exe, &root);
    let run = Command::new(&exe)
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("run native executable");
    assert_eq!(
        run.status.code(),
        Some(42),
        "{label}: native run expected 42: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    bytes
}

fn run_wasm_source(label: &str, dir: &Path, source: &str) {
    if !node_available() {
        eprintln!("skipping wasm32 node run for {label}: node not available");
        return;
    }
    let root = kor1_root();
    let sub = dir.join(label);
    let src = sub.join("main.kr");
    write(&src, source);
    let wasm = sub.join("main.wasm");
    let src_s = src.to_string_lossy().into_owned();
    let wasm_s = wasm.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(
        &["build", "--target", "wasm32", &src_s, "-o", &wasm_s],
        &root,
    );
    assert_eq!(code, 0, "{label}: wasm32 build failed: {stdout} {stderr}");
    let driver = sub.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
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
        "{label}: node wasm32 failed: {text}"
    );
    assert!(
        text.contains("ok main() === 42"),
        "{label}: unexpected wasm32 output: {text}"
    );
}

fn run_fixture_roundtrip(name: &str, dir: &Path) {
    let root = kor1_root();
    let src = positive_fixture(name);
    let kbc = dir.join(format!("{name}.kbc"));
    let bytes = emit_to(&src, &kbc, &root);
    let _omega = decode_verified(&bytes);
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    build_kbc_exe(&kbc, &exe, &root);
    let run = Command::new(&exe)
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("run fixture executable");
    assert_eq!(
        run.status.code(),
        Some(42),
        "{name}: native run mismatch: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    if !node_available() {
        return;
    }
    let wasm = dir.join(format!("{name}.wasm"));
    let src_s = src.to_string_lossy().into_owned();
    let wasm_s = wasm.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(
        &["build", "--target", "wasm32", &src_s, "-o", &wasm_s],
        &root,
    );
    assert_eq!(code, 0, "{name}: wasm32 build failed: {stdout} {stderr}");
    let driver = dir.join("driver.js");
    write(&driver, MAIN_DRIVER_JS);
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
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

fn manifest_value(manifest: &str, key: &str) -> String {
    manifest
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once('=')?;
            if name.trim() == key {
                Some(value.trim().trim_matches('"').to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing {key} in seed/MANIFEST.toml"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02X}")).collect()
}

#[test]
fn kor1_actively_dogfoods_wave1_collections_and_rfc0005_features() {
    let root = kor1_root();
    let model = std::fs::read_to_string(root.join("kor1/sema/model.kr")).unwrap();
    assert!(model.contains("modBySym: FlatMap<u32, u32>"));
    assert!(model.contains("fxNameFirst: FrozenMap<u32, u32>"));
    assert!(model.contains("fxExternFirst: FrozenMap<u32, u32>"));
    assert!(model.contains(".withCapacity(cap: 64)"));
    assert!(model.contains(".withCapacity()"));
    assert!(model.contains("inout (fxNameFirst, fxExternFirst) in (items) func indexFxSymbols"));
    assert!(
        model
            .contains("inout (fxEdgeFrom, fxEdgeTo, fxEdgeLabel) in (fxNlPos) func recordCallEdge")
    );
    assert!(
        model.contains("entryOrInsertMut("),
        "SemaProgram symbol indexing must use the yield-inout accessor"
    );

    let graph = std::fs::read_to_string(root.join("kor1/sema/effects/graph.kr")).unwrap();
    assert!(graph.contains("import std.deque { heapDeque, heapDequeWithCapacity }"));
    assert!(graph.contains("heapDequeWithCapacity<u32>(cap)"));
    assert!(graph.contains("outStart.atMut("));
    assert!(graph.contains("inStart.atMut("));
    assert!(graph.contains("queue.pushBack("));
    assert!(graph.contains("queue.popFront()"));

    let capture = std::fs::read_to_string(root.join("kor1/sema/effects/capture.kr")).unwrap();
    assert!(capture.contains("SmallList<u32, 32>.new()"));
    assert!(capture.contains("stack.pushSmall("));
    let gates = std::fs::read_to_string(root.join("kor1/sema/effects/gates.kr")).unwrap();
    assert!(gates.contains("SmallList<u32, 32>.new()"));
    let mask = std::fs::read_to_string(root.join("kor1/sema/effects/mask.kr")).unwrap();
    assert!(mask.contains("FixedList<u8, 24>.new()"));
    assert!(mask.contains("digits.fxPush("));

    let mono = std::fs::read_to_string(root.join("kor1/kir/mono.kr")).unwrap();
    assert!(mono.contains("import std.list { List, SmallList }"));
    assert!(mono.contains("SmallList<TyId, 8>.new()"));
    assert!(mono.contains("params.pushSmall("));
    assert!(mono.contains("newArgs.pushSmall("));
    assert!(mono.contains("args.pushSmall("));
    assert!(mono.contains("typeIndex: FlatMap<u64, u32>"));
    assert!(mono.contains("methodIndex: FlatMap<u64, u32>"));
    assert!(mono.contains("kirTypeIndex: FlatMap<u32, u32>"));
    let ctrl_derive = std::fs::read_to_string(root.join("kor1/kir/ctrl_derive.kr")).unwrap();
    assert!(ctrl_derive.contains("SmallList<u32, 8>"));
    let interner = std::fs::read_to_string(root.join("kor1/std/interner.kr")).unwrap();
    assert!(interner.contains("FlatMap<u64, u32>"));
    assert!(interner.contains("withCapacity(cap: 64)"));
    let flat = std::fs::read_to_string(root.join("kor1/std/flat_map.kr")).unwrap();
    assert!(flat.contains("withCapacity(cap: usize = 16)"));
    assert!(flat.contains("entryOrInsertMut(key: K, defaultVal: V): yield inout V"));

    for name in [
        "yield_inout_nested_field_receiver",
        "partial_receiver_field_method_call",
    ] {
        let path = positive_fixture(name);
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(source.lines().count() <= 2000, "{name} exceeds 2000 lines");
        assert!(
            !source.contains("// Sprint "),
            "{name} has archaeology comments"
        );
    }

    let selftest = Command::new(build_kor1_stage1())
        .current_dir(&root)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .output()
        .expect("spawn dogfooded kor1 selftest");
    let selftest_out = String::from_utf8_lossy(&selftest.stdout);
    let selftest_err = String::from_utf8_lossy(&selftest.stderr);
    assert_eq!(
        selftest.status.code(),
        Some(42),
        "dogfooded compiler selftest failed (partial-receiver CST invariants must stay green): {selftest_out}\n{selftest_err}"
    );
    assert!(
        selftest_out.contains("KOR1_SELFTEST_OK"),
        "dogfooded compiler selftest missing OK line: {selftest_out}\n{selftest_err}"
    );

    let bytes = compiler_kbc_bytes();
    let omega = decode_verified(bytes);
    assert!(
        omega.nodes.len() >= 700_000,
        "dogfooded compiler KBC must cover 700k+ nodes, got {}",
        omega.nodes.len()
    );
    assert!(
        omega.regions.len() >= 130_000,
        "dogfooded compiler KBC shrank unexpectedly: regions={}",
        omega.regions.len()
    );
    assert!(
        omega.lambdas.len() >= 3_200,
        "dogfooded compiler KBC shrank unexpectedly: lambdas={}",
        omega.lambdas.len()
    );
}

const FLAGSHIP_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  for (const name of ['sim_create', 'sim_destroy', 'sim_step', 'sim_render_buf_ptr', 'sim_count', 'sim_checksum']) {
    if (typeof e[name] !== 'function') throw new Error('missing export ' + name);
  }
  const handle = e.sim_create(42n, 256);
  if (handle === 0n || handle === 0) throw new Error('sim_create returned ' + handle);
  const init = e.sim_count(handle);
  if (init !== 256) throw new Error('sim_count returned ' + init);
  const ptr = Number(e.sim_render_buf_ptr(handle));
  if (!Number.isSafeInteger(ptr) || ptr <= 0) throw new Error('bad ptr ' + ptr);
  if (ptr + 256 * 16 > e.memory.buffer.byteLength) throw new Error('ptr outside memory');
  const view = new Float32Array(e.memory.buffer, ptr, 256 * 4);
  for (let step = 0; step < 120; step++) e.sim_step(handle, 0.015625, 0.75, 0.25, 1);
  let finite = true;
  let bounds = true;
  for (let i = 0; i < 256; i++) {
    const x = view[i * 4];
    const y = view[i * 4 + 1];
    const vx = view[i * 4 + 2];
    const vy = view[i * 4 + 3];
    if (![x, y, vx, vy].every(Number.isFinite)) finite = false;
    if (x < 0 || x > 1 || y < 0 || y > 1) bounds = false;
  }
  const checksum = BigInt.asUintN(64, e.sim_checksum(handle)).toString(16).padStart(16, '0');
  const count = e.sim_count(handle);
  e.sim_destroy(handle);
  console.log(JSON.stringify({
    init,
    count,
    ptr,
    checksum,
    finite,
    bounds,
    words: view.length,
  }));
})().catch((error) => {
  console.error(error && error.stack ? error.stack : String(error));
  process.exit(1);
});
"##;

#[test]
fn dogfooded_gen76_compiles_flagship_wasm_bit_exact() {
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_main = root.join("examples/flagship_sim/sim_main.kr");
    assert!(sim.is_file(), "missing {}", sim.display());
    assert!(sim_main.is_file(), "missing {}", sim_main.display());

    let (code, native_out, native_err) = run_kor(&["run", sim_main.to_str().unwrap()], &root);
    assert_eq!(
        code, 0,
        "native flagship run failed: {native_out}\n{native_err}"
    );
    assert!(
        native_out.contains("result = 42"),
        "native flagship main must return 42: {native_out}"
    );
    let native_checksum = native_out
        .lines()
        .find_map(|line| line.trim().strip_prefix("checksum="))
        .unwrap_or_else(|| panic!("missing native checksum line: {native_out}"))
        .trim()
        .to_ascii_lowercase();
    assert_eq!(
        native_checksum, "e19ce048578431aa",
        "flagship native checksum drifted"
    );

    if !node_available() {
        eprintln!("skipping flagship wasm32 node check: node not available");
        return;
    }
    let dir = stage_root("flagship");
    let wasm = dir.join("flagship.wasm");
    let (code, build_out, build_err) = run_kor(
        &[
            "build",
            sim.to_str().unwrap(),
            "--target",
            "wasm32",
            "--lib",
            "-o",
            wasm.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(
        code, 0,
        "wasm32 flagship build failed: {build_out}\n{build_err}"
    );
    assert!(wasm.is_file(), "wasm output missing: {}", wasm.display());
    let wasm_bytes = std::fs::read(&wasm).unwrap();
    assert!(
        wasm_bytes.windows(2).any(|w| w[0] == 0xfd),
        "wasm32 module contains no 0xFD SIMD128 opcode"
    );

    let driver = dir.join("driver.js");
    std::fs::write(&driver, FLAGSHIP_DRIVER_JS).unwrap();
    let node_out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .expect("run node wasm driver");
    assert!(
        node_out.status.success(),
        "node flagship driver failed: {}\n{}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&node_out.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("node driver emitted no JSON: {stdout}"));
    let result: serde_json::Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(result["init"], 256);
    assert_eq!(result["count"], 256);
    assert_eq!(result["words"], 1024);
    assert_eq!(result["finite"], true);
    assert_eq!(result["bounds"], true);
    let ptr = result["ptr"].as_u64().unwrap();
    assert_eq!(ptr % 16, 0, "render buffer must be 16-byte aligned: {ptr}");
    assert_eq!(
        result["checksum"].as_str().unwrap(),
        native_checksum,
        "native and wasm32 Node checksums must match bit-for-bit"
    );
    assert_eq!(result["checksum"].as_str().unwrap(), "e19ce048578431aa");
    let _ = std::fs::remove_dir_all(&dir);
}

const EFFECT_REJECT_SRC: &str = r#"module main

import std.list { List }

export func constrained(): i32 forbids { Unbounded } {
    let xs = List<i32>.new()
    xs.push(1)
    return xs.asSlice()[0]
}

export func main(): i32 uses { Alloc.Heap, Alloc.Frame } {
    return constrained()
}
"#;

#[test]
fn dogfooded_gen76_preserves_effects_hygiene_and_determinism() {
    let root = kor1_root();

    let hygiene = Command::new("python")
        .current_dir(&root)
        .arg(".github/scripts/check_hygiene.py")
        .output()
        .expect("spawn hygiene script");
    let hygiene_text = format!(
        "{}{}",
        String::from_utf8_lossy(&hygiene.stdout),
        String::from_utf8_lossy(&hygiene.stderr)
    );
    assert!(
        hygiene.status.success(),
        "check_hygiene.py failed: {hygiene_text}"
    );
    assert!(
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK files=221 rt_externs=0"),
        "unexpected hygiene output: {hygiene_text}"
    );

    let dir = stage_root("effects-determinism");

    let positive_name = "wave1_collections_yield_inout_and_disjoint_iter";
    let positive_src = positive_fixture(positive_name);
    let positive_s = positive_src.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["check", "--machine", &positive_s], &root);
    assert_eq!(
        code, 0,
        "{positive_name}: dogfooded worker rejected positive fixture: {stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("KOR1_CHECK_OK"),
        "{positive_name}: unexpected check output: {stdout}"
    );

    let reject_src = dir.join("effects_reject/main.kr");
    write(&reject_src, EFFECT_REJECT_SRC);
    let reject_s = reject_src.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["check", "--machine", &reject_s], &root);
    assert_eq!(
        code, 1,
        "forbids {{ Unbounded }} must reject heap List push: {stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("KOR1_DIAG E0274"),
        "expected E0274 diagnostic: {stdout}\n{stderr}"
    );

    let auto = compiler_kbc_bytes();
    let kbc_one = dir.join("kor1-jobs1.kbc");
    let kbc_one_s = kbc_one.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker_with_jobs(
        &["emit", "kor1/main.kr", "-o", &kbc_one_s],
        &root,
        Some("1"),
    );
    assert_eq!(
        code, 0,
        "emit kor1/main.kr with KOR1_JOBS=1 failed: {stdout}\n{stderr}"
    );
    let one = std::fs::read(&kbc_one).expect("read jobs=1 compiler KBC3");
    assert_eq!(
        one.as_slice(),
        auto,
        "KOR1_JOBS=1 and KOR1_JOBS=auto must emit bit-identical compiler KBC3"
    );

    let manifest = std::fs::read_to_string(root.join("seed/MANIFEST.toml")).unwrap();
    let expected_sha = manifest_value(&manifest, "raw_sha256").to_ascii_uppercase();
    let auto_sha = sha256_hex(auto);
    let one_sha = sha256_hex(&one);
    assert_eq!(one_sha, auto_sha, "JOBS=1 and auto SHA-256 diverged");
    assert_eq!(
        auto_sha, expected_sha,
        "dogfooded compiler emit SHA-256 must match seed/MANIFEST.toml"
    );
    let generation: u32 = manifest_value(&manifest, "seed_generation")
        .parse()
        .unwrap();
    assert!(
        generation >= 76,
        "expected gen76-or-later dogfooding seed, got gen {generation}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const DOGFOOD_STRESS_SRC: &str = r#"module main

import std.deque { heapDeque, heapDequeWithCapacity }
import std.flat_map { FlatMap }
import std.frozen_map { FrozenMap }
import std.list { FixedList, SmallList }

export class Cell {
    export v: i32

    export init(v: i32) {
        this.v = v
    }

    export inout func bump(k: i32) {
        this.v += k
    }

    export inout func atV(): yield inout i32 {
        yield inout this.v
    }
}

export class Holder {
    export cell: Cell
    export bias: i32

    export init(v: i32, bias: i32) {
        this.cell = Cell(v)
        this.bias = bias
    }

    export inout(cell) in(bias) func twist(k: i32) {
        this.cell.bump(k + this.bias)
    }
}

func collectFixed(base: i32): i32 {
    let fx = FixedList<i32, 4>.new()
    fx.fxPush(base + 1)
    fx.fxPush(base + 2)
    fx.atMut(1) += 3
    return fx.asSlice()[0] + fx.asSlice()[1]
}

func collectSmall(base: i32): i32 {
    let sl = SmallList<i32, 2>.new()
    sl.pushSmall(base + 1)
    sl.pushSmall(base + 2)
    sl.pushSmall(base + 3)
    sl.atMut(0) += 4
    sl.atMut(2) -= 1
    return sl.asSlice()[0] + sl.asSlice()[1] + sl.asSlice()[2]
}

export func main(): i32 uses { Alloc.Heap, Alloc.Frame } {
    const fxSum = collectFixed(10)
    const smSum = collectSmall(20)
    let d = heapDequeWithCapacity<i32>(4) catch (_) => heapDeque<i32>()
    d.pushBack(1)
    d.pushBack(2)
    d.pushFront(3)
    d.frontMut() += 4
    d.backMut() -= 1
    d.atMut(1) += 5
    const dsum = d.getCopy(0).unwrap() + d.getCopy(1).unwrap() + d.getCopy(2).unwrap()

    let m = FlatMap<u64, i32>.withCapacity(cap: 8)
    const k1: u64 = 11
    const k2: u64 = 22
    const k3: u64 = 33
    m.insert(k1, 5)
    m.entryMut(k1) += 2
    m.entryOrInsertMut(k2, 9) = 4
    m.entryOrInsertMut(k3, 100) += 1
    let fz = FrozenMap<u64, i32>.fromFlatMap(inout m)
    const msum = fz.get(k1).unwrap() + fz.get(k2).unwrap() + fz.get(k3).unwrap()

    let h = Holder(10, 2)
    h.twist(3)
    h.cell.atV() *= 2
    const hsum = h.cell.atV() + h.bias

    if fxSum != 26 { return 1 }
    if smSum != 69 { return 2 }
    if dsum != 14 { return 3 }
    if msum != 112 { return 4 }
    if fz.len() != 3 { return 5 }
    if hsum != 32 { return 6 }
    if h.cell.atV() != 30 { return 7 }
    const p0 = d.popFront()
    if p0 == null || p0.unwrap() != 7 { return 8 }
    return 42
}
"#;

#[test]
fn dogfooded_collections_stress_roundtrip_native_and_wasm32() {
    let dir = stage_root("collections-stress");
    let bytes = run_native_source("mixed-collections", &dir, DOGFOOD_STRESS_SRC);
    assert!(!bytes.is_empty(), "stress native emit produced no KBC3");
    run_wasm_source("mixed-collections", &dir, DOGFOOD_STRESS_SRC);

    run_fixture_roundtrip("yield_inout_nested_field_receiver", &dir);
    run_fixture_roundtrip("partial_receiver_field_method_call", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}
