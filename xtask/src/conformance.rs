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
    /// `// #target(sim)` header: selects the PAL target for kor1 runs.
    target: Option<String>,
}

/// Applies a fixture's `// #target(...)` header to a kor1 invocation.
/// Only the sim target is meaningful today; production fixtures keep the
/// ambient environment. `KOR1_NO_CACHE` avoids cross-target cache noise.
fn apply_target_env(command: &mut Command, fixture: &PreparedFixture) {
    if fixture.target.as_deref() == Some("sim") {
        command.env("KOR_TARGET", "sim").env("KOR1_NO_CACHE", "1");
    }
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
    let mut target = None;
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
        } else if let Some(rest) = line.trim().strip_prefix("// #target(") {
            // Harness header, not language syntax: only `sim` exists today.
            let Some(name) = rest.strip_suffix(')') else {
                return Err(format!("malformed #target header in {}", path.display()));
            };
            let name = name.trim();
            if name != "sim" {
                return Err(format!(
                    "unknown #target `{name}` in {} (expected `sim`)",
                    path.display()
                ));
            }
            if let Some(previous) = &target
                && previous != name
            {
                return Err(format!("conflicting #target headers in {}", path.display()));
            }
            target = Some(name.to_string());
            sanitized_source.push_str(line);
            sanitized_source.push('\n');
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
        target,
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
    let mut jobs: Option<usize> = None;
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        match argument.as_str() {
            "--stage1" | "--report" | "--positive-only" => index += 1,
            "--jobs" => {
                let Some(value) = arguments.get(index + 1) else {
                    return Err("--jobs requires a value".into());
                };
                jobs = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| format!("invalid --jobs value: {value}"))?,
                );
                if jobs == Some(0) {
                    return Err("--jobs must be at least 1".into());
                }
                index += 2;
            }
            other => return Err(format!("unknown conformance option: {other}")),
        }
    }
    if (report || positive_only) && !stage1 {
        return Err("--report and --positive-only require --stage1".into());
    }
    if stage1 {
        return run_stage1(report, positive_only, jobs);
    }
    run_stage0(jobs)
}

fn run_stage0(jobs: Option<usize>) -> Result<(), String> {
    let root = crate::workspace_root();
    let binary = stage0_binary(&root)?;
    let fixtures = root.join("tests/conformance");
    let mut paths = Vec::new();
    collect_files(&fixtures, &mut paths)?;
    // Versioned corpora are Stage-1 only: they carry their own expectation headers.
    let versioned: Vec<PathBuf> = [
        "0.0.2",
        "0.0.3",
        "0.0.4",
        "0.2.2-alpha.2",
        "0.2.3-alpha.1",
        "0.2.3",
        "0.2.4",
    ]
    .iter()
    .map(|name| fixtures.join(name))
    .collect();
    paths.retain(|path| !versioned.iter().any(|dir| path.starts_with(dir)));
    if paths.is_empty() {
        return Err(format!("no .kor fixtures found in {}", fixtures.display()));
    }

    let prepared = paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let workers = jobs
        .unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from))
        .min(prepared.len())
        .max(1);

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

pub(crate) fn stage0_binary(root: &Path) -> Result<PathBuf, String> {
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

fn run_stage1(report: bool, positive_only: bool, jobs: Option<usize>) -> Result<(), String> {
    let root = crate::workspace_root();
    let kor = stage0_binary(&root)?;
    let kor1 = build_stage1_binary(&root, &kor)?;

    let fixtures = root.join("tests/conformance");
    // Versioned Stage-1-only corpora (0.0.2..0.0.4, 0.2.2-alpha.2): each
    // carries its own expectation headers and shares the same machinery. A
    // missing version directory is skipped silently, so future corpora need
    // no runner change.
    let versioned: Vec<PathBuf> = [
        "0.0.2",
        "0.0.3",
        "0.0.4",
        "0.2.2-alpha.2",
        "0.2.3-alpha.1",
        "0.2.3",
        "0.2.4",
    ]
    .iter()
    .map(|name| fixtures.join(name))
    .filter(|dir| dir.exists())
    .collect();
    let mut v1_paths = Vec::new();
    collect_files(&fixtures, &mut v1_paths)?;
    v1_paths.retain(|path| !versioned.iter().any(|dir| path.starts_with(dir)));
    let mut v2_pos_paths = Vec::new();
    let mut v2_neg_paths = Vec::new();
    for dir in &versioned {
        collect_files(&dir.join("positive"), &mut v2_pos_paths)?;
        collect_files(&dir.join("compile_fail"), &mut v2_neg_paths)?;
    }

    let v1_prepared = v1_paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;
    let v2_pos_prepared = v2_pos_paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;
    let v2_neg_prepared = v2_neg_paths
        .iter()
        .map(|path| prepare_fixture(path, &root, &fixtures))
        .collect::<Result<Vec<_>, _>>()?;

    #[derive(Clone, Copy)]
    enum Stage1Job {
        V1Pos(usize),
        V1Neg(usize),
        V2Pos(usize),
        V2Neg(usize),
    }

    let mut job_list: Vec<Stage1Job> = Vec::new();
    for (index, fixture) in v1_prepared.iter().enumerate() {
        if fixture.expected.is_none() {
            job_list.push(Stage1Job::V1Pos(index));
        }
    }
    if !positive_only {
        for (index, fixture) in v1_prepared.iter().enumerate() {
            if fixture.expected.is_some() {
                job_list.push(Stage1Job::V1Neg(index));
            }
        }
    }
    for index in 0..v2_pos_prepared.len() {
        job_list.push(Stage1Job::V2Pos(index));
    }
    if !positive_only {
        for (index, fixture) in v2_neg_prepared.iter().enumerate() {
            if fixture.expected.is_some() {
                job_list.push(Stage1Job::V2Neg(index));
            }
        }
    }

    let workers = jobs
        .unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from))
        .min(job_list.len())
        .max(1);
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let work_root = root.join("target/conformance-stage1");
    thread::scope(|scope| {
        for _ in 0..workers {
            let kor = &kor;
            let kor1 = &kor1;
            let work_root = &work_root;
            let v1_prepared = &v1_prepared;
            let v2_pos_prepared = &v2_pos_prepared;
            let v2_neg_prepared = &v2_neg_prepared;
            let job_list = &job_list;
            let next = &next;
            let results = &results;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = job_list.get(index) else {
                        break;
                    };
                    let work_dir = work_root.join(format!("work_{index}"));
                    if let Err(error) = fs::create_dir_all(&work_dir) {
                        results
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push((
                                index,
                                Err(format!("failed to create {}: {error}", work_dir.display())),
                            ));
                        continue;
                    }
                    let result = match job {
                        Stage1Job::V1Pos(fixture_index) => {
                            let fixture = &v1_prepared[*fixture_index];
                            run_stage1_positive(kor, kor1, &work_dir, fixture)
                        }
                        Stage1Job::V1Neg(fixture_index) => {
                            let fixture = &v1_prepared[*fixture_index];
                            match &fixture.expected {
                                Some(expected) => run_stage1_negative(kor1, fixture, expected),
                                None => Err("internal: negative job without expected codes".into()),
                            }
                        }
                        Stage1Job::V2Pos(fixture_index) => {
                            let fixture = &v2_pos_prepared[*fixture_index];
                            run_v2_positive(kor1, &work_dir, fixture)
                        }
                        Stage1Job::V2Neg(fixture_index) => {
                            let fixture = &v2_neg_prepared[*fixture_index];
                            match &fixture.expected {
                                Some(expected) => run_stage1_negative(kor1, fixture, expected),
                                None => Err("internal: negative job without expected codes".into()),
                            }
                        }
                    };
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

    let mut v1_pos_total = 0;
    let mut v1_pos_passed = 0;
    let mut v1_neg_total = 0;
    let mut v1_neg_passed = 0;
    let mut v2_pos_total = 0;
    let mut v2_pos_passed = 0;
    let mut v2_neg_total = 0;
    let mut v2_neg_passed = 0;
    let mut failures = Vec::new();

    for (index, result) in results {
        let (category, path) = match job_list[index] {
            Stage1Job::V1Pos(fixture_index) => {
                v1_pos_total += 1;
                if result.is_ok() {
                    v1_pos_passed += 1;
                }
                (
                    "0.0.1 Positive - parse/sema/emit/run",
                    v1_prepared[fixture_index].original.clone(),
                )
            }
            Stage1Job::V1Neg(fixture_index) => {
                v1_neg_total += 1;
                if result.is_ok() {
                    v1_neg_passed += 1;
                }
                (
                    "0.0.1 Compile-Fail - expected EXXXX",
                    v1_prepared[fixture_index].original.clone(),
                )
            }
            Stage1Job::V2Pos(fixture_index) => {
                v2_pos_total += 1;
                if result.is_ok() {
                    v2_pos_passed += 1;
                }
                (
                    "Versioned Positive - expectation headers",
                    v2_pos_prepared[fixture_index].original.clone(),
                )
            }
            Stage1Job::V2Neg(fixture_index) => {
                v2_neg_total += 1;
                if result.is_ok() {
                    v2_neg_passed += 1;
                }
                (
                    "Versioned Compile-Fail - expected EXXXX",
                    v2_neg_prepared[fixture_index].original.clone(),
                )
            }
        };
        if let Err(reason) = result {
            failures.push(Stage1Failure {
                category,
                path,
                reason,
            });
        }
    }

    let total = v1_pos_total + v1_neg_total + v2_pos_total + v2_neg_total;
    let passed = v1_pos_passed + v1_neg_passed + v2_pos_passed + v2_neg_passed;
    println!("=== Stage-1 Conformance Report ===");
    println!("Total:          {passed} / {total} passed");
    println!("0.0.1 Positive:  {v1_pos_passed} / {v1_pos_total} passed");
    println!("0.0.1 Compile-F: {v1_neg_passed} / {v1_neg_total} passed");
    println!("Versioned Positive:  {v2_pos_passed} / {v2_pos_total} passed");
    println!("Versioned Compile-F: {v2_neg_passed} / {v2_neg_total} passed");
    println!();
    if failures.is_empty() {
        println!("Remaining Failures by Category: none");
    } else {
        println!("Remaining Failures by Category:");
        for category in [
            "0.0.1 Positive - parse/sema/emit/run",
            "0.0.1 Compile-Fail - expected EXXXX",
            "Versioned Positive - expectation headers",
            "Versioned Compile-Fail - expected EXXXX",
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

/// Builds the Stage-1 compiler from the portable seed: the seeded binary is
/// cached by raw-hash prefix, then it compiles the current `kor1` tree. The
/// Stage-0 front end is never involved.
pub(crate) fn build_stage1_binary(root: &Path, kor: &Path) -> Result<PathBuf, String> {
    let stage_dir = root.join("target/conformance-stage1");
    let seed_exe = crate::seed::build_seed_exe(root, kor, &stage_dir)?;
    crate::seed::build_kor1_cached(root, &seed_exe)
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
        .arg("--machine")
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
    let mut command = Command::new(kor1);
    command
        .arg("check")
        .arg("--machine")
        .arg(&fixture.sanitized);
    apply_target_env(&mut command, fixture);
    let output = command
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

/// 0.0.2+ positives carry their expectations in comment headers, so no Stage-0
/// oracle is consulted: `// #expect_result(N)`, optional repeated
/// `// #expect_stdout("line")`, or `// #check_only`.
fn run_v2_positive(kor1: &Path, root: &Path, fixture: &PreparedFixture) -> Result<(), String> {
    let text = fs::read_to_string(&fixture.original)
        .map_err(|error| format!("failed to read {}: {error}", fixture.original.display()))?;
    let mut expect_result: Option<i64> = None;
    let mut expect_stdout: Vec<String> = Vec::new();
    let mut check_only = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("// #expect_result(") {
            let inner = rest.strip_suffix(')').ok_or_else(|| {
                format!(
                    "malformed #expect_result header in {}",
                    fixture.original.display()
                )
            })?;
            let value = inner
                .trim()
                .parse::<i64>()
                .map_err(|error| format!("bad #expect_result value `{inner}`: {error}"))?;
            expect_result = Some(value);
        } else if let Some(rest) = line.strip_prefix("// #expect_stdout(") {
            let inner = rest.strip_suffix(')').ok_or_else(|| {
                format!(
                    "malformed #expect_stdout header in {}",
                    fixture.original.display()
                )
            })?;
            expect_stdout.push(unquote(inner.trim()));
        } else if line == "// #check_only" {
            check_only = true;
        }
    }
    if check_only {
        let mut command = Command::new(kor1);
        command
            .current_dir(root)
            .arg("check")
            .arg("--machine")
            .arg(&fixture.sanitized);
        apply_target_env(&mut command, fixture);
        let output = command
            .output()
            .map_err(|error| format!("failed to run kor1: {error}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            return Err(format!("kor1 check exited with a failure: {stdout}"));
        }
        if stdout.lines().any(|line| line.starts_with("KOR1_DIAG")) {
            return Err(format!("kor1 check reported diagnostics: {stdout}"));
        }
        return Ok(());
    }
    let Some(want_result) = expect_result else {
        return Err(format!(
            "versioned positive {} has neither #expect_result nor #check_only",
            fixture.original.display()
        ));
    };
    let mut command = Command::new(kor1);
    command.current_dir(root).arg("run").arg(&fixture.sanitized);
    apply_target_env(&mut command, fixture);
    let output = command
        .output()
        .map_err(|error| format!("failed to run kor1: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(format!(
            "kor1 run exited {:?}: {stdout}",
            output.status.code()
        ));
    }
    let mut got_result: Option<i64> = None;
    let mut lines: Vec<&str> = Vec::new();
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("result = ") {
            got_result = rest.trim().parse::<i64>().ok();
        } else {
            lines.push(line);
        }
    }
    match got_result {
        Some(value) if value == want_result => {}
        Some(value) => {
            return Err(format!(
                "result mismatch: expected {want_result}, got {value}"
            ));
        }
        None => return Err("kor1 run produced no result line".into()),
    }
    let mut cursor = 0;
    for want in &expect_stdout {
        let mut found = false;
        while cursor < lines.len() {
            let line = lines[cursor];
            cursor += 1;
            if line == want {
                found = true;
                break;
            }
        }
        if !found {
            return Err(format!("missing expected stdout line `{want}`"));
        }
    }
    Ok(())
}

fn unquote(text: &str) -> String {
    let inner = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(text);
    inner
        .replace("\\n", "\n")
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kor-xtask-conformance-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn target_header_selects_sim_and_keeps_comment() {
        let dir = scratch("target");
        let fixture = dir.join("case.kr");
        fs::write(
            &fixture,
            "#compile_fail(E0001)\n// #target(sim)\nmodule main\n",
        )
        .unwrap();
        let prepared = prepare_fixture(&fixture, &dir, &dir).unwrap();
        assert_eq!(prepared.target.as_deref(), Some("sim"));
        assert!(prepared.expected.is_some());
        let sanitized = fs::read_to_string(&prepared.sanitized).unwrap();
        assert!(!sanitized.contains("#compile_fail"));
        assert!(sanitized.contains("// #target(sim)"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_target_header_is_rejected() {
        let dir = scratch("unknown");
        let fixture = dir.join("case.kr");
        fs::write(&fixture, "// #target(wasm32)\nmodule main\n").unwrap();
        match prepare_fixture(&fixture, &dir, &dir) {
            Ok(_) => panic!("unknown #target must be rejected"),
            Err(error) => assert!(error.contains("unknown #target"), "{error}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
