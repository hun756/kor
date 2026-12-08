//! Seed-driven bootstrap chain and gate-protected seed promotion.
//!
//! `bootstrap` proves the rolling fixed point without touching the Stage-0
//! front end: seed KBC -> kor1_s1 -> stage2.kbc -> kor1_s2 -> stage3.kbc, then
//! checks stage2 == stage3 and the Stage-3 self checks.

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
    let output = Command::new(program)
        .current_dir(root)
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

/// Emits and rebuilds twice from `s1`, requiring the two emissions to be
/// bit-identical and the resulting Stage-3 binary to pass its self checks.
fn run_chain(root: &Path, s1: &Path, run_dir: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let main_kr = root.join("kor1/main.kr");
    let s2 = exe_path(run_dir, "kor1_s2");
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
    run_checked(
        root,
        s1,
        &[
            "build".into(),
            path_arg(&main_kr),
            "-o".into(),
            path_arg(&s2),
        ],
        "kor1_s1 build",
    )?;

    let stage3_kbc = run_dir.join("stage3.kbc");
    let s3 = exe_path(run_dir, "kor1_s3");
    run_checked(
        root,
        &s2,
        &[
            "emit".into(),
            path_arg(&main_kr),
            "-o".into(),
            path_arg(&stage3_kbc),
        ],
        "kor1_s2 emit",
    )?;
    run_checked(
        root,
        &s2,
        &[
            "build".into(),
            path_arg(&main_kr),
            "-o".into(),
            path_arg(&s3),
        ],
        "kor1_s2 build",
    )?;

    let stage2 =
        fs::read(&stage2_kbc).map_err(|error| format!("cannot read stage2.kbc: {error}"))?;
    let stage3 =
        fs::read(&stage3_kbc).map_err(|error| format!("cannot read stage3.kbc: {error}"))?;
    if stage2 != stage3 {
        return Err(format!(
            "stage2.kbc ({} bytes) and stage3.kbc ({} bytes) are not bit-identical",
            stage2.len(),
            stage3.len()
        ));
    }
    check_self_hosted(root, &s3)?;
    Ok((stage2, stage3))
}

fn check_self_hosted(root: &Path, s3: &Path) -> Result<(), String> {
    let selftest = Command::new(s3)
        .current_dir(root)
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
/// conformance (v0.1 + v0.2) are green.
pub(crate) fn promote_seed(root: &Path, from_genesis: bool) -> Result<(), String> {
    let run_dir = root.join("target/bootstrap-run");
    clean_run_dir(&run_dir)?;
    fs::create_dir_all(&run_dir)
        .map_err(|error| format!("cannot create {}: {error}", run_dir.display()))?;
    let kor = stage0_binary(root)?;
    seed::build_capi(root)?;
    let main_kr = root.join("kor1/main.kr");
    let s1 = exe_path(&run_dir, "kor1_s1");
    if from_genesis {
        run_checked(
            root,
            &kor,
            &[
                "build".into(),
                path_arg(&main_kr),
                "-o".into(),
                path_arg(&s1),
            ],
            "kor build (genesis)",
        )?;
    } else {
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
    }
    let (stage2, _stage3) = run_chain(root, &s1, &run_dir)?;

    if from_genesis {
        // There may be no seed yet, so the conformance gate runs against the
        // freshly written one and rolls the promotion back if it fails.
        let manifest = seed::write_seed_atomic(root, &stage2, "stage0-genesis", 1)?;
        if let Err(error) = crate::conformance::run(&["--stage1".to_string()]) {
            let _ = fs::remove_file(seed::seed_path(root));
            let _ = fs::remove_file(seed::manifest_path(root));
            clean_run_dir(&run_dir)?;
            return Err(format!("genesis seed rolled back: {error}"));
        }
        println!(
            "promoted seed generation {} ({}) {} bytes raw",
            manifest.seed_generation, manifest.origin, manifest.raw_bytes
        );
    } else {
        crate::conformance::run(&["--stage1".to_string()])?;
        let (current, _) = seed::load_and_verify_seed(root)?;
        let manifest =
            seed::write_seed_atomic(root, &stage2, "seed-rolling", current.seed_generation + 1)?;
        println!(
            "promoted seed generation {} ({}) {} bytes raw",
            manifest.seed_generation, manifest.origin, manifest.raw_bytes
        );
    }
    clean_run_dir(&run_dir)?;
    Ok(())
}
