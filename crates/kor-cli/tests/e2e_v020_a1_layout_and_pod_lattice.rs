#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 65 (v0.2.0-alpha.1): large-struct LCtx layout and mono FlatMap
//! regression locks, structural `Trivial`/`Zeroable`/`Pod` capability
//! lattice diagnostics and stdlib raw-byte/`UninitSlice` APIs, plus the
//! flagship simulation `Particle` Pod proof and source hygiene gates.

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
        let tag = format!("kor-e2e-v020-{}", std::process::id());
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
        .join(format!("kor-e2e-v020-{label}-{}", std::process::id()));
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

fn struct_size(omega: &Omega, name_contains: &str) -> Option<u32> {
    omega.types.iter().find_map(|(_, ty)| match ty {
        KirType::Struct { name, size, .. } if name.contains(name_contains) => Some(*size),
        _ => None,
    })
}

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

#[test]
fn lctx_large_struct_and_mono_flatmap_bit_exact_native_and_wasm32() {
    let dir = stage_root("lctx-flatmap");
    let name = "large_struct_page_boundary_and_flatmap_layout";
    let (_bytes, omega) = emit_deterministic(name, &dir);
    assert_eq!(
        struct_size(&omega, "BigBlock"),
        Some(4800),
        "BigBlock must keep its 600 x u64 = 4800-byte layout"
    );
    assert!(
        !omega.nodes.is_empty(),
        "large struct + FlatMap fixture emitted no KIR nodes"
    );
    let src = std::fs::read_to_string(positive_fixture(name)).unwrap();
    for needle in [
        "struct BigBlock",
        "u64[600]",
        "FlatMap<u64, u32>",
        "entryOrInsertMut(43, 2) += 40",
    ] {
        assert!(src.contains(needle), "{name} missing {needle}");
    }
    run_native_fixture(name, &dir);
    run_wasm_fixture(name, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pod_as_bytes_from_bytes_and_uninit_slice_bit_exact_native_and_wasm32() {
    let dir = stage_root("pod-bytes-uninit");
    let cases = [
        "capability_lattice_trivial_zeroable_pod_and_as_bytes",
        "list_extend_spare_three_tier_pod_zeroable_uninit",
    ];
    for name in cases {
        let (_bytes, omega) = emit_deterministic(name, &dir);
        assert!(
            !omega.nodes.is_empty(),
            "{name}: emitted KIR must not be empty"
        );
        run_native_fixture(name, &dir);
        run_wasm_fixture(name, &dir);
    }

    let cap_src = std::fs::read_to_string(positive_fixture(cases[0])).unwrap();
    for needle in [
        "staticAssert(isPod<Rgba>()",
        "staticAssert(isZeroable<Rgba>()",
        "staticAssert(isTrivial<Rgba>()",
        "staticAssert(!hasPadding<Rgba>()",
        "staticAssert(isZeroable<ZeroEnum>()",
        "staticAssert(!isPod<ZeroEnum>()",
        "staticAssert(!isZeroable<NonZeroEnum>()",
        "staticAssert(isTrivial<u8*>()",
        "staticAssert(!isZeroable<u8*>()",
        "staticAssert(!isPod<bool>()",
        "asBytes<Rgba>",
        "fromBytes<Rgba>",
        "fromBytes<Words>(aligned[1..9])",
        "trailingZerosU32(0x80000000) != 31",
    ] {
        assert!(
            cap_src.contains(needle),
            "capability fixture missing {needle}"
        );
    }

    let list_src = std::fs::read_to_string(positive_fixture(cases[1])).unwrap();
    for needle in [
        "fillBytes<Pair16>(inout ps, 2, 0x5A)",
        "fillZeroed<Pair16>(inout ps, 1)",
        "extendSpare<Pair16>(inout ps, tail)",
        "fillZeroed<bool>(inout zs, 2)",
        "extendSpareZeroed<bool>(inout zs, 3, writeBools)",
        "extendSpareUninit<i32>(inout ints, 1",
        "slot.push(5)",
        "extendSpareUninit<Owned>(inout ys, 4",
        "slot.write(0, move first)",
        "slot.initialized() != 1",
        "slot.push(move second)",
    ] {
        assert!(
            list_src.contains(needle),
            "list spare fixture missing {needle}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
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

fn machine_codes(name: &str, dir: &Path) -> Vec<String> {
    let main = sanitized_compile_fail(name, dir);
    let main_s = main.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["check", "--machine", &main_s], &kor1_root());
    assert_eq!(
        code, 1,
        "{name}: expected E0208 check failure, got exit {code}: {stdout} {stderr}"
    );
    let mut codes: Vec<String> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("KOR1_DIAG "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .collect();
    codes.sort();
    codes
}

#[test]
fn pod_zeroable_trivial_diagnostics_report_exact_reasons() {
    let dir = stage_root("pod-diagnostics");
    let cases: [(&str, &[&str]); 4] = [
        (
            "pod_rejects_bool_and_padding_struct",
            &[
                "'bool' lacks 'Pod': invalid bit patterns (2..255)",
                "'Pad' lacks 'Pod': 7 bytes of padding",
            ],
        ),
        (
            "zeroable_rejects_nonnull_ptr_and_nonzero_enum",
            &[
                "'u8*' lacks 'Zeroable': non-null pointer",
                "'NonZero' lacks 'Zeroable': no zero discriminant",
            ],
        ),
        (
            "pod_rejects_optimal_layout_struct",
            &["'LayoutOptimal' lacks 'Pod': requires @layout(.c)"],
        ),
        (
            "trivial_rejects_owned_drop_class",
            &["'Owned' lacks 'Trivial': requires drop 'destroy'"],
        ),
    ];
    for (name, reasons) in cases {
        let fixture = compile_fail_fixture(name);
        let text = std::fs::read_to_string(&fixture).unwrap();
        assert_eq!(
            text.lines().next(),
            Some("#compile_fail(E0208)"),
            "{name}: first line must be bare #compile_fail(E0208)"
        );
        assert!(text.lines().count() <= 2000, "{name}: exceeds 2000 lines");
        assert!(
            !text.contains("// Sprint "),
            "{name}: has archaeology comments"
        );

        let main = sanitized_compile_fail(name, &dir);
        let main_s = main.to_string_lossy().into_owned();
        let (code, stdout, stderr) = run_worker(&["check", &main_s], &kor1_root());
        assert_eq!(code, 1, "{name}: expected check failure");
        let report = format!("{stdout}{stderr}");
        for reason in reasons {
            assert!(
                report.contains(reason),
                "{name}: missing exact reason `{reason}`:\n{report}"
            );
        }
        assert_eq!(
            report.matches("error[E0208]").count(),
            reasons.len(),
            "{name}: unexpected E0208 diagnostic count:\n{report}"
        );
        assert_eq!(
            report.matches("error[").count(),
            reasons.len(),
            "{name}: emitted non-E0208 diagnostics:\n{report}"
        );
        assert!(
            report.contains("KOR1_CHECK_FAIL"),
            "{name}: missing check failure marker:\n{report}"
        );
        let codes = machine_codes(name, &dir);
        assert_eq!(
            codes,
            vec!["E0208".to_string(); reasons.len()],
            "{name}: unexpected diagnostic code set"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const FLAGSHIP_DRIVER_JS: &str = r#"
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
  console.log(JSON.stringify({ init, count: e.sim_count(handle), ptr, checksum, finite, bounds }));
})().catch((error) => {
  console.error(error && error.stack ? error.stack : String(error));
  process.exit(1);
});
"#;

#[test]
fn flagship_sim_particle_verified_pod_and_hygiene_green() {
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_main = root.join("examples/flagship_sim/sim_main.kr");
    let sim_src = std::fs::read_to_string(&sim).unwrap().replace("\r\n", "\n");
    assert!(
        sim_src.contains(
            "@layout(.c)\nstruct Particle {\n    x: f32\n    y: f32\n    vx: f32\n    vy: f32\n}"
        ),
        "flagship Particle struct must stay a padding-free C-layout four-f32 block"
    );
    assert!(
        sim_src.contains(
            "export func sim_create(seed: u64, count: u32): usize uses { Alloc.Heap } {\n    staticAssert(isPod<Particle>(), \"Particle render layout must be Pod\")"
        ),
        "flagship sim_create must verify Particle is Pod inside a function body"
    );

    let (code, native_out, native_err) = run_kor(&["run", sim_main.to_str().unwrap()], &root);
    assert_eq!(
        code, 0,
        "native flagship run failed: {native_out}\n{native_err}"
    );
    assert!(
        native_out.contains("result = 42"),
        "native flagship must return 42: {native_out}"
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

    if node_available() {
        let dir = stage_root("flagship-pod");
        let wasm = dir.join("flagship.wasm");
        let sim_s = sim.to_string_lossy().into_owned();
        let wasm_s = wasm.to_string_lossy().into_owned();
        let (code, build_out, build_err) = run_kor(
            &[
                "build", &sim_s, "--target", "wasm32", "--lib", "-o", &wasm_s,
            ],
            &root,
        );
        assert_eq!(
            code, 0,
            "wasm32 flagship build failed: {build_out}\n{build_err}"
        );
        let wasm_bytes = std::fs::read(&wasm).unwrap();
        assert!(
            wasm_bytes.windows(2).any(|w| w[0] == 0xfd),
            "wasm32 flagship must keep SIMD128 0xFD instructions"
        );
        let driver = dir.join("driver.js");
        write(&driver, FLAGSHIP_DRIVER_JS);
        let out = Command::new("node")
            .arg(&driver)
            .arg(&wasm)
            .stdin(Stdio::null())
            .output()
            .expect("run flagship node driver");
        assert!(
            out.status.success(),
            "node flagship driver failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let json_line = stdout
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or_else(|| panic!("node driver emitted no JSON: {stdout}"));
        let result: serde_json::Value = serde_json::from_str(json_line).unwrap();
        assert_eq!(result["init"], 256);
        assert_eq!(result["count"], 256);
        assert_eq!(result["finite"], true);
        assert_eq!(result["bounds"], true);
        let ptr = result["ptr"].as_u64().unwrap();
        assert_eq!(ptr % 16, 0, "render buffer must be 16-byte aligned: {ptr}");
        assert_eq!(
            result["checksum"].as_str().unwrap(),
            "e19ce048578431aa",
            "wasm32 flagship checksum drifted"
        );
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        eprintln!("skipping flagship wasm32 node check: node not available");
    }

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
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK files=179 rt_externs=27"),
        "unexpected hygiene output: {hygiene_text}"
    );

    let slice_src = std::fs::read_to_string(root.join("kor1/std/slice.kr")).unwrap();
    for needle in [
        "export pure func trailingZerosU32(x: u32): usize",
        "export func asBytes<T: Pod>(src: T[]): u8[]",
        "export func fromBytes<T: Pod>(bytes: u8[]): T[]?",
        "if elemSize == 0 || bytes.len % elemSize != 0",
        "if bytes.len > 0 && elemAlign > 1 && addr % elemAlign != 0",
        "ptrSlice<T>(ptrCast<T>(p), count)",
    ] {
        assert!(slice_src.contains(needle), "std.slice missing {needle}");
    }
    let list_src = std::fs::read_to_string(root.join("kor1/std/list.kr")).unwrap();
    for needle in [
        "export struct UninitSlice<T>",
        "export type InitSlice<T> = UninitSlice<T>",
        "export func initialized(): usize",
        "export func write(idx: usize, move val: T)",
        "export func push(move val: T): bool",
        "export inout func fillBytes(n: usize, byte: u8)",
        "export inout func fillZeroed(n: usize)",
        "export inout func extendSpareZeroed(n: usize, writer: fn(T[]): usize)",
        "export inout func extendSpareUninit(n: usize, writer: fn(UninitSlice<T>): void)",
        "export func fillBytes<T: Pod>(inout xs: List<T>, n: usize, byte: u8)",
        "export func fillZeroed<T: Zeroable>(inout xs: List<T>, n: usize)",
        "export func extendSpare<T: Pod>(inout xs: List<T>, src: T[])",
        "export func extendSpareZeroed<T: Zeroable>",
        "export func extendSpareUninit<T: Movable + Droppable>",
        "staticAssert(isPod<T>(), \"fillBytes requires Pod elements\")",
        "staticAssert(isZeroable<T>(), \"fillZeroed requires Zeroable elements\")",
        "staticAssert(isPod<T>(), \"extendSpare requires Pod elements\")",
        "staticAssert(isZeroable<T>(), \"extendSpareZeroed requires Zeroable elements\")",
        "staticAssert(!isPinned<T>() && !isLinear<T>(), \"extendSpareUninit requires Movable + Droppable elements\")",
        "staticAssert(isTrivial<T>(), \"appendSlice requires Trivial elements\")",
    ] {
        assert!(list_src.contains(needle), "std.list missing {needle}");
    }

    let positives = [
        "large_struct_page_boundary_and_flatmap_layout",
        "capability_lattice_trivial_zeroable_pod_and_as_bytes",
        "list_extend_spare_three_tier_pod_zeroable_uninit",
        "rfc0013_grammar_parse_interface_refinement_and_fn_modes",
    ];
    for name in positives {
        let path = positive_fixture(name);
        let text = std::fs::read_to_string(&path).unwrap();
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
    let negatives = [
        "pod_rejects_bool_and_padding_struct",
        "zeroable_rejects_nonnull_ptr_and_nonzero_enum",
        "pod_rejects_optimal_layout_struct",
        "trivial_rejects_owned_drop_class",
    ];
    for name in negatives {
        let path = compile_fail_fixture(name);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.lines().count() <= 2000, "{name}: exceeds 2000 lines");
        assert_eq!(
            text.lines().next(),
            Some("#compile_fail(E0208)"),
            "{name}: missing bare compile_fail header"
        );
        assert!(
            !text.contains("// Sprint "),
            "{name}: has archaeology comments"
        );
    }
}
