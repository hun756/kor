#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 59 (v0.1.4): collections core over the locked allocator
//! layouts (24/32/40 B `List<T, A>`), QTT `move` parameters, the
//! universal slice algorithms (`std.slice`: pdqsort + SIMD128 byte
//! scan), inline fixed/small lists with spill and RAII drop
//! accounting, and the encapsulation / zero-legacy / guard source
//! gates.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use kor_kir::{KirType, Omega, decode_kbc, verify_module};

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
        let tag = format!("kor-e2e-v014-{}", std::process::id());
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
        .join(format!("kor-e2e-v014-{label}-{}", std::process::id()));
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
    let src = fixture(name);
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

fn struct_size(omega: &Omega, name_contains: &str) -> Option<u32> {
    omega.types.iter().find_map(|(_, ty)| match ty {
        KirType::Struct { name, size, .. } if name.contains(name_contains) => Some(*size),
        _ => None,
    })
}

#[test]
fn collections_alloc_layouts_and_forbids_verified_native_and_wasm32() {
    let dir = stage_root("alloc-layouts");
    let omega = run_native_fixture("std_list_generic_alloc_24_32_40b_and_qtt_move", &dir);
    // Locked allocator-handle sizes and the resulting `List<T, A>` layouts
    // materialized in the verified KBC3 type arena.
    assert_eq!(
        struct_size(&omega, "HeapAlloc"),
        Some(0),
        "HeapAlloc must be the zero-sized handle"
    );
    assert_eq!(
        struct_size(&omega, "ArenaAlloc"),
        Some(8),
        "ArenaAlloc must be an 8-byte state handle"
    );
    assert_eq!(
        struct_size(&omega, "AnyStaticAlloc"),
        Some(16),
        "AnyStaticAlloc must be a 16-byte fat handle"
    );
    assert_eq!(
        struct_size(&omega, "AnyFrameAlloc"),
        Some(16),
        "AnyFrameAlloc must be a 16-byte fat handle"
    );
    assert_eq!(
        struct_size(&omega, "List__i32__std_alloc__HeapAlloc"),
        Some(24),
        "List<T, HeapAlloc> must be 24 bytes"
    );
    assert_eq!(
        struct_size(&omega, "List__i32__std_alloc__ArenaAlloc"),
        Some(32),
        "List<T, ArenaAlloc> must be 32 bytes"
    );
    assert_eq!(
        struct_size(&omega, "List__i32__std_alloc__AnyStaticAlloc"),
        Some(40),
        "List<T, AnyStaticAlloc> must be 40 bytes"
    );
    assert_eq!(
        struct_size(&omega, "List__i32__std_alloc__AnyFrameAlloc"),
        Some(40),
        "List<T, AnyFrameAlloc> must be 40 bytes"
    );
    run_wasm_fixture("std_list_generic_alloc_24_32_40b_and_qtt_move", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_pdqsort_and_simd_index_of_byte_bit_exact_native_and_wasm32() {
    let dir = stage_root("slice-pdqsort");
    let root = kor1_root();
    let name = "std_slice_pdqsort_and_simd_index_of_byte";
    // Bit-exact: two independent emits of the same source are byte-identical.
    let src = fixture(name);
    let bytes_a = emit_to(&src, &dir.join("slice_a.kbc"), &root);
    let bytes_b = emit_to(&src, &dir.join("slice_b.kbc"), &root);
    assert_eq!(bytes_a, bytes_b, "std.slice KBC3 emit is not deterministic");
    let _omega = run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn small_list_move_spill_and_drain_with_raii_zero_leak_native_and_wasm32() {
    let dir = stage_root("small-list-raii");
    let _omega = run_native_fixture("std_fixed_and_small_list_inline_spill_and_move", &dir);
    run_wasm_fixture("std_fixed_and_small_list_inline_spill_and_move", &dir);
    let _omega = run_native_fixture("std_list_drain_with_retain_dedup_and_resize_rollback", &dir);
    run_wasm_fixture("std_list_drain_with_retain_dedup_and_resize_rollback", &dir);
    let _omega = run_native_fixture("std_list_extend_spare_and_raw_parts_roundtrip", &dir);
    run_wasm_fixture("std_list_extend_spare_and_raw_parts_roundtrip", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Manual equivalent of the audit regex easy path over one code line
/// (comment tail stripped). Returns true on a legacy v1 effect hit.
fn legacy_v1_hit(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or(line);
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'!' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'=') {
            i += 1;
            continue;
        }
        let prefix = &code[..i];
        let Some(paren) = prefix.rfind(')') else {
            i += 1;
            continue;
        };
        let between = &prefix[paren + 1..];
        if between.contains('{') || between.contains('=') {
            i += 1;
            continue;
        }
        let rest = code[i + 1..].trim_start();
        let ident_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let ident = &rest[..ident_end];
        if ident.is_empty() {
            i += 1;
            continue;
        }
        let after = rest[ident_end..].trim_start();
        let legacy = matches!(ident, "Alloc" | "Fs" | "Io" | "Net" | "Env" | "Clock");
        if legacy || after.starts_with('+') {
            return true;
        }
        i += 1;
    }
    false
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

#[test]
fn list_private_encapsulation_zero_legacy_and_no_raw_drain_guard() {
    let root = kor1_root();
    // 1. List internals are strictly private (`ptr/count/cap` never exported).
    let list_src = std::fs::read_to_string(root.join("kor1/std/list.kr")).unwrap();
    let mut list_body = String::new();
    let mut in_list = false;
    for line in list_src.lines() {
        if !in_list {
            if line.contains("export class List<T, A: IAllocator = HeapAlloc> {") {
                in_list = true;
            }
            continue;
        }
        if line.trim_end() == "}" {
            break;
        }
        list_body.push_str(line);
        list_body.push('\n');
    }
    assert!(
        in_list && !list_body.is_empty(),
        "List class body not found"
    );
    let list_body = list_body.as_str();
    assert!(
        list_body.contains("private ptr: T*"),
        "List.ptr must be private"
    );
    assert!(
        list_body.contains("private count: usize"),
        "List.count must be private"
    );
    assert!(
        list_body.contains("private cap: usize"),
        "List.cap must be private"
    );
    for leaked in [
        "export ptr",
        "export count",
        "export cap",
        "ptr:",
        "count:",
        "cap:",
    ] {
        if leaked.starts_with("export ") {
            assert!(!list_body.contains(leaked), "List leaks {leaked}");
        }
    }
    // 2. Every `deallocate` declaration/method is `pure` (locked law).
    let alloc_src = std::fs::read_to_string(root.join("kor1/std/alloc.kr")).unwrap();
    let mut dealloc_count = 0usize;
    for line in alloc_src.lines() {
        let code = line.trim_end();
        if let Some(pos) = code.find("func deallocate(") {
            dealloc_count += 1;
            let prefix = &code[..pos];
            assert!(
                prefix.split_whitespace().any(|w| w == "pure"),
                "deallocate must be pure: {line}"
            );
        }
    }
    assert!(
        dealloc_count >= 5,
        "expected deallocate in the allocator interface and handles, found {dealloc_count}"
    );
    // 3. POD-copy and movable guards are present statically.
    assert!(
        list_src
            .contains("staticAssert(!needsDrop<T>(), \"extendSpare requires a POD element type\")"),
        "extendSpare POD guard missing"
    );
    assert!(
        list_src
            .contains("staticAssert(!needsDrop<T>(), \"withAt requires a copyable element type\")"),
        "withAt copyable guard missing"
    );
    let slice_src = std::fs::read_to_string(root.join("kor1/std/slice.kr")).unwrap();
    assert!(
        slice_src.contains("staticAssert(!isPinned<T>()"),
        "pinned guard missing in std.slice"
    );
    assert!(
        slice_src.contains("staticAssert(!isLinear<T>()"),
        "linear guard missing in std.slice"
    );
    // 4. The KIR encoder uses the safe List interface, not raw storage fields.
    let encode_src = std::fs::read_to_string(root.join("kor1/kir/encode.kr")).unwrap();
    assert!(
        encode_src.contains("private buf: List<u8>"),
        "ByteBufWriter must store a List<u8>"
    );
    assert!(
        !encode_src.contains("private ptr: u8*"),
        "ByteBufWriter still exposes raw ptr storage"
    );
    // 5. Zero legacy v1 effect syntax across the whole kor1 tree.
    let mut files = Vec::new();
    collect_kr_files(&root.join("kor1"), &mut files);
    assert!(!files.is_empty(), "no .kr files found under kor1/");
    let mut hits: Vec<String> = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        for (n, line) in text.lines().enumerate() {
            if legacy_v1_hit(line) {
                hits.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "legacy v1 effect syntax remains ({} hit(s)):\n{}",
        hits.len(),
        hits.join("\n")
    );
}
