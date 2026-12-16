#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 56 (v0.1.1): TCB spoofing lock (`E0572`), release-only RVSDG
//! passes (constant branch + leaf inline + proven BCE with preserved OOB
//! traps), benchmark bit-exact checksums that beat debug, and parallel /
//! release emit SHA determinism.

use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Instant;

use kor_kir::{KirOp, Omega, decode_kbc, verify_module};
use sha2::{Digest, Sha256};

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
        assert!(status.success(), "failed to build kor_kir_capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: OnceLock<PathBuf> = OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v011-{}", std::process::id());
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

fn stage_root(label: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v011-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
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
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker_env(
    args: &[&str],
    cwd: &Path,
    release: bool,
    jobs: Option<&str>,
) -> (i32, String, String) {
    let mut command = Command::new(build_kor1_stage1());
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
    if release {
        command.env("KOR_RELEASE", "1");
    } else {
        command.env_remove("KOR_RELEASE");
    }
    if let Some(value) = jobs {
        command.env("KOR1_JOBS", value);
    } else {
        command.env_remove("KOR1_JOBS");
    }
    let out = command.output().expect("spawn kor1 worker");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn run_worker(args: &[&str], cwd: &Path, release: bool) -> (i32, String, String) {
    run_worker_env(args, cwd, release, None)
}

fn emit_to(src: &Path, kbc: &Path, cwd: &Path, release: bool) -> Vec<u8> {
    let src_s = src.to_string_lossy().into_owned();
    let kbc_s = kbc.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_worker(&["emit", &src_s, "-o", &kbc_s], cwd, release);
    assert_eq!(
        code,
        0,
        "emit {} (release={release}) failed: {stdout} {stderr}",
        src.display()
    );
    std::fs::read(kbc).expect("read emitted kbc")
}

fn decode_verified(bytes: &[u8]) -> Omega {
    let decoded = decode_kbc(bytes).expect("decode emitted KBC3");
    verify_module(&decoded.omega, decoded.allowed_cap_mask).expect("verify emitted KBC3");
    decoded.omega
}

fn bounds_check_count(omega: &Omega) -> usize {
    omega
        .nodes
        .iter()
        .filter(|(_, node)| {
            matches!(
                &node.op,
                KirOp::BoundsCheck { .. } | KirOp::SliceBoundsCheck { .. }
            )
        })
        .count()
}

fn build_kbc_exe(kbc: &Path, exe: &Path, cwd: &Path) {
    let kbc_s = kbc.to_string_lossy().into_owned();
    let exe_s = exe.to_string_lossy().into_owned();
    let (code, stdout, stderr) = run_kor(&["ir", "build", &kbc_s, "-o", &exe_s], cwd);
    assert_eq!(code, 0, "ir build failed: {stdout} {stderr}");
}

fn run_exe(exe: &Path, cwd: &Path) -> std::process::Output {
    Command::new(exe)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run built executable")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn median_ms(mut times: Vec<f64>) -> f64 {
    assert!(!times.is_empty());
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

const USER_SPOOF: &str = r#"@profile(.native)
module std.backdoor

export func main(): i32 ! Alloc {
    return 42
}
"#;

const USER_NON_RESERVED: &str = r#"@profile(.native)
module stdx.safe_allowed

export func main(): i32 ! Alloc {
    return 42
}
"#;

const PKG_APP_MAIN: &str = r#"@profile(.native)
module main

import sys.inject { hacked }

export func main(): i32 ! Alloc {
    return hacked()
}
"#;

const PKG_DEP_SPOOF: &str = r#"@profile(.native)
module sys.inject

export func hacked(): i32 => 42
"#;

#[test]
fn tcb_spoof_via_user_and_pkg_dep_blocked_with_e0572() {
    let dir = stage_root("tcb");
    let user_src = dir.join("user_spoof.kr");
    write(&user_src, USER_SPOOF);
    let user_s = user_src.to_string_lossy().into_owned();

    let (code, out, err) = run_kor(&["check", &user_s], &dir);
    assert_eq!(code, 1, "user std.* spoof check must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing E0572: {combined}");
    assert!(
        combined.contains("reserved platform namespace 'std.*'"),
        "missing reserved std message: {combined}"
    );

    let (code, out, err) = run_kor(&["audit", &user_s, "--deny-untrusted"], &dir);
    assert_eq!(code, 1, "audit must block std.* spoof: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(
        combined.contains("KOR1_AUDIT_DIAG E0572"),
        "audit missing E0572 diagnostic: {combined}"
    );

    // Package build path (worker emit/build) must reject the spoof too.
    let user_pkg = dir.join("user_pkg");
    write(
        &user_pkg.join("kor.pkg"),
        "[package]\nname = \"spoof_user\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n",
    );
    let user_pkg_entry = user_pkg.join("src/main.kr");
    write(&user_pkg_entry, USER_SPOOF);
    let user_pkg_entry_s = user_pkg_entry.to_string_lossy().into_owned();
    let denied_exe = dir.join("spoof_user.exe");
    let denied_exe_s = denied_exe.to_string_lossy().into_owned();
    let (code, out, err) = run_kor(&["build", &user_pkg_entry_s, "-o", &denied_exe_s], &dir);
    assert_ne!(code, 0, "build must reject std.* spoof: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(
        combined.contains("E0572"),
        "build missing E0572: {combined}"
    );
    assert!(
        !denied_exe.exists(),
        "denied build must not produce an executable"
    );

    // A name sharing only the letter prefix is not a reserved namespace.
    let ok_src = dir.join("user_ok.kr");
    write(&ok_src, USER_NON_RESERVED);
    let ok_s = ok_src.to_string_lossy().into_owned();
    let (code, out, err) = run_kor(&["check", &ok_s], &dir);
    assert_eq!(code, 0, "non-reserved stdx.* module must pass: {out} {err}");

    // Third-party kor.pkg dependency declaring module sys.inject: blocked in
    // check, build and audit.
    let app = dir.join("spoof_app");
    let core = dir.join("spoof_core");
    write(
        &app.join("kor.pkg"),
        "[package]\nname = \"spoof_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/main.kr\"\n\n[dependencies]\nspoof_core = { path = \"../spoof_core\" }\n",
    );
    write(&app.join("src/main.kr"), PKG_APP_MAIN);
    write(
        &core.join("kor.pkg"),
        "[package]\nname = \"spoof_core\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"src/sys/inject.kr\"\n",
    );
    write(&core.join("src/sys/inject.kr"), PKG_DEP_SPOOF);
    let app_entry = app.join("src/main.kr");
    let app_entry_s = app_entry.to_string_lossy().into_owned();

    let (code, out, err) = run_kor(&["check", &app_entry_s], &dir);
    assert_eq!(code, 1, "dep sys.* spoof check must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "missing dep E0572: {combined}");
    assert!(
        combined.contains("reserved platform namespace 'sys.*'"),
        "missing reserved sys message: {combined}"
    );

    let app_exe = dir.join("spoof_app.exe");
    let app_exe_s = app_exe.to_string_lossy().into_owned();
    let (code, out, err) = run_kor(&["build", &app_entry_s, "-o", &app_exe_s], &dir);
    assert_ne!(code, 0, "dep sys.* spoof build must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(combined.contains("E0572"), "dep build E0572: {combined}");
    assert!(!app_exe.exists(), "denied dep build must not succeed");

    let (code, out, err) = run_kor(&["audit", &app_entry_s, "--deny-untrusted"], &dir);
    assert_eq!(code, 1, "dep sys.* spoof audit must fail: {out} {err}");
    let combined = format!("{out}{err}");
    assert!(
        combined.contains("KOR1_AUDIT_DIAG E0572"),
        "dep audit missing E0572: {combined}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

const OOB_PROGRAM: &str = r#"@profile(.native)
module main

func loopOob(): i32 {
    let a: i32[3] = [10, 20, 12]
    let acc: i32 = 0
    for i in 0..5 {
        acc += a[i]
    }
    return acc
}

export func main(): i32 ! Alloc {
    return loopOob()
}
"#;

#[test]
fn release_rvsdg_opt_reduces_kbc_nodes_and_preserves_oob_trap() {
    let dir = stage_root("release-opt");
    let fixtures = [
        ("release_opt_const_branch_and_leaf_inline", false),
        ("release_opt_bce_for_range_and_for_in_slice", true),
    ];
    for (name, bce) in fixtures {
        let src = kor1_root()
            .join("tests/conformance/0.0.4/positive")
            .join(name)
            .join("main.kr");
        assert!(src.is_file(), "missing fixture {}", src.display());
        let dbg_kbc = dir.join(format!("{name}_dbg.kbc"));
        let rel_kbc = dir.join(format!("{name}_rel.kbc"));
        let dbg_bytes = emit_to(&src, &dbg_kbc, &dir, false);
        let rel_bytes = emit_to(&src, &rel_kbc, &dir, true);
        let dbg = decode_verified(&dbg_bytes);
        let rel = decode_verified(&rel_bytes);
        assert!(
            rel.nodes.len() < dbg.nodes.len(),
            "{name}: release nodes {} must be below debug nodes {}",
            rel.nodes.len(),
            dbg.nodes.len()
        );
        if bce {
            let dbg_checks = bounds_check_count(&dbg);
            let rel_checks = bounds_check_count(&rel);
            assert!(
                dbg_checks > rel_checks && rel_checks == 0,
                "{name}: expected proven BCE to remove all checks, debug={dbg_checks} release={rel_checks}"
            );
        } else {
            assert!(
                rel.lambdas.len() < dbg.lambdas.len(),
                "{name}: expected leaf inline to drop a lambda, debug={} release={}",
                dbg.lambdas.len(),
                rel.lambdas.len()
            );
        }
        let exe = dir.join(format!("{name}.exe"));
        build_kbc_exe(&rel_kbc, &exe, &dir);
        let run = run_exe(&exe, &dir);
        assert_eq!(
            run.status.code(),
            Some(42),
            "{name}: release fixture exit mismatch: {run:?}"
        );
    }

    // An index that is NOT statically provable keeps its bounds check and
    // traps deterministically under KOR_RELEASE=1.
    let oob_src = dir.join("oob.kr");
    write(&oob_src, OOB_PROGRAM);
    let oob_kbc = dir.join("oob_rel.kbc");
    let oob_bytes = emit_to(&oob_src, &oob_kbc, &dir, true);
    let oob_omega = decode_verified(&oob_bytes);
    assert!(
        bounds_check_count(&oob_omega) >= 1,
        "unproven OOB bounds check must survive release optimization"
    );
    let oob_exe = dir.join("oob_rel.exe");
    build_kbc_exe(&oob_kbc, &oob_exe, &dir);
    let first = run_exe(&oob_exe, &dir);
    let second = run_exe(&oob_exe, &dir);
    assert!(
        !first.status.success(),
        "unproven OOB must trap under release: {first:?}"
    );
    let first_text = format!(
        "{}{}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let second_text = format!(
        "{}{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        first_text.contains("index out of bounds"),
        "missing deterministic bounds trap text: {first_text}"
    );
    assert_eq!(
        first.status.code(),
        second.status.code(),
        "OOB trap exit code must be deterministic"
    );
    assert_eq!(
        first_text, second_text,
        "OOB trap output must be deterministic"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn release_benchmarks_match_bit_exact_checksum_and_beat_debug() {
    let dir = stage_root("benchmarks");
    let benches = [
        ("particle_simd_1m", "checksum = 2282336993205765632"),
        ("slice_dsp_and_poly_inline", "checksum = -441572691"),
    ];
    for (name, expected) in benches {
        let src = kor1_root()
            .join("benchmarks/v011")
            .join(name)
            .join("main.kr");
        assert!(src.is_file(), "missing benchmark {}", src.display());
        let dbg_kbc = dir.join(format!("{name}_dbg.kbc"));
        let rel_kbc = dir.join(format!("{name}_rel.kbc"));
        let dbg_bytes = emit_to(&src, &dbg_kbc, &dir, false);
        let rel_bytes = emit_to(&src, &rel_kbc, &dir, true);
        let dbg = decode_verified(&dbg_bytes);
        let rel = decode_verified(&rel_bytes);
        assert!(
            rel.nodes.len() < dbg.nodes.len(),
            "{name}: release KBC must shrink vs debug"
        );

        let dbg_exe = dir.join(format!("{name}_dbg.exe"));
        let rel_exe = dir.join(format!("{name}_rel.exe"));
        build_kbc_exe(&dbg_kbc, &dbg_exe, &dir);
        build_kbc_exe(&rel_kbc, &rel_exe, &dir);

        // Warm up both binaries before timing.
        let warm_dbg = run_exe(&dbg_exe, &dir);
        let warm_rel = run_exe(&rel_exe, &dir);
        assert!(warm_dbg.status.success(), "{warm_dbg:?}");
        assert!(warm_rel.status.success(), "{warm_rel:?}");

        let mut dbg_times = Vec::with_capacity(5);
        let mut rel_times = Vec::with_capacity(5);
        for _ in 0..5 {
            let started = Instant::now();
            let out = run_exe(&dbg_exe, &dir);
            dbg_times.push(started.elapsed().as_secs_f64() * 1000.0);
            assert!(out.status.success(), "debug benchmark failed: {out:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                expected,
                "{name}: debug checksum mismatch"
            );

            let started = Instant::now();
            let out = run_exe(&rel_exe, &dir);
            rel_times.push(started.elapsed().as_secs_f64() * 1000.0);
            assert!(out.status.success(), "release benchmark failed: {out:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                expected,
                "{name}: release checksum mismatch"
            );
        }
        let dbg_median = median_ms(dbg_times);
        let rel_median = median_ms(rel_times);
        assert!(
            rel_median < dbg_median,
            "{name}: release median {rel_median:.2}ms must beat debug median {dbg_median:.2}ms"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn generate_determinism_source() -> String {
    let mut src = String::new();
    src.push_str("@profile(.native)\nmodule main\n\n");
    for i in 0..16 {
        let _ = writeln!(
            src,
            "func leaf{i}(x: i32): i32 => (x *% {} +% {}) ^ (x >> 3)\n",
            i * 2 + 3,
            i + 1
        );
    }
    for i in 0..64 {
        let _ = writeln!(
            src,
            "func work{i}(x: i32): i32 {{\n    if x > {} {{\n        return (x *% {} +% {}) ^ (x >> 2)\n    }} else {{\n        return (x +% {}) *% {}\n    }}\n}}",
            i % 7,
            i % 11 + 3,
            i + 5,
            i + 1,
            i % 5 + 7
        );
    }
    src.push_str("export func main(): i32 ! Alloc {\n    let total: i32 = 0\n");
    for i in 0..16 {
        let _ = writeln!(src, "    total = total +% leaf{i}({})", i + 1);
    }
    for i in 0..64 {
        let _ = writeln!(src, "    total = total +% work{i}({i})");
    }
    src.push_str(
        "    const lit = if true { 5 } else { 9 }\n    total = total +% lit\n    let xs: i32[4] = [1, 2, 3, 4]\n    for k in 0..4 { total = total +% xs[k] }\n    return total\n}\n",
    );
    src
}

#[test]
fn parallel_kir_emit_and_release_determinism_sha_match() {
    let dir = stage_root("determinism");
    let src = dir.join("det.kr");
    write(&src, &generate_determinism_source());
    let src_s = src.to_string_lossy().into_owned();
    let foreign_cwd = std::env::temp_dir();

    let mut debug_sha: Option<String> = None;
    for (tag, jobs, cwd) in [
        ("j1", Some("1"), dir.as_path()),
        ("j4", Some("4"), dir.as_path()),
        ("auto", None, dir.as_path()),
        ("foreign", None, foreign_cwd.as_path()),
    ] {
        let kbc = dir.join(format!("det_dbg_{tag}.kbc"));
        let kbc_s = kbc.to_string_lossy().into_owned();
        let (code, out, err) = run_worker_env(&["emit", &src_s, "-o", &kbc_s], cwd, false, jobs);
        assert_eq!(code, 0, "debug emit {tag} failed: {out} {err}");
        let digest = sha256_hex(&std::fs::read(&kbc).unwrap());
        if let Some(first) = &debug_sha {
            assert_eq!(first, &digest, "debug emit SHA differs for variant {tag}");
        } else {
            debug_sha = Some(digest);
        }
    }

    let mut release_sha: Option<String> = None;
    for (tag, jobs) in [("j1", Some("1")), ("j4", Some("4")), ("auto", None)] {
        let kbc = dir.join(format!("det_rel_{tag}.kbc"));
        let kbc_s = kbc.to_string_lossy().into_owned();
        let (code, out, err) = run_worker_env(&["emit", &src_s, "-o", &kbc_s], &dir, true, jobs);
        assert_eq!(code, 0, "release emit {tag} failed: {out} {err}");
        let bytes = std::fs::read(&kbc).unwrap();
        let digest = sha256_hex(&bytes);
        if let Some(first) = &release_sha {
            assert_eq!(first, &digest, "release emit SHA differs for variant {tag}");
        } else {
            release_sha = Some(digest);
        }
        if tag == "auto" {
            let omega = decode_verified(&bytes);
            assert!(omega.lambdas.len() >= 64, "parallel opt path not engaged");
        }
    }
    let debug_sha = debug_sha.unwrap();
    let release_sha = release_sha.unwrap();
    assert_ne!(
        debug_sha, release_sha,
        "release passes must change the emitted KBC"
    );

    let dbg_bytes = std::fs::read(dir.join("det_dbg_auto.kbc")).unwrap();
    let rel_bytes = std::fs::read(dir.join("det_rel_auto.kbc")).unwrap();
    let dbg = decode_verified(&dbg_bytes);
    let rel = decode_verified(&rel_bytes);
    assert!(
        rel.nodes.len() < dbg.nodes.len(),
        "release determinism program must shrink nodes"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
