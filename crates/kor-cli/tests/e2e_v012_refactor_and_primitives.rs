#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 57 (v0.1.2): compiler primitives (`needsDrop`, `dropInPlace`,
//! `ptrFromAddr`, overlap-safe `kor_rt_memmove`), default generic type
//! arguments + ZST layout verified through `kor context`, and release
//! inliner respect for `@inline(.always/.never)` / `@cold`.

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
        let tag = format!("kor-e2e-v012-{}", std::process::id());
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
        .join(format!("kor-e2e-v012-{label}-{}", std::process::id()));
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

fn run_worker(args: &[&str], cwd: &Path, release: bool) -> (i32, String, String) {
    let mut command = Command::new(build_kor1_stage1());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
    if release {
        command.env("KOR_RELEASE", "1");
    } else {
        command.env_remove("KOR_RELEASE");
    }
    let out = command.output().expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn emit_to(src: &Path, kbc: &Path, cwd: &Path, release: bool) -> Vec<u8> {
    let src_s = src.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["emit", &src_s, "-o", &kbc_s], cwd, release);
    assert_eq!(
        code,
        0,
        "emit {} (release={release}) failed: {stdout} {stderr}",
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
    let bytes = emit_to(&src, &kbc, &root, false);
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
fn memmove_overlap_and_ptr_from_addr_run_bit_exact_native_and_wasm32() {
    let dir = stage_root("memmove");
    let _omega = run_native_fixture("ptr_from_addr_and_memmove_overlap", &dir);
    run_wasm_fixture("ptr_from_addr_and_memmove_overlap", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn needs_drop_and_drop_in_place_work_native_and_wasm32() {
    let dir = stage_root("drop");
    let _omega = run_native_fixture("needs_drop_and_drop_in_place_raii", &dir);
    run_wasm_fixture("needs_drop_and_drop_in_place_raii", &dir);
    // POD in-place drop is a zero-node no-op: removing both dropInPlace calls
    // leaves the KBC node count identical, and the fixture still runs cleanly.
    let pod = fixture("drop_in_place_on_pod_is_zero_cost_noop");
    let pod_kbc = dir.join("pod.kbc");
    let pod_bytes = emit_to(&pod, &pod_kbc, &kor1_root(), false);
    let pod_omega = decode_verified(&pod_bytes);
    let pod_source = std::fs::read_to_string(&pod).unwrap().replace("\r\n", "\n");
    let without_drop = pod_source
        .replace(
            "    raw {\n        dropInPlace<i64>(ptrAddrOf(inout local))\n    }\n",
            "",
        )
        .replace(
            "    raw {\n        dropInPlace<Plain>(ptrAddrOf(inout local))\n    }\n",
            "",
        );
    assert_ne!(pod_source, without_drop, "POD fixture drop blocks changed");
    let no_drop_src = dir.join("pod_no_drop.kr");
    write(&no_drop_src, &without_drop);
    let no_drop_bytes = emit_to(
        &no_drop_src,
        &dir.join("pod_no_drop.kbc"),
        &kor1_root(),
        false,
    );
    let no_drop_omega = decode_verified(&no_drop_bytes);
    assert_eq!(
        pod_omega.nodes.len(),
        no_drop_omega.nodes.len(),
        "dropInPlace on POD must add zero KIR nodes"
    );
    assert_eq!(
        pod_omega.lambdas.len(),
        no_drop_omega.lambdas.len(),
        "dropInPlace on POD must not synthesize lambdas"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn default_generic_arg_and_zst_zero_byte_layout_verified_by_kor_context() {
    let dir = stage_root("defaults");
    let root = kor1_root();
    let src = fixture("default_generic_type_arg_and_zst_layout");
    let src_s = src.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["context", "--for-agent", &src_s], &root);
    assert_eq!(code, 0, "kor context failed: {stdout} {stderr}");
    let doc: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(doc["schema"], "kor.context.v1");
    let modules = doc["modules"].as_array().unwrap();
    let main = modules
        .iter()
        .find(|m| m["name"] == "main")
        .expect("main module in context");
    let types = main["types"].as_array().unwrap();
    let ty = |name: &str| {
        types
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing context type {name}"))
    };
    let heap = ty("HeapTag");
    assert_eq!(heap["size"], 0);
    assert_eq!(heap["align"], 1);
    assert_eq!(heap["fields"].as_array().unwrap().len(), 0);
    let arena = ty("ArenaTag");
    assert_eq!(arena["size"], 8);
    assert_eq!(arena["align"], 8);
    let view = ty("LayoutView");
    assert_eq!(view["size"], 72);
    assert_eq!(view["align"], 8);
    let fields = view["fields"].as_array().unwrap();
    let field = |name: &str| {
        fields
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("missing LayoutView field {name}"))
    };
    assert_eq!(field("tag")["type"], "HeapTag");
    assert_eq!(field("tag")["offset"], 0);
    assert_eq!(field("cDefault")["offset"], 0);
    assert_eq!(field("cArena")["offset"], 24);
    assert_eq!(field("pDefault")["offset"], 56);
    assert_eq!(field("tail")["type"], "u8");
    assert_eq!(field("tail")["offset"], 64);

    let _omega = run_native_fixture("default_generic_type_arg_and_zst_layout", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

fn lambda_names(omega: &Omega) -> Vec<String> {
    omega
        .lambdas
        .iter()
        .map(|(_, lambda)| lambda.name.clone())
        .collect()
}

fn has_lambda(names: &[String], needle: &str) -> bool {
    names.iter().any(|name| name.contains(needle))
}

#[test]
fn release_inliner_respects_inline_never_and_always() {
    let dir = stage_root("inline");
    let root = kor1_root();
    let src = fixture("inline_always_and_cold_never_hints");
    let dbg_bytes = emit_to(&src, &dir.join("inline_dbg.kbc"), &root, false);
    let rel_kbc = dir.join("inline_rel.kbc");
    let rel_bytes = emit_to(&src, &rel_kbc, &root, true);
    let dbg = decode_verified(&dbg_bytes);
    let rel = decode_verified(&rel_bytes);
    let dbg_names = lambda_names(&dbg);
    let rel_names = lambda_names(&rel);
    for expected in ["hotAlways", "neverInline", "coldPath", "plainSmall"] {
        assert!(
            has_lambda(&dbg_names, expected),
            "debug build should keep `{expected}` lambda: {dbg_names:?}"
        );
    }
    assert!(
        !has_lambda(&rel_names, "hotAlways"),
        "@inline(.always) must inline the large body in release: {rel_names:?}"
    );
    assert!(
        !has_lambda(&rel_names, "plainSmall"),
        "plain small leaf should inline in release: {rel_names:?}"
    );
    assert!(
        has_lambda(&rel_names, "neverInline"),
        "@inline(.never) must keep the small function out-of-line in release: {rel_names:?}"
    );
    assert!(
        has_lambda(&rel_names, "coldPath"),
        "@cold must keep the small function out-of-line in release: {rel_names:?}"
    );
    assert!(
        rel.nodes.len() < dbg.nodes.len(),
        "release optimization should reduce nodes: debug={} release={}",
        dbg.nodes.len(),
        rel.nodes.len()
    );

    let exe = dir.join("inline_rel.exe");
    build_kbc_exe(&rel_kbc, &exe, &root);
    let run = run_exe(&exe, &root);
    assert_eq!(
        run.status.code(),
        Some(42),
        "release inline fixture exit mismatch: {run:?}"
    );

    // Without `@inline(.always)`, the >24-node body stays out-of-line in
    // release; this proves the relaxed cap came from the attribute.
    let source = std::fs::read_to_string(&src).unwrap().replace("\r\n", "\n");
    let plain_attr = source.replace("@inline(.always)\n", "");
    assert_ne!(source, plain_attr);
    let plain_src = dir.join("no_always.kr");
    write(&plain_src, &plain_attr);
    let plain_bytes = emit_to(&plain_src, &dir.join("no_always.kbc"), &root, true);
    let plain = decode_verified(&plain_bytes);
    let plain_names = lambda_names(&plain);
    assert!(
        has_lambda(&plain_names, "hotAlways"),
        "large body without .always must stay out-of-line: {plain_names:?}"
    );
    assert!(
        has_lambda(&plain_names, "neverInline") && has_lambda(&plain_names, "coldPath"),
        "never/cold hints must remain respected: {plain_names:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
