#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 69 (v0.2.1-alpha.1): real `core.intrinsics` trap and Wasm32
//! linear-memory primitives. The wasm path executes `memory.size 0` and
//! `memory.grow 0` inside Node/V8; the native path proves `trap()` aborts.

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
        assert!(status.success(), "failed to build kor-kir-capi staticlib");
    });
}

/// Builds (once) a Stage-1 kor1 binary from the committed seed.
fn build_kor1_stage1() -> &'static PathBuf {
    static ONCE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ensure_capi_staticlib();
        let root = kor1_root();
        let suffix = std::env::consts::EXE_SUFFIX;
        let tag = format!("kor-e2e-v021-intr-{}", std::process::id());
        let exe = std::env::temp_dir().join(format!("{tag}{suffix}"));
        let seed_exe = std::env::temp_dir().join(format!("{tag}-seed{suffix}"));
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
        .join(format!("kor-e2e-v021-intr-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

const WASM_MEMORY_SRC: &str = r#"@profile(.native)
module main

import core.intrinsics { wasmMemoryGrow, wasmMemorySize }

export func main(): i32 {
    const before = wasmMemorySize()
    const prev = raw {
        wasmMemoryGrow(1)
    }
    if prev < 0 {
        return 1
    }
    const after = wasmMemorySize()
    if after != before + 1 {
        return 2
    }
    return 42
}
"#;

const TRAP_SRC: &str = r#"@profile(.native)
module main

import core.intrinsics { trap }

export func main(): i32 {
    raw {
        trap()
    }
    return 1
}
"#;

const STATIC_SRC: &str = r#"@profile(.native)
module main

private struct St {
    a: u64
    b: u64[2]
}

private static mut STATE: St = St { a: 0, b: [0; 2] }
private static mut COUNTER: u64 = 0

func bump(): u64 {
    COUNTER += 1
    STATE.a = COUNTER * 10
    STATE.b[0] = STATE.a
    STATE.b[1] = STATE.b[0] + 1
    return STATE.b[1]
}

export func main(): i32 {
    if bump() != 11 {
        return 1
    }
    if bump() != 21 {
        return 2
    }
    if COUNTER != 2 {
        return 3
    }
    return 42
}
"#;

#[test]
fn wasm32_memory_size_and_grow_intrinsics_execute_in_node() {
    if !node_available() {
        return;
    }
    let dir = stage_root("wasm-memory");
    let src = dir.join("main.kr");
    std::fs::write(&src, WASM_MEMORY_SRC).unwrap();
    let wasm = dir.join("main.wasm");
    let (code, out, err) = run_kor(
        &[
            "build",
            src.to_str().unwrap(),
            "--target",
            "wasm32",
            "-o",
            wasm.to_str().unwrap(),
        ],
        &dir,
    );
    assert_eq!(code, 0, "wasm32 build failed: {out}\n{err}");
    let js = dir.join("run.js");
    std::fs::write(
        &js,
        r#"const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
WebAssembly.instantiate(bytes, {}).then(({ instance }) => {
  const result = instance.exports.main();
  if (result !== 42) {
    console.log('FAIL result ' + result);
    process.exit(1);
  }
  console.log('WASM_MEMORY_OK');
}).catch((error) => {
  console.log('ERR ' + error);
  process.exit(1);
});
"#,
    )
    .unwrap();
    let run = Command::new("node").arg(&js).arg(&wasm).output().unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success() && out.contains("WASM_MEMORY_OK"),
        "node wasm memory check failed: {out}\n{err}"
    );
}

#[test]
fn intrinsic_trap_unreachable_on_wasm_and_native() {
    let dir = stage_root("trap");
    let src = dir.join("main.kr");
    std::fs::write(&src, TRAP_SRC).unwrap();

    if node_available() {
        let wasm = dir.join("main.wasm");
        let (code, out, err) = run_kor(
            &[
                "build",
                src.to_str().unwrap(),
                "--target",
                "wasm32",
                "-o",
                wasm.to_str().unwrap(),
            ],
            &dir,
        );
        assert_eq!(code, 0, "wasm32 trap build failed: {out}\n{err}");
        let js = dir.join("trap.js");
        std::fs::write(
            &js,
            r#"const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
WebAssembly.instantiate(bytes, {}).then(({ instance }) => {
  try {
    const result = instance.exports.main();
    console.log('FAIL returned ' + result);
    process.exit(1);
  } catch (error) {
    console.log('WASM_TRAP_OK ' + error.constructor.name);
  }
}).catch((error) => {
  console.log('ERR ' + error);
  process.exit(1);
});
"#,
        )
        .unwrap();
        let run = Command::new("node").arg(&js).arg(&wasm).output().unwrap();
        let out = String::from_utf8_lossy(&run.stdout);
        let err = String::from_utf8_lossy(&run.stderr);
        assert!(
            run.status.success() && out.contains("WASM_TRAP_OK"),
            "node wasm trap check failed: {out}\n{err}"
        );
    }

    let exe = dir.join(format!("trap{}", std::env::consts::EXE_SUFFIX));
    let (code, out, err) = run_kor(
        &["build", src.to_str().unwrap(), "-o", exe.to_str().unwrap()],
        &dir,
    );
    assert_eq!(code, 0, "native trap build failed: {out}\n{err}");
    let run = Command::new(&exe).output().unwrap();
    assert!(
        !run.status.success(),
        "native trap must not return normally: {run:?}"
    );
}

#[test]
fn static_mut_persists_across_calls_native_and_wasm() {
    let dir = stage_root("static-mut");
    let src = dir.join("main.kr");
    std::fs::write(&src, STATIC_SRC).unwrap();

    let exe = dir.join(format!("static_mut{}", std::env::consts::EXE_SUFFIX));
    let (code, out, err) = run_kor(
        &["build", src.to_str().unwrap(), "-o", exe.to_str().unwrap()],
        &dir,
    );
    assert_eq!(code, 0, "native static build failed: {out}\n{err}");
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(
        run.status.code(),
        Some(42),
        "native static_mut result: {run:?}"
    );

    if node_available() {
        let wasm = dir.join("main.wasm");
        let (code, out, err) = run_kor(
            &[
                "build",
                src.to_str().unwrap(),
                "--target",
                "wasm32",
                "-o",
                wasm.to_str().unwrap(),
            ],
            &dir,
        );
        assert_eq!(code, 0, "wasm32 static build failed: {out}\n{err}");
        let js = dir.join("static.js");
        std::fs::write(
            &js,
            r#"const fs = require('fs');
const bytes = fs.readFileSync(process.argv[2]);
WebAssembly.instantiate(bytes, {}).then(({ instance }) => {
  const result = instance.exports.main();
  if (result !== 42) {
    console.log('FAIL result ' + result);
    process.exit(1);
  }
  console.log('WASM_STATIC_OK');
}).catch((error) => {
  console.log('ERR ' + error);
  process.exit(1);
});
"#,
        )
        .unwrap();
        let run = Command::new("node").arg(&js).arg(&wasm).output().unwrap();
        let out = String::from_utf8_lossy(&run.stdout);
        let err = String::from_utf8_lossy(&run.stderr);
        assert!(
            run.status.success() && out.contains("WASM_STATIC_OK"),
            "node wasm static check failed: {out}\n{err}"
        );
    }
}
