#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 58 (v0.1.3): rebuilt `std.list` RAII/drain/introsort behavior,
//! the checked allocator policy (`HeapAlloc` ZST / 8 B `ArenaAlloc`,
//! 24-byte `List<T>`), fallible capacity-overflow errors, and the
//! zero-legacy-v1-effect-syntax gate over the whole `kor1/` tree.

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
        let tag = format!("kor-e2e-v013-{}", std::process::id());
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
        .join(format!("kor-e2e-v013-{label}-{}", std::process::id()));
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
    assert_eq!(
        code, 0,
        "emit {} failed: {stdout} {stderr}",
        src.display()
    );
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

#[test]
fn std_list_raii_drain_and_introsort_run_bit_exact_native_and_wasm32() {
    let dir = stage_root("raii-introsort");
    let root = kor1_root();
    // Native bit-exactness: two independent emits of the RAII fixture
    // must produce byte-identical KBC3, both verifying and running to 42.
    let raii = fixture("std_list_raii_drop_drain_and_retain");
    let bytes_a = emit_to(&raii, &dir.join("raii_a.kbc"), &root);
    let bytes_b = emit_to(&raii, &dir.join("raii_b.kbc"), &root);
    assert_eq!(bytes_a, bytes_b, "RAII fixture KBC3 emit is not deterministic");
    let _omega = run_native_fixture("std_list_raii_drop_drain_and_retain", &dir);
    run_wasm_fixture("std_list_raii_drop_drain_and_retain", &dir);
    let _omega = run_native_fixture(
        "std_list_introsort_bsearch_and_zero_copy_spare",
        &dir,
    );
    run_wasm_fixture("std_list_introsort_bsearch_and_zero_copy_spare", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn std_list_arena_allocator_and_24b_zst_layout_native_and_wasm32() {
    let dir = stage_root("arena-zst");
    // The fixture asserts sizeOf<HeapAlloc>() == 0,
    // sizeOf<ArenaAlloc>() == 8, sizeOf<List<i64>>() == 24, non-null
    // sentinels for empty/ZST lists, and arena-backed pushes under
    // `forbids { Blocking, Unbounded, Foreign }`; any mismatch
    // returns a distinct code instead of 42 on either target.
    let _omega = run_native_fixture("std_list_zst_24b_sentinel_and_arena_alloc", &dir);
    run_wasm_fixture("std_list_zst_24b_sentinel_and_arena_alloc", &dir);
    let _omega = run_native_fixture(
        "std_poly_list_clear_drops_inline_elements",
        &dir,
    );
    run_wasm_fixture("std_poly_list_clear_drops_inline_elements", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn std_list_try_reserve_catches_capacity_overflow_without_ub() {
    let dir = stage_root("fallible");
    // tryWithCapacity(ISIZE_MAX) and tryReserve(ISIZE_MAX) must fail
    // with a typed AllocErr::CapacityOverflow caught by the program
    // (exit 42), never with a wrapping allocation, trap, or UB crash.
    let _omega = run_native_fixture("std_list_fallible_capacity_overflow_err", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Manual equivalent of the audit regexes
/// `\)\s*(?::[^\{=>]+)?!\s*(Alloc|Fs|Io|Net|Env|Clock)\b` and
/// `\)\s*(?::[^\{=>]+)?!\s*[A-Za-z0-9_]+\s*\+` over one code line
/// (comment tail stripped). Returns true on a legacy v1 hit.
fn legacy_v1_hit(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or(line);
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'!' {
            i += 1;
            continue;
        }
        // `!=` is comparison, never an effect clause.
        if bytes.get(i + 1) == Some(&b'=') {
            i += 1;
            continue;
        }
        // The text before `!` since the last `)` must look like a
        // signature tail: optional `: ReturnType` with no `{`/`=`.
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
fn kor1_and_std_have_zero_legacy_v1_plus_effect_syntax() {
    let kor1 = kor1_root().join("kor1");
    let mut files = Vec::new();
    collect_kr_files(&kor1, &mut files);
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
