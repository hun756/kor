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

pub(crate) fn run() -> Result<(), String> {
    let root = crate::workspace_root();
    let status = Command::new("cargo")
        .current_dir(&root)
        .args(["build", "-p", "kor-cli"])
        .status()
        .map_err(|error| format!("failed to build kor-cli: {error}"))?;
    if !status.success() {
        return Err("failed to build kor-cli".into());
    }

    let metadata_output = Command::new("cargo")
        .current_dir(&root)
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
    let binary = Path::new(&metadata.target_directory)
        .join("debug")
        .join(format!("kor{}", std::env::consts::EXE_SUFFIX));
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
