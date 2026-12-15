#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 49 (Rota D / v0.4.0): `kor context --for-agent` machine
//! context package, `kor audit --diff` capability semver firewall, and
//! the wasm32 strict `kor_rt_*` allowlist. The kor1 worker is built
//! once from the committed seed and driven through `$KOR1_BIN`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
        let tag = format!("kor-e2e-agent-firewall-{}", std::process::id());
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

fn stage1_env(cmd: &mut Command) {
    cmd.env("KOR1_BIN", build_kor1_stage1().as_os_str())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
}

fn stage_dir(name: &str) -> PathBuf {
    let dir = kor1_root().join("target").join(format!(
        "kor-e2e-agent-firewall-{name}-{}",
        std::process::id()
    ));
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

fn run_kor(args: &[&str], cwd: &Path) -> (Option<i32>, String, String) {
    let mut cmd = Command::new(kor());
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    stage1_env(&mut cmd);
    let out = cmd.output().expect("spawn kor");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const CTX_WS: &str = r#"workspace "ctxws" {
    layer lib {
        modules = ["lib.extra", "lib.core"]
        allow = []
    }
    layer app {
        modules = ["app.main"]
        allow = ["lib"]
    }
}
"#;

const CTX_EXTRA: &str = r#"@profile(.native)
module lib.extra

export pure func helper(): i32 => 2
"#;

const CTX_CORE: &str = r#"@profile(.native)
module lib.core

import lib.extra { helper }

@kabi
export struct Token {
    export handle: u64
    export doubled: u64
}

export struct Point {
    export x: f64
    export y: f64
    export id: i32
}

@kabi
export func token_score(t: Token): u64 => t.handle + t.doubled

export pure func base(): i32 => helper() + 38
"#;

const CTX_MAIN: &str = r#"@profile(.native)
module app.main

import lib.core { Point, base }

export func compute(p: Point): f64 forbids { Blocking } {
    return p.x + p.y
}

export pure func answer(): i32 => base() + 2

func main(): i32 ! Alloc {
    return answer()
}
"#;

#[test]
fn kor_context_for_agent_emits_deterministic_schema_and_layout() {
    let dir = stage_dir("context");
    write(&dir.join("kor.ws"), CTX_WS);
    write(&dir.join("lib/extra.kr"), CTX_EXTRA);
    write(&dir.join("lib/core.kr"), CTX_CORE);
    write(&dir.join("app/main.kr"), CTX_MAIN);
    let abs_entry = dir.join("app/main.kr");
    let abs_str = abs_entry.to_str().unwrap();

    let (code, rel_out, rel_err) = run_kor(&["context", "--for-agent", "app/main.kr"], &dir);
    assert_eq!(code, Some(0), "relative context failed: {rel_err}");
    let (code, abs_out, abs_err) = run_kor(&["context", "--for-agent", abs_str], &dir);
    assert_eq!(code, Some(0), "absolute context failed: {abs_err}");
    assert_eq!(
        rel_out, abs_out,
        "context output must be byte-identical rel vs abs"
    );

    let doc: serde_json::Value = serde_json::from_str(rel_out.trim()).unwrap();
    assert_eq!(doc["schema"], "kor.context.v1");
    assert_eq!(doc["workspace"]["layers"].as_array().unwrap().len(), 2);
    let modules = doc["modules"].as_array().unwrap();
    let names: Vec<&str> = modules
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["app.main", "lib.core", "lib.extra"]);

    let core = modules.iter().find(|m| m["name"] == "lib.core").unwrap();
    assert_eq!(core["file"], "lib/core.kr");
    assert!(
        core["imports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "lib.extra")
    );
    assert!(core["abi_hash"].is_string(), "lib.core carries @kabi");
    let types = core["types"].as_array().unwrap();
    let point = types.iter().find(|t| t["name"] == "Point").unwrap();
    assert_eq!(point["kind"], "struct");
    assert_eq!(point["size"], 24);
    assert_eq!(point["align"], 8);
    let fields = point["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0]["name"], "x");
    assert_eq!(fields[0]["type"], "f64");
    assert_eq!(fields[0]["offset"], 0);
    assert_eq!(fields[1]["name"], "y");
    assert_eq!(fields[1]["offset"], 8);
    assert_eq!(fields[2]["name"], "id");
    assert_eq!(fields[2]["type"], "i32");
    assert_eq!(fields[2]["offset"], 16);

    let main_mod = modules.iter().find(|m| m["name"] == "app.main").unwrap();
    assert_eq!(main_mod["file"], "app/main.kr");
    let funcs = main_mod["functions"].as_array().unwrap();
    let compute = funcs.iter().find(|f| f["name"] == "compute").unwrap();
    assert_eq!(compute["pure"], false);
    assert!(
        compute["forbids"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "Blocking")
    );
    assert!(compute["uses"].is_array());
    assert!(compute["inferred_effects"].is_array());
    let answer = funcs.iter().find(|f| f["name"] == "answer").unwrap();
    assert_eq!(answer["pure"], true);

    let core_funcs = core["functions"].as_array().unwrap();
    let base = core_funcs.iter().find(|f| f["name"] == "base").unwrap();
    assert_eq!(base["pure"], true);
    let score = core_funcs
        .iter()
        .find(|f| f["name"] == "token_score")
        .unwrap();
    assert_eq!(score["kabi"], true);

    // --module narrows the package to the target plus direct imports.
    let (code, filtered, ferr) = run_kor(
        &["context", "--for-agent", "--module", "app.main", abs_str],
        &dir,
    );
    assert_eq!(code, Some(0), "filtered context failed: {ferr}");
    let fdoc: serde_json::Value = serde_json::from_str(filtered.trim()).unwrap();
    let fnames: Vec<&str> = fdoc["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        fnames,
        vec!["app.main", "lib.core"],
        "transitive lib.extra must be pruned"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const AUDIT_V1: &str = r#"@profile(.native)
module main

export func work(): i32 uses { Fs.Read } {
    return 42
}

func main(): i32 ! Alloc {
    return work()
}
"#;

const AUDIT_V2_EXPAND_AND_RAW: &str = r#"@profile(.native)
module main

export func work(): i32 uses { Fs.Read, Io.Console } {
    return 42
}

export func fresh(): i32 {
    const p = raw {
        ptrNull<i32>()
    }
    return 42
}

func main(): i32 ! Alloc {
    return work()
}
"#;

const AUDIT_V2_REDUCE: &str = r#"@profile(.native)
module main

export pure func work(): i32 {
    return 42
}

func main(): i32 ! Alloc {
    return work()
}
"#;

fn audit_baseline(dir: &Path, entry: &Path) -> PathBuf {
    let (code, out, err) = run_kor(&["audit", "--json", entry.to_str().unwrap()], dir);
    assert_eq!(code, Some(0), "audit --json failed: {err}");
    let base = dir.join("base.json");
    std::fs::write(&base, out.trim()).unwrap();
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["schema"], "kor.audit.v1");
    base
}

#[test]
fn kor_audit_diff_blocks_effect_expansion_and_new_raw_as_major() {
    let dir = stage_dir("audit-major");
    let entry = dir.join("main.kr");
    write(&entry, AUDIT_V1);
    let base = audit_baseline(&dir, &entry);

    write(&entry, AUDIT_V2_EXPAND_AND_RAW);
    let (code, out, err) = run_kor(
        &[
            "audit",
            "--diff",
            base.to_str().unwrap(),
            "--json",
            entry.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(
        code,
        Some(1),
        "breaking audit diff must exit 1: {out} {err}"
    );
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["schema"], "kor.audit.diff.v1");
    assert_eq!(doc["breaking"], true);
    assert_eq!(doc["semver"], "major");
    let findings = doc["findings"].as_array().unwrap();
    let kinds: Vec<&str> = findings
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"EFFECT_EXPANSION"),
        "missing EFFECT_EXPANSION: {out}"
    );
    assert!(
        kinds.contains(&"NEW_UNTRUSTED"),
        "missing NEW_UNTRUSTED: {out}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_audit_diff_allows_effect_reduction_as_compatible() {
    let dir = stage_dir("audit-minor");
    let entry = dir.join("main.kr");
    write(&entry, AUDIT_V1);
    let base = audit_baseline(&dir, &entry);

    write(&entry, AUDIT_V2_REDUCE);
    let (code, out, err) = run_kor(
        &[
            "audit",
            "--diff",
            base.to_str().unwrap(),
            "--json",
            entry.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(
        code,
        Some(0),
        "compatible audit diff must exit 0: {out} {err}"
    );
    let doc: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["schema"], "kor.audit.diff.v1");
    assert_eq!(doc["breaking"], false);
    assert_eq!(doc["semver"], "compatible");
    let findings = doc["findings"].as_array().unwrap();
    assert!(
        findings.iter().any(|f| f["kind"] == "EFFECT_REDUCTION"),
        "missing EFFECT_REDUCTION: {out}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const REJECT_UNKNOWN_RT: &str = r#"@profile(.native)
module main

export raw @trust_effects(Fs.Read) extern "C" func kor_rt_fake_native_op(): i64

export func use(): i64 {
    return raw {
        kor_rt_fake_native_op()
    }
}

func main(): i32 ! Alloc {
    if use() != 0 {
        return 1
    }
    return 42
}
"#;

#[test]
fn wasm32_strict_allowlist_rejects_unknown_kor_rt_symbol() {
    let dir = stage_dir("wasm-strict");
    let entry = dir.join("main.kr");
    write(&entry, REJECT_UNKNOWN_RT);
    let wasm = dir.join("main.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            "--target",
            "wasm32",
            entry.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_ne!(
        code,
        Some(0),
        "unknown kor_rt_* must be rejected: {out} {err}"
    );
    let combined = format!("{out}\n{err}");
    assert!(
        combined.contains("unsupported") && combined.contains("kor_rt_fake_native_op"),
        "stderr must name the rejected symbol: {combined}"
    );
    assert!(!wasm.exists(), "no wasm output may be written on rejection");

    let _ = std::fs::remove_dir_all(&dir);
}
