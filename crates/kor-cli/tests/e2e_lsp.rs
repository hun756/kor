#![allow(clippy::unwrap_used)]

//! Sprint 35: real-pipe end-to-end tests for the native `kor1 lsp`
//! JSON-RPC server and the rich span diagnostic format. The LSP test
//! spawns the Stage-1 kor1 binary over OS pipes and drives a full
//! initialize -> didOpen -> didChange -> hover -> definition ->
//! documentSymbol -> shutdown/exit exchange against a temp
//! two-module workspace.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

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

fn temp_exe(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("kor-e2e-lsp-{}-{label}.exe", std::process::id()))
}

fn remove_exe_debuginfo(exe: &Path) {
    if let Some(stem) = exe.file_stem() {
        let mut parent = exe.parent().unwrap_or(Path::new("")).to_path_buf();
        parent.push(stem);
        parent.set_extension("pdb");
        let _ = std::fs::remove_file(&parent);
    }
    let _ = std::fs::remove_file(exe);
}

fn build_kor1_stage1(label: &str) -> PathBuf {
    ensure_capi_staticlib();
    let exe = temp_exe(label);
    remove_exe_debuginfo(&exe);
    let s1 = temp_exe(&format!("{label}-seed"));
    remove_exe_debuginfo(&s1);
    let root = kor1_root();
    let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    let seed_dir =
        std::env::temp_dir().join(format!("kor-e2e-lsp-{}-seed-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed_dir);
    std::fs::create_dir_all(&seed_dir).unwrap();
    let seed_kbc = seed_dir.join("seed.kbc");
    std::fs::write(&seed_kbc, &raw).unwrap();
    let build_s1 = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("build")
        .arg(&seed_kbc)
        .arg("-o")
        .arg(&s1)
        .output()
        .unwrap();
    assert!(build_s1.status.success(), "{build_s1:?}");
    let build = Command::new(&s1)
        .arg("build")
        .arg(root.join("kor1/main.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let _ = std::fs::remove_dir_all(&seed_dir);
    let _ = std::fs::remove_file(&s1);
    exe
}

struct LspClient {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<serde_json::Value>,
    seen: Vec<serde_json::Value>,
}

impl LspClient {
    fn spawn(exe: &Path) -> Self {
        let mut child = Command::new(exe)
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel::<serde_json::Value>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut content_len: usize = 0;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => return,
                        Ok(_) => {}
                        Err(_) => return,
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        content_len = rest.trim().parse().unwrap_or(0);
                    }
                }
                if content_len == 0 {
                    return;
                }
                let mut body = vec![0u8; content_len];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body)
                    && tx.send(value).is_err()
                {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            rx,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, value: serde_json::Value) {
        let body = serde_json::to_string(&value).unwrap();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        self.stdin.flush().unwrap();
    }

    fn wait_for(
        &mut self,
        what: &str,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            for msg in &self.seen {
                if pred(msg) {
                    return msg.clone();
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for {what}; seen: {:?}",
                self.seen
            );
            match self.rx.recv_timeout(remaining) {
                Ok(msg) => self.seen.push(msg),
                Err(_) => panic!("timed out waiting for {what}; seen: {:?}", self.seen),
            }
        }
    }

    fn finish(mut self) -> i32 {
        let status = self.child.wait().unwrap();
        status.code().unwrap_or(-1)
    }
}

fn path_uri(path: &Path) -> String {
    format!("file:///{}", path.display().to_string().replace('\\', "/"))
}

#[test]
fn lsp_stdio_end_to_end() {
    let exe = build_kor1_stage1("lsp-e2e");
    let ws = std::env::temp_dir().join(format!("kor-e2e-lsp-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    std::fs::create_dir_all(ws.join("lib")).unwrap();
    std::fs::create_dir_all(ws.join("app")).unwrap();
    std::fs::write(
        ws.join("kor.ws"),
        "workspace \"lspws\" {\n    layer lib {\n        modules = [\"lib.core\"]\n        allow = []\n    }\n    layer app {\n        modules = [\"app.main\"]\n        allow = [\"lib\"]\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("lib/core.kr"),
        "module lib.core\n\nexport func add(a: i32, b: i32): i32 ! Alloc {\n    return a + b\n}\n",
    )
    .unwrap();
    let bad = "@profile(.native)\nmodule app.main\n\nimport lib.core { add }\n\nfunc main(): i32 ! Alloc {\n    let v = add(1, \"x\")\n    return v\n}\n";
    let good = bad.replace("add(1, \"x\")", "add(1, 2) + add(1, 1) - 1");
    let main_path = ws.join("app/main.kr");
    std::fs::write(&main_path, bad).unwrap();
    let main_uri = path_uri(&main_path);
    let lib_uri = path_uri(&ws.join("lib/core.kr"));

    let mut client = LspClient::spawn(&exe);
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"processId": null, "rootUri": path_uri(&ws), "capabilities": {}}
    }));
    let init = client.wait_for("initialize result", |m| {
        m.get("id") == Some(&serde_json::json!(1))
    });
    let caps = &init["result"]["capabilities"];
    assert_eq!(caps["hoverProvider"], serde_json::json!(true), "{init}");
    assert_eq!(
        caps["definitionProvider"],
        serde_json::json!(true),
        "{init}"
    );
    assert_eq!(
        caps["documentSymbolProvider"],
        serde_json::json!(true),
        "{init}"
    );

    client.send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": main_uri, "languageId": "kor", "version": 1, "text": bad}}
    }));
    let diag = client.wait_for("publishDiagnostics with error", |m| {
        m.get("method") == Some(&serde_json::json!("textDocument/publishDiagnostics"))
            && m["params"]["diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty())
    });
    assert_eq!(diag["params"]["uri"], serde_json::json!(main_uri), "{diag}");
    let diags = diag["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["code"] == "E0201"),
        "expected an E0201 diagnostic, got {diags:?}"
    );
    let first = &diags[0];
    assert_eq!(
        first["range"]["start"]["line"],
        serde_json::json!(6),
        "{first}"
    );

    let change_start = Instant::now();
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {"textDocument": {"uri": main_uri, "version": 2},
                   "contentChanges": [{"text": good}]}
    }));
    let cleared = client.wait_for("publishDiagnostics cleared", |m| {
        m.get("method") == Some(&serde_json::json!("textDocument/publishDiagnostics"))
            && m["params"]["uri"] == main_uri
            && m["params"]["diagnostics"]
                .as_array()
                .is_some_and(|d| d.is_empty())
    });
    let change_ms = change_start.elapsed().as_millis();
    eprintln!("didChange -> publishDiagnostics (cleared): {change_ms} ms");
    assert!(
        cleared["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Hover over the `add` call identifier (line 6, character 13).
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
        "params": {"textDocument": {"uri": main_uri}, "position": {"line": 6, "character": 13}}
    }));
    let hover = client.wait_for("hover result", |m| {
        m.get("id") == Some(&serde_json::json!(2))
    });
    let hover_text = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        hover_text.contains("add(a: i32, b: i32): i32"),
        "hover: {hover}"
    );
    assert!(hover_text.contains("Alloc"), "hover: {hover}");

    // Definition jumps across modules into lib/core.kr.
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "textDocument/definition",
        "params": {"textDocument": {"uri": main_uri}, "position": {"line": 6, "character": 13}}
    }));
    let def = client.wait_for("definition result", |m| {
        m.get("id") == Some(&serde_json::json!(3))
    });
    assert_eq!(def["result"]["uri"], serde_json::json!(lib_uri), "{def}");
    assert_eq!(
        def["result"]["range"]["start"]["line"],
        serde_json::json!(2),
        "{def}"
    );

    client.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 4, "method": "textDocument/documentSymbol",
        "params": {"textDocument": {"uri": main_uri}}
    }));
    let symbols = client.wait_for("documentSymbol result", |m| {
        m.get("id") == Some(&serde_json::json!(4))
    });
    let names: Vec<&str> = symbols["result"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|s| s["name"].as_str()).collect())
        .unwrap_or_default();
    assert!(names.contains(&"main"), "symbols: {symbols}");

    client
        .send(serde_json::json!({"jsonrpc": "2.0", "id": 5, "method": "shutdown", "params": null}));
    let shutdown = client.wait_for("shutdown result", |m| {
        m.get("id") == Some(&serde_json::json!(5))
    });
    assert_eq!(shutdown["result"], serde_json::Value::Null, "{shutdown}");

    client.send(serde_json::json!({"jsonrpc": "2.0", "method": "exit"}));
    let code = client.finish();
    assert_eq!(code, 0, "exit after shutdown must be 0");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn kor1_check_pretty_rich_diagnostics() {
    let exe = build_kor1_stage1("lsp-pretty");
    let dir = std::env::temp_dir().join(format!("kor-e2e-pretty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bad_lf = "@profile(.native)\nmodule main\n\nfunc main(): i32 ! Alloc {\n    let label: i32 = \"x\"\n    let v = label + 1\n    return v\n}\n";
    let lf_path = dir.join("lf.kr");
    std::fs::write(&lf_path, bad_lf).unwrap();
    let crlf_path = dir.join("crlf.kr");
    std::fs::write(&crlf_path, bad_lf.replace('\n', "\r\n")).unwrap();

    for path in [&lf_path, &crlf_path] {
        let output = Command::new(&exe)
            .arg("check")
            .arg("--pretty")
            .arg(path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("error[E0201]"), "pretty output: {stdout}");
        assert!(stdout.contains("-->"), "pretty output: {stdout}");
        assert!(stdout.contains(":5:"), "pretty output: {stdout}");
        assert!(stdout.contains('^'), "pretty output: {stdout}");
        assert!(stdout.contains("let label"), "pretty output: {stdout}");
    }
    // The machine contract is untouched by --pretty.
    let machine = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(&lf_path)
        .output()
        .unwrap();
    let mstdout = String::from_utf8_lossy(&machine.stdout);
    assert!(
        mstdout.contains("KOR1_DIAG E0201"),
        "machine output: {mstdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
