#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 45 (v0.1.0 seal): stdlib + CLI proof — canonical trap
//! path determinism, Stage-1 default `kor run` with `--stage0`
//! preserved, std.fs lifecycle in a tempdir, and `kor new`
//! binary/library scaffolding end to end.
//!
//! Projects are staged under `target/` (in-repo) because the kor1
//! worker resolves the stdlib workspace by walking up from the
//! entry file.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let tag = format!("kor-e2e-v010-{}", std::process::id());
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

fn stage1_env(cmd: &mut Command) {
    cmd.env("KOR1_BIN", build_kor1_stage1().as_os_str())
        .env("KOR1_NO_CACHE", "1")
        .env("KOR_NO_OBJ_CACHE", "1");
}

fn stage_dir(name: &str) -> PathBuf {
    let dir = kor1_root()
        .join("target")
        .join(format!("kor-e2e-v010-{name}-{}", std::process::id()));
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

fn run_output(cmd: &mut Command) -> (bool, String) {
    let out = cmd.stdin(Stdio::null()).output().expect("spawn command");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

const TRAP_PROGRAM: &str = r#"module main

func compute(): i32 {
    let x: i32 = 20 + 22
    return x
}

func main(): i32 uses { Alloc.Heap } {
    assert(compute() == 43)
    return 0
}
"#;

#[test]
fn trap_path_canonical_invocation_determinism() {
    let worker = build_kor1_stage1();
    let proj = stage_dir("trap");
    let src = proj.join("src/main.kr");
    write(&src, TRAP_PROGRAM);
    // Canonical trap paths are relative to the workspace root, so
    // the determinism lock stages a real workspace (kor.ws).
    write(
        &proj.join("kor.ws"),
        "workspace \"trapproj\" {\n    layer app {\n        modules = [\"main\"]\n        allow = [\"sys\", \"std\"]\n    }\n}\n",
    );
    let rel_kbc = proj.join("rel.kbc");
    let abs_kbc = proj.join("abs.kbc");

    let mut rel_cmd = Command::new(worker.as_os_str());
    rel_cmd
        .current_dir(&proj)
        .arg("emit")
        .arg("src/main.kr")
        .arg("-o")
        .arg(&rel_kbc)
        .env("KOR1_NO_CACHE", "1");
    let (ok, text) = run_output(&mut rel_cmd);
    assert!(ok, "relative emit failed: {text}");

    let mut abs_cmd = Command::new(worker.as_os_str());
    abs_cmd
        .current_dir(kor1_root())
        .arg("emit")
        .arg(&src)
        .arg("-o")
        .arg(&abs_kbc)
        .env("KOR1_NO_CACHE", "1");
    let (ok, text) = run_output(&mut abs_cmd);
    assert!(ok, "absolute emit failed: {text}");

    let rel_bytes = std::fs::read(&rel_kbc).unwrap();
    let abs_bytes = std::fs::read(&abs_kbc).unwrap();
    assert_eq!(
        rel_bytes.len(),
        abs_bytes.len(),
        "relative/absolute KBC3 sizes differ"
    );
    assert!(
        rel_bytes == abs_bytes,
        "relative vs absolute emit bytes differ (trap path not canonical)"
    );

    let exe = proj.join("trap.exe");
    let mut build = Command::new(kor());
    build
        .arg("ir")
        .arg("build")
        .arg(&rel_kbc)
        .arg("-o")
        .arg(&exe)
        .env("KOR_NO_OBJ_CACHE", "1");
    let (ok, text) = run_output(&mut build);
    assert!(ok, "ir build failed: {text}");

    let mut run = Command::new(&exe);
    run.current_dir(&proj);
    let (ok, text) = run_output(&mut run);
    assert!(!ok, "trap program must exit non-zero");
    assert!(
        text.contains("src/main.kr"),
        "trap output must carry the canonical POSIX relative path, got: {text}"
    );
    assert!(
        !text.contains("main.kr:") || !text.contains('\\'),
        "trap output must not contain backslash paths, got: {text}"
    );
    let _ = std::fs::remove_dir_all(&proj);
}

const STAGE1_ONLY_PROGRAM: &str = r#"module main

import std.path { normalize }
import sys.rt { println }

func main(): i32 uses { Alloc.Heap, Io.Console } {
    let n = normalize("a/b/../c")
    println(n.asStr())
    return 0
}
"#;

#[test]
fn kor_run_defaults_to_stage1_and_stage0_flag_preserved() {
    let _ = build_kor1_stage1();
    let proj = stage_dir("stage1default");
    let src = proj.join("main.kr");
    write(&src, STAGE1_ONLY_PROGRAM);

    let mut default_cmd = Command::new(kor());
    default_cmd.arg("run").arg(&src);
    stage1_env(&mut default_cmd);
    let (ok, text) = run_output(&mut default_cmd);
    assert!(ok, "default `kor run` (Stage-1) failed: {text}");
    assert!(
        text.contains("a/c"),
        "expected normalized output, got: {text}"
    );

    let mut stage0_cmd = Command::new(kor());
    stage0_cmd.arg("run").arg("--stage0").arg(&src);
    stage1_env(&mut stage0_cmd);
    let (ok, text) = run_output(&mut stage0_cmd);
    assert!(
        !ok,
        "Stage-0 must reject the Stage-1-only std.path program, got: {text}"
    );
    let _ = std::fs::remove_dir_all(&proj);
}

const FS_LIFECYCLE_PROGRAM: &str = r#"module main

import std.fs { exists, readText, writeText, writeAtomic, mkdirAll, removeFile, rename, listDir, FsErr }
import std.list { List }
import std.string { String }

func codeOf(e: FsErr): i32 {
    let c: i32 = 4
    switch e {
        .NotFound => {
            c = 1
        }
        .PermissionDenied => {
            c = 2
        }
        .AlreadyExists => {
            c = 3
        }
        .IoFailure => {
            c = 4
        }
    }
    return c
}

func tryReadText(path: str, inout out: String): i32 uses { Alloc.Heap, Fs.Read, Fs.Write } {
    let code: i32 = 0
    out = readText(path) catch (e) => {
        code = codeOf(e)
        String.new()
    }
    return code
}

func tryListDir(path: str, inout out: List<String>): i32 uses { Alloc.Heap, Fs.Read, Fs.Write } {
    let code: i32 = 0
    out = listDir(path) catch (e) => {
        code = codeOf(e)
        List<String>.new()
    }
    return code
}

func hasName(inout names: List<String>, want: str): bool {
    for i in 0..names.len() {
        if names.asSlice()[i].asStr() == want {
            return true
        }
    }
    return false
}

func main(): i32 uses { Alloc.Heap, Fs.Read, Fs.Write } {
    let mrc = mkdirAll("work/sub")
    if mrc != 0 {
        return -1
    }
    let wrc = writeAtomic("work/sub/a.txt", "alpha")
    if wrc != 0 {
        return -2
    }
    let wrc2 = writeText("work/sub/b.txt", "beta")
    if wrc2 != 0 {
        return -3
    }
    let names = List<String>.new()
    let lrc = tryListDir("work/sub", inout names)
    if lrc != 0 {
        return -4
    }
    if names.len() != 2 {
        return -5
    }
    if !hasName(inout names, "a.txt") {
        return -6
    }
    if !hasName(inout names, "b.txt") {
        return -7
    }
    let rrc = rename("work/sub/a.txt", "work/sub/c.txt")
    if rrc != 0 {
        return -8
    }
    if exists("work/sub/a.txt") {
        return -9
    }
    if !exists("work/sub/c.txt") {
        return -10
    }
    let back = String.new()
    let readRc = tryReadText("work/sub/c.txt", inout back)
    if readRc != 0 {
        return -11
    }
    if back.asStr() != "alpha" {
        return -12
    }
    let rm1 = removeFile("work/sub/c.txt")
    if rm1 != 0 {
        return -13
    }
    let rm2 = removeFile("work/sub/b.txt")
    if rm2 != 0 {
        return -14
    }
    if exists("work/sub/c.txt") {
        return -15
    }
    return 42
}
"#;

#[test]
fn std_fs_full_lifecycle_in_tempdir() {
    let worker = build_kor1_stage1();
    let proj = stage_dir("fslife");
    let src = proj.join("main.kr");
    write(&src, FS_LIFECYCLE_PROGRAM);
    let kbc = proj.join("life.kbc");

    let mut emit = Command::new(worker.as_os_str());
    emit.current_dir(&proj)
        .arg("emit")
        .arg(&src)
        .arg("-o")
        .arg(&kbc)
        .env("KOR1_NO_CACHE", "1");
    let (ok, text) = run_output(&mut emit);
    assert!(ok, "lifecycle emit failed: {text}");

    let exe = proj.join("life.exe");
    let mut build = Command::new(kor());
    build
        .arg("ir")
        .arg("build")
        .arg(&kbc)
        .arg("-o")
        .arg(&exe)
        .env("KOR_NO_OBJ_CACHE", "1");
    let (ok, text) = run_output(&mut build);
    assert!(ok, "lifecycle ir build failed: {text}");

    let mut run = Command::new(&exe);
    run.current_dir(&proj);
    let out = run.output().unwrap();
    let code = out.status.code().unwrap_or(-1);
    assert_eq!(
        code,
        42,
        "lifecycle program failed with {code}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&proj);
}

#[test]
fn kor_new_binary_project_checks_tests_and_runs() {
    let _ = build_kor1_stage1();
    let parent = stage_dir("newbin");
    let mut new_cmd = Command::new(kor());
    new_cmd.current_dir(&parent).arg("new").arg("helloapp");
    stage1_env(&mut new_cmd);
    let (ok, text) = run_output(&mut new_cmd);
    assert!(ok, "`kor new` failed: {text}");

    let main_kr = parent.join("helloapp/src/main.kr");
    assert!(main_kr.is_file(), "src/main.kr was not scaffolded");
    assert!(parent.join("helloapp/kor.pkg").is_file(), "kor.pkg missing");
    assert!(
        parent.join("helloapp/README.md").is_file(),
        "README.md missing"
    );

    let mut check = Command::new(kor());
    check.arg("check").arg(&main_kr);
    stage1_env(&mut check);
    let (ok, text) = run_output(&mut check);
    assert!(ok, "`kor check` on scaffolded project failed: {text}");

    let mut test = Command::new(kor());
    test.arg("test").arg(&main_kr);
    stage1_env(&mut test);
    let (ok, text) = run_output(&mut test);
    assert!(ok, "`kor test` on scaffolded project failed: {text}");
    assert!(
        text.contains("1 passed"),
        "expected 1 passed test, got: {text}"
    );

    let mut run = Command::new(kor());
    run.arg("run").arg(&main_kr);
    stage1_env(&mut run);
    let (ok, text) = run_output(&mut run);
    assert!(ok, "`kor run` on scaffolded project failed: {text}");
    assert!(
        text.contains("hello from helloapp"),
        "unexpected run output: {text}"
    );

    let mut again = Command::new(kor());
    again.current_dir(&parent).arg("new").arg("helloapp");
    stage1_env(&mut again);
    let (ok, text) = run_output(&mut again);
    assert!(!ok, "`kor new` into a non-empty dir must fail, got: {text}");

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn kor_new_lib_project_binds_and_builds_shared() {
    let _ = build_kor1_stage1();
    let parent = stage_dir("newlib");
    let mut new_cmd = Command::new(kor());
    new_cmd
        .current_dir(&parent)
        .arg("new")
        .arg("--lib")
        .arg("mylib");
    stage1_env(&mut new_cmd);
    let (ok, text) = run_output(&mut new_cmd);
    assert!(ok, "`kor new --lib` failed: {text}");

    let lib_kr = parent.join("mylib/src/lib.kr");
    assert!(lib_kr.is_file(), "src/lib.kr was not scaffolded");

    let header = parent.join("mylib/bindings.h");
    let mut bind = Command::new(kor());
    bind.arg("bind").arg(&lib_kr).arg("--c").arg(&header);
    stage1_env(&mut bind);
    let (ok, text) = run_output(&mut bind);
    assert!(ok, "`kor bind --c` failed: {text}");
    let header_text = std::fs::read_to_string(&header).unwrap();
    assert!(
        header_text.contains("answer"),
        "generated C header must declare the `answer` export, got: {header_text}"
    );

    let dll = parent.join("mylib/mylib.dll");
    let mut build = Command::new(kor());
    build
        .arg("build")
        .arg(&lib_kr)
        .arg("-o")
        .arg(&dll)
        .arg("--shared");
    stage1_env(&mut build);
    let (ok, text) = run_output(&mut build);
    assert!(ok, "`kor build --shared` failed: {text}");
    let meta = std::fs::metadata(&dll).unwrap();
    assert!(meta.len() > 0, "shared library must be non-empty");

    let _ = std::fs::remove_dir_all(&parent);
}
