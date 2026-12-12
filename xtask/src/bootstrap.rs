//! Seed-driven bootstrap chain and gate-protected seed promotion.
//!
//! `bootstrap` proves the rolling fixed point without touching the Stage-0
//! front end: seed KBC -> kor1_s1 -> stage2.kbc -> kor1_s2 -> stage3.kbc,
//! iterating emit->build until two consecutive stages are bit-identical,
//! then checks the Stage-3 self checks.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::conformance::stage0_binary;
use crate::seed;

fn exe_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn run_checked(
    root: &Path,
    program: &Path,
    args: &[String],
    what: &str,
) -> Result<std::process::Output, String> {
    // Sprint 32C (Faz 0.2): the bootstrap/promote chain must be hermetic
    // against a developer's `kor1/.kor-cache`. The kor1 subprocesses read
    // and write the workspace `.kri` cache keyed by workspace root; a
    // stale cache from ad-hoc dev runs (or one written by a binary built
    // from different sources) would make `stage2 == stage3` depend on
    // leftover local state instead of the seed alone. Stage-0 `kor`
    // ignores the variable.
    let output = Command::new(program)
        .current_dir(root)
        .env("KOR1_NO_CACHE", "1")
        .args(args)
        .output()
        .map_err(|error| format!("failed to run {what}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{what} failed with {:?}:\n{}{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output)
}

/// Emits from `s1` and rebuilds until two consecutive emissions are
/// bit-identical, then requires the resulting binary to pass its self
/// checks. One step suffices when the seed already is the fixed point;
/// lowering changes need a second iteration to converge.
fn run_chain(root: &Path, s1: &Path, run_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let main_kr = root.join("kor1/main.kr");
    let stage2_kbc = run_dir.join("stage2.kbc");
    run_checked(
        root,
        s1,
        &[
            "emit".into(),
            path_arg(&main_kr),
            "-o".into(),
            path_arg(&stage2_kbc),
        ],
        "kor1_s1 emit",
    )?;
    run_checked(
        root,
        s1,
        &["verify".into(), path_arg(&stage2_kbc)],
        "kor1_s1 verify",
    )?;

    let mut prev =
        fs::read(&stage2_kbc).map_err(|error| format!("cannot read stage2.kbc: {error}"))?;
    let mut emitter = s1.to_path_buf();
    for round in 0..4 {
        let built = crate::seed::build_kor1_cached(root, &emitter)?;
        let curr_kbc = run_dir.join(format!("stage{}.kbc", round + 3));
        run_checked(
            root,
            &built,
            &[
                "emit".into(),
                path_arg(&main_kr),
                "-o".into(),
                path_arg(&curr_kbc),
            ],
            "stage emit",
        )?;
        let curr = fs::read(&curr_kbc)
            .map_err(|error| format!("cannot read stage{}.kbc: {error}", round + 3))?;
        if curr == prev {
            let s_next = crate::seed::build_kor1_cached(root, &built)?;
            check_self_hosted(root, &s_next)?;
            return Ok((curr.clone(), curr));
        }
        prev = curr;
        emitter = built;
    }
    Err(format!(
        "bootstrap chain did not converge after 4 iterations ({} bytes)",
        prev.len()
    ))
}

fn check_self_hosted(root: &Path, s3: &Path) -> Result<(), String> {
    let selftest = Command::new(s3)
        .current_dir(root)
        .env("KOR1_NO_CACHE", "1")
        .output()
        .map_err(|error| format!("failed to run kor1_s3: {error}"))?;
    if selftest.status.code() != Some(42) {
        return Err(format!(
            "kor1_s3 selftest did not report 42 (got {:?})",
            selftest.status.code()
        ));
    }
    let ws = run_checked(
        root,
        s3,
        &["ws".into(), path_arg(&root.join("kor1/kor.ws"))],
        "kor1_s3 ws",
    )?;
    let ws_out = String::from_utf8_lossy(&ws.stdout);
    if !ws_out.trim_start().starts_with("KOR1_WS_OK") {
        return Err(format!("kor1_s3 ws did not succeed: {ws_out}"));
    }
    let check = run_checked(
        root,
        s3,
        &["check".into(), path_arg(&root.join("kor1/main.kr"))],
        "kor1_s3 check",
    )?;
    let check_out = String::from_utf8_lossy(&check.stdout);
    if !check_out.trim_start().starts_with("KOR1_CHECK_OK") || check_out.contains("KOR1_DIAG") {
        return Err(format!("kor1_s3 check reported diagnostics: {check_out}"));
    }
    Ok(())
}

fn clean_run_dir(run_dir: &Path) -> Result<(), String> {
    if run_dir.exists() {
        fs::remove_dir_all(run_dir)
            .map_err(|error| format!("cannot remove {}: {error}", run_dir.display()))?;
    }
    Ok(())
}

fn print_summary(manifest: &seed::SeedManifest, stage2: &[u8]) {
    println!("=== KOR1 Seed Bootstrap ===");
    println!("seed_generation   {}", manifest.seed_generation);
    println!("seed_origin       {}", manifest.origin);
    println!("seed_raw_sha256   {}", manifest.raw_sha256);
    println!(
        "compression       {} level {}: {} -> {} bytes",
        manifest.compression,
        manifest.compression_level,
        manifest.raw_bytes,
        manifest.compressed_bytes
    );
    println!(
        "stage2 == stage3  {} bytes  sha256 {}",
        stage2.len(),
        seed::sha256_hex(stage2)
    );
    println!("selftest          KOR1_SELFTEST_OK (42)");
    println!("workspace check   KOR1_WS_OK / KOR1_CHECK_OK");
}

pub(crate) fn bootstrap(root: &Path) -> Result<(), String> {
    let (manifest, raw) = seed::load_and_verify_seed(root)?;
    let run_dir = root.join("target/bootstrap-run");
    clean_run_dir(&run_dir)?;
    fs::create_dir_all(&run_dir)
        .map_err(|error| format!("cannot create {}: {error}", run_dir.display()))?;
    let kor = stage0_binary(root)?;
    seed::build_capi(root)?;
    let seed_kbc = run_dir.join("seed.kbc");
    fs::write(&seed_kbc, &raw).map_err(|error| format!("cannot write seed.kbc: {error}"))?;
    let s1 = exe_path(&run_dir, "kor1_s1");
    run_checked(
        root,
        &kor,
        &[
            "ir".into(),
            "build".into(),
            path_arg(&seed_kbc),
            "-o".into(),
            path_arg(&s1),
        ],
        "kor ir build (seed)",
    )?;
    let (stage2, _stage3) = run_chain(root, &s1, &run_dir)?;
    print_summary(&manifest, &stage2);
    clean_run_dir(&run_dir)
}

/// Promotes a new seed only after the fixed point and the full Stage-1
/// conformance (0.0.1 + 0.0.2) are green.
pub(crate) fn promote_seed(root: &Path, from_genesis: bool) -> Result<(), String> {
    if from_genesis {
        return Err(
            "kor1 graduated to 0.0.2 at gen 5; use rolling 'cargo xtask promote-seed' from seed/."
                .to_string(),
        );
    }
    let run_dir = root.join("target/bootstrap-run");
    clean_run_dir(&run_dir)?;
    fs::create_dir_all(&run_dir)
        .map_err(|error| format!("cannot create {}: {error}", run_dir.display()))?;
    let kor = stage0_binary(root)?;
    seed::build_capi(root)?;
    let s1 = exe_path(&run_dir, "kor1_s1");
    let (_manifest, raw) = seed::load_and_verify_seed(root)?;
    let seed_kbc = run_dir.join("seed.kbc");
    fs::write(&seed_kbc, &raw).map_err(|error| format!("cannot write seed.kbc: {error}"))?;
    run_checked(
        root,
        &kor,
        &[
            "ir".into(),
            "build".into(),
            path_arg(&seed_kbc),
            "-o".into(),
            path_arg(&s1),
        ],
        "kor ir build (seed)",
    )?;
    let (stage2, _stage3) = run_chain(root, &s1, &run_dir)?;

    crate::conformance::run(&["--stage1".to_string()])?;
    let (current, _) = seed::load_and_verify_seed(root)?;
    let manifest =
        seed::write_seed_atomic(root, &stage2, "seed-rolling", current.seed_generation + 1)?;
    println!(
        "promoted seed generation {} ({}) {} bytes raw",
        manifest.seed_generation, manifest.origin, manifest.raw_bytes
    );
    clean_run_dir(&run_dir)?;
    Ok(())
}

/// Formats the kor1 tree with the seed-built Stage-1 compiler. This is the
/// official formatter for `kor1/` since Stage-0 graduated it to 0.0.2.
pub(crate) fn fmt_kor1(root: &Path, check: bool) -> Result<(), String> {
    let kor = stage0_binary(root)?;
    let kor1 = crate::conformance::build_stage1_binary(root, &kor)?;
    let mut command = Command::new(&kor1);
    command.current_dir(root).arg("fmt");
    if check {
        command.arg("--check");
    }
    command.arg(root.join("kor1"));
    let status = command
        .status()
        .map_err(|error| format!("failed to run kor1 fmt: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "kor1 fmt {} failed with {:?}",
            if check { "--check" } else { "" },
            status.code()
        ))
    }
}
