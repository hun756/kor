use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct JsonDiag {
    code: String,
    severity: String,
}

#[derive(Debug, Deserialize)]
struct Metadata {
    target_directory: PathBuf,
}

struct PreparedFixture {
    original: PathBuf,
    sanitized: PathBuf,
    expected: Option<BTreeSet<String>>,
}

fn collect_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("failed to read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read directory entry: {error}"))?;
        let path = entry.path();
        if path.is_dir() {
            let main = path.join("main.kr");
            let app_main = path.join("app").join("main.kr");
            if main.exists() {
                output.push(main);
            } else if app_main.exists() {
                output.push(app_main);
            } else {
                collect_files(&path, output)?;
            }
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("kr") {
            output.push(path);
        }
    }
    output.sort();
    Ok(())
}

fn prepare_fixture(path: &Path, root: &Path, fixtures: &Path) -> Result<PreparedFixture, String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    let mut expected = None;
    let mut sanitized_source = String::new();
    for line in source.lines() {
        if let Some(rest) = line.strip_prefix("#compile_fail(") {
            let Some(codes) = rest.strip_suffix(')') else {
                return Err(format!(
                    "malformed #compile_fail header in {}",
                    path.display()
                ));
            };
            let mut codes = codes
                .split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|code| !code.is_empty())
                .map(str::to_string)
                .collect::<BTreeSet<_>>();
            if codes.is_empty() {
                return Err(format!("empty #compile_fail header in {}", path.display()));
            }
            if let Some(previous) = &expected
                && previous != &codes
            {
                return Err(format!(
                    "conflicting #compile_fail headers in {}",
                    path.display()
                ));
            }
            expected = Some(std::mem::take(&mut codes));
        } else {
            sanitized_source.push_str(line);
            sanitized_source.push('\n');
        }
    }

    let relative = path
        .strip_prefix(fixtures)
        .map_err(|error| format!("fixture is outside the conformance tree: {error}"))?;
    let sanitized = root.join("target/xtask-conformance").join(relative);
    if let Some(parent) = sanitized.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    if path.file_name().and_then(|name| name.to_str()) == Some("main.kr")
        && let Some(directory) = path.parent()
        && path
            .strip_prefix(fixtures)
            .map(|relative| relative.components().count() > 2)
            .unwrap_or(false)
    {
        copy_tree(directory, sanitized.parent().unwrap_or(root))?;
    }
    fs::write(&sanitized, sanitized_source)
        .map_err(|error| format!("failed to write {}: {error}", sanitized.display()))?;

    Ok(PreparedFixture {
        original: path.to_path_buf(),
        sanitized,
        expected,
    })
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("failed to create {}: {error}", destination.display()))?;
    let entries = fs::read_dir(source)
        .map_err(|error| format!("failed to read {}: {error}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read entry: {error}"))?;
        let path = entry.path();
        let target = destination.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            fs::copy(&path, &target).map_err(|error| {
                format!(
                    "failed to copy {} to {}: {error}",
                    path.display(),
                    target.display()
                )
            })?;
        }
    }
    Ok(())
}

fn run_fixture(binary: &Path, fixture: &PreparedFixture) -> Result<(), String> {
    let output = Command::new(binary)
        .arg("check")
        .arg("--json")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to execute kor: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostics = if stdout.trim().is_empty() {
        Vec::new()
    } else {
        stdout
            .lines()
            .map(serde_json::from_str::<JsonDiag>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                format!(
                    "invalid JSON-Lines from kor for {}: {error}; stdout={:?}; stderr={:?}",
                    fixture.original.display(),
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )
            })?
    };
    let observed = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity.eq_ignore_ascii_case("error"))
        .map(|diagnostic| diagnostic.code.clone())
        .collect::<BTreeSet<_>>();

    match &fixture.expected {
        None => {
            if output.status.success() && observed.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "expected success, got status {} and codes {}",
                    output.status,
                    observed.into_iter().collect::<Vec<_>>().join(", ")
                ))
            }
        }
        Some(expected) => {
            if !output.status.success() && &observed == expected {
                Ok(())
            } else {
                Err(format!(
                    "expected codes [{}], got status {} and codes [{}]",
                    expected.iter().cloned().collect::<Vec<_>>().join(", "),
                    output.status,
                    observed.into_iter().collect::<Vec<_>>().join(", ")
                ))
            }
        }
    }
}

pub(crate) fn run(arguments: &[String]) -> Result<(), String> {
    let stage1 = arguments.iter().any(|argument| argument == "--stage1");
    let report = arguments.iter().any(|argument| argument == "--report");
    let positive_only = arguments
        .iter()
        .any(|argument| argument == "--positive-only");
    for argument in arguments {
        if argument != "--stage1" && argument != "--report" && argument != "--positive-only" {
            return Err(format!("unknown conformance option: {argument}"));
        }
    }
    if (report || positive_only) && !stage1 {
        return Err("--report and --positive-only require --stage1".into());
    }
    if stage1 {
        return run_stage1(report, positive_only);
    }
    run_stage0()
}

fn run_stage0() -> Result<(), String> {
    let root = crate::workspace_root();
    let binary = stage0_binary(&root)?;
    let fixtures = root.join("tests/conformance");
    let mut paths = Vec::new();
    collect_files(&fixtures, &mut paths)?;
    if paths.is_empty() {
        return Err(format!("no .kor fixtures found in {}", fixtures.display()));
    }

    let prepared = paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(prepared.len());

    thread::scope(|scope| {
        for _ in 0..workers {
            let binary = &binary;
            let prepared = &prepared;
            let next = &next;
            let results = &results;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(fixture) = prepared.get(index) else {
                        break;
                    };
                    let result = run_fixture(binary, fixture);
                    results
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((index, result));
                }
            });
        }
    });

    let mut results = results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    results.sort_by_key(|(index, _)| *index);
    let mut failures = 0;
    for (index, result) in results {
        let fixture = &prepared[index];
        match result {
            Ok(()) => println!("PASS {}", fixture.original.display()),
            Err(error) => {
                failures += 1;
                eprintln!("FAIL {}: {error}", fixture.original.display());
            }
        }
    }

    if failures == 0 {
        println!("{} conformance fixtures passed", prepared.len());
        Ok(())
    } else {
        Err(format!("{failures} conformance fixture(s) failed"))
    }
}

// ---------------------------------------------------------------- Stage 1

fn stage0_binary(root: &Path) -> Result<PathBuf, String> {
    let status = Command::new("cargo")
        .current_dir(root)
        .args(["build", "-p", "kor-cli"])
        .status()
        .map_err(|error| format!("failed to build kor-cli: {error}"))?;
    if !status.success() {
        return Err("failed to build kor-cli".into());
    }
    let metadata_output = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .map_err(|error| format!("failed to read cargo metadata: {error}"))?;
    if !metadata_output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&metadata_output.stderr)
        ));
    }
    let metadata: Metadata = serde_json::from_slice(&metadata_output.stdout)
        .map_err(|error| format!("failed to parse cargo metadata: {error}"))?;
    Ok(Path::new(&metadata.target_directory)
        .join("debug")
        .join(format!("kor{}", std::env::consts::EXE_SUFFIX)))
}

struct Stage1Failure {
    category: &'static str,
    path: PathBuf,
    reason: String,
}

fn run_stage1(report: bool, positive_only: bool) -> Result<(), String> {
    let root = crate::workspace_root();
    let kor = stage0_binary(&root)?;

    // The static library is a first-class artifact: refresh it before linking
    // the Stage-1 binary so a stale archive can never mask a C-ABI change.
    let status = Command::new("cargo")
        .current_dir(&root)
        .args(["build", "-p", "kor-kir-capi"])
        .status()
        .map_err(|error| format!("failed to build kor-kir-capi: {error}"))?;
    if !status.success() {
        return Err("failed to build the kor_kir_capi static library".into());
    }

    let stage_dir = root.join("target/conformance-stage1");
    fs::create_dir_all(&stage_dir)
        .map_err(|error| format!("failed to create {}: {error}", stage_dir.display()))?;
    let kor1 = stage_dir.join(format!("kor1{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(&kor)
        .current_dir(&root)
        .arg("build")
        .arg(root.join("kor1/main.kr"))
        .arg("-o")
        .arg(&kor1)
        .output()
        .map_err(|error| format!("failed to run kor build for kor1: {error}"))?;
    if !build.status.success() {
        return Err(format!(
            "failed to build Stage-1 kor1:\n{}{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        ));
    }

    let fixtures = root.join("tests/conformance");
    let mut paths = Vec::new();
    collect_files(&fixtures, &mut paths)?;
    let prepared = paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;

    let mut positive_total = 0;
    let mut positive_passed = 0;
    let mut negative_total = 0;
    let mut negative_passed = 0;
    let mut failures = Vec::new();

    for fixture in &prepared {
        match &fixture.expected {
            None => {
                positive_total += 1;
                match run_stage1_positive(&kor, &kor1, &root, fixture) {
                    Ok(()) => positive_passed += 1,
                    Err(reason) => failures.push(Stage1Failure {
                        category: "Positive - parse/sema/emit/run",
                        path: fixture.original.clone(),
                        reason,
                    }),
                }
            }
            Some(expected) => {
                if positive_only {
                    continue;
                }
                negative_total += 1;
                match run_stage1_negative(&kor1, fixture, expected) {
                    Ok(()) => negative_passed += 1,
                    Err(reason) => failures.push(Stage1Failure {
                        category: "Compile-Fail - expected EXXXX",
                        path: fixture.original.clone(),
                        reason,
                    }),
                }
            }
        }
    }

    let total = positive_total + negative_total;
    let passed = positive_passed + negative_passed;
    println!("=== Stage-1 Conformance Report ===");
    println!("Total:        {passed} / {total} passed");
    println!("Positive:     {positive_passed} / {positive_total} passed");
    println!("Compile-Fail: {negative_passed} / {negative_total} passed");
    println!();
    if failures.is_empty() {
        println!("Remaining Failures by Category: none");
    } else {
        println!("Remaining Failures by Category:");
        for category in [
            "Positive - parse/sema/emit/run",
            "Compile-Fail - expected EXXXX",
        ] {
            println!("  [{category}]");
            let mut any = false;
            for failure in failures
                .iter()
                .filter(|failure| failure.category == category)
            {
                any = true;
                let shown = failure
                    .path
                    .strip_prefix(&fixtures)
                    .map(|relative| relative.display().to_string())
                    .unwrap_or_else(|_| failure.path.display().to_string());
                println!("    {shown}: {}", failure.reason);
            }
            if !any {
                println!("    (none)");
            }
        }
    }

    if report || passed == total {
        Ok(())
    } else {
        Err(format!(
            "{} of {total} Stage-1 conformance fixture(s) failed",
            total - passed
        ))
    }
}

fn run_stage1_positive(
    kor: &Path,
    kor1: &Path,
    root: &Path,
    fixture: &PreparedFixture,
) -> Result<(), String> {
    let reference = Command::new(kor)
        .current_dir(root)
        .arg("run")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to run Stage-0 kor: {error}"))?;
    let Some(expected) = result_line(&reference.stdout) else {
        // Library fixtures (`module ...`, no `main`) cannot be executed; Stage-0
        // accepts them with a plain check, so Stage-1 must prove the same.
        return run_stage1_check_only(kor, kor1, root, fixture);
    };
    let actual = Command::new(kor1)
        .current_dir(root)
        .arg("run")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to run kor1: {error}"))?;
    let stdout = String::from_utf8_lossy(&actual.stdout);
    if !actual.status.success() {
        let detail = stdout
            .lines()
            .find(|line| line.starts_with("KOR1_"))
            .unwrap_or("no KOR1_ status line");
        return Err(format!(
            "kor1 run exited {:?}: {detail}",
            actual.status.code()
        ));
    }
    match result_line(&actual.stdout) {
        Some(line) if line == expected => Ok(()),
        Some(line) => Err(format!(
            "result mismatch: expected `{expected}`, got `{line}`"
        )),
        None => Err("kor1 run produced no result line".into()),
    }
}

fn run_stage1_check_only(
    kor: &Path,
    kor1: &Path,
    root: &Path,
    fixture: &PreparedFixture,
) -> Result<(), String> {
    let reference = Command::new(kor)
        .current_dir(root)
        .arg("check")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to run Stage-0 kor check: {error}"))?;
    if !reference.status.success() {
        return Err(format!(
            "Stage-0 check failed with status {:?}",
            reference.status.code()
        ));
    }
    let actual = Command::new(kor1)
        .current_dir(root)
        .arg("check")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to run kor1 check: {error}"))?;
    let stdout = String::from_utf8_lossy(&actual.stdout);
    if !actual.status.success() {
        let detail = stdout
            .lines()
            .find(|line| line.starts_with("KOR1_"))
            .unwrap_or("no KOR1_ status line");
        return Err(format!(
            "kor1 check exited {:?}: {detail}",
            actual.status.code()
        ));
    }
    match stdout.lines().find(|line| line.starts_with("KOR1_DIAG")) {
        Some(diagnostic) => Err(format!("kor1 check reported `{diagnostic}`")),
        None => Ok(()),
    }
}

fn run_stage1_negative(
    kor1: &Path,
    fixture: &PreparedFixture,
    expected: &BTreeSet<String>,
) -> Result<(), String> {
    let output = Command::new(kor1)
        .arg("check")
        .arg(&fixture.sanitized)
        .output()
        .map_err(|error| format!("failed to run kor1: {error}"))?;
    let observed = kor1_diag_codes(&output.stdout);
    if output.status.code() != Some(1) {
        return Err(format!(
            "expected exit 1, got {:?} with codes [{}]",
            output.status.code(),
            observed.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if &observed != expected {
        return Err(format!(
            "expected [{}], got [{}]",
            expected.iter().cloned().collect::<Vec<_>>().join(", "),
            observed.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

fn result_line(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .find(|line| line.starts_with("result = "))
        .map(str::to_owned)
}

fn kor1_diag_codes(stdout: &[u8]) -> BTreeSet<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("KOR1_DIAG "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}
