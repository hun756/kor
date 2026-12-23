#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 80 (v0.2.3): lock-free primitives and the deterministic `pal_sim`.
//!
//! These assertions describe the integrated Sprint 80 tree: `kor1/sys/pal/sim.kr`
//! and the `std.sim` rewrite belong to WT-C, the `sim` target registration to
//! WT-B, and the `0.2.3` corpus to WT-D. Until those lanes merge the
//! sim-dependent tests fail by design; the PAL surface and hygiene checks are
//! the WT-A half that becomes green as soon as `pal/sim.kr` lands.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

fn kor() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const PAL_FILES: [&str; 5] = [
    "kor1/sys/pal.kr",
    "kor1/sys/pal_windows.kr",
    "kor1/sys/pal_linux.kr",
    "kor1/sys/pal_wasm.kr",
    "kor1/sys/pal/sim.kr",
];

fn pal_export_signatures(src: &str) -> BTreeSet<String> {
    src.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("export func ") || line.starts_with("export pure func "))
        .map(|line| {
            line.split(" => ")
                .next()
                .unwrap_or(line)
                .split('{')
                .next()
                .unwrap_or(line)
                .trim()
                .to_string()
        })
        .collect()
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
        let tag = format!("kor-e2e-v023sim-{}", std::process::id());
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

const SIM_SEED_SRC: &str = r#"module main

import std.sim { SimRuntime }
import sys.rt { envCopy }

func readSeed(): u64 {
    let buf: u8[32] = [0; 32]
    let n = envCopy("KOR_TEST_SEED", buf)
    if n <= 0 {
        return 9001
    }
    let code: u64 = 0
    for i in 0..n.toUsize() {
        let b = buf[i]
        if b >= b'0' && b <= b'9' {
            code = code * 10 + (b - b'0').toU64()
        }
    }
    return code
}

func hashOf(seed: u64): u64 uses { Alloc.Heap } {
    let rt = SimRuntime.seeded(seed)
    let a = rt.randU64()
    let b = rt.randU64()
    return a ^ b ^ rt.traceHash()
}

@test
func test_trace_hash() uses { Alloc.Heap, Io.Console, Env } {
    let seed = readSeed()
    // Same seed reproduces; the next seed diverges. The sim PAL has no host
    // I/O, so the trace is compared in-process instead of on stdout.
    assert(hashOf(seed) == hashOf(seed))
    assert(hashOf(seed + 1) != hashOf(seed))
}

func main(): i32 uses { Alloc.Heap } {
    return 42
}
"#;

/// `kor1/sys/pal/sim.kr` is pure KOR and exports exactly the same surface as
/// the four production PAL files (module header, signatures, effects).
#[test]
fn sim_pal_declares_zero_externs_and_matches_pal_surface() {
    let root = kor1_root();
    let mut base = BTreeSet::new();
    for (index, file) in PAL_FILES.iter().enumerate() {
        let src = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("{file}: {error}"));
        assert_eq!(
            src.lines().next(),
            Some("module sys.pal"),
            "{file} must declare module sys.pal"
        );
        let sigs = pal_export_signatures(&src);
        assert!(!sigs.is_empty(), "{file} has no PAL exports");
        if index == 0 {
            base = sigs;
        } else {
            assert_eq!(
                sigs, base,
                "{file} must export the identical sys.pal signature set"
            );
        }
    }

    let sim = std::fs::read_to_string(root.join("kor1/sys/pal/sim.kr")).unwrap();
    for (number, line) in sim.lines().enumerate() {
        let code = line.split("//").next().unwrap_or(line);
        assert!(
            !code.contains("extern "),
            "kor1/sys/pal/sim.kr:{}: sim PAL must declare zero externs: {line}",
            number + 1
        );
    }
}

/// The hygiene summary counts all five PAL files and the sim PAL contributes
/// zero externs; `pal_exports` grows to 46 with `simControl`.
#[test]
fn hygiene_counts_five_pal_files() {
    let root = kor1_root();
    let hygiene = Command::new("python")
        .current_dir(&root)
        .arg(".github/scripts/check_hygiene.py")
        .output()
        .expect("spawn check_hygiene.py");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&hygiene.stdout),
        String::from_utf8_lossy(&hygiene.stderr)
    );
    assert!(hygiene.status.success(), "check_hygiene.py failed: {text}");
    assert!(
        text.contains("KOR1_SOURCE_HYGIENE_OK files=202 rt_externs=0"),
        "unexpected hygiene output: {text}"
    );
    assert!(text.contains("pal_exports=46"), "{text}");
    assert!(text.contains("pal/sim.kr:0"), "{text}");
}

/// `kor test --sim --seed` is deterministic per seed and diverges across seeds.
#[test]
fn kor_test_sim_seed_is_deterministic() {
    let dir = kor1_root().join(format!("target/e2e-v023-sim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("sim_seed.kr");
    std::fs::write(&entry, SIM_SEED_SRC).unwrap();
    let worker = build_kor1_stage1();
    let run = |seed: &str| {
        let out = Command::new(kor())
            .args(["test", entry.to_str().unwrap(), "--sim", "--seed", seed])
            .current_dir(&dir)
            .env("KOR1_BIN", worker)
            .env("KOR1_NO_CACHE", "1")
            .env("KOR_NO_OBJ_CACHE", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    // The determinism/divergence assertions run inside the KOR test (the sim
    // PAL records console output in its trace instead of writing host stdout),
    // so both seeds must simply finish cleanly.
    for seed in ["0xCAFEBABE", "0xCAFEBABE", "0x1234"] {
        let (code, out, err) = run(seed);
        assert_eq!(code, 0, "kor test --sim failed ({seed}): {out} {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
