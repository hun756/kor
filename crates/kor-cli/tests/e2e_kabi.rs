#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 42 (RFC-0010 S2.5.2): `kor bind` end-to-end — canonical
//! `.kabi.json` plus C99 / Rust / C# / TypeScript bridge generation
//! from one KabiModel, real-rustc offset proof, and the E0590 drift
//! shield. The kor1 worker is built once from the committed seed
//! (the same way `cargo xtask bootstrap` materializes it) and driven
//! through the thin `kor bind` subcommand via `$KOR1_BIN`.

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
        let tag = format!("kor-e2e-kabi-{}", std::process::id());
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

const SAMPLE: &str = r#"@profile(.native)
module sample

@kabi
export enum Color: u8 {
    Red,
    Green,
    Blue
}

@kabi
export struct RayHit {
    export t: f64
    export u: u8
    export v: f32
    export ok: bool
    export n: i32
}

@kabi
export struct Outer {
    export inner: RayHit
    export tag: u8
    export big: u64
}

@kabi
export class Session {
    id: u64

    export init(id: u64) {
        this.id = id
    }

    export inout func bump() {
        this.id += 1
    }

    destroy {
    }
}

@kabi
export linear class Token {
    handle: u64

    export init(handle: u64) {
        this.handle = handle
    }

    export func peek(): u64 => this.handle

    export move func take(): u64 {
        let r = this.handle
        consume(move this)
        return r
    }
}

enum RayErr {
    Miss,
    Bad
}

@kabi
export func ray_hit(inout ray: RayHit, out: Outer): i32 ! RayErr {
    return 42
}

@kabi
export func session_bump(inout s: Session) {
    s.bump()
}

@kabi(name: "tok_take")
export func token_take(inout t: Token): u64 {
    return t.peek()
}

func main(): i32 ! Alloc {
    return 42
}
"#;

fn sample_project(label: &str) -> (PathBuf, PathBuf) {
    let dir = kor1_root().join(format!("target/e2e-kabi-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("sample.kr");
    std::fs::write(&entry, SAMPLE).unwrap();
    (dir, entry)
}

fn run_kor_bind(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut cmd = Command::new(kor());
    cmd.arg("bind")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_BIN", &worker)
        .env("KOR1_NO_CACHE", "1");
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn bind_all(dir: &Path, entry: &Path) -> PathBuf {
    let abi = dir.join("sample.kabi.json");
    let (code, out, err) = run_kor_bind(
        &[
            entry.to_str().unwrap(),
            "--abi-out",
            abi.to_str().unwrap(),
            "--c",
            dir.join("sample.h").to_str().unwrap(),
            "--rust",
            dir.join("sample.rs").to_str().unwrap(),
            "--cs",
            dir.join("sample.g.cs").to_str().unwrap(),
            "--ts",
            dir.join("sample.g.ts").to_str().unwrap(),
        ],
        dir,
    );
    assert_eq!(code, 0, "kor bind failed: {out} {err}");
    assert!(abi.is_file(), "kabi json not written");
    abi
}

fn abi_hash_of(json: &serde_json::Value) -> String {
    json.get("abiHash")
        .and_then(serde_json::Value::as_str)
        .unwrap()
        .to_string()
}

#[test]
fn kabi_generates_canonical_json_and_all_four_targets() {
    let (dir, entry) = sample_project("all");
    let abi = bind_all(&dir, &entry);
    let text = std::fs::read_to_string(&abi).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        json.get("abiVersion").and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert_eq!(
        json.get("ptrBytes").and_then(serde_json::Value::as_u64),
        Some(8)
    );
    let hash = abi_hash_of(&json);
    assert!(
        hash.starts_with("0x") && hash.len() == 18,
        "bad abiHash {hash}"
    );
    let digits = &hash[2..];
    // Structs/enums/handles/functions are all present in the model.
    for key in ["structs", "enums", "handles", "functions"] {
        let arr = json.get(key).and_then(serde_json::Value::as_array).unwrap();
        assert!(!arr.is_empty(), "{key} empty in abi model");
    }
    for name in ["sample.h", "sample.rs", "sample.g.cs", "sample.g.ts"] {
        let body = std::fs::read_to_string(dir.join(name)).unwrap();
        assert!(body.contains(digits), "{name} missing abiHash {digits}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kabi_generated_rust_compiles_with_real_rustc_and_offset_asserts() {
    let (dir, entry) = sample_project("rust");
    let _abi = bind_all(&dir, &entry);
    let rs = dir.join("sample.rs");
    let rlib = dir.join("sample.rlib");
    let out = Command::new("rustc")
        .args(["--edition", "2021", "--crate-type", "lib", "-D", "warnings"])
        .arg(&rs)
        .arg("-o")
        .arg(&rlib)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "rustc rejected generated bindings: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kabi_generated_c99_header_static_asserts_valid() {
    let (dir, entry) = sample_project("c99");
    let abi = bind_all(&dir, &entry);
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&abi).unwrap()).unwrap();
    let header = std::fs::read_to_string(dir.join("sample.h")).unwrap();
    for st in json
        .get("structs")
        .and_then(serde_json::Value::as_array)
        .unwrap()
    {
        let name = st.get("name").and_then(serde_json::Value::as_str).unwrap();
        let size = st.get("size").and_then(serde_json::Value::as_u64).unwrap();
        assert!(
            header.contains(&format!("KOR_STATIC_ASSERT(sizeof({name}) == {size}")),
            "missing sizeof assert for {name}"
        );
        for f in st
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .unwrap()
        {
            let fname = f.get("name").and_then(serde_json::Value::as_str).unwrap();
            let off = f.get("offset").and_then(serde_json::Value::as_u64).unwrap();
            assert!(
                header.contains(&format!("offsetof({name}, {fname}) == {off}")),
                "missing offsetof assert for {name}.{fname}"
            );
        }
    }
    // Real C syntax check when a compiler is on PATH.
    let header_path = dir.join("sample.h");
    let clang = Command::new("clang")
        .args(["-fsyntax-only", "-std=c11", header_path.to_str().unwrap()])
        .output();
    match clang {
        Ok(out) => assert!(
            out.status.success(),
            "clang -fsyntax-only failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(_) => {
            let cl = Command::new("cl")
                .args(["/Zs", "/std:c11", header_path.to_str().unwrap()])
                .output();
            if let Ok(out) = cl {
                assert!(
                    out.status.success(),
                    "cl /Zs failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kabi_generated_csharp_aot_and_ts_dataview_offsets_match_json() {
    let (dir, entry) = sample_project("cs-ts");
    let abi = bind_all(&dir, &entry);
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&abi).unwrap()).unwrap();
    let cs = std::fs::read_to_string(dir.join("sample.g.cs")).unwrap();
    let ts = std::fs::read_to_string(dir.join("sample.g.ts")).unwrap();
    assert!(
        cs.contains("[LibraryImport(LibName"),
        "C#: missing LibraryImport"
    );
    assert!(
        cs.contains("IDisposable"),
        "C#: missing IDisposable handle wrapper"
    );
    for st in json
        .get("structs")
        .and_then(serde_json::Value::as_array)
        .unwrap()
    {
        let name = st.get("name").and_then(serde_json::Value::as_str).unwrap();
        let size = st.get("size").and_then(serde_json::Value::as_u64).unwrap();
        assert!(
            cs.contains(&format!(
                "[StructLayout(LayoutKind.Explicit, Size = {size})]"
            )),
            "C#: missing StructLayout Size for {name}"
        );
        for f in st
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .unwrap()
        {
            let off = f.get("offset").and_then(serde_json::Value::as_u64).unwrap();
            assert!(
                cs.contains(&format!("[FieldOffset({off})]")),
                "C#: missing FieldOffset({off}) for {name}"
            );
        }
        let fields = st
            .get("fields")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let offsets: Vec<String> = fields
            .iter()
            .map(|f| {
                format!(
                    "{}: {}",
                    f.get("name").and_then(serde_json::Value::as_str).unwrap(),
                    f.get("offset").and_then(serde_json::Value::as_u64).unwrap()
                )
            })
            .collect();
        assert!(
            ts.contains(&format!("{name}Layout = {{ size: {size}"))
                && ts.contains(&offsets.join(", ")),
            "TS: layout/offsets mismatch for {name}"
        );
        assert!(
            ts.contains(&format!(
                "function read{name}Inner(view: DataView, base: number)"
            )) && ts.contains("view.getFloat64(off, true)"),
            "TS: DataView codec missing for {name}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kabi_drift_check_catches_field_change_with_e0590() {
    let (dir, entry) = sample_project("drift");
    let abi = dir.join("baseline.kabi.json");
    let (code, out, err) = run_kor_bind(
        &[entry.to_str().unwrap(), "--abi-out", abi.to_str().unwrap()],
        &dir,
    );
    assert_eq!(code, 0, "baseline bind failed: {out} {err}");
    // Change a field type: drift must be caught with E0590.
    let src = std::fs::read_to_string(&entry).unwrap();
    let changed = src.replace("export n: i32", "export n: i64");
    assert_ne!(changed, src);
    std::fs::write(&entry, changed).unwrap();
    let (code, out, err) = run_kor_bind(
        &[
            entry.to_str().unwrap(),
            "--check-abi",
            abi.to_str().unwrap(),
            "--abi-out",
            dir.join("drifted.kabi.json").to_str().unwrap(),
        ],
        &dir,
    );
    assert_ne!(code, 0, "drift check unexpectedly passed");
    assert!(
        out.contains("E0590") || err.contains("E0590"),
        "E0590 not reported: out={out} err={err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
