#![allow(clippy::unwrap_used)]

use std::fs;
use std::process::Command;

use kor_kir::{CallingConv, KirBuilder, Omega, emit_kbc};

fn demo_module() -> Omega {
    let mut builder = KirBuilder::new("cli-demo");
    let i32_ty = builder.ty_i32();
    let lhs = builder.alloc_value(i32_ty);
    let rhs = builder.alloc_value(i32_ty);
    let region = builder.begin_region(vec![lhs, rhs]).unwrap();
    let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
    builder.finish_region(region, vec![sum]).unwrap();
    let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
    let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
    builder.finish_lambda(lambda, region);
    builder.finish()
}

fn fixture_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("kor-cli-{}-{name}.kbc", std::process::id()))
}

#[test]
fn cli_verifies_valid_kbc() {
    let path = fixture_path("valid");
    let bytes = emit_kbc(&demo_module(), u64::MAX).unwrap();
    fs::write(&path, bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .args(["ir", "verify", path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OK: KBC2 verified"));
    assert!(stdout.contains("blake3:"));
}

#[test]
fn cli_rejects_corrupted_kbc() {
    let path = fixture_path("corrupt");
    let mut bytes = emit_kbc(&demo_module(), u64::MAX).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    fs::write(&path, bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .args(["ir", "verify", path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("K0101"));
}
