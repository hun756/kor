#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 40: CGU trimmed-import correctness under cold/warm/edit
//! builds, parallel-emit determinism lock, the `kord` daemon
//! lifecycle, 57-module LSP subdir didChange, and VS Code manifest
//! validity.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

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

/// Builds (once) a Stage-1 kor1 binary from the committed seed, the
/// same way `cargo xtask bootstrap` materializes it. The result
/// carries the current tree's daemon-worker + parallel opt.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-daemon-{}", std::process::id());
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

fn temp_project(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kor-e2e-daemon-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs kor capturing stdout/stderr to files (daemon-spawning
/// commands must not use pipes: detached grandchildren inherit
/// pipe handles on Windows and would block EOF).
fn run_kor_to_files(
    args: &[&str],
    cwd: &Path,
    extra_env: &[(&str, &str)],
) -> (i32, String, String) {
    let tag = format!(
        "kor-e2e-daemon-io-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let out_path = std::env::temp_dir().join(format!("{tag}.out"));
    let err_path = std::env::temp_dir().join(format!("{tag}.err"));
    let out_file = std::fs::File::create(&out_path).unwrap();
    let err_file = std::fs::File::create(&err_path).unwrap();
    let mut cmd = Command::new(kor());
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file));
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    let status = cmd.status().unwrap();
    let code = status.code().unwrap_or(-1);
    let stdout = std::fs::read_to_string(&out_path).unwrap_or_default();
    let stderr = std::fs::read_to_string(&err_path).unwrap_or_default();
    let _ = std::fs::remove_file(&out_path);
    let _ = std::fs::remove_file(&err_path);
    (code, stdout, stderr)
}

fn parse_cgu(stderr: &str) -> Option<(i64, i64, i64)> {
    fn get(line: &str, key: &str) -> i64 {
        let pat = format!("{key}=");
        let Some(start) = line.find(&pat) else {
            return -1;
        };
        let rest = &line[start + pat.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '-'))
            .unwrap_or(rest.len());
        rest[..end].trim().parse::<i64>().unwrap_or(-1)
    }
    let line = stderr.lines().find(|l| l.contains("[kor-cgu]"))?;
    Some((get(line, "total"), get(line, "hits"), get(line, "compiled")))
}

#[test]
fn cgu_cold_and_warm_correctness_with_trimmed_imports() {
    let fixture =
        kor1_root().join("tests/conformance/0.0.4/positive/cgu_large_multimodule_import_trim");
    // Inside the repo so kor1's std/sys resolution finds kor1/ the
    // same way in-repo fixtures do. Stage-0 `kor build` cannot
    // resolve kor1 modules, so emit goes through kor1 and the AOT
    // link through `kor ir build` (the CGU path under test).
    let dir = kor1_root().join(format!("target/e2e-daemon-cgu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for name in [
        "main.kr",
        "geo.kr",
        "mathx.kr",
        "textx.kr",
        "clockx.kr",
        "listx.kr",
        "enumx.kr",
    ] {
        std::fs::copy(fixture.join(name), dir.join(name)).unwrap();
    }
    let kor1 = build_kor1_stage1().clone();
    let kbc = dir.join("app.kbc");
    let exe = dir.join("app.exe");
    let build = |label: &str, no_cache: bool| {
        let emit = Command::new(&kor1)
            .current_dir(&dir)
            .env("KOR1_NO_CACHE", "1")
            .args([
                "emit",
                dir.join("main.kr").to_str().unwrap(),
                "-o",
                kbc.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(emit.status.success(), "{label} emit: {emit:?}");
        let mut cmd = Command::new(kor());
        cmd.current_dir(&dir).env("KOR_TIMING", "1").args([
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ]);
        if no_cache {
            cmd.env("KOR_NO_OBJ_CACHE", "1");
        } else {
            cmd.env_remove("KOR_NO_OBJ_CACHE");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{label}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(run.status.code(), Some(42), "{label} exe: {run:?}");
        parse_cgu(&stderr).unwrap_or_else(|| panic!("{label}: no [kor-cgu] line in {stderr}"))
    };

    let _ = std::fs::remove_dir_all(dir.join(".kor-cache"));
    let (total, hits, compiled) = build("cold", false);
    assert!(total >= 4, "cold total={total}");
    assert_eq!(hits, 0, "cold hits={hits}");
    assert_eq!(compiled, total, "cold compiled={compiled} total={total}");

    let (total2, hits2, compiled2) = build("warm", false);
    assert_eq!(total2, total);
    assert_eq!(hits2, total, "warm hits={hits2} total={total}");
    assert_eq!(compiled2, 0, "warm compiled={compiled2}");

    // Body-only edit in mathx (constant change, node count preserved
    // so downstream value/type numbering is untouched): only the
    // mathx CGU's key changes.
    let mathx = dir.join("mathx.kr");
    let src = std::fs::read_to_string(&mathx).unwrap();
    let edited = src.replace("let key: u64 = 424242", "let key: u64 = 424243");
    assert_ne!(edited, src);
    std::fs::write(&mathx, edited).unwrap();
    let (total3, hits3, compiled3) = build("body-edit", false);
    assert_eq!(total3, total);
    assert!(hits3 >= total - 1, "edit hits={hits3} total={total}");
    assert!(compiled3 <= 1, "edit compiled={compiled3}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parallel_emit_bit_identical_to_single_thread() {
    let exe = build_kor1_stage1().clone();
    let root = kor1_root();
    let emit = |jobs: Option<&str>, tag: &str| -> String {
        let out =
            std::env::temp_dir().join(format!("kor-e2e-daemon-{tag}-{}.kbc", std::process::id()));
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&root)
            .arg("emit")
            .arg("kor1/main.kr")
            .arg("-o")
            .arg(&out)
            .env("KOR1_NO_CACHE", "1");
        match jobs {
            Some(value) => {
                cmd.env("KOR1_JOBS", value);
            }
            None => {
                cmd.env_remove("KOR1_JOBS");
            }
        }
        let out_run = cmd.output().unwrap();
        assert!(out_run.status.success(), "{out_run:?}");
        let bytes = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    let sha1 = emit(Some("1"), "j1");
    let sha4 = emit(Some("4"), "j4");
    let sha_auto = emit(None, "jauto");
    assert_eq!(sha1, sha4, "JOBS=1 vs JOBS=4 emit diverged");
    assert_eq!(sha1, sha_auto, "JOBS=1 vs JOBS=auto emit diverged");
}

fn daemon_ws_project(label: &str) -> (PathBuf, PathBuf, String) {
    let dir = temp_project(label);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::write(
        dir.join("kor.ws"),
        "workspace \"dws\" {\n    layer lib {\n        modules = [\"lib.core\"]\n        allow = []\n    }\n    layer app {\n        modules = [\"app.main\"]\n        allow = [\"lib\"]\n    }\n}\n",
    )
    .unwrap();
    let lib_src =
        "module lib.core\n\nexport func add(a: i32, b: i32): i32 ! Alloc {\n    return a + b\n}\n";
    std::fs::write(dir.join("lib/core.kr"), lib_src).unwrap();
    let main_src = "@profile(.native)\nmodule app.main\n\nimport lib.core { add }\n\nfunc main(): i32 ! Alloc {\n    return add(20, 22)\n}\n";
    let main_path = dir.join("app/main.kr");
    std::fs::write(&main_path, main_src).unwrap();
    (dir, main_path, lib_src.to_string())
}

#[test]
fn kord_daemon_warm_check_and_invalidation() {
    let (dir, _main_path, lib_good) = daemon_ws_project("kord");
    let worker = build_kor1_stage1().clone();
    let worker_str = worker.display().to_string();
    let envs: [(&str, &str); 3] = [
        ("KOR1_BIN", &worker_str),
        ("KOR1_NO_CACHE", "1"),
        ("KOR_TIMING", "1"),
    ];
    // Clean slate (previous test leftovers in this temp dir are impossible,
    // but a stale supervisor from another cwd must not be reused via env).
    let _ = run_kor_to_files(&["daemon", "stop"], &dir, &envs);

    let (code, _out, err) = run_kor_to_files(&["check", "--daemon", "app/main.kr"], &dir, &envs);
    assert_eq!(code, 0, "cold daemon check failed: {err}");
    let info_path = dir.join(".kor-cache/kord.json");
    assert!(info_path.is_file(), "kord.json not written");
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&info_path).unwrap()).unwrap();
    let port = info
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .unwrap();

    // Inject a type error (E0201 argument mismatch) into app/main.kr;
    // the warm check must catch it through the cutoff path.
    let main_path = dir.join("app/main.kr");
    let main_good = std::fs::read_to_string(&main_path).unwrap();
    let main_bad = main_good.replace("add(20, 22)", "add(20, \"x\")");
    assert_ne!(main_bad, main_good);
    std::fs::write(&main_path, &main_bad).unwrap();
    let (code, out, err) = run_kor_to_files(&["check", "--daemon", "app/main.kr"], &dir, &envs);
    assert_eq!(code, 1, "bad daemon check should fail: out={out} err={err}");
    assert!(
        out.contains("E0201") || err.contains("E0201"),
        "expected E0201 in output: out={out} err={err}"
    );

    // Fix it; warm check green again and fast (worker-reported elapsed).
    std::fs::write(&main_path, &main_good).unwrap();
    let _ = lib_good;
    let (code, _out, err) = run_kor_to_files(&["check", "--daemon", "app/main.kr"], &dir, &envs);
    assert_eq!(code, 0, "fixed daemon check failed: {err}");
    let elapsed_ms: i64 = err
        .lines()
        .find_map(|line| {
            let rest = line.split("elapsed_ms=").nth(1)?;
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits.parse::<i64>().ok()
        })
        .expect("missing [kor-daemon] timing line");
    assert!(
        elapsed_ms <= 80,
        "warm daemon check elapsed_ms={elapsed_ms} exceeds 80ms"
    );

    let (code, out, err) = run_kor_to_files(&["daemon", "stop"], &dir, &envs);
    assert_eq!(code, 0, "daemon stop failed: {out} {err}");
    assert!(!info_path.exists(), "kord.json not cleaned up");
    let reachable = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], u16::try_from(port).unwrap_or(0))),
        Duration::from_millis(300),
    )
    .is_ok();
    assert!(!reachable, "daemon supervisor still listening after stop");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sprint 41 Faz 0: `kor daemon start` spawned under piped stdio
/// (the `Command::output()` shape) must have its PROCESS exit
/// promptly — the supervisor is spawned detached with stdio
/// redirected to `.kor-cache/kord.log` (DETACHED_PROCESS |
/// CREATE_NO_WINDOW on Windows), and the start command returns as
/// soon as the supervisor is up, leaving the daemon running.
///
/// Windows caveat (documented in daemon.rs): CreateProcess copies
/// the caller's inheritable pipe handles into the daemon tree, so
/// pipe EOF arrives only after `daemon stop`; safe std has no
/// handle-list restriction. The assertion here is therefore on
/// process exit (try_wait polling), not on pipe EOF.
#[test]
fn daemon_start_via_piped_output_returns_promptly() {
    let (dir, _main_path, _lib_good) = daemon_ws_project("pipe");
    let worker = build_kor1_stage1().clone();
    let worker_str = worker.display().to_string();
    let envs: [(&str, &str); 2] = [("KOR1_BIN", &worker_str), ("KOR1_NO_CACHE", "1")];
    let _ = run_kor_to_files(&["daemon", "stop"], &dir, &envs);

    let mut start_cmd = Command::new(kor());
    start_cmd
        .args(["daemon", "start"])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in &envs {
        start_cmd.env(key, value);
    }
    let mut child = start_cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "kor daemon start under piped stdio did not exit within 30s"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "piped daemon start failed: {status:?}");
    // The daemon outlived its spawner: connection info exists and the
    // supervisor port answers while the start process is already gone.
    let info_path = dir.join(".kor-cache/kord.json");
    assert!(info_path.is_file(), "kord.json not written");
    let info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&info_path).unwrap()).unwrap();
    let port = info
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .unwrap();
    let reachable = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], u16::try_from(port).unwrap_or(0))),
        Duration::from_millis(500),
    )
    .is_ok();
    assert!(
        reachable,
        "daemon supervisor not reachable after start exited"
    );
    drop(child);

    let (code, out, err) = run_kor_to_files(&["daemon", "stop"], &dir, &envs);
    assert_eq!(code, 0, "daemon stop failed: {out} {err}");
    assert!(!info_path.exists(), "kord.json not cleaned up");
    let _ = std::fs::remove_dir_all(&dir);
}

struct LspClient {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    rx: Receiver<serde_json::Value>,
    seen: Vec<serde_json::Value>,
}

impl LspClient {
    fn spawn(exe: &Path) -> Self {
        let mut child = Command::new(exe)
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .env("KOR1_NO_CACHE", "1")
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let stdin = child.stdin.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(&mut stdout);
            loop {
                let mut content_len = 0usize;
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    let trimmed = header.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if trimmed.to_lowercase().starts_with("content-length:") {
                        content_len = trimmed[15..].trim().parse().unwrap_or(0);
                    }
                }
                if content_len == 0 {
                    continue;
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
        let _ = writeln!(self.stdin, "Content-Length: {}\r", body.len());
        let _ = writeln!(self.stdin);
        let _ = write!(self.stdin, "{body}");
        let _ = self.stdin.flush();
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
            assert!(!remaining.is_zero(), "timed out waiting for {what}");
            match self.rx.recv_timeout(remaining) {
                Ok(msg) => self.seen.push(msg),
                Err(_) => panic!("timed out waiting for {what}; seen: {:?}", self.seen),
            }
        }
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.seen.push(msg);
        }
        self.seen.clear();
    }

    fn finish(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn path_uri(path: &Path) -> String {
    format!("file:///{}", path.display().to_string().replace('\\', "/"))
}

#[test]
fn lsp_57_module_kor1_subdir_open_and_didchange() {
    let exe = build_kor1_stage1().clone();
    let root = kor1_root();
    let target = root.join("kor1/fmt/format.kr");
    let text_v1 = std::fs::read_to_string(&target).unwrap();
    let text_bad = text_v1.replacen("return NO_PREV", "return nosuchFn42()", 1);
    assert_ne!(text_bad, text_v1);
    let target_uri = path_uri(&target);

    let mut client = LspClient::spawn(&exe);
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"processId": null, "rootUri": path_uri(&root), "capabilities": {}}
    }));
    client.wait_for("initialize result", |m| {
        m.get("id") == Some(&serde_json::json!(1))
    });
    client.send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": target_uri, "languageId": "kor", "version": 1, "text": text_v1}}
    }));
    // Let the full-workspace analyze settle, then measure the edit.
    std::thread::sleep(Duration::from_secs(4));
    client.drain();
    let started = Instant::now();
    client.send(serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {"textDocument": {"uri": target_uri, "version": 2},
                   "contentChanges": [{"text": text_bad}]}
    }));
    let diag = client.wait_for("publishDiagnostics for subdir file", |m| {
        m.get("method") == Some(&serde_json::json!("textDocument/publishDiagnostics"))
            && m["params"]["uri"] == serde_json::json!(target_uri)
            && m["params"]["diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty())
    });
    let elapsed = started.elapsed();
    eprintln!("lsp 57-module subdir didChange -> publish: {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(30),
        "subdir didChange publish took {elapsed:?}"
    );
    let diags = diag["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diags.iter().any(|d| d["code"] == "E0203"),
        "expected E0203 diagnostic, got {diags:?}"
    );
    client.send(
        serde_json::json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown", "params": null}),
    );
    let _ = client.rx.recv_timeout(Duration::from_secs(10));
    client.finish();
}

#[test]
fn vscode_extension_manifests_valid_json() {
    let base = kor1_root().join("editors/vscode");
    let package: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(base.join("package.json")).unwrap()).unwrap();
    let languages = package["contributes"]["languages"]
        .as_array()
        .expect("languages");
    let kor_lang = languages
        .iter()
        .find(|l| l["id"] == "kor")
        .expect("kor language contribution");
    let extensions: Vec<&str> = kor_lang["extensions"]
        .as_array()
        .expect("extensions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(extensions.contains(&".kr"), "extensions: {extensions:?}");
    assert!(extensions.contains(&".kabi"), "extensions: {extensions:?}");
    let activation: Vec<&str> = package["activationEvents"]
        .as_array()
        .expect("activationEvents")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(
        activation.contains(&"onLanguage:kor"),
        "activation: {activation:?}"
    );
    let grammars = package["contributes"]["grammars"]
        .as_array()
        .expect("grammars");
    assert_eq!(grammars[0]["scopeName"], "source.kor");
    let config = package["contributes"]["configuration"]["properties"]
        .as_object()
        .expect("configuration properties");
    assert!(
        config.contains_key("kor.lsp.path"),
        "kor.lsp.path setting missing"
    );
    assert!(
        config.contains_key("kor.lsp.args"),
        "kor.lsp.args setting missing"
    );
    assert!(
        config.contains_key("kor.trace.server"),
        "kor.trace.server setting missing"
    );

    let lang_config: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(base.join("language-configuration.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(lang_config["comments"]["lineComment"], "//");
    assert_eq!(lang_config["comments"]["blockComment"][0], "/*");
    assert_eq!(lang_config["comments"]["blockComment"][1], "*/");

    let grammar: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(base.join("syntaxes/kor.tmLanguage.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(grammar["scopeName"], "source.kor");
    let patterns = grammar["patterns"].as_array().expect("grammar patterns");
    assert!(!patterns.is_empty(), "grammar has no patterns");
    assert!(
        base.join("src/extension.ts").is_file(),
        "extension.ts missing"
    );
    assert!(base.join("README.md").is_file(), "README.md missing");
}
