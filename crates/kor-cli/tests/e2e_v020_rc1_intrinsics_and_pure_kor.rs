#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 67 (v0.2.0-rc.1): core memory intrinsics with bulk Wasm lowering,
//! pure KOR BLAKE3/string/DiagCapture/allocator associations, reduced
//! `sys.rt` runtime extern table, and opaque-handle flagship simulation.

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
        assert!(status.success(), "failed to build kor-kir-capi staticlib");
    });
}

fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let suffix = std::env::consts::EXE_SUFFIX;
        let tag = format!("kor-e2e-v020rc1-{}", std::process::id());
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
        .join(format!("kor-e2e-v020rc1-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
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
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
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

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn leb_u32(bytes: &[u8], pos: &mut usize) -> u32 {
    let mut value = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = bytes[*pos];
        *pos += 1;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

fn wasm_name(bytes: &[u8], pos: &mut usize) -> String {
    let len = leb_u32(bytes, pos) as usize;
    let name = String::from_utf8_lossy(&bytes[*pos..*pos + len]).into_owned();
    *pos += len;
    name
}

fn wasm_imports(bytes: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if bytes.len() < 8 {
        return out;
    }
    let mut pos = 8usize;
    while pos < bytes.len() {
        let section_id = bytes[pos];
        pos += 1;
        let len = leb_u32(bytes, &mut pos) as usize;
        let end = pos + len;
        if section_id == 2 {
            let mut q = pos;
            let count = leb_u32(bytes, &mut q);
            for _ in 0..count {
                let module = wasm_name(bytes, &mut q);
                let field = wasm_name(bytes, &mut q);
                let kind = bytes[q];
                q += 1;
                match kind {
                    0 => {
                        let _ = leb_u32(bytes, &mut q);
                    }
                    1 | 2 => {
                        let flags = bytes[q];
                        q += 1;
                        let _ = leb_u32(bytes, &mut q);
                        if flags & 1 != 0 {
                            let _ = leb_u32(bytes, &mut q);
                        }
                    }
                    3 => {
                        q += 2;
                    }
                    _ => break,
                }
                out.push((module, field));
            }
        }
        pos = end;
    }
    out
}

#[test]
fn wasm32_emits_bulk_memory_copy_fill_with_zero_rt_mem_imports() {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let dir = stage_root("bulk-mem");
    let src_path = dir.join("bulk_mem.kr");
    let src = r#"module main

import core.intrinsics.mem { memCopy, memMove, memSet }

export func main(): i32 {
    let src: u8[8] = [1, 2, 3, 4, 5, 6, 7, 8]
    let dst: u8[8] = [0; 8]
    raw {
        memSet(dst[0..8].mutPtr(), 0, 8)
        memCopy(dst[0..8].mutPtr(), src[0..8].ptr, 8)
        memMove(ptrAdd(dst[0..8].mutPtr(), 2), dst[0..8].ptr, 6)
    }
    if dst[0] != 1 || dst[2] != 1 || dst[7] != 6 {
        return 1
    }
    return 42
}
"#;
    std::fs::write(&src_path, src).unwrap();

    let kbc = dir.join("bulk_mem.kbc");
    let src_s = src_path.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, out, err) = run_worker(&["emit", &src_s, "-o", &kbc_s], &root);
    assert_eq!(code, 0, "bulk mem emit failed: {out}\n{err}");
    let kbc_bytes = std::fs::read(&kbc).unwrap();
    for removed in ["kor_rt_memset", "kor_rt_memmove"] {
        assert!(
            !contains_bytes(&kbc_bytes, removed.as_bytes()),
            "emitted KBC still references {removed}"
        );
    }

    let wasm = dir.join("bulk_mem.wasm");
    let wasm_s = wasm.to_string_lossy().into_owned();
    let (code, out, err) = run_kor(
        &["build", &src_s, "--target", "wasm32", "-o", &wasm_s],
        &root,
    );
    assert_eq!(code, 0, "wasm32 bulk-mem build failed: {out}\n{err}");
    let bytes = std::fs::read(&wasm).unwrap();
    assert!(
        contains_bytes(&bytes, &[0xFC, 0x0A, 0x00, 0x00]),
        "wasm32 module must emit direct memory.copy (0xFC 0x0A)"
    );
    assert!(
        contains_bytes(&bytes, &[0xFC, 0x0B, 0x00]),
        "wasm32 module must emit direct memory.fill (0xFC 0x0B)"
    );
    let imports = wasm_imports(&bytes);
    for (module, field) in &imports {
        for needle in ["kor_rt_mem", "__kor_intrin", "memset", "memmove", "memcpy"] {
            assert!(
                !module.contains(needle) && !field.contains(needle),
                "wasm32 module must not import runtime memory helper: {module}.{field}"
            );
        }
    }
    assert!(
        !contains_bytes(&bytes, b"__kor_intrin_mem_"),
        "synthetic intrinsic symbol must be lowered, not imported"
    );

    let driver = dir.join("driver.js");
    std::fs::write(
        &driver,
        r#"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.error('bad result', got); process.exit(1); }
  console.log('BULK_MEM_OK 42');
})().catch((error) => { console.error(error); process.exit(1); });
"#,
    )
    .unwrap();
    let run = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .expect("run node wasm bulk mem driver");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success(), "node bulk mem failed: {text}");
    assert!(text.contains("BULK_MEM_OK 42"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pure_kor_blake3_bit_exact_vectors_native_and_wasm32() {
    let root = kor1_root();
    let dir = stage_root("blake3");
    let fixture = root
        .join("tests/conformance/0.0.4/positive/std_blake3_official_vectors_single_and_multi_chunk/main.kr");
    let src_s = fixture.to_string_lossy().into_owned();

    let kbc = dir.join("blake3.kbc");
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, out, err) = run_worker(&["emit", &src_s, "-o", &kbc_s], &root);
    assert_eq!(code, 0, "blake3 fixture emit failed: {out}\n{err}");
    let bytes = std::fs::read(&kbc).unwrap();
    assert!(!contains_bytes(&bytes, b"kor_rt_blake3"));

    let native_exe = dir.join("blake3.exe");
    let exe_s = native_exe.to_string_lossy().into_owned();
    let (code, out, err) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], &root);
    assert_eq!(code, 0, "native blake3 build failed: {out}\n{err}");
    let native = Command::new(&native_exe)
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        native.status.code(),
        Some(42),
        "native official BLAKE3 vectors failed: {} {}",
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&native.stderr)
    );

    if node_available() {
        let wasm = dir.join("blake3.wasm");
        let wasm_s = wasm.to_string_lossy().into_owned();
        let (code, out, err) = run_kor(
            &["build", &src_s, "--target", "wasm32", "-o", &wasm_s],
            &root,
        );
        assert_eq!(code, 0, "wasm32 blake3 build failed: {out}\n{err}");
        let driver = dir.join("driver.js");
        std::fs::write(
            &driver,
            r#"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.error('bad result', got); process.exit(1); }
  console.log('BLAKE3_OK 42');
})().catch((error) => { console.error(error); process.exit(1); });
"#,
        )
        .unwrap();
        let run = Command::new("node")
            .arg(&driver)
            .arg(&wasm)
            .stdin(Stdio::null())
            .output()
            .expect("run node wasm blake3 driver");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(run.status.success(), "node blake3 failed: {text}");
        assert!(text.contains("BLAKE3_OK 42"), "{text}");
    }

    let module = std::fs::read_to_string(root.join("kor1/std/hash/blake3.kr"))
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        module.contains("export realm Blake3Realm = allow {}"),
        "std.hash.blake3 must declare Blake3Realm = allow {{}}"
    );
    assert!(
        module.contains(
            "export\nrealm Blake3Realm\npure func blake3Hash(data: u8[], inout out: u8[])"
        ),
        "std.hash.blake3 must expose a pure, Blake3Realm-checked hash entry point"
    );
    assert!(
        module.contains(
            "export\nrealm Blake3Realm\npure func blake3Digest(data: u8[], inout out: u8[])"
        ),
        "std.hash.blake3 must keep the blake3Digest compatibility entry point"
    );
    let code_lines = module
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//"))
        .collect::<Vec<_>>();
    for forbidden in [
        "extern \"C\"",
        "kor_rt_",
        "List<",
        "HeapAlloc",
        "kor_rt_blake3",
    ] {
        assert!(
            code_lines.iter().all(|line| !line.contains(forbidden)),
            "pure KOR BLAKE3 module must not contain {forbidden}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sys_rt_extern_count_reduced_and_check_types_split_verified() {
    let root = kor1_root();
    let rt = std::fs::read_to_string(root.join("kor1/sys/rt.kr")).unwrap();
    let mut externs = Vec::new();
    for line in rt.lines() {
        if line.contains("extern \"C\" func ") {
            let after = line.split("extern \"C\" func ").nth(1).unwrap();
            let name = after
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            externs.push(name);
        }
    }
    assert_eq!(
        externs.len(),
        0,
        "Sprint 68 removed every sys.rt extern declaration: {externs:?}"
    );
    let mut unique = externs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 0, "sys.rt extern names must be empty");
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
            !externs.iter().any(|name| name == removed),
            "sys.rt still declares removed extern {removed}"
        );
    }

    let check_types = std::fs::read_to_string(root.join("kor1/sema/check_types.kr")).unwrap();
    let check_types_lines = check_types.lines().count();
    assert!(
        check_types_lines <= 1400,
        "kor1/sema/check_types.kr must stay <= 1400 lines, got {check_types_lines}"
    );
    let check_caps_path = root.join("kor1/sema/check_caps.kr");
    assert!(
        check_caps_path.is_file(),
        "check_caps.kr split module missing"
    );
    let check_caps = std::fs::read_to_string(&check_caps_path).unwrap();
    assert!(
        check_caps.contains("module sema.check_caps")
            && check_caps.contains("capMovableSubst")
            && check_caps.contains("capPodSubst")
            && check_caps.contains("capHasPaddingSubst"),
        "check_caps.kr must own the structural capability lattice"
    );
    let ws = std::fs::read_to_string(root.join("kor1/kor.ws")).unwrap();
    assert!(
        ws.contains("\"sema.check_caps\""),
        "sema.check_caps must be registered in kor.ws"
    );
    let check_impl = std::fs::read_to_string(root.join("kor1/sema/check_impl.kr")).unwrap();
    assert!(
        check_impl.contains("import sema.check_caps"),
        "check_impl must import the split capability module"
    );

    let alloc = std::fs::read_to_string(root.join("kor1/std/alloc.kr"))
        .unwrap()
        .replace("\r\n", "\n");
    for needle in [
        "export realm FrameAllocRealm = allow { Alloc.Frame }",
        "export interface IAllocator<E: effects = {}> {\n    type Effects: effects",
        "export interface IFrameAllocator: IAllocator {\n    type Effects: effects = { Alloc.Frame }",
        "export struct HeapAlloc: IAllocator< { Alloc.Heap }> {\n    type Effects: effects = { Alloc.Heap }",
        "export struct ArenaAlloc: IFrameAllocator {\n    type Effects: effects = { Alloc.Frame }",
        "export struct AnyStaticAlloc: IAllocator< { Alloc.Heap }> {\n    type Effects: effects = { Alloc.Heap }",
        "export struct AnyFrameAlloc: IFrameAllocator {\n    type Effects: effects = { Alloc.Frame }",
    ] {
        assert!(
            alloc.contains(needle),
            "std.alloc missing explicit RFC-0017 realm/effects declaration: {needle}"
        );
    }
    assert!(
        !alloc.contains("forbids"),
        "std.alloc must not contain retired `forbids` syntax"
    );

    let hygiene = Command::new("python")
        .current_dir(&root)
        .arg(".github/scripts/check_hygiene.py")
        .output()
        .expect("spawn check_hygiene.py");
    let hygiene_text = format!(
        "{}{}",
        String::from_utf8_lossy(&hygiene.stdout),
        String::from_utf8_lossy(&hygiene.stderr)
    );
    assert!(hygiene.status.success(), "hygiene failed: {hygiene_text}");
    assert!(
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK") && hygiene_text.contains("rt_externs=0"),
        "unexpected hygiene output: {hygiene_text}"
    );
}

#[test]
fn kor1_rejects_retired_forbids_syntax() {
    let kor1 = build_kor1_stage1();
    let tmp = std::env::temp_dir().join("kor1_forbids_retired_test.kr");
    std::fs::write(
        &tmp,
        "module main\nfunc legacy() forbids { Blocking } {}\nexport func main(): i32 => 0\n",
    )
    .unwrap();
    let out = Command::new(kor1)
        .args(["check", "--machine"])
        .arg(&tmp)
        .output()
        .expect("run kor1 check --machine");
    let _ = std::fs::remove_file(&tmp);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "kor1 must reject retired `forbids` syntax; stdout={stdout}"
    );
    assert!(
        stdout.contains("KOR1_CHECK_PARSE_FAIL"),
        "expected KOR1_CHECK_PARSE_FAIL for retired `forbids`, got: {stdout}"
    );
}

#[test]
fn kor1_rejects_retired_poly_syntax() {
    let kor1 = build_kor1_stage1();
    let tmp = std::env::temp_dir().join("kor1_poly_retired_test.kr");
    std::fs::write(&tmp, "module main\ninterface IFoo { in func go(): i32 }\nfunc run(in p: poly<IFoo>): i32 => p.go()\nexport func main(): i32 => 0\n").unwrap();
    let out = Command::new(kor1)
        .args(["check", "--machine"])
        .arg(&tmp)
        .output()
        .expect("run kor1 check --machine");
    let _ = std::fs::remove_file(&tmp);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "kor1 must reject retired `poly<...>` syntax; stdout={stdout}"
    );
    assert!(
        stdout.contains("KOR1_CHECK_PARSE_FAIL") || stdout.contains("E0203"),
        "expected parse or unresolved-type failure for retired `poly<...>`, got: {stdout}"
    );
}

#[test]
fn flagship_sim_opaque_handle_zero_rt_ctx_and_bit_exact_checksum() {
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_main = root.join("examples/flagship_sim/sim_main.kr");
    let sim_src = std::fs::read_to_string(&sim).unwrap().replace("\r\n", "\n");
    for needle in [
        "export func sim_create(seed: u64, count: u32): usize uses { Alloc.Heap }",
        "export func sim_destroy(handle: usize)",
        "export func sim_step(handle: usize, dt: f32, ax: f32, ay: f32, attract: u32) forbids { Blocking, Unbounded, Foreign }",
        "export func sim_render_buf_ptr(handle: usize): usize",
        "export func sim_count(handle: usize): u32",
        "export func sim_checksum(handle: usize): u64",
        "staticAssert(isPod<Particle>(), \"Particle render layout must be Pod\")",
    ] {
        assert!(sim_src.contains(needle), "sim.kr missing {needle}");
    }
    for forbidden in [
        "kor_rt_ctx_push_ptr",
        "kor_rt_ctx_cur",
        "SIM_CTX_CHANNEL",
        "channel 15",
    ] {
        assert!(
            !sim_src.contains(forbidden),
            "opaque flagship sim must not use {forbidden}"
        );
    }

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
        .unwrap_or_else(|| panic!("missing native checksum: {native_out}"))
        .trim()
        .to_ascii_lowercase();
    assert_eq!(native_checksum, "e19ce048578431aa");

    if node_available() {
        let dir = stage_root("flagship");
        let wasm = dir.join("sim.wasm");
        let wasm_s = wasm.to_string_lossy().into_owned();
        let (code, out, err) = run_kor(
            &[
                "build",
                sim.to_str().unwrap(),
                "--target",
                "wasm32",
                "--lib",
                "-o",
                &wasm_s,
            ],
            &root,
        );
        assert_eq!(code, 0, "wasm32 flagship build failed: {out}\n{err}");
        let bytes = std::fs::read(&wasm).unwrap();
        assert!(
            bytes.windows(2).any(|w| w[0] == 0xfd),
            "flagship wasm32 must keep SIMD128 0xFD instructions"
        );
        let driver = dir.join("driver.js");
        std::fs::write(
            &driver,
            r#"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  for (const name of ['sim_create', 'sim_destroy', 'sim_step', 'sim_render_buf_ptr', 'sim_count', 'sim_checksum']) {
    if (typeof e[name] !== 'function') throw new Error('missing export ' + name);
  }
  if ('sim_init' in e) throw new Error('legacy sim_init still exported');
  const handle = e.sim_create(42n, 256);
  if (handle === 0n || handle === 0) throw new Error('null handle');
  const count = e.sim_count(handle);
  if (count !== 256) throw new Error('bad count ' + count);
  const ptr = Number(e.sim_render_buf_ptr(handle));
  if (!Number.isSafeInteger(ptr) || ptr <= 0 || (ptr & 15) !== 0) throw new Error('bad ptr ' + ptr);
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
  e.sim_destroy(handle);
  console.log(JSON.stringify({ count, ptr, checksum, finite, bounds }));
})().catch((error) => { console.error(error && error.stack ? error.stack : String(error)); process.exit(1); });
"#,
        )
        .unwrap();
        let run = Command::new("node")
            .arg(&driver)
            .arg(&wasm)
            .stdin(Stdio::null())
            .output()
            .expect("run node flagship driver");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(run.status.success(), "node flagship failed: {text}");
        let json_line = text
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or_else(|| panic!("missing JSON: {text}"));
        let value: serde_json::Value = serde_json::from_str(json_line).unwrap();
        assert_eq!(value["count"], 256);
        assert_eq!(value["finite"], true);
        assert_eq!(value["bounds"], true);
        assert_eq!(
            value["checksum"].as_str().unwrap(),
            native_checksum,
            "native/wasm32 flagship checksum must match bit-for-bit"
        );
        assert_eq!(value["checksum"].as_str().unwrap(), "e19ce048578431aa");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
