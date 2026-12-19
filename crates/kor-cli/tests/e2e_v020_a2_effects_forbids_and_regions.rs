#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 66 (v0.2.0-alpha.2): associated effect/forbids projections,
//! `IFrameAllocator` interface refinement, `FnParam` modes and the fresh
//! callback region (`rho_cb`) escape checks.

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
        assert!(status.success(), "failed to build kor-kir-capi staticlib");
    });
}

fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let suffix = std::env::consts::EXE_SUFFIX;
        let tag = format!("kor-e2e-s66-{}", std::process::id());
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
        .join(format!("kor-e2e-s66-{label}-{}", std::process::id()));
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
    std::fs::read(kbc).expect("read emitted KBC3")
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

fn emit_deterministic(name: &str, dir: &Path) -> (Vec<u8>, Omega) {
    let root = kor1_root();
    let src = positive_fixture(name);
    let bytes_a = emit_to(&src, &dir.join(format!("{name}-a.kbc")), &root);
    let bytes_b = emit_to(&src, &dir.join(format!("{name}-b.kbc")), &root);
    assert_eq!(bytes_a, bytes_b, "{name}: KBC3 emit is not deterministic");
    let omega = decode_verified(&bytes_a);
    (bytes_a, omega)
}

fn run_native_fixture(name: &str, dir: &Path) -> Omega {
    let root = kor1_root();
    let src = positive_fixture(name);
    let kbc = dir.join(format!("{name}.kbc"));
    let bytes = emit_to(&src, &kbc, &root);
    let omega = decode_verified(&bytes);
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
        "{name}: native run expected 42: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    omega
}

fn run_wasm_fixture(name: &str, dir: &Path) {
    if !node_available() {
        eprintln!("skipping wasm32 node run for {name}: node not available");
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
    let driver = dir.join(format!("{name}-driver.js"));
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

fn sanitized_compile_fail(name: &str, dir: &Path) -> PathBuf {
    let src = compile_fail_fixture(name);
    let text = std::fs::read_to_string(&src).unwrap();
    let sanitized: String = text
        .lines()
        .filter(|line| !line.starts_with("#compile_fail("))
        .collect::<Vec<_>>()
        .join("\n");
    let path = dir.join(name).join("main.kr");
    write(&path, &(sanitized + "\n"));
    path
}

fn assert_fixture_headers() {
    for name in [
        "rfc0013_assoc_effects_forbids_projection",
        "rfc0013_frame_allocator_refinement_and_arena_list",
        "rfc0005_fn_param_modes_and_callback_region",
        "rfc0013_owner_assoc_projection_interface_methods",
    ] {
        let text = std::fs::read_to_string(positive_fixture(name)).unwrap();
        assert!(text.lines().count() <= 2000, "{name}: exceeds 2000 lines");
        assert_eq!(
            text.lines().next(),
            Some("// #expect_result(42)"),
            "{name}: missing expect header"
        );
        assert!(
            !text.contains("// Sprint "),
            "{name}: has archaeology comments"
        );
    }
    for (name, expected) in [
        (
            "assoc_forbids_projection_blocking_rejected",
            "#compile_fail(E0274)",
        ),
        (
            "assoc_effects_projection_caller_ceiling_rejected",
            "#compile_fail(E0573)",
        ),
        (
            "callback_param_outer_assignment_escape_rejected",
            "#compile_fail(E0365)",
        ),
        ("fn_param_mode_mismatch_rejected", "#compile_fail(E0201)"),
    ] {
        let text = std::fs::read_to_string(compile_fail_fixture(name)).unwrap();
        assert!(text.lines().count() <= 2000, "{name}: exceeds 2000 lines");
        assert_eq!(
            text.lines().next(),
            Some(expected),
            "{name}: missing bare compile_fail header"
        );
        assert!(
            !text.contains("// Sprint "),
            "{name}: has archaeology comments"
        );
    }
}

#[test]
fn assoc_effects_and_forbids_projection_bit_exact_native_and_wasm32() {
    let dir = stage_root("assoc-projection");
    let name = "rfc0013_assoc_effects_forbids_projection";
    let (_bytes, omega) = emit_deterministic(name, &dir);
    assert!(
        !omega.nodes.is_empty(),
        "{name}: emitted KIR must not be empty"
    );
    let src = std::fs::read_to_string(positive_fixture(name)).unwrap();
    for needle in [
        "type Effects: effects",
        "type Forbids: forbids",
        "interface IFrameUse : IUse",
        "uses U.Effects forbids U.Forbids",
        "func touch() uses { Alloc.Frame } forbids { Blocking, Unbounded, Foreign }",
    ] {
        assert!(src.contains(needle), "{name} missing {needle}");
    }
    run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn iframe_allocator_refinement_and_fn_param_modes_bit_exact_native_and_wasm32() {
    let dir = stage_root("iframe-modes");
    for name in [
        "rfc0013_frame_allocator_refinement_and_arena_list",
        "rfc0005_fn_param_modes_and_callback_region",
    ] {
        let (_bytes, omega) = emit_deterministic(name, &dir);
        assert!(!omega.nodes.is_empty(), "{name}: emitted KIR is empty");
    }
    let alloc_src = std::fs::read_to_string(kor1_root().join("kor1/std/alloc.kr")).unwrap();
    for needle in [
        "export interface IFrameAllocator: IAllocator",
        "export struct ArenaAlloc: IFrameAllocator",
        "export struct AnyFrameAlloc: IFrameAllocator",
        "export inout func allocate(layout: MemLayout): u8* ! AllocErr uses { Alloc.Frame } forbids { Blocking, Unbounded, Foreign }",
    ] {
        assert!(alloc_src.contains(needle), "std.alloc missing {needle}");
    }
    let modes_src = std::fs::read_to_string(positive_fixture(
        "rfc0005_fn_param_modes_and_callback_region",
    ))
    .unwrap();
    for needle in [
        "fn(in x: i32, inout y: i32, move z: i32): i32",
        "let t = s",
        "return t[0] + t[1]",
    ] {
        assert!(modes_src.contains(needle), "modes fixture missing {needle}");
    }
    run_native_fixture("rfc0013_frame_allocator_refinement_and_arena_list", &dir);
    run_wasm_fixture("rfc0013_frame_allocator_refinement_and_arena_list", &dir);
    run_native_fixture("rfc0005_fn_param_modes_and_callback_region", &dir);
    run_wasm_fixture("rfc0005_fn_param_modes_and_callback_region", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn effects_forbids_projection_and_mode_diagnostics_report_exact_codes() {
    let dir = stage_root("s66-diagnostics");
    let cases: [(&str, &str); 4] = [
        (
            "assoc_forbids_projection_blocking_rejected",
            "'useIo' forbids 'Blocking'",
        ),
        (
            "assoc_effects_projection_caller_ceiling_rejected",
            "'main' expands effects beyond its declared ceiling",
        ),
        (
            "callback_param_outer_assignment_escape_rejected",
            "value tied to a with-alloc region escapes the block",
        ),
        ("fn_param_mode_mismatch_rejected", "type mismatch"),
    ];
    for (name, reason) in cases {
        let main = sanitized_compile_fail(name, &dir);
        let main_s = main.to_string_lossy().into_owned();
        let (code, stdout, stderr) = run_worker(&["check", &main_s], &kor1_root());
        assert_eq!(
            code, 1,
            "{name}: expected compile_fail check, got {code}: {stdout} {stderr}"
        );
        let report = format!("{stdout}{stderr}");
        assert!(
            report.contains(reason),
            "{name}: missing diagnostic reason `{reason}`:\n{report}"
        );
        let machine = run_worker(&["check", "--machine", &main_s], &kor1_root());
        assert_eq!(machine.0, 1, "{name}: machine check must fail");
        let mut codes: Vec<String> = machine
            .1
            .lines()
            .filter_map(|line| line.strip_prefix("KOR1_DIAG "))
            .filter_map(|rest| rest.split_whitespace().next())
            .map(str::to_string)
            .collect();
        codes.sort();
        let expected: Vec<String> = report
            .lines()
            .filter_map(|line| line.strip_prefix("error["))
            .filter_map(|rest| rest.split(']').next())
            .map(str::to_string)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        assert_eq!(
            codes, expected,
            "{name}: machine diagnostics diverged from rendered report"
        );
        assert_eq!(
            codes.len(),
            1,
            "{name}: expected a single diagnostic code, got {codes:?}:\n{report}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn owner_assoc_interface_methods_callback_region_and_hygiene_green() {
    assert_fixture_headers();
    let dir = stage_root("owner-assoc");
    let name = "rfc0013_owner_assoc_projection_interface_methods";
    let (_bytes, omega) = emit_deterministic(name, &dir);
    assert!(
        !omega.nodes.is_empty(),
        "{name}: emitted KIR must not be empty"
    );
    let src = std::fs::read_to_string(positive_fixture(name)).unwrap();
    for needle in [
        "func touch() uses Effects forbids Forbids",
        "func useThing<T: IThing>",
        "uses T.Effects forbids T.Forbids",
    ] {
        assert!(src.contains(needle), "{name} missing {needle}");
    }
    run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);

    let assoc_src = std::fs::read_to_string(kor1_root().join("kor1/sema/assoc.kr")).unwrap();
    assert!(
        assoc_src.lines().count() <= 2000,
        "kor1/sema/assoc.kr exceeds 2000 lines"
    );
    for needle in [
        "scanAssociatedDecls",
        "resolveProjection",
        "effectsOfTypeItem",
        "forbidsOfTypeItem",
        "findAssocTypeItem",
    ] {
        assert!(assoc_src.contains(needle), "sema.assoc missing {needle}");
    }

    let hygiene = Command::new("python")
        .current_dir(kor1_root())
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
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK files=179 rt_externs=27"),
        "unexpected hygiene output: {hygiene_text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
