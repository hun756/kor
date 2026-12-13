#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 39: build-engine end-to-end tests — CGU object cache
//! incremental hits, interface-change invalidation, zero-link JIT
//! parity, and the `KOR1_TIMING` phase profiler contract.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn project_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kor-e2e-cgu-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("geo")).unwrap();
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::write(
        dir.join("kor.ws"),
        "workspace \"cguproj\" {\n    layer geo {\n        modules = [\"geo.shapes\"]\n        allow = []\n    }\n    layer app {\n        modules = [\"app.math\", \"app.text\", \"app.main\"]\n        allow = [\"geo\"]\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("geo/shapes.kr"),
        "@profile(.native)\nmodule geo.shapes\n\nexport struct Vec2 {\n    export x: i32\n    export y: i32\n}\n\nexport enum Shape: u8 {\n    Empty,\n    Circle(i32),\n    Rect(Vec2, i32)\n}\n\nexport func area2(s: Shape): i32 {\n    return switch s {\n        .Empty => 1\n        .Circle(r) => r * r * 3\n        .Rect(v, k) => (v.x + v.y) * k\n    }\n}\n\nexport func vecSum(v: Vec2): i32 => v.x + v.y\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("app/math.kr"),
        "@profile(.native)\nmodule app.math\n\nimport geo.shapes { Vec2, vecSum }\n\nexport func magic(): i32 => 41\n\nexport func clampVec(v: Vec2): i32 => vecSum(v) + magic()\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("app/text.kr"),
        "@profile(.native)\nmodule app.text\n\nexport func tagOf(n: i32): i32 {\n    switch n {\n        1 => 1,\n        2 => 2,\n        _ => 0\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.kr"),
        "@profile(.native)\nmodule app.main\n\nimport geo.shapes { Shape, area2 }\nimport app.math { magic }\nimport app.text { tagOf }\n\nexport func main(): i32 {\n    let a = area2(Shape.Empty)\n    let b = magic()\n    let c = tagOf(2)\n    return a + b + c - 2\n}\n",
    )
    .unwrap();
    dir
}

fn run_kor(args: &[&str], cwd: &Path, timing: bool) -> std::process::Output {
    let mut cmd = Command::new(kor());
    cmd.args(args).current_dir(cwd);
    cmd.env_remove("KOR_NO_OBJ_CACHE");
    cmd.env_remove("KOR1_TIMING");
    cmd.env_remove("KOR1_NO_CACHE");
    if timing {
        cmd.env("KOR_TIMING", "1");
    }
    cmd.output().unwrap()
}

fn parse_cgu(stderr: &[u8]) -> Option<(i64, i64, i64, i64, String)> {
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
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().find(|l| l.contains("[kor-cgu]"))?;
    let linker = line
        .split("linker=")
        .nth(1)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    Some((
        get(line, "total"),
        get(line, "hits"),
        get(line, "compiled"),
        get(line, "link_ms"),
        linker,
    ))
}

#[test]
fn cgu_incremental_body_edit_cache_hit() {
    let dir = project_dir("body-edit");
    let exe = dir.join("app.exe");
    let cold = run_kor(
        &["build", "main.kr", "-o", exe.to_str().unwrap()],
        &dir,
        true,
    );
    assert!(cold.status.success(), "{cold:?}");
    let (total, hits, compiled, _, _) = parse_cgu(&cold.stderr).expect("[kor-cgu] line");
    assert!(total >= 4, "cold: total={total}");
    assert_eq!(hits, 0, "cold: hits={hits}");
    assert!(compiled >= 4, "cold: compiled={compiled}");
    let run1 = Command::new(&exe).output().unwrap();
    assert_eq!(run1.status.code(), Some(42), "cold exe: {run1:?}");

    // Body-only edit: magic() 41 -> 42 (signature unchanged).
    let math = dir.join("app/math.kr");
    let src = std::fs::read_to_string(&math).unwrap();
    std::fs::write(&math, src.replace("=> 41", "=> 42")).unwrap();

    let warm = run_kor(
        &["build", "main.kr", "-o", exe.to_str().unwrap()],
        &dir,
        true,
    );
    assert!(warm.status.success(), "{warm:?}");
    let (total2, hits2, compiled2, _, _) = parse_cgu(&warm.stderr).expect("[kor-cgu] line");
    assert_eq!(total2, total, "warm total differs");
    assert!(hits2 >= 3, "warm: hits={hits2} compiled={compiled2}");
    assert!(compiled2 <= 2, "warm: compiled={compiled2}");
    let run2 = Command::new(&exe).output().unwrap();
    assert_eq!(run2.status.code(), Some(43), "warm exe: {run2:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cgu_interface_change_invalidates_dependents() {
    let dir = project_dir("iface-change");
    let exe = dir.join("app.exe");
    let cold = run_kor(
        &["build", "main.kr", "-o", exe.to_str().unwrap()],
        &dir,
        true,
    );
    assert!(cold.status.success(), "{cold:?}");
    let run1 = Command::new(&exe).output().unwrap();
    assert_eq!(run1.status.code(), Some(42), "cold exe: {run1:?}");

    // Interface change: swap enum variant order in the shared
    // geo.shapes interface (tag assignments change underneath;
    // dependents stay source-valid by name).
    let shapes = dir.join("geo/shapes.kr");
    let src = std::fs::read_to_string(&shapes).unwrap();
    let swapped = src.replace(
        "    Empty,\n    Circle(i32),\n    Rect(Vec2, i32)",
        "    Empty,\n    Rect(Vec2, i32),\n    Circle(i32)",
    );
    assert_ne!(swapped, src);
    std::fs::write(&shapes, swapped).unwrap();

    let warm = run_kor(
        &["build", "main.kr", "-o", exe.to_str().unwrap()],
        &dir,
        true,
    );
    assert!(warm.status.success(), "{warm:?}");
    let (_, _, compiled2, _, _) = parse_cgu(&warm.stderr).expect("[kor-cgu] line");
    assert!(
        compiled2 >= 2,
        "interface change must recompile dependents: compiled={compiled2}"
    );
    let run2 = Command::new(&exe).output().unwrap();
    assert_eq!(run2.status.code(), Some(42), "warm exe: {run2:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kor_run_zero_link_jit_matches_aot() {
    let dir = project_dir("jit-parity");
    let jit = run_kor(&["run", "main.kr"], &dir, true);
    assert!(jit.status.success(), "{jit:?}");
    let jit_out = String::from_utf8_lossy(&jit.stdout).to_string();
    let jit_err = String::from_utf8_lossy(&jit.stderr).to_string();
    assert!(jit_out.contains("result = 42"), "jit stdout: {jit_out}");
    assert!(jit_err.contains("link_ms=0"), "jit stderr: {jit_err}");
    assert!(jit_err.contains("linker=jit"), "jit stderr: {jit_err}");

    let aot = run_kor(&["run", "--aot", "main.kr"], &dir, true);
    assert!(aot.status.success(), "{aot:?}");
    let aot_out = String::from_utf8_lossy(&aot.stdout).to_string();
    let aot_err = String::from_utf8_lossy(&aot.stderr).to_string();
    assert_eq!(jit_out, aot_out, "stdout parity");
    assert_eq!(jit.status.code(), aot.status.code(), "exit parity");
    assert!(aot_err.contains("[kor-cgu]"), "aot stderr: {aot_err}");
    assert!(aot_err.contains("linker="), "aot stderr: {aot_err}");
    let _ = std::fs::remove_dir_all(&dir);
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

fn build_kor1_stage1(label: &str) -> PathBuf {
    ensure_capi_staticlib();
    let root = kor1_root();
    let exe =
        std::env::temp_dir().join(format!("kor-e2e-timing-{}-{label}.exe", std::process::id()));
    let s1 = std::env::temp_dir().join(format!(
        "kor-e2e-timing-{}-{label}-seed.exe",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&s1);
    let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).unwrap();
    let seed_dir = std::env::temp_dir().join(format!(
        "kor-e2e-timing-{}-seed-{label}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&seed_dir);
    std::fs::create_dir_all(&seed_dir).unwrap();
    let seed_kbc = seed_dir.join("seed.kbc");
    std::fs::write(&seed_kbc, &raw).unwrap();
    let build_s1 = Command::new(kor())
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

#[test]
fn kor1_timing_flag_quiet_by_default() {
    let exe = build_kor1_stage1("quiet");
    let root = kor1_root();
    let out_kbc = std::env::temp_dir().join(format!("kor-e2e-timing-{}.kbc", std::process::id()));

    let off = Command::new(&exe)
        .current_dir(&root)
        .arg("emit")
        .arg("kor1/main.kr")
        .arg("-o")
        .arg(&out_kbc)
        .env("KOR1_NO_CACHE", "1")
        .env_remove("KOR1_TIMING")
        .output()
        .unwrap();
    assert!(off.status.success(), "{off:?}");
    let off_err = String::from_utf8_lossy(&off.stderr);
    assert!(
        !off_err.contains("[kor1-timing]"),
        "timing must be quiet by default: {off_err}"
    );

    let on = Command::new(&exe)
        .current_dir(&root)
        .arg("emit")
        .arg("kor1/main.kr")
        .arg("-o")
        .arg(&out_kbc)
        .env("KOR1_NO_CACHE", "1")
        .env("KOR1_TIMING", "1")
        .output()
        .unwrap();
    assert!(on.status.success(), "{on:?}");
    let on_err = String::from_utf8_lossy(&on.stderr);
    assert!(
        on_err.contains("[kor1-timing]"),
        "timing line missing: {on_err}"
    );
    for phase in [
        "load_lex_parse",
        "hir_ingest",
        "sema",
        "kir_emit",
        "opt",
        "encode",
        "total",
    ] {
        assert!(on_err.contains(phase), "phase {phase} missing: {on_err}");
    }
    let _ = std::fs::remove_file(&out_kbc);
    let _ = std::fs::remove_file(&exe);
}
