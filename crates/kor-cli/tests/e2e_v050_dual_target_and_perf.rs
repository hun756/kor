#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 50 (v0.5.0): single-source flagship native DLL + wasm32 SIMD
//! parity, canonical POSIX audit diff paths across working directories,
//! str/String switch execution on both targets, and deterministic parallel
//! parse/ingest under JOBS/rel/abs variations.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn ensure_capi_staticlib() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let status = Command::new("cargo")
            .current_dir(kor1_root())
            .args(["build", "-p", "kor-kir-capi"])
            .status()
            .unwrap();
        assert!(status.success(), "failed to build kor_kir_capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v050-{}", std::process::id());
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

fn stage_dir(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v050-{label}-{}", std::process::id()));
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

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let out = Command::new(kor())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", &worker)
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .output()
        .expect("spawn kor");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker(args: &[&str], cwd: &Path, jobs: Option<&str>) -> (i32, String, String, Vec<u8>) {
    let worker = build_kor1_stage1().clone();
    let out_path = args
        .iter()
        .position(|a| *a == "-o")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let mut cmd = Command::new(&worker);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
    match jobs {
        Some(value) => {
            cmd.env("KOR1_JOBS", value);
        }
        None => {
            cmd.env_remove("KOR1_JOBS");
        }
    }
    let out = cmd.output().expect("spawn kor1 worker");
    let bytes = out_path
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        bytes,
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

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for cand in [format!("{name}.exe"), name.to_string()] {
            let p = dir.join(&cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Native shared-library file name the platform linker resolves for
/// `-l<stem>`.
fn shared_lib_path(dir: &Path, stem: &str) -> PathBuf {
    if cfg!(target_os = "windows") {
        dir.join(format!("{stem}.dll"))
    } else if cfg!(target_os = "macos") {
        dir.join(format!("lib{stem}.dylib"))
    } else {
        dir.join(format!("lib{stem}.so"))
    }
}

/// Points the dynamic loader at freshly built shared libraries.
fn with_lib_search_path(command: &mut Command, dir: &Path) {
    if cfg!(target_os = "windows") {
        return;
    }
    let key = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = std::env::var_os(key) {
        paths.extend(std::env::split_paths(&existing));
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        command.env(key, joined);
    }
}

fn run_output(cmd: &mut Command) -> (i32, String, String) {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const C_DRIVER: &str = r#"#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include "flagship.h"

static uint32_t fbits(float f) {
    uint32_t u;
    memcpy(&u, &f, sizeof(u));
    return u;
}

static KorStr ks(const char *s) {
    KorStr r;
    r.ptr = (const uint8_t *)s;
    r.len = strlen(s);
    return r;
}

static void fill_body(SimBody *b, float x, float y, float vx, float vy, float mass, uint32_t flags) {
    b->x = x; b->y = y; b->vx = vx; b->vy = vy; b->mass = mass; b->flags = flags;
}

static void print_body(const char *tag, const SimBody *b) {
    printf("%s=%08x %08x %08x %08x %08x %u\n", tag,
           fbits(b->x), fbits(b->y), fbits(b->vx), fbits(b->vy), fbits(b->mass), b->flags);
}

int main(void) {
    printf("abi=%016llx\n", (unsigned long long)kor_abi_hash());
    if (kor_abi_hash() != KOR_ABI_HASH) return 1;

    SimBody b;
    fill_body(&b, 1.0f, 2.0f, 3.0f, 4.0f, 2.0f, 0u);
    SimBody out;
    memset(&out, 0, sizeof(out));
    stepSimd4(&b, 0.5f, &out);
    print_body("simd", &out);

    fill_body(&b, 1.0f, 2.0f, 3.0f, 4.0f, 2.0f, 0u);
    int32_t res = -99;
    int32_t err = -99;
    int32_t st = stepBody(&b, 0.5f, &res, &err);
    printf("body_ok=%d %d %d\n", st, res, err);
    print_body("body_after", &b);

    fill_body(&b, 1.0f, 2.0f, 3.0f, 4.0f, 2.0f, 0u);
    res = -99;
    err = -99;
    st = stepBody(&b, -1.0f, &res, &err);
    printf("body_invalid=%d %d %d\n", st, res, err);

    fill_body(&b, 1000000.0f, 0.0f, 10.0f, 0.0f, 1.0f, 5u);
    res = -99;
    err = -99;
    st = stepBody(&b, 1.0f, &res, &err);
    printf("body_overflow=%d %d %d\n", st, res, err);

    printf("tags=%lld %lld %lld %lld\n",
           (long long)tagWeight(ks("player")),
           (long long)tagWeight(ks("boss")),
           (long long)tagWeight(ks("elite")),
           (long long)tagWeight(ks("npc")));

    SimWorld *w = world_new();
    int present = w != 0 ? 1 : 0;
    long long r1 = world_record(w);
    long long r2 = world_record(w);
    long long steps = world_steps(w);
    long long destroyed = world_destroyed(w);
    SimWorld_destroy(w);
    printf("world=%d %lld %lld %lld %lld destroy=ok\n", present, r1, r2, steps, destroyed);
    return 0;
}
"#;

const WASM_DRIVER_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  const mem = () => new DataView(e.memory.buffer);
  const alloc = (n) => Number(e.kor_wasm_alloc(BigInt(n), 8n));
  const hex16 = (v) => BigInt.asUintN(64, BigInt(v)).toString(16).padStart(16, '0');
  const hex32 = (off) => mem().getUint32(off, true).toString(16).padStart(8, '0');
  const fillBody = (ptr, x, y, vx, vy, mass, flags) => {
    const d = mem();
    d.setFloat32(ptr, x, true);
    d.setFloat32(ptr + 4, y, true);
    d.setFloat32(ptr + 8, vx, true);
    d.setFloat32(ptr + 12, vy, true);
    d.setFloat32(ptr + 16, mass, true);
    d.setUint32(ptr + 20, flags, true);
  };
  const bodyLine = (tag, ptr) => {
    console.log(tag + '=' + [0, 4, 8, 12, 16].map((o) => hex32(ptr + o)).join(' ') + ' ' + mem().getUint32(ptr + 20, true));
  };
  const tagWeight = (s) => {
    const sp = alloc(s.length + 1);
    const d = mem();
    for (let i = 0; i < s.length; i++) d.setUint8(sp + i, s.charCodeAt(i));
    const kp = alloc(16);
    d.setBigUint64(kp, BigInt(sp), true);
    d.setBigUint64(kp + 8, BigInt(s.length), true);
    return String(e.tagWeight(BigInt(kp)));
  };

  console.log('abi=' + hex16(e.kor_abi_hash()));
  const b = alloc(24);
  const out = alloc(24);
  fillBody(b, 1.0, 2.0, 3.0, 4.0, 2.0, 0);
  e.stepSimd4(BigInt(b), 0.5, BigInt(out));
  bodyLine('simd', out);

  fillBody(b, 1.0, 2.0, 3.0, 4.0, 2.0, 0);
  const rp = alloc(8);
  const ep = alloc(8);
  mem().setInt32(rp, -99, true);
  mem().setInt32(ep, -99, true);
  let st = e.stepBody(BigInt(b), 0.5, BigInt(rp), BigInt(ep));
  let res = mem().getInt32(rp, true);
  let err = mem().getInt32(ep, true);
  console.log('body_ok=' + st + ' ' + res + ' ' + err);
  bodyLine('body_after', b);

  fillBody(b, 1.0, 2.0, 3.0, 4.0, 2.0, 0);
  mem().setInt32(rp, -99, true);
  mem().setInt32(ep, -99, true);
  st = e.stepBody(BigInt(b), -1.0, BigInt(rp), BigInt(ep));
  res = mem().getInt32(rp, true);
  err = mem().getInt32(ep, true);
  console.log('body_invalid=' + st + ' ' + res + ' ' + err);

  fillBody(b, 1000000.0, 0.0, 10.0, 0.0, 1.0, 5);
  mem().setInt32(rp, -99, true);
  mem().setInt32(ep, -99, true);
  st = e.stepBody(BigInt(b), 1.0, BigInt(rp), BigInt(ep));
  res = mem().getInt32(rp, true);
  err = mem().getInt32(ep, true);
  console.log('body_overflow=' + st + ' ' + res + ' ' + err);

  console.log('tags=' + tagWeight('player') + ' ' + tagWeight('boss') + ' ' + tagWeight('elite') + ' ' + tagWeight('npc'));

  const w = e.world_new();
  const present = w !== 0n ? 1 : 0;
  const r1 = String(e.world_record(w));
  const r2 = String(e.world_record(w));
  const steps = String(e.world_steps(w));
  const destroyed = String(e.world_destroyed(w));
  e.SimWorld_destroy(w);
  console.log('world=' + present + ' ' + r1 + ' ' + r2 + ' ' + steps + ' ' + destroyed + ' destroy=ok');
})().catch((err) => { console.log('ERR ' + err); process.exit(2); });
"##;

#[test]
fn dual_target_flagship_kernel_matches_bit_exact_native_dll_and_wasm32_node() {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let dir = stage_dir("flagship");
    let entry = "examples/flagship_sim/kernel.kr";

    // Audit + context invariants for the single-source flagship.
    let (code, audit_out, audit_err) =
        run_kor(&["audit", "--deny-untrusted", "--json", entry], &root);
    assert_eq!(
        code, 0,
        "kor audit --deny-untrusted must pass: {audit_out} {audit_err}"
    );
    let audit: serde_json::Value = serde_json::from_str(audit_out.trim()).unwrap();
    assert_eq!(audit["schema"], "kor.audit.v1");
    assert_eq!(audit["raw_blocks"], 0);
    assert_eq!(audit["untrusted"], 0);

    let (code, ctx_out, ctx_err) = run_kor(&["context", "--for-agent", entry], &root);
    assert_eq!(code, 0, "kor context failed: {ctx_out} {ctx_err}");
    let ctx: serde_json::Value = serde_json::from_str(ctx_out.trim()).unwrap();
    assert_eq!(ctx["schema"], "kor.context.v1");
    let modules = ctx["modules"].as_array().unwrap();
    let flagship = modules
        .iter()
        .find(|m| m["name"] == "flagship_sim")
        .expect("flagship_sim module in context");
    assert!(flagship["abi_hash"].is_string());
    let fns = flagship["functions"].as_array().unwrap();
    for name in ["stepSimd4", "stepBody", "tagWeight", "world_new"] {
        assert!(
            fns.iter().any(|f| f["name"] == name),
            "context missing function {name}"
        );
    }

    let dll = shared_lib_path(&dir, "flagship");
    let (code, out, err) = run_kor(
        &["build", entry, "--shared", "-o", dll.to_str().unwrap()],
        &root,
    );
    assert_eq!(code, 0, "native shared build failed: {out} {err}");
    assert!(dll.is_file(), "native DLL missing");

    let header = dir.join("flagship.h");
    let ts = dir.join("flagship.ts");
    let abi_json = dir.join("flagship.kabi.json");
    let (code, out, err) = run_kor(
        &[
            "bind",
            entry,
            "--c",
            header.to_str().unwrap(),
            "--ts",
            ts.to_str().unwrap(),
            "--abi-out",
            abi_json.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "kor bind failed: {out} {err}");
    let header_text = std::fs::read_to_string(&header).unwrap();
    assert!(header_text.contains("KOR_ABI_HASH"));
    assert!(header_text.contains("SimBody"));
    assert!(header_text.contains("SimWorld_destroy"));
    assert!(header_text.contains("stepBody"));
    let ts_text = std::fs::read_to_string(&ts).unwrap();
    assert!(ts_text.contains("KOR_ABI_HASH"));
    assert!(ts_text.contains("stepSimd4"));
    assert!(ts_text.contains("tagWeight"));

    let wasm = dir.join("flagship.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            entry,
            "--target",
            "wasm32",
            "--shared",
            "-o",
            wasm.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "wasm32 shared build failed: {out} {err}");
    let wasm_bytes = std::fs::read(&wasm).unwrap();
    assert!(
        wasm_bytes.windows(2).any(|w| w[0] == 0xfd),
        "wasm32 module contains no 0xfd-prefixed SIMD opcode"
    );

    // Native DLL live call through generated C header.
    let cc = std::env::var_os("CC")
        .map(PathBuf::from)
        .or_else(|| {
            ["cc", "clang", "gcc"]
                .iter()
                .find_map(|name| find_on_path(name))
        })
        .expect("a C compiler (CC/clang/gcc) is required for the native DLL driver");
    let c_src = dir.join("driver.c");
    write(&c_src, C_DRIVER);
    let driver_exe = dir.join("driver.exe");
    let (code, out, err) = run_output(
        Command::new(&cc)
            .arg(&c_src)
            .arg(format!("-I{}", dir.display()))
            .arg(format!("-L{}", dir.display()))
            .arg("-lflagship")
            .arg("-o")
            .arg(&driver_exe)
            .current_dir(&dir),
    );
    assert_eq!(code, 0, "native C driver compile failed: {out} {err}");
    let mut run_cmd = Command::new(&driver_exe);
    run_cmd.current_dir(&dir);
    with_lib_search_path(&mut run_cmd, &dir);
    let (code, native_out, native_err) = run_output(&mut run_cmd);
    assert_eq!(code, 0, "native C driver failed: {native_out} {native_err}");

    // Wasm32 live call through Node/V8 with the same canonical output.
    let js = dir.join("driver.js");
    write(&js, WASM_DRIVER_JS);
    let (code, wasm_out, wasm_err) =
        run_output(Command::new("node").arg(&js).arg(&wasm).current_dir(&dir));
    assert_eq!(code, 0, "node wasm driver failed: {wasm_out} {wasm_err}");
    // The native driver writes CRLF on Windows; normalize line endings
    // before the bit-for-bit canonical output comparison.
    let native_norm = native_out.replace("\r\n", "\n");
    let wasm_norm = wasm_out.replace("\r\n", "\n");
    assert_eq!(
        native_norm.trim(),
        wasm_norm.trim(),
        "native DLL and wasm32 outputs differ:\n--- native ---\n{native_out}\n--- wasm ---\n{wasm_out}"
    );
    assert!(native_norm.contains("abi="));
    assert!(native_norm.contains("simd="));
    assert!(native_norm.contains("body_ok=0 1 -99"));
    assert!(native_norm.contains("destroy=ok"));

    let _ = std::fs::remove_dir_all(&dir);
}

const AUDIT_STR_SWITCH_SRC: &str = r#"@profile(.native)
module app.main

func pick(tag: str): i32 => switch tag {
    "player" => 10,
    "boss", "elite" => 25,
    _ => 1
}

func rawAnswer(): i32 {
    const p = raw {
        ptrNull<i32>()
    }
    if p == null {
        return 42
    }
    return 0
}

func main(): i32 ! Alloc {
    if pick("player") != 10 || pick("boss") != 25 || pick("x") != 1 {
        return 1
    }
    return rawAnswer()
}
"#;

#[test]
fn kor_audit_diff_normalizes_paths_across_different_working_dirs() {
    let dir = stage_dir("audit-paths");
    write(
        &dir.join("kor.ws"),
        "workspace \"auditws\" {\n    layer app {\n        modules = [\"app.main\"]\n        allow = []\n    }\n}\n",
    );
    write(&dir.join("app/main.kr"), AUDIT_STR_SWITCH_SRC);

    let (code, base_out, base_err) = run_kor(&["audit", "--json", "app/main.kr"], &dir);
    assert_eq!(code, 0, "baseline audit failed: {base_out} {base_err}");
    let base_doc: serde_json::Value = serde_json::from_str(base_out.trim()).unwrap();
    assert_eq!(base_doc["schema"], "kor.audit.v1");
    assert_eq!(base_doc["raw_blocks"], 1);
    let entries = base_doc["entries"].as_array().unwrap();
    let raw_entry = entries
        .iter()
        .find(|e| e["kind"] == "raw_block")
        .expect("raw block entry");
    assert_eq!(raw_entry["file"], "app/main.kr");
    let base_path = dir.join("baseline.json");
    write(&base_path, base_out.trim());

    // Same cwd, relative entry.
    let (code, out, err) = run_kor(
        &[
            "audit",
            "--diff",
            base_path.to_str().unwrap(),
            "--json",
            "app/main.kr",
        ],
        &dir,
    );
    assert_eq!(code, 0, "audit diff same-cwd failed: {out} {err}");
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["breaking"], false);
    assert_eq!(doc["semver"], "none");
    assert!(doc["findings"].as_array().unwrap().is_empty());

    // Different cwd, absolute entry.
    let parent = dir.parent().unwrap();
    let abs_entry = dir.join("app/main.kr");
    let (code, out, err) = run_kor(
        &[
            "audit",
            "--diff",
            base_path.to_str().unwrap(),
            "--json",
            abs_entry.to_str().unwrap(),
        ],
        parent,
    );
    assert_eq!(code, 0, "audit diff different-cwd failed: {out} {err}");
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["breaking"], false);
    assert_eq!(doc["semver"], "none");
    assert!(doc["findings"].as_array().unwrap().is_empty());

    // Different cwd, relative entry pointing through the workspace dir.
    let rel_from_parent = dir.strip_prefix(parent).unwrap().join("app/main.kr");
    let (code, out, err) = run_kor(
        &[
            "audit",
            "--diff",
            base_path.to_str().unwrap(),
            "--json",
            rel_from_parent.to_str().unwrap(),
        ],
        parent,
    );
    assert_eq!(code, 0, "audit diff parent-relative failed: {out} {err}");
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["breaking"], false);
    assert_eq!(doc["semver"], "none");
    assert!(doc["findings"].as_array().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

const SWITCH_MAIN_SRC: &str = r#"@profile(.native)
module main

import std.string { String }

func tagWeight(tag: str): i32 => switch tag {
    "player" => 10,
    "boss", "elite" => 25,
    _ => 1
}

func stringWeight(s: String): i32 {
    return switch s {
        "sso" => 3,
        "0123456789abcdefX" => 7,
        _ => 0
    }
}

func statementSwitch(s: String): i32 {
    let out: i32 = 0
    switch s {
        "alpha" => out = 4
        "0123456789abcdef-long" => out = 9
        _ => out = 2
    }
    return out
}

func main(): i32 ! Alloc {
    if tagWeight("player") != 10 || tagWeight("boss") != 25 || tagWeight("elite") != 25 || tagWeight("npc") != 1 {
        return -1
    }
    let h = String.fromStr("0123456789abcdefX")
    defer { (move h).free() }
    let s = String.fromStr("sso")
    defer { (move s).free() }
    let o = String.fromStr("other")
    defer { (move o).free() }
    if stringWeight(s) != 3 || stringWeight(h) != 7 || stringWeight(o) != 0 {
        return -2
    }
    let st = String.fromStr("0123456789abcdef-long")
    defer { (move st).free() }
    if statementSwitch(s) != 2 || statementSwitch(st) != 9 {
        return -3
    }
    return 42
}
"#;

const SWITCH_WASM_JS: &str = r##"
const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
(async () => {
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const got = instance.exports.main();
  if (got !== 42) { console.log('FAIL main=' + got); process.exit(1); }
  console.log('ok main=42');
})().catch((err) => { console.log('ERR ' + err); process.exit(2); });
"##;

#[test]
fn str_and_string_switch_runs_native_and_wasm32() {
    if !node_available() {
        return;
    }
    let root = kor1_root();
    let dir = stage_dir("str-switch");
    let entry = dir.join("switch_main.kr");
    write(&entry, SWITCH_MAIN_SRC);

    let exe = dir.join("switch_native.exe");
    let (code, out, err, _) = run_worker(
        &[
            "build",
            entry.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ],
        &root,
        None,
    );
    assert_eq!(code, 0, "native switch build failed: {out} {err}");
    let (code, out, err) = run_output(Command::new(&exe).current_dir(&dir));
    assert_eq!(
        code, 42,
        "native str/String switch main did not return 42: {out} {err}"
    );

    let wasm = dir.join("switch_wasm.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &root,
    );
    assert_eq!(code, 0, "wasm32 switch build failed: {out} {err}");
    let js = dir.join("switch.js");
    write(&js, SWITCH_WASM_JS);
    let (code, out, err) = run_output(Command::new("node").arg(&js).arg(&wasm).current_dir(&dir));
    assert_eq!(code, 0, "node switch driver failed: {out} {err}");
    assert!(out.contains("ok main=42"), "unexpected output: {out}");

    let _ = std::fs::remove_dir_all(&dir);
}

const PARALLEL_WS: &str = "workspace \"pws\" {\n    layer lib {\n        modules = [\"lib.a\", \"lib.b\", \"lib.c\", \"lib.d\"]\n        allow = []\n    }\n    layer app {\n        modules = [\"app.main\"]\n        allow = [\"lib\"]\n    }\n}\n";

const PARALLEL_MAIN: &str = r#"@profile(.native)
module app.main

import lib.a { fa }
import lib.b { fb }
import lib.c { fc }
import lib.d { fd }

func route(k: str): i32 => switch k {
    "a", "b", "c" => 1,
    _ => 0
}

func main(): i32 ! Alloc {
    if route("a") != 1 || route("z") != 0 {
        return 1
    }
    return fa() + fb() + fc() + fd() + 38
}
"#;

fn lib_mod(name: &str, fn_name: &str, value: i32) -> String {
    format!("@profile(.native)\nmodule lib.{name}\n\nexport func {fn_name}(): i32 => {value}\n")
}

#[test]
fn parallel_ingest_and_parse_determinism_matches_single_thread() {
    let dir = stage_dir("parallel-parse");
    write(&dir.join("kor.ws"), PARALLEL_WS);
    write(&dir.join("app/main.kr"), PARALLEL_MAIN);
    write(&dir.join("lib/a.kr"), &lib_mod("a", "fa", 1));
    write(&dir.join("lib/b.kr"), &lib_mod("b", "fb", 1));
    write(&dir.join("lib/c.kr"), &lib_mod("c", "fc", 1));
    write(&dir.join("lib/d.kr"), &lib_mod("d", "fd", 1));

    let out1 = dir.join("emit_j1.kbc");
    let (code, out, err, bytes_j1) = run_worker(
        &["emit", "app/main.kr", "-o", out1.to_str().unwrap()],
        &dir,
        Some("1"),
    );
    assert_eq!(code, 0, "JOBS=1 emit failed: {out} {err}");
    assert!(!bytes_j1.is_empty());
    let sha_j1 = format!("{:x}", Sha256::digest(&bytes_j1));

    for (tag, jobs, cwd, entry, out_name) in [
        (
            "jobs4",
            Some("4"),
            dir.as_path(),
            "app/main.kr".to_string(),
            "emit_j4.kbc",
        ),
        (
            "auto",
            None,
            dir.as_path(),
            "app/main.kr".to_string(),
            "emit_auto.kbc",
        ),
        (
            "abs",
            Some("3"),
            kor1_root().as_path(),
            dir.join("app/main.kr").to_str().unwrap().to_string(),
            "emit_abs.kbc",
        ),
    ] {
        let out_path = dir.join(out_name);
        let (code, out, err, bytes) = run_worker(
            &["emit", entry.as_str(), "-o", out_path.to_str().unwrap()],
            cwd,
            jobs,
        );
        assert_eq!(code, 0, "{tag} emit failed: {out} {err}");
        let sha = format!("{:x}", Sha256::digest(&bytes));
        assert_eq!(sha, sha_j1, "{tag} parse/ingest emit diverged from JOBS=1");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
