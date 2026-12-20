//! Sprint 40 Faz 2.1: `kord` persistent RAM daemon supervisor.
//!
//! `kor daemon start|status|stop` manages a detached supervisor
//! process (`kor daemon run`) listening on a loopback TCP port. The
//! supervisor keeps one warm `kor1 daemon-worker` child alive over
//! stdio JSON-RPC and relays `kord/check` / `kord/emit` /
//! `kord/status` / `kord/shutdown` calls from `kor check --daemon`
//! and `kor build --daemon` clients. Connection state lives in
//! `.kor-cache/kord.json` (pid/port/token/seedHash); a stale entry
//! (dead pid, unreachable port, or seed drift) is replaced
//! automatically. No new crates: std networking + serde_json (already
//! a kor-cli dependency) only.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kor_base::FileId;
use kor_diag::{DiagCode, DiagnosticBag, SourceFileView};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub(crate) struct DaemonInfo {
    pub(crate) pid: u32,
    pub(crate) port: u16,
    pub(crate) token: String,
    pub(crate) seed_hash: String,
    pub(crate) started_at_ms: u64,
}

pub(crate) fn info_path() -> PathBuf {
    PathBuf::from(".kor-cache").join("kord.json")
}

fn cache_dir() -> PathBuf {
    PathBuf::from(".kor-cache")
}

fn repo_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if dir.join("seed/kor1.kbc.zlib").is_file() && dir.join("Cargo.toml").is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            break;
        }
    }
    // Sprint 45: fall back to the executable-relative root so
    // Stage-1 defaults (`kor run` / `kor check`) also work from
    // directories outside the workspace (e.g. e2e tempdirs).
    let mut exe_dir = std::env::current_exe().ok()?;
    exe_dir.pop();
    loop {
        if exe_dir.join("seed/kor1.kbc.zlib").is_file() && exe_dir.join("Cargo.toml").is_file() {
            return Some(exe_dir);
        }
        if !exe_dir.pop() {
            return None;
        }
    }
}

pub(crate) fn seed_hash() -> String {
    let Some(root) = repo_root() else {
        return "none".to_string();
    };
    let seed = root.join("seed/kor1.kbc.zlib");
    match std::fs::read(&seed) {
        Ok(bytes) => {
            let digest = kor_base::ContentHash::of_bytes(&bytes);
            let mut out = String::with_capacity(64);
            for b in digest.as_bytes() {
                out.push_str(&format!("{b:02x}"));
            }
            out
        }
        Err(_) => "none".to_string(),
    }
}

pub(crate) fn read_info() -> Option<DaemonInfo> {
    let text = std::fs::read_to_string(info_path()).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some(DaemonInfo {
        pid: value.get("pid")?.as_u64()? as u32,
        port: u16::try_from(value.get("port")?.as_u64()?).ok()?,
        token: value.get("token")?.as_str()?.to_string(),
        seed_hash: value
            .get("seedHash")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        started_at_ms: value
            .get("startedAtMs")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

fn write_info(info: &DaemonInfo) -> std::io::Result<()> {
    std::fs::create_dir_all(cache_dir())?;
    let body = json!({
        "pid": info.pid,
        "port": info.port,
        "token": info.token,
        "seedHash": info.seed_hash,
        "startedAtMs": info.started_at_ms,
    });
    std::fs::write(info_path(), body.to_string())
}

fn remove_info() {
    let _ = std::fs::remove_file(info_path());
}

fn tcp_reachable(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn gen_token(port: u16) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut parts = String::with_capacity(32);
    for salt in [0u64, 1] {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos ^ u128::from(port) ^ u128::from(salt));
        hasher.write_u32(std::process::id());
        parts.push_str(&format!("{:016x}", hasher.finish()));
    }
    parts
}

/// Locates the kor1 worker binary: `$KOR1_BIN`, else the newest
/// cached Stage-1 build under `target/kor1-cache`.
pub(crate) fn kor1_tree() -> Option<PathBuf> {
    let root = repo_root()?;
    let tree = root.join("kor1");
    if tree.is_dir() { Some(tree) } else { None }
}

/// Builds a worker command with the repo's `kor1` tree exported so a
/// workspace-less temp project can resolve the self-hosted stdlib/runtime.
pub(crate) fn worker_command(worker: &Path) -> Command {
    let mut command = Command::new(worker);
    if let Some(tree) = kor1_tree() {
        command.env("KOR1_TREE", tree);
    }
    command
}

pub(crate) fn find_worker() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("KOR1_BIN")
        && Path::new(&value).is_file()
    {
        return Some(PathBuf::from(value));
    }
    let root = repo_root()?;
    let cache = root.join("target/kor1-cache");
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let Ok(dirs) = std::fs::read_dir(&cache) else {
        return None;
    };
    for entry in dirs.flatten() {
        let candidate = entry.path().join("kor1.exe");
        let alt = entry.path().join("kor1");
        let path = if candidate.is_file() {
            candidate
        } else if alt.is_file() {
            alt
        } else {
            continue;
        };
        let modified = path.metadata().and_then(|m| m.modified()).ok()?;
        if best.as_ref().is_none_or(|(t, _)| modified > *t) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, path)| path)
}

/// Ensures a supervisor is running (auto-starting it detached when
/// needed) and returns its connection info.
pub(crate) fn ensure_running() -> Result<DaemonInfo, String> {
    let want_seed = seed_hash();
    if let Some(info) = read_info()
        && info.seed_hash == want_seed
        && tcp_reachable(info.port)
    {
        return Ok(info);
    }
    remove_info();
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    std::fs::create_dir_all(cache_dir()).map_err(|error| error.to_string())?;
    // Sprint 41 Faz 0: the supervisor's stdout/stderr go to
    // `.kor-cache/kord.log` (never the caller's stdio) and stdin is
    // nulled; on Windows it is additionally created DETACHED_PROCESS |
    // CREATE_NO_WINDOW. The spawning `kor daemon start` process exits
    // as soon as the supervisor is up. Caveat (Windows): CreateProcess
    // still copies the caller's inheritable pipe handles into the
    // daemon tree, so a pipe-capturing parent sees EOF only after
    // `daemon stop` — safe std offers no handle-list restriction and
    // this crate may not use unsafe/WinAPI. Harnesses that need the
    // start line should poll process exit (try_wait) or redirect to
    // files. `--foreground` stays chatty for debugging.
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let log_path = cache_dir().join("kord.log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("cannot open {}: {error}", log_path.display()))?;
    let log_file_err = log_file
        .try_clone()
        .map_err(|error| format!("cannot clone {}: {error}", log_path.display()))?;
    let mut supervisor = Command::new(&exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NO_WINDOW (winbase.h): no console
        // inheritance and no window for the daemon tree.
        supervisor.creation_flags(0x0000_0008 | 0x0800_0000);
    }
    supervisor
        .args(["daemon", "run"])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_file_err))
        .current_dir(&cwd)
        .spawn()
        .map_err(|error| format!("cannot start kord supervisor: {error}"))?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(info) = read_info()
            && info.seed_hash == want_seed
            && tcp_reachable(info.port)
        {
            return Ok(info);
        }
    }
    Err("kord supervisor did not come up; see .kor-cache/kord.log".to_string())
}

/// One client round-trip: sends `{token, method, params}` as a single
/// JSON line and returns the worker's `result` (or an error string).
pub(crate) fn call_info(info: &DaemonInfo, method: &str, params: Value) -> Result<Value, String> {
    let mut stream =
        TcpStream::connect(("127.0.0.1", info.port)).map_err(|error| error.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(600)))
        .map_err(|error| error.to_string())?;
    let request = json!({"token": info.token, "method": method, "params": params});
    // Serialize once and write in bulk: streaming a Value Display
    // through the socket writes per-token fragments and stalls on
    // Nagle/delayed-ACK for multi-MB payloads.
    let mut payload = request.to_string();
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    if line.is_empty() {
        return Err("kord closed the connection".to_string());
    }
    let value: Value = serde_json::from_str(line.trim()).map_err(|error| error.to_string())?;
    value
        .get("result")
        .cloned()
        .ok_or_else(|| format!("kord error response: {value}"))
}

/// `kor daemon <start|status|stop|run>` entry point.
pub(crate) fn run_daemon(arguments: &[String]) -> ExitCode {
    let sub = arguments.first().map(String::as_str).unwrap_or("");
    match sub {
        "run" => match run_supervisor() {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("kor: kord: {message}");
                ExitCode::from(1)
            }
        },
        "start" => {
            if arguments.iter().any(|a| a == "--foreground") {
                return match run_supervisor() {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(message) => {
                        eprintln!("kor: kord: {message}");
                        ExitCode::from(1)
                    }
                };
            }
            match ensure_running() {
                Ok(info) => {
                    println!(
                        "kord: running pid={} port={} (seed {})",
                        info.pid,
                        info.port,
                        &info.seed_hash[..info.seed_hash.len().min(12)]
                    );
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("kor: {message}");
                    ExitCode::from(1)
                }
            }
        }
        "status" => match read_info().filter(|info| tcp_reachable(info.port)) {
            Some(info) => match call_info(&info, "kord/status", json!({})) {
                Ok(status) => {
                    let uptime = status.get("uptimeMs").and_then(Value::as_i64).unwrap_or(0);
                    let warm = status
                        .get("warmModules")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let requests = status.get("requests").and_then(Value::as_i64).unwrap_or(0);
                    println!(
                        "kord: running pid={} port={} uptimeMs={} warmModules={} requests={}",
                        info.pid, info.port, uptime, warm, requests
                    );
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("kor: {message}");
                    ExitCode::from(1)
                }
            },
            None => {
                eprintln!("kor: kord is not running");
                ExitCode::from(1)
            }
        },
        "stop" => {
            let Some(info) = read_info() else {
                println!("kord: not running");
                return ExitCode::SUCCESS;
            };
            match call_info(&info, "kord/shutdown", json!({})) {
                Ok(_) => {
                    for _ in 0..20 {
                        if !tcp_reachable(info.port) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    remove_info();
                    println!("kord: stopped");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("kor: {message}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            eprintln!("usage: kor daemon <start [--foreground]|status|stop>");
            ExitCode::from(2)
        }
    }
}

fn idle_timeout() -> Duration {
    std::env::var("KOR_DAEMON_IDLE_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(Duration::from_secs(600), Duration::from_secs)
}

fn read_worker_frame(reader: &mut BufReader<std::process::ChildStdout>) -> Option<Value> {
    let mut content_len: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_len = rest.trim().parse().ok()?;
        }
    }
    if content_len == 0 {
        return None;
    }
    let mut body = vec![0u8; content_len];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn run_supervisor() -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let token = gen_token(port);
    let worker_bin = find_worker().ok_or_else(|| {
        "kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
            .to_string()
    })?;
    let mut child = worker_command(&worker_bin)
        .arg("daemon-worker")
        .env(
            "KOR_TARGET",
            if cfg!(windows) {
                "windows"
            } else if cfg!(target_os = "linux") {
                "linux"
            } else {
                "canonical"
            },
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("cannot spawn kord worker {}: {error}", worker_bin.display()))?;
    let info = DaemonInfo {
        pid: child.id(),
        port,
        token: token.clone(),
        seed_hash: seed_hash(),
        started_at_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0)),
    };
    write_info(&info).map_err(|error| error.to_string())?;
    let Some(mut worker_in) = child.stdin.take() else {
        return Err("kord worker stdin was not piped".to_string());
    };
    let Some(worker_stdout) = child.stdout.take() else {
        return Err("kord worker stdout was not piped".to_string());
    };
    let mut worker_out = BufReader::new(worker_stdout);
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let idle = idle_timeout();
    let mut last_activity = Instant::now();
    let mut next_id: u64 = 1;
    let mut shutdown = false;
    let cleanup = |child: &mut Child| {
        let _ = child.kill();
        let _ = child.wait();
        remove_info();
    };
    while !shutdown {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(600)));
                let clone = match stream.try_clone() {
                    Ok(clone) => clone,
                    Err(_) => continue,
                };
                let mut reader = BufReader::new(clone);
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => continue,
                    Ok(_) => {}
                }
                let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if request.get("token").and_then(Value::as_str) != Some(&token) {
                    continue;
                }
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let params = request.get("params").cloned().unwrap_or(Value::Null);
                let rpc =
                    json!({"jsonrpc": "2.0", "id": next_id, "method": method, "params": params});
                next_id += 1;
                let payload = rpc.to_string();
                if write!(
                    worker_in,
                    "Content-Length: {}\r\n\r\n{payload}",
                    payload.len()
                )
                .is_err()
                    || worker_in.flush().is_err()
                {
                    break;
                }
                let Some(response) = read_worker_frame(&mut worker_out) else {
                    break;
                };
                let mut stream = stream;
                let _ = writeln!(stream, "{response}");
                last_activity = Instant::now();
                if method == "kord/shutdown" {
                    shutdown = true;
                }
            }
            Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if last_activity.elapsed() >= idle {
                    break;
                }
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {}
                    Err(_) => break,
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                cleanup(&mut child);
                return Err(error.to_string());
            }
        }
    }
    cleanup(&mut child);
    Ok(())
}

/// Collects workspace sources for a daemon check/emit call: every
/// `.kr` file under the entry's directory tree, absolute-pathed.
fn collect_changed_files(entry: &Path, since_ms: u64) -> Vec<(PathBuf, String)> {
    let canonical = std::fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let mut dir = canonical
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    // Walk up to the kor.ws root so cross-layer files (e.g. lib/)
    // are included in the delta set, mirroring the worker's own
    // entry resolution.
    let mut probe = dir.clone();
    loop {
        if probe.join("kor.ws").is_file() {
            dir = probe;
            break;
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    let mut files = Vec::new();
    crate::collect_kr_files(&dir, &mut files);
    // Delta send: only files modified after the daemon started are
    // re-sent (the worker's snapshot already holds the rest; a 2s
    // skew guard re-sends borderline files harmlessly).
    let since = since_ms.saturating_sub(2000);
    let mut out = Vec::new();
    for path in files {
        if since_ms > 0
            && let Ok(meta) = std::fs::metadata(&path)
            && let Ok(modified) = meta.modified()
            && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
            && u64::try_from(dur.as_millis()).unwrap_or(0) <= since
        {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.push((path, text));
        }
    }
    out
}

fn plain_path(path: &Path) -> String {
    // Strip the verbatim `\\?\` prefix canonicalize adds on
    // Windows so worker-side path normalization matches plain paths.
    let shown = path.display().to_string();
    shown
        .strip_prefix(r"\\?\")
        .map_or(shown.clone(), str::to_string)
}

fn changed_params(files: &[(PathBuf, String)]) -> Value {
    Value::Array(
        files
            .iter()
            .map(|(path, text)| {
                // Strip the verbatim `\\?\` prefix canonicalize adds
                // on Windows; the worker normalizes separators anyway
                // but diagnostics should show plain paths.
                json!({"path": plain_path(path), "text": text})
            })
            .collect(),
    )
}

/// True when `--daemon` is present, or `KOR_DAEMON` is set (and not
/// `"0"`), unless `--no-daemon` forces the one-shot path.
pub(crate) fn requested(arguments: &[String]) -> bool {
    if arguments.iter().any(|argument| argument == "--no-daemon") {
        return false;
    }
    arguments.iter().any(|argument| argument == "--daemon")
        || std::env::var_os("KOR_DAEMON").is_some_and(|value| value != "0")
}

/// `kor check --daemon <entry.kr>`: warm incremental check through
/// the kord supervisor; diagnostics render like `kor check`.
pub(crate) fn check_via_daemon(entry: &Path, json: bool) -> ExitCode {
    let collect_started = Instant::now();
    let info = match ensure_running() {
        Ok(info) => info,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let files = collect_changed_files(entry, info.started_at_ms);
    let canonical = std::fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let params = json!({
        "entry": plain_path(&canonical),
        "changedFiles": changed_params(&files),
    });
    let result = match call_info(&info, "kord/check", params) {
        Ok(result) => result,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let elapsed = result.get("elapsedMs").and_then(Value::as_i64).unwrap_or(0);
    if std::env::var_os("KOR_TIMING").is_some_and(|v| v != "0") {
        eprintln!(
            "[kor-daemon] kord/check elapsed_ms={elapsed} collect_ms={}",
            collect_started.elapsed().as_millis()
        );
    }
    let mut by_path: HashMap<String, (FileId, String)> = HashMap::new();
    let mut views: Vec<SourceFileView> = Vec::new();
    for (index, (path, text)) in files.iter().enumerate() {
        let file = FileId(u32::try_from(index).unwrap_or(0));
        by_path.insert(path.display().to_string(), (file, text.clone()));
        views.push(SourceFileView::new(
            file,
            path.display().to_string(),
            text.clone(),
        ));
    }
    let mut bag = DiagnosticBag::default();
    let mut unknown = 0usize;
    if let Some(diags) = result.get("diagnostics").and_then(Value::as_array) {
        for diag in diags {
            let code_str = diag.get("code").and_then(Value::as_str).unwrap_or("E0201");
            let message = diag
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let path = diag.get("path").and_then(Value::as_str).unwrap_or_default();
            let offset = diag.get("offset").and_then(Value::as_u64).unwrap_or(0);
            let Some(code) = DiagCode::try_from_code(code_str) else {
                unknown += 1;
                continue;
            };
            let file = by_path.get(path).map_or(FileId(0), |(file, _)| *file);
            let start = u32::try_from(offset).unwrap_or(u32::MAX);
            bag.error(code, file, start, 1, message);
        }
    }
    let code = crate::render_diagnostics(&bag, &views, json);
    if unknown > 0 {
        if let Some(diags) = result.get("diagnostics").and_then(Value::as_array) {
            for diag in diags {
                let code_str = diag.get("code").and_then(Value::as_str).unwrap_or("E0201");
                if DiagCode::try_from_code(code_str).is_none() {
                    let message = diag
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let path = diag.get("path").and_then(Value::as_str).unwrap_or_default();
                    let offset = diag.get("offset").and_then(Value::as_u64).unwrap_or(0);
                    eprintln!("error[{code_str}]: {message} ({path} @ {offset})");
                }
            }
        }
        return ExitCode::from(1);
    }
    code
}

/// `kor build --daemon`: warm emit through kord, then the normal
/// CGU-cache link (or `--emit-obj` object emission).
pub(crate) fn build_via_daemon(
    entry: &Path,
    object_output: Option<&str>,
    executable_output: Option<&str>,
) -> ExitCode {
    let started = Instant::now();
    let info = match ensure_running() {
        Ok(info) => info,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let files = collect_changed_files(entry, info.started_at_ms);
    let canonical = std::fs::canonicalize(entry).unwrap_or_else(|_| entry.to_path_buf());
    let temp_kbc = std::env::temp_dir().join(format!("kor-daemon-emit-{}.kbc", std::process::id()));
    let params = json!({
        "entry": plain_path(&canonical),
        "outKbc": temp_kbc.display().to_string(),
        "changedFiles": changed_params(&files),
    });
    let result = match call_info(&info, "kord/emit", params) {
        Ok(result) => result,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        eprintln!("kor: kord emit failed");
        let _ = std::fs::remove_file(&temp_kbc);
        return ExitCode::from(1);
    }
    let (mut omega, decode_ms, _cap_mask) =
        match crate::load_decoded_kbc(&temp_kbc.display().to_string()) {
            Ok(loaded) => loaded,
            Err(code) => {
                let _ = std::fs::remove_file(&temp_kbc);
                return code;
            }
        };
    let _ = std::fs::remove_file(&temp_kbc);
    if let Some(object_path) = object_output {
        return match kor_codegen_cranelift::emit_object(&omega) {
            Ok(bytes) => match std::fs::write(object_path, bytes) {
                Ok(()) => {
                    println!("OK: built object {object_path}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("kor: cannot write {object_path}: {error}");
                    ExitCode::from(1)
                }
            },
            Err(error) => {
                eprintln!("kor: {error:?}");
                ExitCode::from(1)
            }
        };
    }
    let Some(output) = executable_output else {
        eprintln!("usage: kor build <file.kr> [--emit-obj <path> | -o <exe>]");
        return ExitCode::from(2);
    };
    let entry_ids = omega
        .lambdas
        .iter()
        .filter(|(_, lambda)| lambda.name == "main")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    for id in entry_ids {
        omega.lambdas[id].name = "kor_entry_main".into();
    }
    let extra = match kor_kir_capi::capi_link_args(&omega) {
        Ok(extra) => extra,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let timings = match kor_codegen_cranelift::link_executable_timed(
        &omega,
        Path::new(output),
        &extra,
        false,
    ) {
        Ok(timings) => timings,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if std::env::var_os("KOR_TIMING").is_some_and(|v| v != "0") {
        crate::print_timing_line(decode_ms, 0, &timings, started.elapsed().as_millis() as u64);
    }
    println!("OK: built executable {output}");
    ExitCode::SUCCESS
}
