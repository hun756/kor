#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 63 (v0.1.8): partial place-path borrows, partial receivers,
//! slice-view loans, method-form `yield inout` accessors and Wave-1
//! collection accessors over native and wasm32, plus compile-time
//! rejection and hygiene gates.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use kor_kir::{Omega, decode_kbc, verify_module};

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

/// Builds (once) a Stage-1 kor1 binary from the committed seed and current
/// `kor1/` sources.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v018-{}", std::process::id());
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
        .join(format!("kor-e2e-v018-{label}-{}", std::process::id()));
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

fn compile_fail_fixture(name: &str) -> PathBuf {
    let path = kor1_root()
        .join("tests/conformance/0.0.4/compile_fail")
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

fn decode_verified(bytes: &[u8]) -> Omega {
    let decoded = decode_kbc(bytes).expect("decode emitted KBC3");
    verify_module(&decoded.omega, decoded.allowed_cap_mask).expect("verify emitted KBC3");
    decoded.omega
}

fn build_kbc_exe(kbc: &Path, exe: &Path, cwd: &Path) {
    let kbc_s = kbc.to_string_lossy().into_owned();
    let exe_s = exe.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], cwd);
    assert_eq!(code, 0, "ir build failed: {stdout} {stderr}");
}

fn run_exe(exe: &Path, cwd: &Path) -> std::process::Output {
    Command::new(exe)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run built executable")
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

fn run_native_fixture(name: &str, dir: &Path) -> Omega {
    let root = kor1_root();
    let src = positive_fixture(name);
    let kbc = dir.join(format!("{name}.kbc"));
    let bytes = emit_to(&src, &kbc, &root);
    let omega = decode_verified(&bytes);
    let exe = dir.join(format!("{name}.exe"));
    build_kbc_exe(&kbc, &exe, &root);
    let run = run_exe(&exe, &root);
    assert_eq!(
        run.status.code(),
        Some(42),
        "{name}: native run mismatch: {run:?}"
    );
    omega
}

fn run_wasm_fixture(name: &str, dir: &Path) {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let src = positive_fixture(name);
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

fn emit_deterministic(src: &Path, dir: &Path) -> Vec<u8> {
    let root = kor1_root();
    let a = emit_to(src, &dir.join("det_a.kbc"), &root);
    let b = emit_to(src, &dir.join("det_b.kbc"), &root);
    assert_eq!(a, b, "{} emit is not deterministic", src.display());
    a
}

fn diagnose_codes(stdout: &str, stderr: &str) -> Vec<String> {
    let mut codes: Vec<String> = stdout
        .lines()
        .chain(stderr.lines())
        .filter_map(|line| {
            let rest = line.strip_prefix("KOR1_DIAG ")?;
            rest.split_whitespace().next().map(str::to_string)
        })
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

fn compile_fail_codes(name: &str, dir: &Path) -> Vec<String> {
    let src = compile_fail_fixture(name);
    let text = std::fs::read_to_string(&src).unwrap();
    let sanitized: String = text
        .lines()
        .filter(|line| !line.starts_with("#compile_fail("))
        .collect::<Vec<_>>()
        .join("\n");
    let sub = dir.join(name);
    let main = sub.join("main.kr");
    write(&main, &sanitized);
    let main_s = main.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["check", "--machine", &main_s], &kor1_root());
    assert_eq!(
        code, 1,
        "{name}: expected check failure, got exit {code}: {stdout} {stderr}"
    );
    diagnose_codes(&stdout, &stderr)
}

fn check_source_codes(label: &str, source: &str, dir: &Path) -> Vec<String> {
    let sub = dir.join(label);
    let main = sub.join("main.kr");
    write(&main, source);
    let main_s = main.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["check", "--machine", &main_s], &kor1_root());
    assert_eq!(
        code, 1,
        "{label}: expected check failure, got exit {code}: {stdout} {stderr}"
    );
    diagnose_codes(&stdout, &stderr)
}

fn fixture_line_count(path: &Path) -> usize {
    std::fs::read_to_string(path).unwrap().lines().count()
}

#[test]
fn partial_field_borrow_and_inout_field_bit_exact_native_and_wasm32() {
    let dir = stage_root("partial-borrows");
    let name = "partial_field_borrow_and_inout_field_methods";
    let src = positive_fixture(name);
    let _bytes = emit_deterministic(&src, &dir);
    let _omega = run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);
    let text = std::fs::read_to_string(&src).unwrap();
    assert!(text.contains("inout(pos) in(vel)"));
    assert!(text.contains("inout(pos) func addFrom(inout src: i32)"));
    assert!(text.contains("bumpPair(inout b.pos, inout b.vel)"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn yield_inout_accessors_and_epilogue_bit_exact_native_and_wasm32() {
    let dir = stage_root("yield-accessors");
    let yield_name = "yield_inout_accessor_and_epilogue_invariant";
    let _ = emit_deterministic(&positive_fixture(yield_name), &dir);
    let omega = run_native_fixture(yield_name, &dir);
    run_wasm_fixture(yield_name, &dir);
    let yield_src = std::fs::read_to_string(positive_fixture(yield_name)).unwrap();
    assert!(yield_src.contains("yield inout i32"));
    assert!(yield_src.contains("this.writes += 1"));
    assert!(yield_src.contains("failWrite(inout b.atMut(1)) catch"));
    assert!(!omega.nodes.is_empty());

    let wave_name = "wave1_collections_yield_inout_and_disjoint_iter";
    let _ = emit_deterministic(&positive_fixture(wave_name), &dir);
    let _wave_omega = run_native_fixture(wave_name, &dir);
    run_wasm_fixture(wave_name, &dir);
    let wave_src = std::fs::read_to_string(positive_fixture(wave_name)).unwrap();
    for needle in [
        "xs.atMut(0) = 5",
        "d.frontMut() += 1",
        "d.backMut() += 2",
        "d.atMut(1) = 21",
        "m.entryMut(k1) += 5",
        "m.entryOrInsertMut(k2, 7) = 20",
        "sm.slotMut(a) += 5",
    ] {
        assert!(wave_src.contains(needle), "wave1 fixture missing {needle}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const CLEAR_LIVE_LOAN_SRC: &str = r#"module main
import std.list { List }
func consume(s: i32[]): i32 => s[0]
func main(): i32 uses { Alloc.Heap } {
    let xs = List<i32>.withCapacity(2)
    defer { (move xs).free() }
    xs.push(1)
    let s = xs.asSlice()
    xs.clear()
    return consume(s)
}
"#;

const FILLBYTES_UB_SRC: &str = r#"module main
import std.list { List }
class Owned {
    v: i32
    export init(v: i32) { this.v = v }
    destroy { this.v += 1 }
}
func main(): i32 {
    let xs: List<Owned> = List<Owned>.withCapacity(1)
    xs.fillBytes(1, 0)
    return 42
}
"#;

#[test]
fn as_slice_loan_uaf_and_escape_rejected_compile_time() {
    let dir = stage_root("loans-rejected");
    let slice_name = "slice_view_loan_last_use_and_reborrow";
    let _ = emit_deterministic(&positive_fixture(slice_name), &dir);
    let _ = run_native_fixture(slice_name, &dir);
    run_wasm_fixture(slice_name, &dir);

    let cases = [
        ("as_slice_loan_blocks_push_while_live", "E0310"),
        ("local_slice_view_escape_rejected", "E0365"),
        ("disjoint_borrow_overlapping_field_rejected", "E0310"),
        ("inout_field_method_unlisted_field_rejected", "E0331"),
    ];
    for (name, want) in cases {
        let src = std::fs::read_to_string(compile_fail_fixture(name)).unwrap();
        assert!(
            src.lines().next() == Some(format!("#compile_fail({want})").as_str()),
            "{name} must start with bare #compile_fail({want})"
        );
        let codes = compile_fail_codes(name, &dir);
        assert_eq!(
            codes,
            vec![want.to_string()],
            "{name}: unexpected diagnostics"
        );
    }
    assert_eq!(
        check_source_codes("clear_live_loan", CLEAR_LIVE_LOAN_SRC, &dir),
        vec!["E0310".to_string()],
        "clear while an asSlice view is live must be rejected with E0310"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const YIELD_ZERO_HEAP_SRC: &str = r#"module main

export class Cell {
    export a: i32
    export b: i32

    export init(a: i32, b: i32) {
        this.a = a
        this.b = b
    }

    export inout func mutA(): yield inout i32 {
        yield inout this.a
    }

    export inout func mutB(): yield inout i32 {
        yield inout this.b
    }
}

func main(): i32 {
    let c = Cell(1, 2)
    c.mutA() = 10
    c.mutB() += 20
    if c.a + c.b != 32 {
        return 1
    }
    return 42
}
"#;

#[test]
fn yield_inout_zero_heap_and_hygiene_gates_verified() {
    let root = kor1_root();
    let dir = stage_root("zero-heap-hygiene");
    let zero_src = dir.join("zero_heap_main.kr");
    write(&zero_src, YIELD_ZERO_HEAP_SRC);
    let kbc = dir.join("zero_heap.kbc");
    let bytes = emit_to(&zero_src, &kbc, &root);
    let _ = decode_verified(&bytes);
    for symbol in [b"__kor_pal_alloc".as_slice(), b"__kor_pal_free".as_slice()] {
        assert!(
            !bytes.windows(symbol.len()).any(|window| window == symbol),
            "yield inout accessor emitted heap symbol {:?}",
            String::from_utf8_lossy(symbol)
        );
    }
    let exe = dir.join("zero_heap.exe");
    build_kbc_exe(&kbc, &exe, &root);
    let native = run_exe(&exe, &root);
    assert_eq!(native.status.code(), Some(42), "{native:?}");

    let wave_name = "wave1_collections_yield_inout_and_disjoint_iter";
    let _ = run_native_fixture(wave_name, &dir);
    run_wasm_fixture(wave_name, &dir);
    let wave_src = std::fs::read_to_string(positive_fixture(wave_name)).unwrap();
    for needle in [
        "forbids { Blocking, Unbounded, Foreign }",
        "List<i32, ArenaAlloc>",
        "Deque<i32, ArenaAlloc>",
        "FlatMap<u64, i32, SeededHasher, ArenaAlloc>",
        "SlotMap<i32, void, ArenaAlloc>",
        "xs.atMut(0) = 10",
        "d.frontMut() = 12",
        "d.backMut() = 13",
        "m.entryMut(k1) = 14",
        "m.entryOrInsertMut(k2, 0) = 15",
        "sm.slotMut(key) = 16",
        "FixedList<i32, 4>",
        "SmallList<i32, 4>",
    ] {
        assert!(
            wave_src.contains(needle),
            "arena/forbids wave1 fixture missing {needle}"
        );
    }
    assert_eq!(
        check_source_codes("fillbytes_ub", FILLBYTES_UB_SRC, &dir),
        vec!["E0201".to_string()],
        "fillBytes must reject owning/UB element types via staticAssert"
    );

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
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK files=219"),
        "unexpected hygiene output: {hygiene_text}"
    );

    let list_src = std::fs::read_to_string(root.join("kor1/std/list.kr")).unwrap();
    assert!(list_src.contains("export inout func atMut(idx: usize): yield inout T"));
    assert!(list_src.contains("class FixedList<T, N>"));
    assert!(list_src.contains("class SmallList<T, N, A: IAllocator = HeapAlloc>"));
    assert!(list_src.contains("staticAssert(isPod<T>(), \"fillBytes requires Pod elements\")"));
    assert_eq!(
        list_src
            .matches("export inout func atMut(idx: usize): yield inout T")
            .count(),
        3,
        "List, FixedList and SmallList must each expose yield inout atMut"
    );
    let deque_src = std::fs::read_to_string(root.join("kor1/std/deque.kr")).unwrap();
    assert!(deque_src.contains("export inout func frontMut(): yield inout T"));
    assert!(deque_src.contains("export inout func backMut(): yield inout T"));
    assert!(deque_src.contains("export inout func atMut(idx: usize): yield inout T"));
    let flat_src = std::fs::read_to_string(root.join("kor1/std/flat_map.kr")).unwrap();
    assert!(flat_src.contains("export inout func entryMut(in key: K): yield inout V"));
    assert!(
        flat_src
            .contains("export inout func entryOrInsertMut(key: K, defaultVal: V): yield inout V")
    );
    assert!(flat_src.contains("findInsertSlot(in key: K, hash: Hash64, inout exists: bool)"));
    let flat_core_src = std::fs::read_to_string(root.join("kor1/std/flat_core.kr")).unwrap();
    assert!(flat_core_src.contains("Simd<u8, 16>.loadUnaligned"));
    assert!(flat_core_src.contains(".cmpEq("));
    assert!(flat_core_src.contains(".bitmask()"));
    let slot_src = std::fs::read_to_string(root.join("kor1/std/slot_map.kr")).unwrap();
    assert!(slot_src.contains("export inout func slotMut(key: SlotKey<Tag>): yield inout T"));
    assert!(slot_src.contains("slotMeta.gen == SLOT_GEN_MAX"));
    assert!(slot_src.contains("SLOT_FREE_BIT | SLOT_FREE_END"));

    for name in [
        "partial_field_borrow_and_inout_field_methods",
        "yield_inout_accessor_and_epilogue_invariant",
        "slice_view_loan_last_use_and_reborrow",
        "wave1_collections_yield_inout_and_disjoint_iter",
    ] {
        let path = positive_fixture(name);
        assert!(
            fixture_line_count(&path) <= 2000,
            "{name} exceeds 2000 lines"
        );
        let src = std::fs::read_to_string(&path).unwrap();
        assert!(
            src.lines().next() == Some("// #expect_result(42)"),
            "{name} missing #expect_result header"
        );
        assert!(
            !src.contains("// Sprint "),
            "{name} has archaeology comments"
        );
    }
    for name in [
        "inout_field_method_unlisted_field_rejected",
        "disjoint_borrow_overlapping_field_rejected",
        "as_slice_loan_blocks_push_while_live",
        "local_slice_view_escape_rejected",
    ] {
        let path = compile_fail_fixture(name);
        assert!(
            fixture_line_count(&path) <= 2000,
            "{name} exceeds 2000 lines"
        );
        let src = std::fs::read_to_string(&path).unwrap();
        assert!(
            src.lines()
                .next()
                .is_some_and(|line| line.starts_with("#compile_fail(") && line.ends_with(')')),
            "{name} missing bare #compile_fail header"
        );
        assert!(
            !src.contains("// Sprint "),
            "{name} has archaeology comments"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
