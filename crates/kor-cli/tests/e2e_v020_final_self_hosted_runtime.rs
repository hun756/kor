#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 68 (v0.2.0 final): self-hosted PAL/pure-KOR runtime.
//!
//! Covers the four end-to-end locks: direct AOT binaries link without the
//! Rust `kor_rt_*` shim, pure KOR panic formatting exits 101, wasm32 flagship
//! imports zero `kor_rt_*` host symbols with a bit-exact checksum, and the
//! `sys.rt` / parser split / hygiene invariants hold.

use std::collections::BTreeSet;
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
        let tag = format!("kor-e2e-v020final-{}", std::process::id());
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
        .join(format!("kor-e2e-v020final-{label}-{}", std::process::id()));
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
        .env_remove("KOR_TARGET")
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
        .env_remove("KOR_TARGET")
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
fn aot_binary_links_with_zero_rust_kor_rt_shim_symbols() {
    let root = kor1_root();
    let dir = stage_root("aot-link");
    let src_path = dir.join("aot_link_probe.kr");
    let src = r#"module main

import sys.pal { alloc, dealloc }

export func main(): i32 uses { Alloc.Heap } {
    if const p = alloc(32, 16) {
        dealloc(p, 32, 16)
        return 42
    }
    return 1
}
"#;
    std::fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("aot_link_probe{}", std::env::consts::EXE_SUFFIX));
    let (code, out, err) = run_kor(
        &[
            "build",
            src_path.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "AOT build failed: {out}\n{err}");
    assert!(
        exe.is_file(),
        "AOT build did not produce an executable: {out}\n{err}"
    );

    let run = Command::new(&exe)
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("run AOT binary");
    assert_eq!(
        run.status.code(),
        Some(42),
        "AOT binary result: {} {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );

    let bytes = std::fs::read(&exe).unwrap();
    assert!(bytes.len() > 1024, "AOT binary unexpectedly tiny");
    for forbidden in [
        b"kor_rt_".as_slice(),
        b"kor_capi_".as_slice(),
        b"kor_kabi_".as_slice(),
    ] {
        assert!(
            !contains_bytes(&bytes, forbidden),
            "AOT binary must not embed Rust runtime shim symbol {}",
            String::from_utf8_lossy(forbidden)
        );
    }
    let shim_objects = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.ends_with(".obj")
                || name.ends_with(".o")
                || name.ends_with(".lib")
                || name.ends_with(".a")
        })
        .count();
    assert_eq!(
        shim_objects, 0,
        "unexpected shim object files left in build directory"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rt_panic_pure_kor_formats_location_and_exits_101() {
    let root = kor1_root();
    let panic_src = std::fs::read_to_string(root.join("kor1/rt/panic.kr")).unwrap();
    assert!(
        panic_src.contains("module rt.panic"),
        "rt/panic.kr must be the pure KOR panic module"
    );
    assert!(
        !panic_src.contains("extern \"C\""),
        "rt/panic.kr must not declare raw OS externs"
    );
    assert!(
        !panic_src.contains("kor_rt_"),
        "rt/panic.kr must not reference the legacy Rust kor_rt_* shim"
    );
    assert!(
        panic_src.contains("import sys.pal { panicWrite, exitProcess }"),
        "pure KOR panic path must format then call sys.pal panicWrite/exitProcess"
    );

    let dir = stage_root("panic");
    let src_path = dir.join("tpanic.kr");
    let src = r#"module main

func compute(x: i32): i32 {
    assert(x > 100)
    return x
}

export func main(): i32 {
    return compute(1)
}
"#;
    std::fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("tpanic{}", std::env::consts::EXE_SUFFIX));
    let (code, out, err) = run_kor(
        &[
            "build",
            src_path.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "panic probe build failed: {out}\n{err}");
    let bytes = std::fs::read(&exe).unwrap();
    assert!(
        !contains_bytes(&bytes, b"kor_rt_"),
        "panic AOT binary must not link the Rust kor_rt_* shim"
    );
    let run = Command::new(&exe)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .expect("run panic probe");
    assert_eq!(
        run.status.code(),
        Some(101),
        "pure KOR panic must exit 101: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("kor panic[T1]: assertion failed at"),
        "missing pure KOR panic prefix/reason: {stderr}"
    );
    assert!(
        stderr.contains("tpanic.kr:4:"),
        "missing exact source location: {stderr}"
    );
    assert!(
        stderr.contains("in compute"),
        "missing enclosing function name: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wasm32_flagship_sim_zero_kor_rt_imports_and_bit_exact_checksum() {
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_src = std::fs::read_to_string(&sim).unwrap();
    assert!(
        sim_src.contains("import sys.pal { alloc, dealloc }"),
        "flagship sim must obtain allocation from sys.pal, not the legacy rt shim"
    );
    assert!(
        !sim_src.contains("kor_rt_"),
        "flagship sim must not reference kor_rt_* symbols"
    );

    let dir = stage_root("wasm-flagship");
    let wasm = dir.join("sim.wasm");
    let (code, out, err) = run_kor(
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
    assert_eq!(code, 0, "wasm32 flagship build failed: {out}\n{err}");
    let bytes = std::fs::read(&wasm).unwrap();
    assert!(
        !contains_bytes(&bytes, b"kor_rt_"),
        "wasm32 flagship module must contain zero kor_rt_* references"
    );
    assert!(
        bytes.windows(2).any(|w| w[0] == 0xfd),
        "flagship wasm32 must keep SIMD128 0xFD instructions"
    );
    assert!(
        bytes.iter().enumerate().any(|(i, b)| *b == 0xfc
            && (bytes.get(i + 1) == Some(&0x0a) || bytes.get(i + 1) == Some(&0x0b))),
        "flagship wasm32 must keep bulk-memory 0xFC 0x0A/0x0B instructions"
    );
    let imports = wasm_imports(&bytes);
    for (module, field) in &imports {
        assert!(
            !module.contains("kor_rt_") && !field.contains("kor_rt_"),
            "wasm32 flagship must have zero kor_rt_* host imports, found {module}.{field}"
        );
    }

    if !node_available() {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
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
  const handle = e.sim_create(42n, 256);
  if (handle === 0n || handle === 0) throw new Error('null handle');
  const count = e.sim_count(handle);
  if (count !== 256) throw new Error('bad count ' + count);
  const ptr = Number(e.sim_render_buf_ptr(handle));
  if (!Number.isSafeInteger(ptr) || ptr <= 0 || (ptr & 15) !== 0) throw new Error('bad ptr ' + ptr);
  for (let step = 0; step < 120; step++) e.sim_step(handle, 0.015625, 0.75, 0.25, 1);
  const checksum = BigInt.asUintN(64, e.sim_checksum(handle)).toString(16).padStart(16, '0');
  e.sim_destroy(handle);
  console.log(JSON.stringify({ count, ptr, checksum }));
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
    assert_eq!(value["checksum"].as_str().unwrap(), "e19ce048578431aa");
    let _ = std::fs::remove_dir_all(&dir);
}

fn pal_export_signatures(src: &str) -> BTreeSet<String> {
    src.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("export func ") || line.starts_with("export pure func "))
        .map(|line| {
            line.split(" => ")
                .next()
                .unwrap_or(line)
                .split('{')
                .next()
                .unwrap_or(line)
                .trim()
                .to_string()
        })
        .collect()
}

#[test]
fn zero_kor_rt_externs_parser_decl_split_and_hygiene_verified() {
    let root = kor1_root();
    let rt = std::fs::read_to_string(root.join("kor1/sys/rt.kr")).unwrap();
    assert!(
        !rt.contains("extern \"C\""),
        "kor1/sys/rt.kr must declare zero extern \"C\" functions"
    );
    assert!(
        rt.lines()
            .filter(|line| line.trim_start().starts_with("extern "))
            .count()
            == 0,
        "kor1/sys/rt.kr must contain zero extern declarations"
    );
    assert!(
        rt.contains("import sys.pal")
            && rt.contains("import rt.context")
            && rt.contains("import rt.panic"),
        "kor1/sys/rt.kr must be a thin compatibility facade over sys.pal + rt.*"
    );

    let parser_decl_path = root.join("kor1/syntax/parser_decl.kr");
    let parser_items_path = root.join("kor1/syntax/parser_decl_items.kr");
    let parser_decl = std::fs::read_to_string(&parser_decl_path).unwrap();
    let parser_items = std::fs::read_to_string(&parser_items_path).unwrap();
    let decl_lines = parser_decl.lines().count();
    let item_lines = parser_items.lines().count();
    assert!(
        decl_lines <= 1400,
        "parser_decl.kr must stay <= 1400 lines, got {decl_lines}"
    );
    assert!(
        item_lines <= 1400,
        "parser_decl_items.kr must stay <= 1400 lines, got {item_lines}"
    );
    assert!(
        parser_items.contains("module syntax.parser_decl_items"),
        "parser_decl_items.kr has the wrong module header"
    );
    assert!(
        parser_decl.contains("import syntax.parser_decl_items"),
        "parser_decl.kr must consume the split declaration helpers"
    );
    let ws = std::fs::read_to_string(root.join("kor1/kor.ws")).unwrap();
    assert!(
        ws.contains("\"syntax.parser_decl_items\""),
        "parser_decl_items must be registered in kor.ws"
    );
    assert!(
        ws.contains("windows = \"sys.pal_windows\"")
            && ws.contains("linux = \"sys.pal_linux\"")
            && ws.contains("wasm32 = \"sys.pal_wasm\""),
        "kor.ws must carry the manifest PAL target mapping"
    );

    let mut base_sigs = BTreeSet::new();
    for (index, file) in [
        "kor1/sys/pal.kr",
        "kor1/sys/pal_windows.kr",
        "kor1/sys/pal_linux.kr",
        "kor1/sys/pal_wasm.kr",
        "kor1/sys/pal/sim.kr",
    ]
    .iter()
    .enumerate()
    {
        let src = std::fs::read_to_string(root.join(file)).unwrap();
        assert!(
            src.lines().next() == Some("module sys.pal"),
            "{file} must declare module sys.pal"
        );
        let sigs = pal_export_signatures(&src);
        assert!(!sigs.is_empty(), "{file} has no PAL exports");
        if index == 0 {
            base_sigs = sigs;
        } else {
            assert_eq!(
                sigs, base_sigs,
                "{file} must export the identical sys.pal signature set"
            );
        }
        for line in src.lines() {
            if line.contains("extern \"C\"") {
                assert!(
                    !line.contains("export raw extern \"C\"") && line.contains("@trust_effects("),
                    "bare OS ABI extern in {file}: {line}"
                );
            }
        }
        let parsed = run_worker(&["parse", file], &root);
        assert_eq!(
            parsed.0, 0,
            "PAL file must independently parse: {file}: {} {}",
            parsed.1, parsed.2
        );
        assert!(
            parsed.1.starts_with("KOR1_PARSE_OK"),
            "unexpected parse output for {file}: {}",
            parsed.1
        );
    }

    let banned_core = stage_root("core-ban");
    let banned_entry = banned_core.join("main.kr");
    std::fs::write(
        &banned_entry,
        "module core.intrinsics\n\nimport sys.pal { alloc }\n\nexport func grab(): u8* {\n    return alloc(8, 8)\n}\n",
    )
    .unwrap();
    let (code, out, err) = run_worker(
        &["check", "--machine", banned_entry.to_str().unwrap()],
        &root,
    );
    let combined = format!("{out}{err}");
    assert_ne!(
        code, 0,
        "core module import of sys.pal must be rejected: {combined}"
    );
    assert!(
        combined.contains("E0570") || combined.contains("layer"),
        "core import ban must surface a layer boundary diagnostic: {combined}"
    );
    let _ = std::fs::remove_dir_all(&banned_core);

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
    assert!(
        hygiene.status.success(),
        "check_hygiene.py failed: {hygiene_text}"
    );
    assert!(
        hygiene_text.contains("KOR1_SOURCE_HYGIENE_OK files=202 rt_externs=0"),
        "unexpected hygiene output: {hygiene_text}"
    );
}
