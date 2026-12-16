#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 54 (v0.0.9): zero-heap `str?` / `T[]?` ABI on native and wasm32,
//! deterministic `kor doc` fact cards and the snapshot-backed LSP v2
//! (inlay effect hints, layout hover and causal-chain relatedInformation).

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use serde_json::{Value, json};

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

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v009-{}", std::process::id());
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
        .join(format!("kor-e2e-v009-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    kor_lsp::snapshot::normalize_path(&dir)
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn stage1_env_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env("KOR1_BIN", build_kor1_stage1())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1")
        .stdin(Stdio::null());
    command
}

fn run_kor(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let out = stage1_env_command(kor())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn kor");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success())
}

const OPTION_SLICE_PROGRAM: &str = r#"@profile(.native)
module main

func pickStr(flag: bool, s: str): str? {
    if flag {
        return s
    }
    return null
}

func pickNums(flag: bool, xs: i32[]): i32[]? {
    if flag {
        return xs
    }
    return null
}

func inspectStr(opt: str?): i32 forbids { Unbounded, Blocking, Foreign } {
    if const s = opt {
        if s == "ok" {
            return 42
        }
        return 40
    }
    return 41
}

func classify(opt: str?): i32 forbids { Unbounded, Blocking, Foreign } {
    switch opt {
        null => return 0
        _ => return 1
    }
}

export func main(): i32 forbids { Unbounded, Blocking, Foreign } {
    const some: str? = pickStr(true, "ok")
    if (pickStr(false, "ok") ?? "fallback") != "fallback" {
        return 1
    }
    if inspectStr(some) != 42 {
        return 2
    }
    if inspectStr(null) != 41 {
        return 3
    }
    if classify(some) != 1 {
        return 4
    }
    if classify(null) != 0 {
        return 5
    }
    const arr: i32[3] = [10, 12, 20]
    if const xs = pickNums(true, arr[0..3]) {
        if xs.len != 3 || xs[0] + xs[1] + xs[2] != 42 {
            return 6
        }
    } else {
        return 7
    }
    const fallbackSlice = pickNums(false, arr[0..3]) ?? arr[0..2]
    if fallbackSlice.len != 2 || fallbackSlice[0] + fallbackSlice[1] != 22 {
        return 8
    }
    return 42
}
"#;

#[test]
fn option_slice_str_runs_zero_alloc_native_and_wasm32() {
    let dir = stage_root("option-slice");
    write(&dir.join("main.kr"), OPTION_SLICE_PROGRAM);
    let (code, out, err) = run_kor(&["run", "main.kr"], &dir);
    assert_eq!(code, 0, "native run failed: {out} {err}");
    assert!(out.contains("result = 42"), "native output: {out} {err}");

    let (code, out, err) = run_kor(
        &["build", "main.kr", "--target", "wasm32", "-o", "main.wasm"],
        &dir,
    );
    assert_eq!(code, 0, "wasm build failed: {out} {err}");
    let wasm = dir.join("main.wasm");
    assert!(wasm.is_file(), "wasm artifact missing: {}", wasm.display());
    assert!(node_available(), "node is required for the wasm32 check");
    let driver = dir.join("driver.js");
    write(
        &driver,
        "const fs = require('fs');\n\
         (async () => {\n\
           const bytes = fs.readFileSync(process.argv[2]);\n\
           const { instance } = await WebAssembly.instantiate(bytes, {});\n\
           const got = instance.exports.main();\n\
           console.log('result = ' + got);\n\
           if (got !== 42) process.exit(3);\n\
         })();\n",
    );
    let output = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .expect("run node");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "wasm node run failed: {stdout} {stderr}"
    );
    assert!(
        stdout.contains("result = 42"),
        "wasm output: {stdout} {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const DOC_WS: &str = r#"workspace "docws" {
    layer lib {
        modules = ["lib.core"]
        allow = []
    }
    layer app {
        modules = ["app.main"]
        allow = ["lib"]
        ceilings = ["-Blocking"]
    }
}
"#;

const DOC_CORE: &str = r#"@profile(.native)
module lib.core

raw @trust_effects(Fs.Read) extern "C" func demo_read(p: u8 ro*, n: usize): i32

/// A token handle exported to C.
@kabi
export struct Token {
    /// Monotonic handle value.
    export handle: u64
    /// Small discriminator tag.
    export tag: u32
}

/// Score a token handle.
@kabi
export func token_score(t: Token): u64 {
    return t.handle + t.tag.toU64()
}

/// Probe a path through the trusted extern.
export func probe(p: str): i32 uses { Fs.Read } {
    return raw {
        demo_read(p.ptr, p.len)
    }
}
"#;

const DOC_MAIN: &str = r#"@profile(.native)
module app.main

import lib.core { Token, token_score }

/// Compute the final answer.
export pure func answer(): i32 forbids { Blocking } {
    const t = Token { handle: 40, tag: 2 }
    return token_score(t).toI32()
}

export func main(): i32 {
    return answer()
}
"#;

#[test]
fn kor_doc_emits_deterministic_json_and_markdown_fact_cards() {
    let dir = stage_root("doc");
    write(&dir.join("kor.ws"), DOC_WS);
    write(&dir.join("lib/core.kr"), DOC_CORE);
    write(&dir.join("app/main.kr"), DOC_MAIN);

    let (code, rel_out, rel_err) = run_kor(&["doc", "app/main.kr", "--json"], &dir);
    assert_eq!(code, 0, "relative kor doc failed: {rel_err}");
    let abs_entry = dir.join("app/main.kr");
    let abs_s = abs_entry.to_string_lossy().to_string();
    let (code, abs_out, abs_err) = run_kor(&["doc", &abs_s, "--json"], &dir);
    assert_eq!(code, 0, "absolute kor doc failed: {abs_err}");
    assert_eq!(
        rel_out, abs_out,
        "kor doc --json must be byte-identical for relative and absolute paths"
    );
    let doc: Value = serde_json::from_str(rel_out.trim()).expect("valid kor doc json");
    assert_eq!(doc["schema"], "kor.doc.v1");
    assert_eq!(doc["workspace"]["layers"].as_array().unwrap().len(), 2);
    assert_eq!(doc["workspace"]["package"], Value::Null);
    let modules = doc["modules"].as_array().unwrap();
    let core = modules
        .iter()
        .find(|module| module["name"] == "lib.core")
        .expect("lib.core module");
    let main = modules
        .iter()
        .find(|module| module["name"] == "app.main")
        .expect("app.main module");
    assert!(core["abi_hash"].is_string(), "lib.core carries @kabi");
    assert_eq!(main["abi_hash"], Value::Null);

    let token = core["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ty| ty["name"] == "Token")
        .expect("Token type card");
    assert_eq!(token["kind"], "struct");
    assert_eq!(token["kabi"], true);
    assert!(
        token["doc"]
            .as_str()
            .unwrap()
            .contains("A token handle exported to C."),
        "{token}"
    );
    assert_eq!(token["layout"]["size"], 16);
    assert_eq!(token["layout"]["align"], 8);
    let fields = token["layout"]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["name"], "handle");
    assert_eq!(fields[0]["type"], "u64");
    assert_eq!(fields[0]["offset"], 0);
    assert!(
        fields[0]["doc"]
            .as_str()
            .unwrap()
            .contains("Monotonic handle value."),
        "{fields:?}"
    );
    assert_eq!(fields[1]["name"], "tag");
    assert_eq!(fields[1]["offset"], 8);

    let score = core["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|func| func["name"] == "token_score")
        .expect("token_score card");
    assert_eq!(score["signature"], "token_score(t: Token): u64");
    assert_eq!(score["kabi"], true);
    assert!(
        score["doc"]
            .as_str()
            .unwrap()
            .contains("Score a token handle.")
    );
    let probe = core["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|func| func["name"] == "probe")
        .expect("probe card");
    assert!(
        probe["inferred_effects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|effect| effect == "Fs.Read"),
        "{probe}"
    );
    let answer = main["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|func| func["name"] == "answer")
        .expect("answer card");
    assert_eq!(answer["pure"], true);
    assert!(
        answer["forbids"]
            .as_array()
            .unwrap()
            .iter()
            .any(|prop| prop == "Blocking"),
        "{answer}"
    );

    let md_path = dir.join("api.md");
    let md_s = md_path.to_string_lossy().to_string();
    let (code, _, md_err) = run_kor(&["doc", "app/main.kr", "--md", "-o", &md_s], &dir);
    assert_eq!(code, 0, "kor doc --md failed: {md_err}");
    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("# KOR API Documentation"), "{md}");
    assert!(md.contains("### `struct Token`"), "{md}");
    assert!(md.contains("`@kabi`"), "{md}");
    assert!(md.contains("Layout: size 16, align 8"), "{md}");
    assert!(md.contains("| handle | u64 | 0 |"), "{md}");
    assert!(md.contains("forbids: Blocking"), "{md}");
    assert!(md.contains("A token handle exported to C."), "{md}");
    let _ = std::fs::remove_dir_all(&dir);
}

struct LspClient {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    seen: Vec<Value>,
}

impl LspClient {
    fn spawn(cwd: &Path) -> Self {
        let mut command = Command::new(kor());
        command
            .arg("lsp")
            .current_dir(cwd)
            .env("KOR1_BIN", build_kor1_stage1())
            .env("KOR1_NO_CACHE", "1")
            .env("KOR_NO_OBJ_CACHE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn kor lsp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            reader: BufReader::new(stdout),
            seen: Vec::new(),
        }
    }

    fn send(&mut self, value: Value) {
        kor_lsp::transport::write_message(&mut self.stdin, &value).unwrap();
    }

    fn read_next(&mut self) -> Value {
        let Some(message) = kor_lsp::transport::read_message(&mut self.reader).unwrap() else {
            panic!("LSP stream closed; seen: {:?}", self.seen);
        };
        self.seen.push(message.clone());
        message
    }

    fn wait_for_id(&mut self, id: u64) -> Value {
        loop {
            let message = self.read_next();
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return message;
            }
        }
    }

    fn wait_for_diagnostics(&mut self, uri: &str) -> Value {
        loop {
            let message = self.read_next();
            if message.get("method") == Some(&json!("textDocument/publishDiagnostics"))
                && message["params"]["uri"] == json!(uri)
            {
                return message;
            }
        }
    }

    fn initialize(&mut self, root: &Path) -> Value {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": kor_lsp::uri::path_to_file_uri(root),
                "capabilities": {}
            }
        }));
        let response = self.wait_for_id(1);
        self.send(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
        response
    }

    fn open(&mut self, path: &Path, text: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": kor_lsp::uri::path_to_file_uri(path),
                    "languageId": "kor",
                    "version": 1,
                    "text": text
                }
            }
        }));
    }

    fn shutdown(mut self) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "shutdown",
            "params": null
        }));
        let response = self.wait_for_id(99);
        assert_eq!(response["result"], Value::Null, "{response}");
        self.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
        drop(self.stdin);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "kor lsp exit: {status:?}");
    }
}

const LSP_WS: &str = r#"workspace "lspws" {
    layer app {
        modules = ["app.main"]
        allow = []
    }
}
"#;

const LSP_MAIN: &str = r#"@profile(.native)
module app.main

raw @trust_effects(Fs.Read) extern "C" func demo_read(p: u8 ro*, n: usize): i32

/// A 2D point with layout padding.
export struct Point {
    /// Horizontal coordinate.
    export x: f64
    /// Vertical coordinate.
    export y: f64
    export id: i32
}

func helper(p: str): i32 {
    return raw {
        demo_read(p.ptr, p.len)
    }
}

export func run(p: str): i32 {
    return helper(p)
}

export func main(): i32 {
    const pt = Point { x: 1.0, y: 2.0, id: 40 }
    return run("x") + pt.id
}
"#;

#[test]
fn lsp_v2_serves_private_effect_inlay_hints_and_layout_hover() {
    let dir = stage_root("lsp-hints");
    write(&dir.join("kor.ws"), LSP_WS);
    let main_path = dir.join("app/main.kr");
    write(&main_path, LSP_MAIN);
    let main_uri = kor_lsp::uri::path_to_file_uri(&main_path);

    let mut client = LspClient::spawn(&dir);
    let init = client.initialize(&dir);
    assert_eq!(init["result"]["capabilities"]["inlayHintProvider"], true);
    client.open(&main_path, LSP_MAIN);
    client.send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/inlayHint",
        "params": {
            "textDocument": { "uri": main_uri },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 40, "character": 0 }
            }
        }
    }));
    let hints = client.wait_for_id(2);
    let hint_list = hints["result"].as_array().expect("inlay hint array");
    let helper_line = LSP_MAIN
        .lines()
        .position(|line| line.contains("func helper"))
        .unwrap();
    let hint = hint_list
        .iter()
        .find(|hint| {
            hint["label"]
                .as_str()
                .is_some_and(|label| label.contains("Fs.Read"))
        })
        .unwrap_or_else(|| panic!("missing effect inlay hint: {hint_list:?}"));
    assert!(
        hint["label"].as_str().unwrap().starts_with("[uses "),
        "{hint}"
    );
    assert_eq!(
        hint["position"]["line"],
        json!(helper_line as u64),
        "{hint}"
    );

    let point_offset = LSP_MAIN.find("export struct Point").unwrap() + "export struct ".len();
    let point_pos = kor_lsp::position::byte_offset_to_lsp_pos(LSP_MAIN, point_offset as u32);
    client.send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": main_uri },
            "position": { "line": point_pos.line, "character": point_pos.character }
        }
    }));
    let hover = client.wait_for_id(3);
    let text = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(text.contains("size 24"), "{hover}");
    assert!(text.contains("align 8"), "{hover}");
    assert!(text.contains("| x | f64 | 0 |"), "{hover}");
    assert!(text.contains("| y | f64 | 8 |"), "{hover}");
    assert!(text.contains("A 2D point with layout padding."), "{hover}");
    client.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

const DIAG_WS: &str = r#"workspace "diagws" {
    layer lib {
        modules = ["lib.leaf"]
        allow = []
    }
    layer app {
        modules = ["app.main"]
        allow = ["lib"]
    }
}
"#;

const DIAG_LEAF: &str = r#"@profile(.native)
module lib.leaf

raw @trust_effects(Fs.Read) extern "C" func demo_read(p: u8 ro*, n: usize): i32

/// Leaf probe.
export func probe(p: str): i32 {
    return raw {
        demo_read(p.ptr, p.len)
    }
}
"#;

const DIAG_MAIN: &str = r#"@profile(.native)
module app.main

import lib.leaf { probe }

func mid(p: str): i32 {
    return probe(p)
}

/// Forbids blocking work.
export func run(p: str): i32 forbids { Blocking } {
    return mid(p)
}

export func main(): i32 {
    return run("x")
}
"#;

#[test]
fn lsp_v2_publishes_clickable_causal_chain_related_information() {
    let dir = stage_root("lsp-diag");
    write(&dir.join("kor.ws"), DIAG_WS);
    let leaf_path = dir.join("lib/leaf.kr");
    let main_path = dir.join("app/main.kr");
    write(&leaf_path, DIAG_LEAF);
    write(&main_path, DIAG_MAIN);
    let main_uri = kor_lsp::uri::path_to_file_uri(&main_path);
    let leaf_uri = kor_lsp::uri::path_to_file_uri(&leaf_path);

    let mut client = LspClient::spawn(&dir);
    client.initialize(&dir);
    client.open(&main_path, DIAG_MAIN);
    let published = client.wait_for_diagnostics(&main_uri);
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics array");
    let e0274 = diagnostics
        .iter()
        .find(|diagnostic| diagnostic["code"] == "E0274")
        .unwrap_or_else(|| panic!("missing E0274 diagnostic: {published}"));
    let related = e0274["relatedInformation"]
        .as_array()
        .unwrap_or_else(|| panic!("missing relatedInformation: {e0274}"));
    assert_eq!(related.len(), 3, "{related:?}");
    let run_call_line = DIAG_MAIN
        .lines()
        .position(|line| line.contains("return mid(p)"))
        .unwrap() as u64;
    let mid_call_line = DIAG_MAIN
        .lines()
        .position(|line| line.contains("return probe(p)"))
        .unwrap() as u64;
    let probe_decl_line = DIAG_LEAF
        .lines()
        .position(|line| line.contains("export func probe"))
        .unwrap() as u64;
    assert_eq!(related[0]["location"]["uri"], json!(main_uri));
    assert_eq!(
        related[0]["location"]["range"]["start"]["line"],
        json!(run_call_line),
        "{related:?}"
    );
    assert_eq!(related[1]["location"]["uri"], json!(main_uri));
    assert_eq!(
        related[1]["location"]["range"]["start"]["line"],
        json!(mid_call_line),
        "{related:?}"
    );
    assert_eq!(related[2]["location"]["uri"], json!(leaf_uri));
    assert_eq!(
        related[2]["location"]["range"]["start"]["line"],
        json!(probe_decl_line),
        "{related:?}"
    );
    client.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
