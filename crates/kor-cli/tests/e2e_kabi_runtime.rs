#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 43 (RFC-0010 S2.5.2): live native-library proof. The kor1
//! worker synthesizes `__kabi_export__` thunks (`kor1 emit --lib`),
//! `kor ir build --shared/--static` links a real DLL / static archive,
//! and a real rustc-compiled driver (driven by the generated Rust
//! bindings) calls across the boundary: abi hash, KorStr, struct
//! make/inout, handle create/add/destroy, fallible ok/error.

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
        let tag = format!("kor-e2e-kabi-runtime-{}", std::process::id());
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

const SAMPLE_LIB: &str = r#"@profile(.native)
module samplelib

@kabi
export enum EngineErr: u8 {
    None,
    DivZero,
    Overflow
}

@kabi
export enum RayErr: u8 {
    Bad,
    Miss
}

@kabi
export struct RayHit {
    export t: f64
    export n: i32
}

@kabi
export class Counter {
    v: i64
    w: i64

    export init(v: i64, w: i64) {
        this.v = v
        this.w = w
    }

    export inout func add(by: i64): i64 {
        this.v += by
        return this.v
    }

    destroy {
    }
}

@kabi
export func hit_count(s: str): u64 => s.len.toU64()

@kabi
export func hit_make(id: i32, t: f64): RayHit => RayHit { t: t, n: id }

@kabi
export func hit_bump(inout h: RayHit, by: i32) {
    h.n += by
}

@kabi
export func counter_new(initV: i64, initW: i64): Counter => Counter(initV, initW)

@kabi
export func counter_add(inout c: Counter, by: i64): i64 => c.add(by)

@kabi
export func div_maybe(a: i64, b: i64, inout acc: i64): i32 ! RayErr {
    if b == 0 {
        throw RayErr.Miss
    }
    acc = a / b
    return 0
}

@kabi
export func checked_div(a: i64, b: i64): i64 ! EngineErr {
    if b == 0 {
        throw EngineErr.DivZero
    }
    return a / b
}

@kabi
export func bump_scalar(inout x: i32, by: i32): i32 {
    x += by
    return x
}

@kabi
export class Token2 {
    handle: u64
    doubled: u64

    export init(seed: u64) {
        this.handle = seed
        this.doubled = seed * 2
    }

    export func peek(): u64 => this.doubled

    destroy {
    }
}

@kabi
export func token2_new(seed: u64): Token2 => Token2(seed)

@kabi
export func token2_peek(t: Token2): u64 => t.peek()
"#;

const DRIVER_MAIN: &str = r#"
fn main() {
    let mut failures = 0;
    unsafe {
        let h = kor_abi_hash();
        if h != KOR_ABI_HASH {
            println!("FAIL abi_hash {h:#x} != {KOR_ABI_HASH:#x}");
            failures += 1;
        } else {
            println!("ok abi_hash");
        }
        let ks = KorStr::from_str("hello");
        let n = hit_count(ks);
        if n != 5 {
            println!("FAIL hit_count {n}");
            failures += 1;
        } else {
            println!("ok hit_count");
        }
        let mut hit = RayHit { t: 0.0, n: 0 };
        hit_make(7, 2.5, &mut hit);
        if hit.n != 7 || hit.t != 2.5 {
            println!("FAIL hit_make n={} t={}", hit.n, hit.t);
            failures += 1;
        } else {
            println!("ok hit_make");
        }
        hit_bump(&mut hit, 3);
        if hit.n != 10 {
            println!("FAIL hit_bump n={}", hit.n);
            failures += 1;
        } else {
            println!("ok hit_bump");
        }
        let raw = counter_new(40, 2);
        if raw.is_null() {
            println!("FAIL counter_new null");
            failures += 1;
        } else {
            let c = Counter::from_raw(raw);
            let v = counter_add(c.as_raw(), 2);
            if v != 42 {
                println!("FAIL counter_add {v}");
                failures += 1;
            } else {
                println!("ok counter_new/add");
            }
            drop(c);
        }
        // Sprint 44: scalar inout writeback + fallible out_result.
        let mut acc: i64 = 0;
        let mut res: i32 = -1;
        let mut err: i32 = -7;
        let st = div_maybe(84, 2, &mut acc, &mut res, &mut err);
        if st != 0 || acc != 42 || res != 0 {
            println!("FAIL div_maybe ok st={st} acc={acc} res={res} err={err}");
            failures += 1;
        } else {
            println!("ok div_maybe ok");
        }
        err = -7;
        let st = div_maybe(1, 0, &mut acc, &mut res, &mut err);
        if st == 0 || err != 1 {
            println!("FAIL div_maybe err st={st} err={err}");
            failures += 1;
        } else {
            println!("ok div_maybe err");
        }
        let mut outv: i64 = 0;
        let mut err3: i32 = -7;
        let st = checked_div(84, 2, &mut outv, &mut err3);
        if st != 0 || outv != 42 {
            println!("FAIL checked_div ok st={st} out={outv} err={err3}");
            failures += 1;
        } else {
            println!("ok checked_div ok");
        }
        err3 = -7;
        let st = checked_div(10, 0, &mut outv, &mut err3);
        if st == 0 || err3 != 1 {
            println!("FAIL checked_div err st={st} err={err3}");
            failures += 1;
        } else {
            println!("ok checked_div err");
        }
        let mut v: i32 = 10;
        let bumped = bump_scalar(&mut v, 32);
        if bumped != 42 || v != 42 {
            println!("FAIL bump_scalar r={bumped} v={v}");
            failures += 1;
        } else {
            println!("ok bump_scalar");
        }
        let traw = token2_new(21);
        if traw.is_null() {
            println!("FAIL token2_new null");
            failures += 1;
        } else {
            let t = Token2::from_raw(traw);
            let pk = token2_peek(t.as_raw());
            if pk != 42 {
                println!("FAIL token2_peek {pk}");
                failures += 1;
            } else {
                println!("ok token2 custom init");
            }
            drop(t);
        }
    }
    if failures > 0 {
        println!("FAILURES {failures}");
        std::process::exit(1);
    }
    println!("ALL_OK");
}
"#;

const C_DRIVER: &str = r#"#include "sample.h"
#include <stdio.h>

int main(void) {
    int fails = 0;
    if (kor_abi_hash() != KOR_ABI_HASH) {
        printf("FAIL abi_hash\n");
        fails += 1;
    } else {
        printf("ok abi_hash\n");
    }
    KorStr ks;
    ks.ptr = (const uint8_t *)"hello";
    ks.len = 5;
    if (hit_count(ks) != 5) {
        printf("FAIL hit_count\n");
        fails += 1;
    } else {
        printf("ok hit_count\n");
    }
    RayHit h;
    h.t = 0.0;
    h.n = 0;
    hit_make(7, 2.5, &h);
    if (h.n != 7 || h.t != 2.5) {
        printf("FAIL hit_make\n");
        fails += 1;
    } else {
        printf("ok hit_make\n");
    }
    hit_bump(&h, 3);
    if (h.n != 10) {
        printf("FAIL hit_bump\n");
        fails += 1;
    } else {
        printf("ok hit_bump\n");
    }
    Counter *c = counter_new(40, 2);
    if (c == 0) {
        printf("FAIL counter_new null\n");
        fails += 1;
    } else {
        int64_t v = counter_add(c, 2);
        if (v != 42) {
            printf("FAIL counter_add\n");
            fails += 1;
        } else {
            printf("ok counter_new/add\n");
        }
        Counter_destroy(c);
    }
    int64_t acc = 0;
    int32_t res = -1;
    int32_t err = -7;
    int st = div_maybe(84, 2, &acc, &res, &err);
    if (st != 0 || acc != 42 || res != 0) {
        printf("FAIL div_maybe ok st=%d acc=%lld res=%d err=%d\n", st, (long long)acc, res, err);
        fails += 1;
    } else {
        printf("ok div_maybe ok\n");
    }
    err = -7;
    st = div_maybe(1, 0, &acc, &res, &err);
    if (st == 0 || err != 1) {
        printf("FAIL div_maybe err st=%d err=%d\n", st, err);
        fails += 1;
    } else {
        printf("ok div_maybe err\n");
    }
    int64_t outv = 0;
    int32_t err3 = -7;
    st = checked_div(84, 2, &outv, &err3);
    if (st != 0 || outv != 42) {
        printf("FAIL checked_div ok st=%d out=%lld err=%d\n", st, (long long)outv, err3);
        fails += 1;
    } else {
        printf("ok checked_div ok\n");
    }
    err3 = -7;
    st = checked_div(10, 0, &outv, &err3);
    if (st == 0 || err3 != 1) {
        printf("FAIL checked_div err st=%d err=%d\n", st, err3);
        fails += 1;
    } else {
        printf("ok checked_div err\n");
    }
    int32_t bv = 10;
    int32_t bumped = bump_scalar(&bv, 32);
    if (bumped != 42 || bv != 42) {
        printf("FAIL bump_scalar r=%d v=%d\n", bumped, bv);
        fails += 1;
    } else {
        printf("ok bump_scalar\n");
    }
    Token2 *t = token2_new(21);
    if (t == 0) {
        printf("FAIL token2_new null\n");
        fails += 1;
    } else {
        uint64_t pk = token2_peek(t);
        if (pk != 42) {
            printf("FAIL token2_peek\n");
            fails += 1;
        } else {
            printf("ok token2 custom init\n");
        }
        Token2_destroy(t);
    }
    if (fails != 0) {
        printf("FAILURES %d\n", fails);
        return 1;
    }
    printf("ALL_OK\n");
    return 0;
}
"#;

fn sample_project(label: &str) -> (PathBuf, PathBuf) {
    let dir = kor1_root().join(format!(
        "target/e2e-kabi-runtime-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("sample.kr");
    std::fs::write(&entry, SAMPLE_LIB).unwrap();
    (dir, entry)
}

fn run_output(cmd: &mut Command) -> (i32, String, String) {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn kor1_cmd(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let worker = build_kor1_stage1().clone();
    let mut cmd = Command::new(&worker);
    cmd.args(args).current_dir(cwd).env("KOR1_NO_CACHE", "1");
    run_output(&mut cmd)
}

fn kor_cmd(args: &[&str], cwd: &Path) -> (i32, String, String) {
    let mut cmd = Command::new(kor());
    cmd.args(args).current_dir(cwd).env("KOR1_NO_CACHE", "1");
    run_output(&mut cmd)
}

/// emit --lib + bind for one sample project; returns (dir, kbc).
fn emit_lib_project(dir: &Path, entry: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let kbc = dir.join("sample.kbc");
    let (code, out, err) = kor1_cmd(
        &[
            "emit",
            "--lib",
            entry.to_str().unwrap(),
            "-o",
            kbc.to_str().unwrap(),
        ],
        dir,
    );
    assert_eq!(code, 0, "kor1 emit --lib failed: {out} {err}");
    assert!(kbc.is_file(), "kbc not written");
    let bindings_rs = dir.join("sample.rs");
    let header_h = dir.join("sample.h");
    let (code, out, err) = kor1_cmd(
        &[
            "bind",
            entry.to_str().unwrap(),
            "--abi-out",
            dir.join("sample.kabi.json").to_str().unwrap(),
            "--c",
            header_h.to_str().unwrap(),
            "--rust",
            bindings_rs.to_str().unwrap(),
        ],
        dir,
    );
    assert_eq!(code, 0, "kor1 bind failed: {out} {err}");
    (dir.to_path_buf(), kbc, bindings_rs)
}

fn shared_lib_path(dir: &Path, stem: &str) -> PathBuf {
    if cfg!(target_os = "windows") {
        dir.join(format!("{stem}.dll"))
    } else if cfg!(target_os = "macos") {
        dir.join(format!("lib{stem}.dylib"))
    } else {
        dir.join(format!("lib{stem}.so"))
    }
}

fn static_lib_path(dir: &Path, stem: &str) -> PathBuf {
    if cfg!(target_os = "windows") {
        dir.join(format!("{stem}.lib"))
    } else {
        dir.join(format!("lib{stem}.a"))
    }
}

fn with_lib_search_path(command: &mut Command, dir: &Path) {
    if cfg!(target_os = "windows") {
        return;
    }
    let key = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = std::env::var_os(key) {
        paths.extend(std::env::split_paths(&existing));
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        command.env(key, joined);
    }
}

fn build_shared(dir: &Path, kbc: &Path, stem: &str) -> PathBuf {
    let dll = shared_lib_path(dir, stem);
    let (code, out, err) = kor_cmd(
        &[
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            dll.to_str().unwrap(),
            "--shared",
        ],
        dir,
    );
    assert_eq!(code, 0, "kor ir build --shared failed: {out} {err}");
    assert!(dll.is_file(), "dll not written");
    assert!(
        out.contains("(13 exports)"),
        "expected 8 exports in output: {out} {err}"
    );
    dll
}

fn build_static(dir: &Path, kbc: &Path, stem: &str) -> PathBuf {
    let lib = static_lib_path(dir, stem);
    let (code, out, err) = kor_cmd(
        &[
            "ir",
            "build",
            kbc.to_str().unwrap(),
            "-o",
            lib.to_str().unwrap(),
            "--static",
        ],
        dir,
    );
    assert_eq!(code, 0, "kor ir build --static failed: {out} {err}");
    assert!(lib.is_file(), "static lib not written");
    assert!(
        out.contains("(13 exports)"),
        "expected 8 exports in output: {out} {err}"
    );
    lib
}

/// Compiles the generated Rust bindings + driver main with real rustc
/// against `link_name` in `link_dir`, runs it, and asserts ALL_OK.
fn run_rust_driver(dir: &Path, bindings_rs: &Path, link_dir: &Path, link_name: &str, tag: &str) {
    let bindings = std::fs::read_to_string(bindings_rs).unwrap();
    let combined = dir.join(format!("driver_{tag}.rs"));
    std::fs::write(&combined, format!("{bindings}\n{DRIVER_MAIN}")).unwrap();
    let exe = dir.join(format!("driver_{tag}.exe"));
    let mut compile = Command::new("rustc");
    compile
        .arg("--edition=2021")
        .arg(&combined)
        .arg("-o")
        .arg(&exe)
        .arg("-L")
        .arg(link_dir)
        .arg(format!("-l{link_name}"))
        .current_dir(dir);
    let (code, _out, err) = run_output(&mut compile);
    assert_eq!(code, 0, "rustc driver compile failed: {err}");
    let mut run = Command::new(&exe);
    run.current_dir(dir);
    with_lib_search_path(&mut run, link_dir);
    let (code, out, err) = run_output(&mut run);
    for needle in [
        "ok abi_hash",
        "ok hit_count",
        "ok hit_make",
        "ok hit_bump",
        "ok counter_new/add",
        "ok div_maybe ok",
        "ok div_maybe err",
        "ok checked_div ok",
        "ok checked_div err",
        "ok bump_scalar",
        "ok token2 custom init",
        "ALL_OK",
    ] {
        assert!(
            out.contains(needle),
            "driver output missing {needle}: {out} {err}"
        );
    }
    assert_eq!(code, 0, "driver exited {code}: {out} {err}");
}

#[test]
fn kabi_shared_dll_rust_live_call_and_abi_hash() {
    let (dir, entry) = sample_project("shared");
    let (_dir, kbc, bindings) = emit_lib_project(&dir, &entry);
    build_shared(&dir, &kbc, "kabisample");
    run_rust_driver(&dir, &bindings, &dir, "kabisample", "shared");
}

#[test]
fn kabi_static_lib_rust_live_call() {
    let (dir, entry) = sample_project("static");
    let (_dir, kbc, bindings) = emit_lib_project(&dir, &entry);
    let static_dir = dir.join("staticlib");
    std::fs::create_dir_all(&static_dir).unwrap();
    build_static(&static_dir, &kbc, "kabisample_static");
    run_rust_driver(&dir, &bindings, &static_dir, "kabisample_static", "static");
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for cand in [format!("{name}.exe"), name.to_string()] {
            let p = dir.join(&cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

#[test]
fn kabi_shared_dll_c_live_call_if_cc_available() {
    // Compiler discovery: $CC, then cc/clang/gcc (unix-style), then cl.
    let mut unix_cc: Option<PathBuf> = std::env::var_os("CC").map(PathBuf::from);
    if unix_cc.is_none() {
        for name in ["cc", "clang", "gcc"] {
            if let Some(p) = find_on_path(name) {
                unix_cc = Some(p);
                break;
            }
        }
    }
    let cl = find_on_path("cl");
    if unix_cc.is_none() && cl.is_none() {
        eprintln!("kabi_shared_dll_c_live_call_if_cc_available: no C compiler found; skipping");
        return;
    }
    let (dir, entry) = sample_project("c");
    let (_dir, kbc, _bindings) = emit_lib_project(&dir, &entry);
    build_shared(&dir, &kbc, "kabisample");
    let header = dir.join("sample.h");
    let src = dir.join("driver_c.c");
    std::fs::write(&src, C_DRIVER).unwrap();
    let exe = dir.join("driver_c.exe");
    let mut cmd = if let Some(cc) = &unix_cc {
        let mut c = Command::new(cc);
        c.arg(&src)
            .arg(format!("-I{}", dir.display()))
            .arg(format!("-L{}", dir.display()))
            .arg("-lkabisample")
            .arg("-o")
            .arg(&exe)
            .current_dir(&dir);
        c
    } else {
        let cl = cl.unwrap();
        let mut c = Command::new(cl);
        c.arg("/nologo")
            .arg(&src)
            .arg(format!("/I{}", dir.display()))
            .arg(dir.join("kabisample.lib"))
            .arg(format!("/Fe:{}", exe.display()))
            .current_dir(&dir);
        c
    };
    let _ = header;
    let (code, out, err) = run_output(&mut cmd);
    assert_eq!(code, 0, "C driver compile failed: {out} {err}");
    let mut run = Command::new(&exe);
    run.current_dir(&dir);
    with_lib_search_path(&mut run, &dir);
    let (code, out, err) = run_output(&mut run);
    assert!(out.contains("ALL_OK"), "C driver output: {out} {err}");
    assert_eq!(code, 0, "C driver exited {code}: {out} {err}");
}

#[test]
fn kabi_library_mode_no_main_required_and_exports_present() {
    // The sample library source has no `main` at all; --lib emit must
    // still succeed and the shared link must report all 8 exports,
    // deterministically across rebuilds.
    let (dir, entry) = sample_project("nomain");
    let (_dir, kbc, _bindings) = emit_lib_project(&dir, &entry);
    let dll_a = build_shared(&dir, &kbc, "kabinomain_a");
    let dll_b = build_shared(&dir, &kbc, "kabinomain_b");
    let bytes_a = std::fs::read(&dll_a).unwrap();
    let bytes_b = std::fs::read(&dll_b).unwrap();
    assert_eq!(
        bytes_a.len(),
        bytes_b.len(),
        "library builds are not byte-stable (sizes differ)"
    );
    // An export-free program is rejected in library mode.
    let bare = dir.join("bare.kr");
    std::fs::write(
        &bare,
        "@profile(.native)\nmodule bare\n\nexport func one(): i32 => 1\n",
    )
    .unwrap();
    let worker = build_kor1_stage1().clone();
    let (code, out, err) = run_output(
        Command::new(&worker)
            .arg("emit")
            .arg("--lib")
            .arg(&bare)
            .arg("-o")
            .arg(dir.join("bare.kbc"))
            .current_dir(&dir)
            .env("KOR1_NO_CACHE", "1"),
    );
    assert_ne!(code, 0, "export-free library emit must fail: {out} {err}");
    assert!(
        format!("{out}{err}").contains("KOR1_EMIT_LIB_NO_EXPORTS"),
        "expected NO_EXPORTS diagnostic: {out} {err}"
    );
    // `kor build --shared` delegates emit to the kor1 worker.
    let via_build = shared_lib_path(&dir, "kabiviabuild");
    let (code, out, err) = run_output(
        Command::new(kor())
            .arg("build")
            .arg(&entry)
            .arg("-o")
            .arg(&via_build)
            .arg("--shared")
            .current_dir(&dir)
            .env("KOR1_BIN", &worker)
            .env("KOR1_NO_CACHE", "1"),
    );
    assert_eq!(code, 0, "kor build --shared failed: {out} {err}");
    assert!(via_build.is_file(), "kor build --shared wrote no dll");
    assert!(
        out.contains("(13 exports)"),
        "expected 8 exports via kor build: {out} {err}"
    );
}
