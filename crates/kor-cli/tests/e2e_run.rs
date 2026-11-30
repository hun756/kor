#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/positive")
        .join(name)
}

fn temp_kbc() -> PathBuf {
    std::env::temp_dir().join(format!("kor-e2e-{}.kbc", std::process::id()))
}

#[test]
fn runs_factorial_while_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("factorial_while.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 720"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_from_source() {
    let path = temp_kbc();
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("factorial_while.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("omega \"program\""));

    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
    assert!(String::from_utf8_lossy(&verify.stdout).contains("OK: KBC2 verified"));
}
