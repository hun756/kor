#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 61 (v0.1.6): flagship wasm32/native SIMD demo parity, real-time
//! forbids enforcement, live `kor lsp` protocol dogfooding, and CI/VS Code
//! extension integrity checks.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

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
        assert!(status.success(), "failed to build kor-kir-capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 worker from the committed seed and the
/// current kor1 tree.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let suffix = std::env::consts::EXE_SUFFIX;
        let tag = format!("kor-e2e-v016-{}", std::process::id());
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

fn temp_dir(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v016-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

const FLAGSHIP_DRIVER_JS: &str = r##"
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
  const count = e.sim_count(handle);
  e.sim_destroy(handle);
  console.log(JSON.stringify({
    init,
    count,
    ptr,
    checksum,
    finite,
    bounds,
    words: view.length,
  }));
})().catch((error) => {
  console.error(error && error.stack ? error.stack : String(error));
  process.exit(1);
});
"##;

#[test]
fn flagship_sim_bit_exact_checksum_native_and_wasm32_node() {
    if !node_available() {
        eprintln!(
            "skipping flagship_sim_bit_exact_checksum_native_and_wasm32_node: node not available"
        );
        return;
    }
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_main = root.join("examples/flagship_sim/sim_main.kr");
    assert!(sim.is_file(), "missing {}", sim.display());
    assert!(sim_main.is_file(), "missing {}", sim_main.display());

    let (code, native_out, native_err) = run_kor(&["run", sim_main.to_str().unwrap()], &root);
    assert_eq!(
        code, 0,
        "native flagship run failed: {native_out}\n{native_err}"
    );
    assert!(
        native_out.contains("result = 42"),
        "native flagship main must return 42: {native_out}"
    );
    let native_checksum = native_out
        .lines()
        .find_map(|line| line.trim().strip_prefix("checksum="))
        .unwrap_or_else(|| panic!("missing native checksum line: {native_out}"))
        .trim()
        .to_ascii_lowercase();
    assert_eq!(native_checksum.len(), 16, "{native_checksum}");
    assert!(
        native_checksum.bytes().all(|b| b.is_ascii_hexdigit()),
        "{native_checksum}"
    );
    assert_ne!(native_checksum, "0000000000000000");

    let dir = temp_dir("flagship");
    let wasm = dir.join("flagship.wasm");
    let (code, build_out, build_err) = run_kor(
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
    assert_eq!(
        code, 0,
        "wasm32 flagship build failed: {build_out}\n{build_err}"
    );
    assert!(wasm.is_file(), "wasm output missing: {}", wasm.display());
    let wasm_bytes = std::fs::read(&wasm).unwrap();
    assert!(
        wasm_bytes.windows(2).any(|w| w[0] == 0xfd),
        "wasm32 module contains no 0xFD SIMD128 opcode"
    );

    let driver = dir.join("driver.js");
    std::fs::write(&driver, FLAGSHIP_DRIVER_JS).unwrap();
    let node_out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .stdin(Stdio::null())
        .output()
        .expect("run node wasm driver");
    assert!(
        node_out.status.success(),
        "node flagship driver failed: {}\n{}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&node_out.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("node driver emitted no JSON: {stdout}"));
    let result: Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(result["init"], 256);
    assert_eq!(result["count"], 256);
    assert_eq!(result["words"], 1024);
    assert_eq!(result["finite"], true);
    assert_eq!(result["bounds"], true);
    let ptr = result["ptr"].as_u64().unwrap();
    assert_eq!(ptr % 16, 0, "render buffer must be 16-byte aligned: {ptr}");
    let wasm_checksum = result["checksum"].as_str().unwrap();
    assert_eq!(
        wasm_checksum, native_checksum,
        "native and wasm32 Node checksums must match bit-for-bit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flagship_sim_hot_step_enforces_realtime_forbids_effects() {
    let root = kor1_root();
    let sim = root.join("examples/flagship_sim/sim.kr");
    let sim_main = root.join("examples/flagship_sim/sim_main.kr");
    let source = std::fs::read_to_string(&sim).unwrap().replace("\r\n", "\n");
    assert!(
        source.contains("forbids { Blocking, Unbounded, Foreign }"),
        "sim.kr must carry the realtime forbids effect clause"
    );
    let sig_line = source
        .lines()
        .find(|line| line.contains("func sim_step(") && line.contains("forbids"))
        .expect("sim_step signature line");
    assert!(
        sig_line.contains("forbids { Blocking, Unbounded, Foreign }"),
        "unexpected sim_step signature: {sig_line}"
    );
    assert!(
        sig_line.contains("attract: u32"),
        "sim_step attractor parameter missing: {sig_line}"
    );

    let (code, out, err) = run_kor(&["check", "--pretty", sim_main.to_str().unwrap()], &root);
    assert_eq!(code, 0, "sim.demo must compile cleanly: {out}\n{err}");
    assert!(
        !out.contains("E0274"),
        "unexpected E0274 on clean sim: {out}"
    );

    let mut mutated = source.replacen(
        "import sys.simd { Simd }",
        "import sys.simd { Simd }\nimport std.list { List }",
        1,
    );
    let sig_anchor = format!("{sig_line}\n");
    let injection = format!(
        "{sig_anchor}    let leaked = List<i32>.new()\n    leaked.push(1)\n    (move leaked).free()\n"
    );
    assert_eq!(
        mutated.matches(&sig_anchor).count(),
        1,
        "sim_step signature not unique"
    );
    mutated = mutated.replacen(&sig_anchor, &injection, 1);

    let dir = temp_dir("sim-mut");
    let main = dir.join("main.kr");
    std::fs::write(&main, mutated).unwrap();
    std::fs::write(
        dir.join("kor.ws"),
        "workspace \"sim-mut\" {\n    layer app {\n        modules = [\"sim\"]\n        allow = []\n    }\n}\n",
    )
    .unwrap();
    let (code, out, err) = run_kor(&["check", "--pretty", main.to_str().unwrap()], &dir);
    let text = format!("{out}\n{err}");
    assert_ne!(
        code, 0,
        "heap push inside sim_step must be rejected: {text}"
    );
    assert!(
        text.contains("E0274"),
        "expected E0274 for List heap push under forbids: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

struct LspClient {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    seen: Vec<Value>,
}

impl LspClient {
    fn spawn(cwd: &Path) -> Self {
        let mut child = Command::new(kor())
            .arg("lsp")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("KOR1_BIN", build_kor1_stage1())
            .env("KOR1_NO_CACHE", "1")
            .env("KOR_NO_OBJ_CACHE", "1")
            .spawn()
            .expect("spawn kor lsp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<Value>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut content_length: usize = 0;
                let mut saw_header = false;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        if saw_header {
                            break;
                        }
                        continue;
                    }
                    saw_header = true;
                    if let Some((name, value)) = trimmed.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                if content_length == 0 {
                    return;
                }
                let mut body = vec![0u8; content_length];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                match serde_json::from_slice::<Value>(&body) {
                    Ok(value) => {
                        if tx.send(value).is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            rx,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, value: &Value) {
        let body = serde_json::to_vec(value).unwrap();
        let stdin = self.stdin.as_mut().expect("lsp stdin closed");
        write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        stdin.write_all(&body).unwrap();
        stdin.flush().unwrap();
    }

    fn wait_for(&mut self, what: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        if let Some(found) = self.seen.iter().find(|message| predicate(message)) {
            return found.clone();
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timeout waiting for {what}; seen: {:?}", self.seen);
            }
            let message = self.rx.recv_timeout(remaining).unwrap_or_else(|_| {
                panic!("LSP stream ended before {what}; seen: {:?}", self.seen)
            });
            self.seen.push(message.clone());
            if predicate(&message) {
                return message;
            }
        }
    }

    fn finish_exit(mut self) -> std::process::ExitStatus {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "exit",
            "params": null
        }));
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("kor lsp did not exit after exit notification");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const LSP_SOURCE: &str = r#"@profile(.native)
module app.main

import sys.rt { println }

/// A probe helper used by hover and definition.
export func helper(x: i32): i32 {
    return x + 1
}

export pure func bad(): i32 {
    println("hi")
    return helper(1)
}

func main(): i32 uses { Alloc.Heap, Io.Console } {
    println("ok")
    return bad()
}
"#;

#[test]
fn lsp_server_live_protocol_diagnostics_hover_and_definition() {
    let dir = temp_dir("lsp");
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::write(
        dir.join("kor.ws"),
        "workspace \"lsp61\" {\n    layer app {\n        modules = [\"app.main\"]\n        allow = []\n    }\n}\n",
    )
    .unwrap();
    let main = dir.join("app/main.kr");
    std::fs::write(&main, LSP_SOURCE).unwrap();
    let main_uri = kor_lsp::uri::path_to_file_uri(&main);
    let root_uri = kor_lsp::uri::path_to_file_uri(&dir);
    let helper_line = LSP_SOURCE
        .lines()
        .position(|line| line.contains("export func helper"))
        .unwrap() as u64;
    let helper_call_offset = LSP_SOURCE.find("helper(1)").expect("helper call present");
    let helper_call_line = LSP_SOURCE[..helper_call_offset].matches('\n').count() as u64;
    let line_start = LSP_SOURCE[..helper_call_offset]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    let helper_call_char = (helper_call_offset - line_start) as u64 + 2;

    let mut client = LspClient::spawn(&dir);
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "processId": null,
            "rootUri": root_uri,
            "capabilities": {}
        }
    }));
    let init = client.wait_for("initialize response", |message| {
        message.get("id").and_then(Value::as_u64) == Some(1)
    });
    assert!(
        init["result"]["capabilities"].is_object(),
        "initialize must return capabilities: {init}"
    );
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    }));
    client.send(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": main_uri,
                "languageId": "kor",
                "version": 1,
                "text": LSP_SOURCE
            }
        }
    }));

    let published = client.wait_for("publishDiagnostics with E0274", |message| {
        message.get("method") == Some(&json!("textDocument/publishDiagnostics"))
            && message["params"]["diagnostics"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["code"] == "E0274"))
    });
    assert!(
        published["params"]["uri"]
            .as_str()
            .is_some_and(|uri| uri.to_ascii_lowercase().ends_with("app/main.kr")),
        "publishDiagnostics URI mismatch: {published}"
    );
    let diagnostics = published["params"]["diagnostics"].as_array().unwrap();
    let e0274 = diagnostics
        .iter()
        .find(|item| item["code"] == "E0274")
        .expect("E0274 diagnostic");
    assert!(
        e0274["message"]
            .as_str()
            .is_some_and(|message| message.contains("pure")),
        "E0274 message must explain the pure/effect violation: {e0274}"
    );
    let range = &e0274["range"];
    let start_line = range["start"]["line"].as_u64().unwrap();
    let start_char = range["start"]["character"].as_u64().unwrap();
    let end_line = range["end"]["line"].as_u64().unwrap();
    let end_char = range["end"]["character"].as_u64().unwrap();
    let line_count = LSP_SOURCE.lines().count() as u64;
    assert!(
        start_line < line_count && end_line < line_count,
        "diagnostic line range out of bounds: {range}"
    );
    assert!(
        start_char <= 256 && end_char <= 256,
        "diagnostic column range out of bounds: {range}"
    );
    assert!(
        end_line > start_line || (end_line == start_line && end_char > start_char),
        "diagnostic range must be non-empty: {range}"
    );

    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": main_uri },
            "position": { "line": helper_call_line, "character": helper_call_char }
        }
    }));
    let hover = client.wait_for("hover response", |message| {
        message.get("id").and_then(Value::as_u64) == Some(2)
    });
    let hover_text = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        hover_text.contains("helper"),
        "hover must describe helper: {hover}"
    );

    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": main_uri },
            "position": { "line": helper_call_line, "character": helper_call_char }
        }
    }));
    let definition = client.wait_for("definition response", |message| {
        message.get("id").and_then(Value::as_u64) == Some(3)
    });
    assert!(
        definition["result"]["uri"]
            .as_str()
            .is_some_and(|uri| uri.to_ascii_lowercase().ends_with("app/main.kr")),
        "definition must point at app/main.kr: {definition}"
    );
    assert_eq!(
        definition["result"]["range"]["start"]["line"].as_u64(),
        Some(helper_line),
        "definition must point at helper declaration: {definition}"
    );

    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "textDocument/documentSymbol",
        "params": {
            "textDocument": { "uri": main_uri }
        }
    }));
    let symbols = client.wait_for("documentSymbol response", |message| {
        message.get("id").and_then(Value::as_u64) == Some(4)
    });
    let symbol_items = symbols["result"]
        .as_array()
        .unwrap_or_else(|| panic!("documentSymbol must return an array: {symbols}"));
    assert!(
        symbol_items.iter().any(|item| item["name"] == "helper"),
        "documentSymbol missing helper: {symbols}"
    );

    client.send(&json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "shutdown",
        "params": null
    }));
    let shutdown = client.wait_for("shutdown response", |message| {
        message.get("id").and_then(Value::as_u64) == Some(9)
    });
    assert!(
        shutdown["result"].is_null(),
        "shutdown result must be null: {shutdown}"
    );
    let status = client.finish_exit();
    assert_eq!(
        status.code(),
        Some(0),
        "kor lsp must exit cleanly with code 0: {status:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ci_workflow_and_vscode_extension_integrity() {
    let root = kor1_root();
    let workflow =
        std::fs::read_to_string(root.join(".github/workflows/ci.yml")).expect("ci.yml must exist");
    for needle in [
        "ubuntu-latest",
        "windows-latest",
        "matrix",
        "bootstrap",
        "conformance --stage1",
        "--positive-only",
        "wasm32",
        "check_determinism.py",
        "raw_sha256",
        "flagship_sim",
        "vscode-kor",
        "check_hygiene.py",
    ] {
        assert!(
            workflow.contains(needle),
            ".github/workflows/ci.yml missing `{needle}`"
        );
    }

    let required = [
        ".github/workflows/ci.yml",
        ".github/scripts/check_determinism.py",
        ".github/scripts/check_hygiene.py",
        ".github/scripts/check_vscode_ext.mjs",
        "editors/vscode-kor/package.json",
        "editors/vscode-kor/language-configuration.json",
        "editors/vscode-kor/syntaxes/kor.tmLanguage.json",
        "editors/vscode-kor/src/extension.ts",
        "editors/vscode-kor/tsconfig.json",
        "editors/vscode-kor/README.md",
        "examples/flagship_sim/sim.kr",
        "examples/flagship_sim/sim_main.kr",
        "examples/flagship_sim/build.ps1",
        "examples/flagship_sim/build.sh",
        "examples/flagship_sim/README.md",
        "examples/flagship_sim/web/index.html",
        "examples/flagship_sim/web/style.css",
        "examples/flagship_sim/web/app.js",
        "examples/flagship_sim/verify_wasm.mjs",
    ];
    for rel in required {
        assert!(root.join(rel).is_file(), "required file missing: {rel}");
    }

    let package: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("editors/vscode-kor/package.json")).unwrap(),
    )
    .expect("package.json must be valid JSON");
    let _lang: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("editors/vscode-kor/language-configuration.json"))
            .unwrap(),
    )
    .expect("language-configuration.json must be valid JSON");
    let _tsconfig: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("editors/vscode-kor/tsconfig.json")).unwrap(),
    )
    .expect("tsconfig.json must be valid JSON");
    let grammar_text =
        std::fs::read_to_string(root.join("editors/vscode-kor/syntaxes/kor.tmLanguage.json"))
            .unwrap();
    let grammar: Value =
        serde_json::from_str(&grammar_text).expect("kor.tmLanguage.json must be valid JSON");

    assert_eq!(package["contributes"]["languages"][0]["id"], "kor");
    assert_eq!(
        package["contributes"]["grammars"][0]["scopeName"],
        "source.kor"
    );
    assert_eq!(
        package["contributes"]["grammars"][0]["path"],
        "./syntaxes/kor.tmLanguage.json"
    );
    assert_eq!(package["main"], "./out/extension.js");
    let activation = package["activationEvents"].as_array().unwrap();
    assert!(
        activation.iter().any(|event| event == "onLanguage:kor"),
        "missing onLanguage:kor activation"
    );
    assert!(
        activation
            .iter()
            .any(|event| event.as_str().is_some_and(|e| e.contains("kor.pkg"))),
        "missing kor.pkg workspace activation"
    );
    let properties = &package["contributes"]["configuration"]["properties"];
    assert_eq!(properties["kor.server.path"]["default"], "kor");
    assert_eq!(properties["kor.server.args"]["default"], json!(["lsp"]));
    let trace_enum = properties["kor.trace.server"]["enum"].as_array().unwrap();
    for level in ["off", "messages", "verbose"] {
        assert!(
            trace_enum.iter().any(|value| value == level),
            "missing trace level {level}"
        );
    }
    let commands = package["contributes"]["commands"].as_array().unwrap();
    assert!(
        commands
            .iter()
            .any(|command| command["command"] == "kor.restartServer"),
        "missing kor.restartServer command"
    );
    let extension_ts =
        std::fs::read_to_string(root.join("editors/vscode-kor/src/extension.ts")).unwrap();
    assert!(extension_ts.contains("LanguageClient"));
    assert!(extension_ts.contains("kor.restartServer"));
    assert!(extension_ts.contains("KOR LSP"));
    assert!(extension_ts.contains("TransportKind.stdio"));

    assert_eq!(grammar["scopeName"], "source.kor");
    let normalized_grammar = grammar_text.replace('\\', "");
    for keyword in [
        "forbids",
        "uses",
        "pure",
        "inout",
        "move",
        "meta",
        "Simd",
        "Clock",
        "Rand",
        "Alloc.Heap",
        "trust_effects",
        "profile",
        "kabi",
        "verify",
        "UninitArray",
        "FixedList",
        "SmallList",
        "staticAssert",
        "dropInPlace",
        "needsDrop",
        "string.interpolated",
        "meta.attribute",
        "support.type.effect",
    ] {
        assert!(
            normalized_grammar.contains(keyword),
            "TextMate grammar missing coverage for `{keyword}`"
        );
    }
    let grammar_patterns = grammar_text.as_str();
    for scope in [
        "keyword.control.kor",
        "storage.modifier.kor",
        "entity.name.type.kor",
        "support.type.effect.kor",
        "meta.attribute.kor",
        "string.interpolated.kor",
    ] {
        assert!(
            grammar_patterns.contains(scope),
            "TextMate grammar missing scope `{scope}`"
        );
    }
}
