#![forbid(unsafe_code)]

mod daemon;
mod wasm;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kor_base::FileId;
use kor_codegen_cranelift::{
    compile_jit_with_args, link_executable_preverified_timed, link_executable_timed,
    takes_slice_args,
};
use kor_db::QueryDb;
use kor_diag::{DiagCode, DiagRenderer, Diagnostic, DiagnosticBag, SourceFileView};
use kor_kir::{KbcError, Omega, decode_kbc, emit_kbc, emit_text, verify_module};
use kor_kir_capi::{capi_link_args, register_capi_jit_symbols};

const USAGE: &str =
    "usage: kor <check|ir|run|build|fmt|context|audit|doc|lsp|daemon|bind|test|new|pkg> ...";

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let Some(command) = arguments.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };

    if matches!(command, "--help" | "-h" | "help") {
        println!("{USAGE}");
        println!("  check <file.kr> [--json]");
        println!("  ir emit <file.kr> [--out <file.kbc>]");
        println!("  ir verify <file.kbc>");
        println!("  ir run <file.kbc> [-- <args...>]");
        println!("  ir build <file.kbc> [-o <exe>] [--shared|--static]");
        println!("  ir build <file.kbc> -o <file.wasm> --target wasm32 [--shared|--lib]");
        println!("  new <name> [--bin|--lib]");
        println!("  run <file.kr>");
        println!(
            "  test <file.kr | dir> [--filter <pat>] [--seed <u64|0x...>] [--sim] [--json] [--aot]"
        );
        println!("  build <file.kr> --emit-obj <path>");
        println!("  build <file.kr> -o <exe> [--release]");
        println!("  build <file.kr> -o <lib> [--shared|--static]");
        println!("  build <file.kr> -o <file.wasm> --target wasm32 [--shared|--lib]");
        println!("  fmt <path...> [--check|-w|--write]");
        println!("  audit <file.kr> [--json] [--deny-untrusted] [--diff <baseline.json>]");
        println!("  context <file.kr> [--for-agent] [--module <name>]");
        println!("  doc <file.kr | dir> [--json | --md] [-o <path>]");
        println!("  lsp");
        println!("  daemon <start [--foreground]|status|stop>");
        println!(
            "  bind <file.kr> [--abi-out <f>] [--check-abi <f>] [--c <f>] [--rust <f>] [--cs <f>] [--ts <f>] [--export-all]"
        );
        return ExitCode::SUCCESS;
    }

    match command {
        "check" => run_check(&arguments[1..]),
        "ir" => run_ir(&arguments[1..]),
        "run" => run_source(&arguments[1..]),
        "build" => run_build(&arguments[1..]),
        "fmt" => run_fmt(&arguments[1..]),
        "audit" => run_audit(&arguments[1..]),
        "context" => run_context(&arguments[1..]),
        "doc" => run_doc(&arguments[1..]),
        "lsp" => run_lsp(),
        "daemon" => daemon::run_daemon(&arguments[1..]),
        "bind" => run_bind(&arguments[1..]),
        "pkg" => run_pkg(&arguments[1..]),
        "test" => run_test(&arguments[1..]),
        "new" => run_new(&arguments[1..]),
        "__kor_test_child" => run_test_child(&arguments[1..]),
        _ => {
            eprintln!("kor: `{command}` is not available");
            ExitCode::from(2)
        }
    }
}

/// Sprint 45: `kor new <name> [--lib]` scaffolds a fresh project
/// (`kor.ws`, `src/main.kr` or `src/lib.kr`, `README.md`) in a new
/// directory. Refuses a non-empty target directory.
fn run_new(arguments: &[String]) -> ExitCode {
    let lib = arguments.iter().any(|a| a == "--lib");
    let name = arguments.iter().find(|a| !a.starts_with('-'));
    let Some(name) = name else {
        eprintln!("usage: kor new <name> [--bin|--lib]");
        return ExitCode::from(2);
    };
    if name.is_empty()
        || name == "."
        || name == ".."
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        eprintln!("kor: invalid project name `{name}`");
        return ExitCode::from(2);
    }
    let root_dir = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("kor: cannot read current directory: {error}");
            return ExitCode::from(1);
        }
    };
    let project = root_dir.join(name);
    if project.exists() {
        let empty = std::fs::read_dir(&project).is_ok_and(|mut entries| entries.next().is_none());
        if !empty {
            eprintln!("kor: `{name}` already exists and is not empty");
            return ExitCode::from(1);
        }
    }
    let module_name = new_module_ident(name);
    // Sprint 55 (v0.1.0): modern kor.pkg templates. The scaffolded project
    // passes check/test/run/doc/audit/build with zero manual edits.
    let (src_rel, src_body) = if lib {
        (
            "src/lib.kr",
            "module __MODULE__\n\n/// A point with two coordinates.\n@kabi\nexport struct Point {\n    export x: i64\n    export y: i64\n}\n\n@kabi\nexport func answer(): i64 => 42\n\n@kabi\nexport func add(a: i64, b: i64): i64 forbids { Blocking, Unbounded, Foreign } => a + b\n\n/// Sum the coordinates of a point.\n@kabi\nexport func sum_point(p: Point): i64 forbids { Blocking, Unbounded, Foreign } => p.x + p.y\n",
        )
    } else {
        (
            "src/main.kr",
            "module main\n\nimport std.io { println }\n\n/// Add two integers.\nexport pure func add(a: i32, b: i32): i32 forbids { Blocking, Unbounded, Foreign } {\n    return a + b\n}\n\n@test\nfunc test_add() {\n    assert(add(20, 22) == 42)\n}\n\nfunc main(): i32 uses { Alloc.Heap, Io.Console } {\n    println($\"hello from __NAME__\")\n    return add(20, 22)\n}\n",
        )
    };
    let pkg = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"{src_rel}\"\n"
    );
    let readme = format!(
        "# {name}\n\nA Kor project created with `kor new`.\n\n- `kor check {src_rel}` - type-check\n- `kor run {src_rel}` - run the binary (library projects: `kor bind {src_rel} --c bindings.h`)\n- `kor test {src_rel}` - run tests (`--json` for the kor.test.v1 schema)\n- `kor doc {src_rel} --md` - render API documentation\n- `kor build {src_rel} -o app --release` - optimized release build\n",
        src_rel = src_rel
    );
    let files: [(&str, String); 3] = [
        ("kor.pkg", pkg),
        (
            src_rel,
            src_body
                .replace("__MODULE__", &module_name)
                .replace("__NAME__", name),
        ),
        ("README.md", readme),
    ];
    for (rel, body) in files {
        let path = project.join(rel);
        if let Some(parent) = path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("kor: cannot create {}: {error}", parent.display());
            return ExitCode::from(1);
        }
        if let Err(error) = std::fs::write(&path, body) {
            eprintln!("kor: cannot write {}: {error}", path.display());
            return ExitCode::from(1);
        }
    }
    println!(
        "created {} project `{name}`",
        if lib { "library" } else { "binary" }
    );
    ExitCode::SUCCESS
}

/// Module identifier derived from a project directory name:
/// dashes and dots become underscores, and a leading digit gets an
/// underscore prefix so the result is always a valid identifier.
fn new_module_ident(name: &str) -> String {
    let mut ident: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        ident.insert(0, '_');
    }
    if ident.is_empty() {
        ident.push('_');
    }
    ident
}

/// Sprint 42 (RFC-0010 S2.5.2): thin `kor bind` forwarder to the
/// kor1 compiler's `bind` subcommand (canonical `.kabi.json` + C /
/// Rust / C# / TypeScript bridge generation lives in kor1/bind).
/// Locates the kor1 worker exactly like the daemon (`$KOR1_BIN`, else
/// the newest Stage-1 build under `target/kor1-cache`) and streams
/// stdio through, exiting with the child's code.
fn run_bind(arguments: &[String]) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let status = daemon::worker_command(&worker)
        .arg("bind")
        .args(arguments)
        .status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 bind ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 53: thin `kor pkg lock|verify` forwarder to the kor1 worker
/// (`kor1 pkg lock|verify <dir>`).
fn run_pkg(arguments: &[String]) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let status = daemon::worker_command(&worker)
        .arg("pkg")
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(host_target()))
        .status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 pkg ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 53: find the nearest ancestor directory holding `kor.pkg`.
fn find_pkg_root(path: &str) -> Option<PathBuf> {
    let parent = Path::new(path).parent()?;
    let base = if parent.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        parent.to_path_buf()
    };
    let mut dir = if base.is_absolute() {
        base
    } else {
        std::env::current_dir().ok()?.join(base)
    };
    loop {
        if dir.join("kor.pkg").is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn host_target() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "canonical"
    }
}

/// Builds a native executable for a `kor.pkg` project by delegating the
/// emit + link step to the Stage-1 worker (`kor1 build <entry> -o <out>`),
/// which resolves dependency package sources and enforces E0572 ceilings.
fn run_build_pkg(entry: &str, output: &str, release: bool) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let mut command = daemon::worker_command(&worker);
    command
        .arg("build")
        .arg(entry)
        .arg("-o")
        .arg(output)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(host_target()));
    if release {
        command.env("KOR_RELEASE", "1");
    }
    let status = command.status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 build ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 54: thin `kor doc` forwarder to the kor1 compiler's `doc`
/// subcommand (`kor1 doc <entry.kr | dir> [--json | --md] [-o <path>]`).
fn run_doc(arguments: &[String]) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let status = daemon::worker_command(&worker)
        .arg("doc")
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 doc ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 49: thin `kor context` forwarder to the kor1 compiler's
/// `context` subcommand (deterministic `kor.context.v1` machine
/// context package; `--for-agent` and `--module <name>` pass through).
fn run_context(arguments: &[String]) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let status = daemon::worker_command(&worker)
        .arg("context")
        .args(arguments)
        .status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!(
                "kor: cannot run kor1 context ({}): {error}",
                worker.display()
            );
            ExitCode::from(1)
        }
    }
}

/// Sprint 47: thin `kor audit` forwarder to the kor1 compiler's `audit`
/// subcommand (lists raw / `@trust_effects` externs in the dependency
/// tree; `--json`, `--deny-untrusted` and `--diff` are passed through).
fn run_audit(arguments: &[String]) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let status = daemon::worker_command(&worker)
        .arg("audit")
        .args(arguments)
        .status();
    match status {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 audit ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 43: `kor build [--shared|--static]` — kor1 synthesizes the
/// `__kabi_export__` thunks (`kor1 emit --lib`), then this process
/// decodes + links the library. Mirrors the thin `kor bind`
/// forwarder's worker discovery (`$KOR1_BIN`, else the newest
/// Stage-1 build under `target/kor1-cache`).
fn run_build_library(path: &str, output: &str, shared: bool, release: bool) -> ExitCode {
    let mode = if shared { "shared" } else { "static" };
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let started = std::time::Instant::now();
    let temp_kbc = std::env::temp_dir().join(format!("kor-lib-{}.kbc", std::process::id()));
    let mut emit_cmd = daemon::worker_command(&worker);
    emit_cmd
        .arg("emit")
        .arg("--lib")
        .arg(path)
        .arg("-o")
        .arg(&temp_kbc)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(host_target()));
    if release {
        emit_cmd.env("KOR_RELEASE", "1");
    }
    let status = emit_cmd.status();
    let status = match status {
        Ok(status) if status.success() => status,
        Ok(status) => {
            let _ = std::fs::remove_file(&temp_kbc);
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            return ExitCode::from(code);
        }
        Err(error) => {
            eprintln!(
                "kor: cannot run kor1 emit --lib ({}): {error}",
                worker.display()
            );
            return ExitCode::from(1);
        }
    };
    let _ = status;
    let loaded = load_decoded_kbc(&temp_kbc.to_string_lossy());
    let _ = std::fs::remove_file(&temp_kbc);
    let (omega, decode_ms, _cap_mask) = match loaded {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let timings =
        match kor_codegen_cranelift::link_library(&omega, Path::new(output), shared, false) {
            Ok(timings) => timings,
            Err(error) => {
                eprintln!("kor: {error}");
                return ExitCode::from(1);
            }
        };
    if std::env::var_os("KOR_TIMING").is_some_and(|value| value != "0") {
        print_timing_line_mode(
            decode_ms,
            0,
            &timings,
            started.elapsed().as_millis() as u64,
            mode,
        );
    }
    println!(
        "OK: built {mode} library {output} ({} exports)",
        timings.exports
    );
    ExitCode::SUCCESS
}

/// Sprint 44: zero-link JIT child for `kor test`. Runs the
/// synthesized `__kor_test_main` harness in-process; the parent
/// (`kor test`) spawns this hidden mode so a trapping test
/// (assert/unwrap/bounds -> exit 101) cannot take the runner down.
fn run_test_child(arguments: &[String]) -> ExitCode {
    let Some(path) = arguments.first() else {
        eprintln!("usage: kor __kor_test_child <file.kbc>");
        return ExitCode::from(2);
    };
    let (omega, _decode_ms, _cap_mask) = match load_decoded_kbc(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    register_capi_jit_symbols();
    let jit = match compile_jit_with_args(&omega, vec![path.clone()]) {
        Ok(jit) => jit,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    match jit.call_i32_0("__kor_test_main") {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("kor: {error}");
            ExitCode::from(1)
        }
    }
}

/// Sprint 44: `kor test <file.kr | dir> [--filter <pat>] [--seed
/// <u64|0x...>] [--aot]`. Each file is emitted by the kor1 worker
/// (`kor1 emit --test`, harness synthesized in kor1/app/loader.kr)
/// and run through the zero-link JIT child (default) or a linked
/// AOT binary. Filter/seed travel as KOR_TEST_FILTER /
/// KOR_TEST_SEED environment variables read by the harness/tests.
/// Sprint 55: `--seed` defaults to a fixed deterministic seed (never
/// random) and `--json` emits the frozen `kor.test.v1` machine schema.
const DEFAULT_TEST_SEED: u64 = 0x00C0_FFEE_2026;

struct TestOutcome {
    module: String,
    name: String,
    passed: bool,
}

fn parse_test_outcomes(stdout_text: &str) -> Vec<TestOutcome> {
    let mut outcomes = Vec::new();
    for line in stdout_text.lines() {
        let Some(rest) = line.trim().strip_prefix("KOR_TEST_RESULT ") else {
            continue;
        };
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() == 3 {
            outcomes.push(TestOutcome {
                module: parts[0].to_string(),
                name: parts[1].to_string(),
                passed: parts[2] == "pass",
            });
        }
    }
    outcomes
}

fn print_test_json(seed: u64, passed: u64, failed: u64, outcomes: &[TestOutcome]) {
    let mut sorted: Vec<&TestOutcome> = outcomes.iter().collect();
    sorted.sort_by(|a, b| a.module.cmp(&b.module).then_with(|| a.name.cmp(&b.name)));
    let tests = sorted
        .iter()
        .map(|outcome| {
            serde_json::json!({
                "module": outcome.module,
                "name": outcome.name,
                "status": if outcome.passed { "pass" } else { "fail" }
            })
        })
        .collect::<Vec<_>>();
    let document = serde_json::json!({
        "schema": "kor.test.v1",
        "seed": seed,
        "passed": passed,
        "failed": failed,
        "tests": tests
    });
    println!("{document}");
}
fn run_test(arguments: &[String]) -> ExitCode {
    let mut target: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut seed: Option<u64> = None;
    let mut aot = false;
    let mut json = false;
    let mut sim = false;
    let mut i = 0;
    while i < arguments.len() {
        let a = &arguments[i];
        if a == "--filter" && i + 1 < arguments.len() {
            filter = Some(arguments[i + 1].clone());
            i += 2;
        } else if a == "--seed" && i + 1 < arguments.len() {
            let raw = &arguments[i + 1];
            let parsed =
                if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16).ok()
                } else {
                    raw.parse::<u64>().ok()
                };
            let Some(parsed) = parsed else {
                eprintln!("kor: invalid --seed value: {raw}");
                return ExitCode::from(2);
            };
            seed = Some(parsed);
            i += 2;
        } else if a == "--aot" {
            aot = true;
            i += 1;
        } else if a == "--sim" {
            sim = true;
            i += 1;
        } else if a == "--json" {
            json = true;
            i += 1;
        } else if !a.starts_with('-') && target.is_none() {
            target = Some(a.clone());
            i += 1;
        } else {
            eprintln!(
                "usage: kor test <file.kr | dir> [--filter <pat>] [--seed <u64|0x...>] [--sim] [--json] [--aot]"
            );
            return ExitCode::from(2);
        }
    }
    let effective_seed = seed.unwrap_or(DEFAULT_TEST_SEED);
    let Some(target) = target else {
        eprintln!(
            "usage: kor test <file.kr | dir> [--filter <pat>] [--seed <u64|0x...>] [--sim] [--json] [--aot]"
        );
        return ExitCode::from(2);
    };
    let target_path = Path::new(&target);
    let mut files: Vec<PathBuf> = Vec::new();
    if target_path.is_dir() {
        collect_kr_files(target_path, &mut files);
        files.sort();
        // Directory mode only runs files that declare @test cases.
        files.retain(|f| {
            std::fs::read_to_string(f)
                .map(|text| text.contains("@test"))
                .unwrap_or(false)
        });
        if files.is_empty() {
            if json {
                print_test_json(effective_seed, 0, 0, &[]);
            } else {
                println!("test result: ok. 0 passed; 0 failed; 0 filtered");
            }
            return ExitCode::SUCCESS;
        }
    } else {
        files.push(target_path.to_path_buf());
    }
    let multi = files.len() > 1;
    let mut total_passed: u64 = 0;
    let mut total_failed: u64 = 0;
    let mut total_filtered: u64 = 0;
    let mut any_failed = false;
    let mut all_outcomes: Vec<TestOutcome> = Vec::new();
    for file in &files {
        let (passed, failed, filtered, ok, outcomes) = match run_one_test_file(
            file,
            filter.as_deref(),
            effective_seed,
            aot,
            sim,
            multi && !json,
            json,
        ) {
            Ok(counts) => counts,
            Err(code) => return code,
        };
        total_passed += passed;
        total_failed += failed;
        total_filtered += filtered;
        all_outcomes.extend(outcomes);
        if !ok {
            any_failed = true;
        }
    }
    if json {
        print_test_json(effective_seed, total_passed, total_failed, &all_outcomes);
    } else if multi {
        let verdict = if any_failed { "FAILED" } else { "ok" };
        println!(
            "test result: {verdict}. {total_passed} passed; {total_failed} failed; {total_filtered} filtered"
        );
    }
    if any_failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Emits + runs one test file; returns (passed, failed, filtered, ok, outcomes).
/// `verbose_header` prints a per-file heading in directory mode; `quiet`
/// suppresses the human-readable child output (JSON mode).
fn run_one_test_file(
    file: &Path,
    filter: Option<&str>,
    seed: u64,
    aot: bool,
    sim: bool,
    verbose_header: bool,
    quiet: bool,
) -> Result<(u64, u64, u64, bool, Vec<TestOutcome>), ExitCode> {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return Err(ExitCode::from(1));
    };
    if verbose_header {
        println!("running {}", file.display());
    }
    let temp_kbc = std::env::temp_dir().join(format!(
        "kor-test-{}-{}.kbc",
        std::process::id(),
        file.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "test".to_string())
    ));
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    let test_target = if sim { "sim" } else { host_target() };
    let mut emit = daemon::worker_command(&worker);
    emit.arg("emit")
        .arg("--test")
        .arg(file)
        .arg("-o")
        .arg(&temp_kbc)
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(test_target));
    if sim {
        // The kor1 test harness bakes `SimRuntime.reset(seed)` from this.
        emit.env("KOR_TEST_SEED", seed.to_string());
    }
    let emitted = emit.output();
    match emitted {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let _ = std::fs::remove_file(&temp_kbc);
            print!("{}", String::from_utf8_lossy(&out.stdout));
            eprint!("{}", String::from_utf8_lossy(&out.stderr));
            let code = out
                .status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            return Err(ExitCode::from(code));
        }
        Err(error) => {
            eprintln!(
                "kor: cannot run kor1 emit --test ({}): {error}",
                worker.display()
            );
            return Err(ExitCode::from(1));
        }
    }
    let output = if aot {
        run_test_aot(&temp_kbc, filter, seed, sim)
    } else {
        run_test_jit_child(&temp_kbc, filter, seed, sim)
    };
    let _ = std::fs::remove_file(&temp_kbc);
    let output = output?;
    if !quiet {
        print!("{}", String::from_utf8_lossy(&output.stdout));
    }
    let stderr_text = String::from_utf8_lossy(&output.stderr);
    if !stderr_text.is_empty() {
        eprint!("{stderr_text}");
    }
    let stdout_text = String::from_utf8_lossy(&output.stdout).to_string();
    let outcomes = parse_test_outcomes(&stdout_text);
    let (passed, failed, filtered, has_summary) = parse_test_summary(&stdout_text);
    if !has_summary && sim && output.status.success() {
        // The simulation PAL records console output in its own trace instead
        // of writing host stdout, so the harness summary is never observable
        // here; the harness exit code still carries pass/fail.
        return Ok((passed, failed, filtered, true, outcomes));
    }
    let ok = output.status.success() && has_summary && failed == 0;
    if !has_summary {
        // The harness died mid-run (trap/assert exit): report failure.
        if !quiet {
            println!("test result: FAILED. (test process exited without a summary)");
        }
        return Ok((passed, failed + 1, filtered, false, outcomes));
    }
    Ok((passed, failed, filtered, ok, outcomes))
}

fn parse_test_summary(stdout_text: &str) -> (u64, u64, u64, bool) {
    // Last `test result: ok. P passed; F failed; S filtered` line wins.
    let mut found: Option<(u64, u64, u64)> = None;
    for line in stdout_text.lines() {
        let Some(rest) = line.trim().strip_prefix("test result:") else {
            continue;
        };
        let nums: Vec<u64> = rest
            .split(|c: char| !(c.is_ascii_digit()))
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<u64>().ok())
            .collect();
        if nums.len() >= 3 {
            found = Some((nums[0], nums[1], nums[2]));
        }
    }
    match found {
        Some((p, f, s)) => (p, f, s, true),
        None => (0, 0, 0, false),
    }
}

fn test_env_command(
    mut command: std::process::Command,
    filter: Option<&str>,
    seed: u64,
    sim: bool,
) -> std::process::Command {
    match filter {
        Some(value) => {
            command.env("KOR_TEST_FILTER", value);
        }
        None => {
            command.env_remove("KOR_TEST_FILTER");
        }
    }
    command.env("KOR_TEST_SEED", seed.to_string());
    if sim {
        command.env("KOR_TARGET", "sim");
    }
    command
}

fn run_test_jit_child(
    kbc: &Path,
    filter: Option<&str>,
    seed: u64,
    sim: bool,
) -> Result<std::process::Output, ExitCode> {
    let exe = std::env::current_exe().map_err(|_| ExitCode::from(1))?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("__kor_test_child")
        .arg(kbc)
        .stdin(std::process::Stdio::null());
    test_env_command(command, filter, seed, sim)
        .output()
        .map_err(|_| ExitCode::from(1))
}

fn run_test_aot(
    kbc: &Path,
    filter: Option<&str>,
    seed: u64,
    sim: bool,
) -> Result<std::process::Output, ExitCode> {
    let (mut omega, _decode_ms, _cap_mask) = load_decoded_kbc(&kbc.to_string_lossy())?;
    // The harness entry becomes the process entry; a user `main`
    // (when present) is renamed away to avoid a duplicate symbol.
    let user_main_ids = omega
        .lambdas
        .iter()
        .filter(|(_, lambda)| lambda.name == "main")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    for id in user_main_ids {
        omega.lambdas[id].name = "__kor_user_main".into();
    }
    let entry_ids = omega
        .lambdas
        .iter()
        .filter(|(_, lambda)| lambda.name == "__kor_test_main")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    for id in entry_ids {
        omega.lambdas[id].name = "kor_entry_main".into();
    }
    let extra = match capi_link_args(&omega) {
        Ok(extra) => extra,
        Err(message) => {
            eprintln!("kor: {message}");
            return Err(ExitCode::from(1));
        }
    };
    let exe = std::env::temp_dir().join(format!(
        "kor-test-aot-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let timed = match link_executable_timed(&omega, &exe, &extra, false) {
        Ok(timed) => timed,
        Err(error) => {
            eprintln!("kor: {error}");
            return Err(ExitCode::from(1));
        }
    };
    let _ = timed;
    let mut command = std::process::Command::new(&exe);
    command.stdin(std::process::Stdio::null());
    let output = test_env_command(command, filter, seed, sim)
        .output()
        .map_err(|_| ExitCode::from(1));
    let _ = std::fs::remove_file(&exe);
    let pdb = exe.with_extension("pdb");
    let _ = std::fs::remove_file(&pdb);
    output
}

fn run_fmt(arguments: &[String]) -> ExitCode {
    let check = arguments.iter().any(|argument| argument == "--check");
    let write = arguments
        .iter()
        .any(|argument| argument == "--write" || argument == "-w");
    if check && write {
        eprintln!("kor fmt: --check and --write are mutually exclusive");
        return ExitCode::from(2);
    }
    let targets = arguments
        .iter()
        .filter(|argument| !argument.starts_with('-'))
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if targets.is_empty() {
        eprintln!("usage: kor fmt <path...> [--check|-w|--write]");
        return ExitCode::from(2);
    }
    if !check && !write && (targets.len() != 1 || targets[0].is_dir()) {
        eprintln!("kor fmt: multiple files or directories require --check or --write");
        return ExitCode::from(2);
    }
    let mut files = Vec::new();
    for target in &targets {
        if target.is_dir() {
            collect_kr_files(target, &mut files);
        } else {
            files.push(target.clone());
        }
    }
    if files.is_empty() {
        eprintln!("kor fmt: no .kr files found");
        return ExitCode::from(2);
    }
    files.sort();
    files.dedup();
    let mut failed = false;
    for path in files {
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("kor: cannot read {}: {error}", path.display());
                failed = true;
                continue;
            }
        };
        let formatted = match kor_fmt::format_source(&source, &kor_fmt::FormatOptions::default()) {
            Ok(formatted) => formatted,
            Err(kor_fmt::FormatError::SyntaxErrors { count }) => {
                eprintln!("kor: {} has {count} syntax error(s)", path.display());
                failed = true;
                continue;
            }
        };
        let changed = formatted != source;
        if check && changed {
            eprintln!("{}", path.display());
            failed = true;
        }
        if write
            && changed
            && let Err(error) = write_formatted(&path, &formatted)
        {
            eprintln!("kor: cannot write {}: {error}", path.display());
            failed = true;
        }
        if !check && !write {
            print!("{formatted}");
        }
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_lsp() -> ExitCode {
    let worker = crate::daemon::find_worker();
    match kor_lsp::run_stdio_with_worker(worker) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kor lsp: {error}");
            ExitCode::from(1)
        }
    }
}

fn collect_kr_files(directory: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "kr") {
            out.push(path);
        }
    }
}

fn write_formatted(path: &Path, contents: &str) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("kr.fmt-{}.tmp", std::process::id()));
    std::fs::write(&temporary, contents)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

fn run_check(arguments: &[String]) -> ExitCode {
    let json = arguments
        .iter()
        .any(|argument| argument == "--json" || argument == "--message-format=json");
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor check [--json] [--daemon] [--stage0] [--machine] <file.kr>");
        return ExitCode::from(2);
    };
    if daemon::requested(arguments) {
        return daemon::check_via_daemon(Path::new(&path), json);
    }
    // Sprint 45: Stage-1 (kor1) is the default frontend; --stage0
    // and --json keep the Stage-0 Rust frontend paths.
    let stage0 = arguments.iter().any(|a| a == "--stage0");
    if !stage0 && !json {
        let machine = arguments.iter().any(|a| a == "--machine");
        return run_check_stage1(&path, machine);
    }
    match frontend(&path, json) {
        Ok(_) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// Sprint 45: `kor check` via the kor1 worker (`kor1 check`),
/// streaming its diagnostics and exit code straight through.
fn run_check_stage1(path: &str, machine: bool) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let mut cmd = daemon::worker_command(&worker);
    cmd.arg("check");
    if machine {
        cmd.arg("--machine");
    }
    cmd.arg(path)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(host_target()));
    match cmd.status() {
        Ok(status) => {
            let code = status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code)
            }
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 check ({}): {error}", worker.display());
            ExitCode::from(1)
        }
    }
}

/// Sprint 48 (Faz 1): `--target wasm32` extraction. Returns the
/// argument list with the `--target` pair removed when the target is
/// wasm32, `Err(code)` for a missing/unsupported target value, and
/// `None` when no `--target` flag is present at all.
fn wasm32_arguments(arguments: &[String]) -> Option<Result<Vec<String>, ExitCode>> {
    let mut filtered: Vec<String> = Vec::with_capacity(arguments.len());
    let mut i = 0;
    let mut found = false;
    while i < arguments.len() {
        let arg = &arguments[i];
        if arg == "--target" {
            found = true;
            let Some(value) = arguments.get(i + 1) else {
                eprintln!("kor: --target requires a value (wasm32)");
                return Some(Err(ExitCode::from(2)));
            };
            if value != "wasm32" {
                eprintln!("kor: unsupported target '{value}' (only wasm32 is supported)");
                return Some(Err(ExitCode::from(2)));
            }
            i += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--target=") {
            found = true;
            if value != "wasm32" {
                eprintln!("kor: unsupported target '{value}' (only wasm32 is supported)");
                return Some(Err(ExitCode::from(2)));
            }
            i += 1;
            continue;
        }
        filtered.push(arg.clone());
        i += 1;
    }
    if found { Some(Ok(filtered)) } else { None }
}

fn wasm_output_path(arguments: &[String]) -> Option<String> {
    arguments
        .iter()
        .position(|argument| argument == "-o" || argument == "--out")
        .and_then(|index| arguments.get(index + 1).cloned())
}

/// Sprint 48: `kor build --target wasm32 [--shared|--lib] -o <file.wasm>`.
/// Mirrors `run_build_library`: the kor1 worker emits KBC (synthesizing
/// `__kabi_export__` thunks in library mode), then the wasm backend
/// lowers the decoded Omega graph to a `.wasm` module.
fn run_build_wasm32(path: &str, output: &str, library: bool, release: bool) -> ExitCode {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return ExitCode::from(1);
    };
    let temp_kbc = std::env::temp_dir().join(format!("kor-wasm32-{}.kbc", std::process::id()));
    let mut emit = daemon::worker_command(&worker);
    emit.arg("emit");
    if library {
        emit.arg("--lib");
    }
    emit.arg(path)
        .arg("-o")
        .arg(&temp_kbc)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env("wasm32"));
    if release {
        emit.env("KOR_RELEASE", "1");
    }
    let status = match emit.status() {
        Ok(status) if status.success() => status,
        Ok(status) => {
            let _ = std::fs::remove_file(&temp_kbc);
            return ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1));
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temp_kbc);
            eprintln!("kor: cannot run kor1 emit ({}): {error}", worker.display());
            return ExitCode::from(1);
        }
    };
    let _ = status;
    let loaded = load_decoded_kbc(&temp_kbc.to_string_lossy());
    let _ = std::fs::remove_file(&temp_kbc);
    let (omega, _decode_ms, _cap_mask) = match loaded {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let mode = if library {
        wasm::WasmMode::Library
    } else {
        wasm::WasmMode::Binary
    };
    let bytes = match wasm::build_wasm(&omega, mode) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = std::fs::write(output, &bytes) {
        eprintln!("kor: cannot write {output}: {error}");
        return ExitCode::from(1);
    }
    println!("OK: built wasm32 module {output} ({} bytes)", bytes.len());
    ExitCode::SUCCESS
}

/// Sprint 48: `kor ir build --target wasm32 [--shared|--lib] -o <file.wasm>`.
fn run_ir_build_wasm32(path: &str, output: &str, library: bool) -> ExitCode {
    let (omega, _decode_ms, _cap_mask) = match load_decoded_kbc(path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let mode = if library {
        wasm::WasmMode::Library
    } else {
        wasm::WasmMode::Binary
    };
    let bytes = match wasm::build_wasm(&omega, mode) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = std::fs::write(output, &bytes) {
        eprintln!("kor: cannot write {output}: {error}");
        return ExitCode::from(1);
    }
    println!("OK: built wasm32 module {output} ({} bytes)", bytes.len());
    ExitCode::SUCCESS
}

fn run_build(arguments: &[String]) -> ExitCode {
    // Sprint 55: `--release` puts the whole build in release mode: the kor1
    // worker erases dbg(...) calls to zero KIR nodes during emit
    // (KOR_RELEASE=1 on the worker commands below), and the Cranelift
    // backend compiles at opt_level=speed.
    let release = arguments.iter().any(|a| a == "--release");
    if release {
        kor_codegen_cranelift::set_release_mode(true);
    }
    if let Some(target) = wasm32_arguments(arguments) {
        let arguments = match target {
            Ok(filtered) => filtered,
            Err(code) => return code,
        };
        if arguments.iter().any(|a| a == "--static") {
            eprintln!("kor: --target wasm32 does not support --static (use --shared or --lib)");
            return ExitCode::from(2);
        }
        if arguments.iter().any(|a| a == "--emit-obj") {
            eprintln!("kor: --emit-obj cannot be combined with --target wasm32");
            return ExitCode::from(2);
        }
        let Some(path) = source_path(&arguments) else {
            eprintln!("usage: kor build <file.kr> -o <file.wasm> --target wasm32 [--shared|--lib]");
            return ExitCode::from(2);
        };
        let Some(output) = wasm_output_path(&arguments) else {
            eprintln!("usage: kor build <file.kr> -o <file.wasm> --target wasm32 [--shared|--lib]");
            return ExitCode::from(2);
        };
        let library = arguments.iter().any(|a| a == "--shared" || a == "--lib");
        return run_build_wasm32(&path, &output, library, release);
    }
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor build <file.kr> [--emit-obj <path> | -o <exe>] [--shared|--static]");
        return ExitCode::from(2);
    };
    // Sprint 43: library builds delegate emit to the kor1 worker
    // (`kor1 emit --lib` synthesizes `__kabi_export__` thunks), then
    // link the resulting KBC as a shared/static native library here.
    let lib_shared = arguments.iter().any(|a| a == "--shared");
    let lib_static = arguments.iter().any(|a| a == "--static");
    if lib_shared || lib_static {
        if lib_shared && lib_static {
            eprintln!("kor: --shared and --static are mutually exclusive");
            return ExitCode::from(2);
        }
        if arguments.iter().any(|a| a == "--emit-obj") {
            eprintln!("kor: --emit-obj cannot be combined with --shared/--static");
            return ExitCode::from(2);
        }
        let Some(output) = arguments
            .iter()
            .position(|argument| argument == "-o" || argument == "--out")
            .and_then(|index| arguments.get(index + 1))
        else {
            eprintln!("usage: kor build <file.kr> -o <lib> [--shared|--static]");
            return ExitCode::from(2);
        };
        return run_build_library(&path, output, lib_shared, release);
    }
    let object_output = arguments
        .iter()
        .position(|argument| argument == "--emit-obj")
        .and_then(|index| arguments.get(index + 1));
    let executable_output = arguments
        .iter()
        .position(|argument| argument == "-o" || argument == "--out")
        .and_then(|index| arguments.get(index + 1));
    if object_output.is_none() && executable_output.is_none() {
        eprintln!("usage: kor build <file.kr> [--emit-obj <path> | -o <exe>]");
        return ExitCode::from(2);
    }
    if daemon::requested(arguments) {
        return daemon::build_via_daemon(
            Path::new(&path),
            object_output.as_ref().map(|s| s.as_str()),
            executable_output.as_ref().map(|s| s.as_str()),
        );
    }
    let stage0 = arguments.iter().any(|a| a == "--stage0");
    if !stage0
        && object_output.is_none()
        && let Some(output) = executable_output
        && (find_pkg_root(&path).is_some() || daemon::find_worker().is_some())
    {
        return run_build_pkg(&path, output, release);
    }
    let mut frontend = match frontend(&path, false) {
        Ok(frontend) => frontend,
        Err(code) => return code,
    };
    let omega = match frontend.lower() {
        Ok(omega) => omega,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    let verify_started = std::time::Instant::now();
    let verify_result = verify_module(&omega, u64::MAX);
    let verify_ms = verify_started.elapsed().as_millis() as u64;
    if let Err(errors) = verify_result {
        return render_kir_errors(&errors, &frontend.views);
    }
    if let Some(output) = object_output {
        let bytes = match kor_codegen_cranelift::emit_object(&omega) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("kor: {error:?}");
                return ExitCode::from(1);
            }
        };
        if let Err(error) = std::fs::write(output, &bytes) {
            eprintln!("kor: cannot write {output}: {error}");
            return ExitCode::from(1);
        }
        println!("OK: wrote object ({} bytes)", bytes.len());
        return ExitCode::SUCCESS;
    }
    let Some(output) = executable_output else {
        return ExitCode::from(2);
    };
    let mut omega = omega;
    let entry_ids = omega
        .lambdas
        .iter()
        .filter(|(_, lambda)| lambda.name == "main")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    for id in entry_ids {
        omega.lambdas[id].name = "kor_entry_main".into();
    }
    let extra = match capi_link_args(&omega) {
        Ok(extra) => extra,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let timing = std::env::var_os("KOR_TIMING").is_some_and(|value| value != "0");
    let started = std::time::Instant::now();
    let timings =
        match link_executable_preverified_timed(&omega, std::path::Path::new(output), &extra) {
            Ok(timings) => timings,
            Err(error) => {
                eprintln!("kor: {error}");
                return ExitCode::from(1);
            }
        };
    if timing {
        print_timing_line(0, verify_ms, &timings, started.elapsed().as_millis() as u64);
    }
    println!("OK: built executable {output}");
    ExitCode::SUCCESS
}

fn kor_timing_on() -> bool {
    std::env::var_os("KOR_TIMING").is_some_and(|value| value != "0")
}

/// Sprint 39 Faz 2.2: `kor run --aot` links a temporary executable
/// (CGU cache honoured), runs it with inherited stdio, then reports
/// the exit code exactly like the JIT path (`result = N`, exit 0).
fn run_linked_temp(
    omega: &mut kor_kir::Omega,
    args_tail: &[String],
    verify_ms: u64,
    started: std::time::Instant,
    preverified: bool,
    decode_ms: u64,
) -> ExitCode {
    let entry_ids = omega
        .lambdas
        .iter()
        .filter(|(_, lambda)| lambda.name == "main")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    for id in entry_ids {
        omega.lambdas[id].name = "kor_entry_main".into();
    }
    let extra = match capi_link_args(omega) {
        Ok(extra) => extra,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let exe_name = format!(
        "kor-run-aot-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    );
    let temp_exe = std::env::temp_dir().join(exe_name);
    let timings = match link_executable_timed(omega, &temp_exe, &extra, preverified) {
        Ok(timings) => timings,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if kor_timing_on() {
        print_timing_line(
            decode_ms,
            verify_ms,
            &timings,
            started.elapsed().as_millis() as u64,
        );
    }
    let status = std::process::Command::new(&temp_exe)
        .args(args_tail)
        .status();
    let _ = std::fs::remove_file(&temp_exe);
    let pdb = temp_exe.with_extension("pdb");
    let _ = std::fs::remove_file(&pdb);
    match status {
        Ok(status) => {
            let code = status.code().unwrap_or(1);
            println!("result = {code}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("kor: {error}");
            ExitCode::from(1)
        }
    }
}

fn print_jit_cgu_line(compile_ms: u64) {
    eprintln!(
        "[kor-cgu] total=1 hits=0 compiled=1 decode_ms=0 hash_ms=0 verify_ms=0 compile_ms={compile_ms} link_ms=0 linker=jit"
    );
}

/// Sprint 45: emit one entry file through the kor1 worker and load
/// the resulting KBC module (shared by `kor run` default mode).
/// `sim` selects the deterministic simulation PAL target at emit time.
fn emit_stage1_kbc(path: &str, sim: bool) -> Result<kor_kir::Omega, ExitCode> {
    let Some(worker) = daemon::find_worker() else {
        eprintln!(
            "kor: kor1 worker binary not found; set KOR1_BIN or run `cargo xtask bootstrap` first"
        );
        return Err(ExitCode::from(1));
    };
    let temp_kbc = std::env::temp_dir().join(format!("kor-run-s1-{}.kbc", std::process::id()));
    // Resolve the entry before changing the worker's working directory:
    // a relative nested path like `examples/foo/main.kr` would otherwise
    // be resolved a second time against its own parent directory.
    let entry_path = {
        let given = Path::new(path);
        if given.is_absolute() {
            given.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(given))
                .unwrap_or_else(|_| given.to_path_buf())
        }
    };
    let parent = entry_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let target = if sim { "sim" } else { host_target() };
    let emitted = daemon::worker_command(&worker)
        .arg("emit")
        .arg(&entry_path)
        .arg("-o")
        .arg(&temp_kbc)
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .envs(kor_cli::workspace::target_env(target))
        .output();
    let loaded = match emitted {
        Ok(out) if out.status.success() => load_decoded_kbc(&temp_kbc.to_string_lossy()),
        Ok(out) => {
            print!("{}", String::from_utf8_lossy(&out.stdout));
            eprint!("{}", String::from_utf8_lossy(&out.stderr));
            let _ = std::fs::remove_file(&temp_kbc);
            let code = out
                .status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1);
            return Err(ExitCode::from(code));
        }
        Err(error) => {
            eprintln!("kor: cannot run kor1 emit ({}): {error}", worker.display());
            return Err(ExitCode::from(1));
        }
    };
    let _ = std::fs::remove_file(&temp_kbc);
    match loaded {
        Ok((omega, _decode_ms, _cap_mask)) => Ok(omega),
        Err(code) => Err(code),
    }
}

fn run_source(arguments: &[String]) -> ExitCode {
    let split = arguments.iter().position(|argument| argument == "--");
    let source_arguments = split.map_or(arguments, |index| &arguments[..index]);
    let aot = source_arguments.iter().any(|a| a == "--aot");
    // Sprint 45: Stage-1 (kor1) is the default frontend for `kor run`;
    // --stage0 keeps the Rust Stage-0 frontend + lowering.
    let stage0 = source_arguments.iter().any(|a| a == "--stage0");
    // --sim selects the deterministic simulation PAL target for the
    // Stage-1 emit (ignored by the Stage-0 frontend).
    let sim = source_arguments.iter().any(|a| a == "--sim");
    let Some(path) = source_path(source_arguments) else {
        eprintln!("usage: kor run <file.kr> [--aot] [--stage0] [--sim] [-- <args...>]");
        return ExitCode::from(2);
    };
    let mut program_args = vec![path.clone()];
    if let Some(index) = split {
        program_args.extend(arguments[index + 1..].iter().cloned());
    }
    let run_started = std::time::Instant::now();
    let (mut omega, verify_ms, preverified) = if stage0 {
        let mut frontend = match frontend(&path, false) {
            Ok(frontend) => frontend,
            Err(code) => return code,
        };
        let omega = match frontend.lower() {
            Ok(omega) => omega,
            Err(error) => {
                eprintln!("kor: {error}");
                return ExitCode::from(1);
            }
        };
        let verify_started = std::time::Instant::now();
        if let Err(errors) = verify_module(&omega, u64::MAX) {
            return render_kir_errors(&errors, &frontend.views);
        }
        (omega, verify_started.elapsed().as_millis() as u64, true)
    } else {
        match emit_stage1_kbc(&path, sim) {
            Ok(omega) => (omega, 0, false),
            Err(code) => return code,
        }
    };
    if aot {
        let tail: Vec<String> = program_args.iter().skip(1).cloned().collect();
        return run_linked_temp(&mut omega, &tail, verify_ms, run_started, preverified, 0);
    }
    let entry_takes_args = takes_slice_args(&omega, "main");
    register_capi_jit_symbols();
    let jit_started = std::time::Instant::now();
    let jit = match compile_jit_with_args(&omega, program_args.clone()) {
        Ok(jit) => jit,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if kor_timing_on() {
        print_jit_cgu_line(jit_started.elapsed().as_millis() as u64);
    }
    let result = if entry_takes_args {
        jit.call_main_with_args(&program_args)
    } else {
        jit.call_i32_0("main")
    };
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    println!("result = {result}");
    ExitCode::SUCCESS
}

struct ModuleArtifact {
    name: String,
    entry: bool,
    typed: kor_sema::TypedModule,
    hir: kor_hir::HirModule,
}

struct Frontend {
    db: QueryDb,
    modules: Vec<ModuleArtifact>,
    views: Vec<SourceFileView>,
}

impl Frontend {
    fn lower(&mut self) -> Result<kor_kir::Omega, kor_cli::LowerError> {
        let modules = self
            .modules
            .iter()
            .map(|module| kor_cli::lower::WorkspaceModule {
                name: module.name.clone(),
                typed: &module.typed,
                hir: &module.hir,
                is_entry: module.entry,
            })
            .collect::<Vec<_>>();
        kor_cli::lower_workspace_to_kir(&modules, self.db.interner())
    }
}

fn frontend(path: &str, json: bool) -> Result<Frontend, ExitCode> {
    if !path.ends_with(".kr") {
        eprintln!("kor: source files must use the .kr extension: {path}");
        return Err(ExitCode::from(2));
    }
    let loaded = match kor_cli::workspace::discover(path) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("kor: {message}");
            return Err(ExitCode::from(2));
        }
    };
    let views = loaded
        .modules
        .iter()
        .map(|module| {
            SourceFileView::new(
                module.file,
                module.path.display().to_string(),
                module.source.clone(),
            )
        })
        .collect::<Vec<_>>();
    if loaded.diagnostics.has_errors() {
        return Err(render_diagnostics(&loaded.diagnostics, &views, json));
    }
    let mut db = QueryDb::new();
    for module in &loaded.modules {
        db.set_file_text(
            module.file,
            module.path.display().to_string(),
            module.source.clone(),
        );
    }
    if !loaded.multi_module {
        let module = &loaded.modules[0];
        let (typed, diagnostics) = db.check_file(module.file);
        if diagnostics.has_errors() {
            let code = render_diagnostics(diagnostics, &views, json);
            return Err(code);
        }
        let typed = typed.clone();
        let Some(hir) = db.hir(module.file).cloned() else {
            eprintln!("kor: failed to produce HIR");
            return Err(ExitCode::from(1));
        };
        return Ok(Frontend {
            db,
            modules: vec![ModuleArtifact {
                name: module.name.clone(),
                entry: true,
                typed,
                hir,
            }],
            views,
        });
    }
    let mut checked =
        std::collections::BTreeMap::<String, (kor_sema::TypedModule, kor_hir::ItemTree)>::new();
    let mut items = std::collections::BTreeMap::<String, kor_hir::ItemTree>::new();
    for module in &loaded.modules {
        items.insert(module.name.clone(), db.item_tree(module.file).clone());
    }
    let mut diagnostics = DiagnosticBag::default();
    for module in &loaded.modules {
        for import in &module.imports {
            let Some(target_item) = items.get(&import.path) else {
                continue;
            };
            for (name, _) in &import.items {
                let symbol = db.interner().intern(name);
                match import_kind(target_item, symbol) {
                    None => diagnostics.error(
                        DiagCode::UndefinedSymbol,
                        module.file,
                        0,
                        1,
                        format!("`{name}` is not declared by module `{}`", import.path),
                    ),
                    Some(kind) if !import_exported(target_item, symbol, kind) => {
                        diagnostics.error(
                            DiagCode::SymbolNotExported,
                            module.file,
                            0,
                            1,
                            format!("`{name}` is not exported by module `{}`", import.path),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
    }
    if diagnostics.has_errors() {
        return Err(render_diagnostics(&diagnostics, &views, json));
    }
    let mut artifacts = Vec::new();
    for module in &loaded.modules {
        let imports = build_imports(&mut db, module, &checked);
        let (typed, file_diagnostics) = db.check_file_with_imports(module.file, &imports);
        for diagnostic in file_diagnostics.items() {
            diagnostics.push(diagnostic.clone());
        }
        let typed = typed.clone();
        let item = db.item_tree(module.file).clone();
        let Some(hir) = db.hir(module.file).cloned() else {
            eprintln!("kor: failed to produce HIR");
            return Err(ExitCode::from(1));
        };
        checked.insert(module.name.clone(), (typed.clone(), item));
        artifacts.push(ModuleArtifact {
            name: module.name.clone(),
            entry: module.is_entry,
            typed,
            hir,
        });
    }
    diagnostics.sort_deterministic();
    if diagnostics.has_errors() {
        return Err(render_diagnostics(&diagnostics, &views, json));
    }
    Ok(Frontend {
        db,
        modules: artifacts,
        views,
    })
}

fn build_imports(
    db: &mut QueryDb,
    module: &kor_cli::workspace::DiscoveredModule,
    checked: &std::collections::BTreeMap<String, (kor_sema::TypedModule, kor_hir::ItemTree)>,
) -> kor_sema::ImportedModuleEnv {
    let mut imports = kor_sema::ImportedModuleEnv::default();
    for import in &module.imports {
        let Some((target_typed, target_item)) = checked.get(&import.path).cloned() else {
            continue;
        };
        let mut selectors = Vec::new();
        for (name, alias) in &import.items {
            let symbol = db.interner().intern(name);
            let Some(kind) = import_kind(&target_item, symbol) else {
                continue;
            };
            if !import_exported(&target_item, symbol, kind) {
                continue;
            }
            let alias = alias.as_deref().unwrap_or(name);
            let alias = db.interner().intern(alias);
            selectors.push(kor_sema::ImportedSelector {
                kind,
                name: symbol,
                alias,
            });
        }
        let module_alias = import
            .module_alias
            .as_deref()
            .map(|alias| db.interner().intern(alias));
        imports.modules.push(kor_sema::ImportedModule {
            path: import.path.clone(),
            typed: target_typed,
            item_tree: target_item,
            selectors,
            module_alias,
        });
    }
    imports
}

fn import_kind(item: &kor_hir::ItemTree, name: kor_base::SymId) -> Option<kor_sema::ImportedKind> {
    if item.extern_funcs.iter().any(|decl| decl.name == name) {
        return Some(kor_sema::ImportedKind::Extern);
    }
    if item
        .functions
        .iter()
        .any(|function| function.name == name && function.owner_type.is_none())
    {
        return Some(kor_sema::ImportedKind::Function);
    }
    if item.interfaces.iter().any(|decl| decl.name == name) {
        return Some(kor_sema::ImportedKind::Interface);
    }
    if item.meta_consts.iter().any(|decl| decl.name == name) {
        return Some(kor_sema::ImportedKind::MetaConst);
    }
    if item.types.iter().any(|ty| ty.name == name) {
        return Some(kor_sema::ImportedKind::Type);
    }
    if item.type_aliases.iter().any(|alias| alias.name == name) {
        return Some(kor_sema::ImportedKind::TypeAlias);
    }
    if item.enums.iter().any(|decl| decl.name == name) {
        return Some(kor_sema::ImportedKind::Enum);
    }
    if item.units.iter().any(|unit| unit.name == name) {
        return Some(kor_sema::ImportedKind::Unit);
    }
    None
}

fn import_exported(
    item: &kor_hir::ItemTree,
    name: kor_base::SymId,
    kind: kor_sema::ImportedKind,
) -> bool {
    use kor_hir::Visibility;
    use kor_sema::ImportedKind;
    match kind {
        ImportedKind::Function => item.functions.iter().any(|function| {
            function.name == name
                && function.owner_type.is_none()
                && function.visibility == Visibility::Export
        }),
        ImportedKind::Extern => item
            .extern_funcs
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Type => item
            .types
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Interface => item
            .interfaces
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::MetaConst => item
            .meta_consts
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Enum => item
            .enums
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Unit => item
            .units
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::TypeAlias => item
            .type_aliases
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
    }
}

fn source_path(arguments: &[String]) -> Option<String> {
    let mut skip_next = false;
    for argument in arguments {
        if skip_next {
            skip_next = false;
            continue;
        }
        if argument == "--out" || argument == "-o" || argument == "--emit-obj" {
            skip_next = true;
            continue;
        }
        if argument.starts_with("--") {
            continue;
        }
        return Some(argument.clone());
    }
    None
}

fn run_ir(arguments: &[String]) -> ExitCode {
    match arguments.first().map(String::as_str) {
        Some("verify") => run_ir_verify(&arguments[1..]),
        Some("emit") => run_ir_emit(&arguments[1..]),
        Some("run") => run_ir_run(&arguments[1..]),
        Some("build") => run_ir_build(&arguments[1..]),
        _ => {
            eprintln!("usage: kor ir <emit|verify|run|build> ...");
            ExitCode::from(2)
        }
    }
}

fn run_ir_emit(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor ir emit <file.kr> [--out <file.kbc>]");
        return ExitCode::from(2);
    };
    let output = arguments
        .iter()
        .position(|argument| argument == "--out")
        .and_then(|index| arguments.get(index + 1))
        .cloned();
    let mut frontend = match frontend(&path, false) {
        Ok(frontend) => frontend,
        Err(code) => return code,
    };
    let omega = match frontend.lower() {
        Ok(omega) => omega,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(errors) = verify_module(&omega, u64::MAX) {
        return render_kir_errors(&errors, &frontend.views);
    }
    print!("{}", emit_text(&omega));
    if let Some(output) = output {
        let bytes = match emit_kbc(&omega, u64::MAX) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("kor: {error:?}");
                return ExitCode::from(1);
            }
        };
        if let Err(error) = std::fs::write(&output, bytes) {
            eprintln!("kor: cannot write {output}: {error}");
            return ExitCode::from(1);
        }
    }
    ExitCode::SUCCESS
}

fn run_ir_verify(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor ir verify <file.kbc>");
        return ExitCode::from(2);
    };
    if !path.ends_with(".kbc") {
        eprintln!("kor: IR modules must use the .kbc extension: {path}");
        return ExitCode::from(2);
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };
    let decoded = match decode_kbc(&bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            render_kbc_error(&error, &path);
            return ExitCode::from(1);
        }
    };
    let summary = match verify_module(&decoded.omega, decoded.allowed_cap_mask) {
        Ok(summary) => summary,
        Err(errors) => {
            let file = SourceFileView::new(FileId(0), &path, "");
            return render_kir_errors(&errors, std::slice::from_ref(&file));
        }
    };
    let hash = summary.content_hash.to_string();
    let prefix = hash.get(..12).unwrap_or(hash.as_str());
    let magic = std::str::from_utf8(&decoded.header.magic).unwrap_or("KBC?");
    println!(
        "OK: {magic} verified ({} lambdas, blake3:{})",
        summary.lambda_count, prefix
    );
    ExitCode::SUCCESS
}

// Stage-0 minimal bridge: `kor1/` cannot emit its own `.kbc` yet, so the Rust
// sema stays the authoritative producer of KIR and these subcommands consume
// frozen `.kbc` artifacts instead of re-lowering `.kr` sources. That keeps the
// decode -> verify -> codegen path under test on a byte-exact IR snapshot, so a
// codegen regression is attributable to the backend rather than to a frontend change.

/// Sprint 40 Faz 0.1: decode without verifying. The CGU link path
/// verifies KIR inside `emit_object_cgus` only when a cache miss
/// actually compiles, so a full-hit `ir build` skips verification
/// entirely. Returns (omega, decode_ms, allowed_cap_mask).
fn load_decoded_kbc(path: &str) -> Result<(Omega, u64, u64), ExitCode> {
    if !path.ends_with(".kbc") {
        eprintln!("kor: IR modules must use the .kbc extension: {path}");
        return Err(ExitCode::from(2));
    }
    let started = std::time::Instant::now();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: cannot read {path}: {error}");
            return Err(ExitCode::from(2));
        }
    };
    let decoded = match decode_kbc(&bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            render_kbc_error(&error, path);
            return Err(ExitCode::from(1));
        }
    };
    let decode_ms = started.elapsed().as_millis() as u64;
    Ok((decoded.omega, decode_ms, decoded.allowed_cap_mask))
}

fn load_verified_kbc(path: &str) -> Result<(Omega, u64, u64), ExitCode> {
    let (omega, decode_ms, cap_mask) = load_decoded_kbc(path)?;
    let verify_started = std::time::Instant::now();
    let verified = verify_module(&omega, cap_mask);
    let verify_ms = verify_started.elapsed().as_millis() as u64;
    match verified {
        Ok(_) => Ok((omega, decode_ms, verify_ms)),
        Err(errors) => {
            let file = SourceFileView::new(FileId(0), path, "");
            Err(render_kir_errors(&errors, std::slice::from_ref(&file)))
        }
    }
}

fn print_timing_line(
    decode_ms: u64,
    verify_ms: u64,
    timings: &kor_codegen_cranelift::LinkTimings,
    total_ms: u64,
) {
    print_timing_line_mode(decode_ms, verify_ms, timings, total_ms, "exe");
}

fn print_timing_line_mode(
    decode_ms: u64,
    verify_ms: u64,
    timings: &kor_codegen_cranelift::LinkTimings,
    total_ms: u64,
    mode: &str,
) {
    let o = &timings.object;
    // Sprint 40: caller-side verify_ms and link-side kir_verify_ms are
    // mutually exclusive (preverified vs deferred-on-miss), so summing
    // reports the true verification cost in both flows.
    let kir_verify_ms = verify_ms + timings.kir_verify_ms;
    eprintln!(
        "[kor-timing] decode={decode_ms}ms kir_verify={kir_verify_ms}ms clif_declare={}ms clif_lower={}ms clif_verify={}ms clif_compile={}ms obj_define={}ms obj_emit={}ms shim={}ms shim_cache={} link={}ms total={total_ms}ms",
        o.declare_ms,
        o.lower_ms,
        o.verify_ms,
        o.compile_ms,
        o.define_ms,
        o.emit_ms,
        timings.shim_ms,
        if timings.shim_hit { "hit" } else { "miss" },
        timings.link_ms,
    );
    eprintln!(
        "[kor-cgu] total={} hits={} compiled={} decode_ms={} hash_ms={} verify_ms={} compile_ms={} link_ms={} linker={}",
        timings.cgu_total,
        timings.cgu_hits,
        timings.cgu_compiled,
        decode_ms,
        timings.cgu_hash_ms,
        timings.cgu_verify_ms,
        timings.cgu_compile_ms,
        timings.link_ms,
        timings.linker,
    );
    // Sprint 43: library links report their mode + export count.
    if mode != "exe" {
        eprintln!("[kor-cgu] mode={mode} exports={}", timings.exports);
    }
}

fn run_ir_run(arguments: &[String]) -> ExitCode {
    let split = arguments.iter().position(|argument| argument == "--");
    let path_arguments = split.map_or(arguments, |index| &arguments[..index]);
    let aot = path_arguments.iter().any(|a| a == "--aot");
    let Some(path) = source_path(path_arguments) else {
        eprintln!("usage: kor ir run <file.kbc> [--aot] [-- <args...>]");
        return ExitCode::from(2);
    };
    let run_started = std::time::Instant::now();
    let mut program_args = vec![path.clone()];
    if let Some(index) = split {
        program_args.extend(arguments[index + 1..].iter().cloned());
    }
    if aot {
        // Sprint 40 Faz 0.1: decode-only; the CGU link verifies on
        // cache misses only.
        let (mut omega, decode_ms, _cap_mask) = match load_decoded_kbc(&path) {
            Ok(loaded) => loaded,
            Err(code) => return code,
        };
        let tail: Vec<String> = program_args.iter().skip(1).cloned().collect();
        return run_linked_temp(&mut omega, &tail, 0, run_started, false, decode_ms);
    }
    let (omega, decode_ms, _verify_ms) = match load_verified_kbc(&path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let entry_takes_args = takes_slice_args(&omega, "main");
    register_capi_jit_symbols();
    let jit_started = std::time::Instant::now();
    let jit = match compile_jit_with_args(&omega, program_args.clone()) {
        Ok(jit) => jit,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if kor_timing_on() {
        let _ = decode_ms;
        print_jit_cgu_line(jit_started.elapsed().as_millis() as u64);
    }
    let result = if entry_takes_args {
        jit.call_main_with_args(&program_args)
    } else {
        jit.call_i32_0("main")
    };
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    println!("result = {result}");
    ExitCode::SUCCESS
}

fn run_ir_build(arguments: &[String]) -> ExitCode {
    if let Some(target) = wasm32_arguments(arguments) {
        let arguments = match target {
            Ok(filtered) => filtered,
            Err(code) => return code,
        };
        if arguments.iter().any(|a| a == "--static") {
            eprintln!("kor: --target wasm32 does not support --static (use --shared or --lib)");
            return ExitCode::from(2);
        }
        let Some(path) = source_path(&arguments) else {
            eprintln!(
                "usage: kor ir build <file.kbc> -o <file.wasm> --target wasm32 [--shared|--lib]"
            );
            return ExitCode::from(2);
        };
        let Some(output) = wasm_output_path(&arguments) else {
            eprintln!(
                "usage: kor ir build <file.kbc> -o <file.wasm> --target wasm32 [--shared|--lib]"
            );
            return ExitCode::from(2);
        };
        let library = arguments.iter().any(|a| a == "--shared" || a == "--lib");
        return run_ir_build_wasm32(&path, &output, library);
    }
    let timing = std::env::var_os("KOR_TIMING").is_some_and(|value| value != "0");
    let started = std::time::Instant::now();
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor ir build <file.kbc> [-o <exe>] [--shared|--static]");
        return ExitCode::from(2);
    };
    let output = arguments
        .iter()
        .position(|argument| argument == "-o" || argument == "--out")
        .and_then(|index| arguments.get(index + 1));
    let Some(output) = output else {
        eprintln!("usage: kor ir build <file.kbc> [-o <exe>] [--shared|--static]");
        return ExitCode::from(2);
    };
    // Sprint 43: native-library links. `__kabi_export__` thunks carry
    // unmangled C symbols, so the shared link needs no /EXPORT flags.
    let lib_shared = arguments.iter().any(|a| a == "--shared");
    let lib_static = arguments.iter().any(|a| a == "--static");
    if lib_shared && lib_static {
        eprintln!("kor: --shared and --static are mutually exclusive");
        return ExitCode::from(2);
    }
    if lib_shared || lib_static {
        let (omega, decode_ms, _cap_mask) = match load_decoded_kbc(&path) {
            Ok(loaded) => loaded,
            Err(code) => return code,
        };
        let mode = if lib_shared { "shared" } else { "static" };
        let timings =
            match kor_codegen_cranelift::link_library(&omega, Path::new(output), lib_shared, false)
            {
                Ok(timings) => timings,
                Err(error) => {
                    eprintln!("kor: {error}");
                    return ExitCode::from(1);
                }
            };
        if timing {
            print_timing_line_mode(
                decode_ms,
                0,
                &timings,
                started.elapsed().as_millis() as u64,
                mode,
            );
        }
        println!(
            "OK: built {mode} library {output} ({} exports)",
            timings.exports
        );
        return ExitCode::SUCCESS;
    }
    // Sprint 40 Faz 0.1: decode-only load; KIR verification happens
    // inside the CGU link only on cache misses (full hits skip it).
    let (mut omega, decode_ms, _cap_mask) = match load_decoded_kbc(&path) {
        Ok(loaded) => loaded,
        Err(code) => return code,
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
    let extra = match capi_link_args(&omega) {
        Ok(extra) => extra,
        Err(message) => {
            eprintln!("kor: {message}");
            return ExitCode::from(1);
        }
    };
    let timings = match link_executable_timed(&omega, Path::new(output), &extra, false) {
        Ok(timings) => timings,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if timing {
        print_timing_line(decode_ms, 0, &timings, started.elapsed().as_millis() as u64);
    }
    println!("OK: built executable {output}");
    ExitCode::SUCCESS
}

fn render_kir_errors(errors: &[kor_kir::KirVerifyError], views: &[SourceFileView]) -> ExitCode {
    let renderer = DiagRenderer::new(views);
    for error in errors {
        let diagnostic = Diagnostic::error(error.code, error.message.clone());
        eprint!("{}", renderer.render_terminal(&diagnostic));
    }
    ExitCode::from(1)
}

fn render_kbc_error(error: &KbcError, path: &str) {
    let (code, message) = match error {
        KbcError::MalformedHeader(message) => (DiagCode::KbcMalformedHeader, message.clone()),
        KbcError::ChecksumMismatch => (
            DiagCode::KbcChecksumOrCapMismatch,
            "KBC checksum mismatch".into(),
        ),
        KbcError::Verify(errors) => (
            errors
                .first()
                .map(|error| error.code)
                .unwrap_or(DiagCode::KirPortTypeMismatch),
            format!("{} verification error(s)", errors.len()),
        ),
    };
    let file = SourceFileView::new(FileId(0), path, "");
    let renderer = DiagRenderer::new(std::slice::from_ref(&file));
    eprint!(
        "{}",
        renderer.render_terminal(&Diagnostic::error(code, message))
    );
}

fn render_diagnostics(
    diagnostics: &DiagnosticBag,
    views: &[SourceFileView],
    json: bool,
) -> ExitCode {
    let renderer = DiagRenderer::new(views);
    if json {
        for diagnostic in diagnostics.items() {
            match renderer.render_json_line(diagnostic) {
                Ok(line) => println!("{line}"),
                Err(error) => {
                    eprintln!("kor: failed to render JSON diagnostic: {error}");
                    return ExitCode::from(2);
                }
            }
        }
    } else {
        for diagnostic in diagnostics.items() {
            print!("{}", renderer.render_terminal(diagnostic));
        }
    }

    if diagnostics.has_errors() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
