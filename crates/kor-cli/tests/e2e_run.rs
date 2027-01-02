#![allow(clippy::unwrap_used)]

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/conformance/positive")
        .join(name)
}

fn temp_kbc(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("kor-e2e-{}-{label}.kbc", std::process::id()))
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
fn runs_struct_and_inout_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("struct_and_inout.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 52"),
        "{output:?}"
    );
}

#[test]
fn runs_linear_resource_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("linear_resource_ok.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 142"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_from_source() {
    let path = temp_kbc("factorial");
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

#[test]
fn runs_error_and_guard_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("error_and_guard.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 42"),
        "{output:?}"
    );
}

#[test]
fn runs_defer_lifo_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("defer_lifo_order.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 3154"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_defers() {
    let path = temp_kbc("defers");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("defer_lifo_order.kr"))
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

#[test]
fn emits_and_verifies_kbc_with_structs() {
    let path = temp_kbc("structs");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("struct_and_inout.kr"))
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

#[test]
fn runs_methods_and_projection_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("methods_and_projection.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 72"),
        "{output:?}"
    );
}

#[test]
fn runs_switch_exhaustive_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("switch_exhaustive.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 151"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_methods() {
    let path = temp_kbc("methods");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("methods_and_projection.kr"))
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

#[test]
fn runs_optionals_and_checked_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("optionals_and_checked.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 69"),
        "{output:?}"
    );
}

#[test]
fn runs_loop_break_continue_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("loop_break_continue.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 183"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_optionals() {
    let path = temp_kbc("optionals");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("optionals_and_checked.kr"))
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

#[test]
fn runs_arrays_slices_and_for_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("arrays_slices_and_for.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 167"),
        "{output:?}"
    );
}

#[test]
fn runs_array_repeat_and_while_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("array_repeat_and_lift.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 84"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_arrays() {
    let path = temp_kbc("arrays");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("arrays_slices_and_for.kr"))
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

fn temp_obj(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("kor-e2e-{}-{label}.obj", std::process::id()))
}

fn is_host_object(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x7f, b'E', b'L', b'F'])
        || bytes.starts_with(&[0x64, 0x86])
        || bytes.starts_with(&[0xfe, 0xed, 0xfa, 0xce])
        || bytes.starts_with(&[0xce, 0xfa, 0xed, 0xfe])
        || bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
        || bytes.starts_with(&[0xfe, 0xed, 0xfa, 0xcf])
}

#[test]
fn runs_loop_defer_early_return_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("loop_defer_early_return.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 332"),
        "{output:?}"
    );
}

#[test]
fn runs_multi_module_app_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("multi_module_app/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 115"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_for_multi_module_app() {
    let path = temp_kbc("multi");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("multi_module_app/main.kr"))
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

#[test]
fn runs_units_physics_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("units_physics/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 76"),
        "{output:?}"
    );
}

#[test]
fn units_erase_to_plain_float_signatures() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("units_physics/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("@phys_units__travelPosition"), "{text}");
    assert!(!text.contains("struct "), "{text}");
    assert!(!text.contains("unit<"), "{text}");
}

#[test]
fn builds_units_physics_object_file() {
    let path = temp_obj("units");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("units_physics/main.kr"))
        .arg("--emit-obj")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(
        is_host_object(&bytes),
        "unexpected object header: {bytes:?}"
    );
}

#[test]
fn builds_multi_module_object_file() {
    let path = temp_obj("multi");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("multi_module_app/main.kr"))
        .arg("--emit-obj")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK: wrote object"));
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!bytes.is_empty());
    assert!(
        is_host_object(&bytes),
        "unexpected object header: {bytes:?}"
    );
}

#[test]
fn runs_generics_and_interfaces_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("generics_and_interfaces/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 212"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_monomorphized_generics() {
    let path = temp_kbc("generics");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("generics_and_interfaces/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("doubleArea__Rect"), "{text}");
    assert!(text.contains("doubleArea__Square"), "{text}");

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

#[test]
fn runs_tagged_unions_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("tagged_unions/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 130"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_with_tagged_union_layout() {
    let path = temp_kbc("tagged");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("tagged_unions/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("taggedunion"), "{text}");
    assert!(text.contains("variant.field.ptr"), "{text}");
    assert!(text.contains("tag.ptr"), "{text}");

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

#[test]
fn runs_meta_const_and_generics_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("meta_const_and_generics/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 107"),
        "{output:?}"
    );
}

#[test]
fn meta_consts_fully_erase_from_emitted_kir() {
    let path = temp_kbc("meta-erasure");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("meta_const_and_generics/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("sumFixed__4"), "{text}");
    assert!(text.contains("countTo__3"), "{text}");
    assert!(text.contains("array<@t"), "{text}");
    assert!(
        !text.contains("meta"),
        "meta consts must not survive in KIR: {text}"
    );

    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
}

#[test]
fn builds_generics_object_file() {
    let path = temp_obj("generics");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("generics_and_interfaces/main.kr"))
        .arg("--emit-obj")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK: wrote object"));
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!bytes.is_empty());
    assert!(
        is_host_object(&bytes),
        "unexpected object header: {bytes:?}"
    );
}

#[test]
fn runs_std_heap_and_io_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("std_heap_and_io/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KOR-0"), "{output:?}");
    assert!(stdout.contains("result = 68"), "{output:?}");
}

#[test]
fn emits_and_verifies_kbc_with_rodata_and_externs() {
    let path = temp_kbc("std-heap");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("std_heap_and_io/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("extern @x"), "{text}");
    assert!(text.contains("__kor_rodata_"), "{text}");
    assert!(text.contains("extern.call"), "{text}");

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

#[test]
fn builds_standalone_std_heap_and_io_executable() {
    let path = std::env::temp_dir().join(format!(
        "kor-e2e-{}-std-heap{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&path);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("std_heap_and_io/main.kr"))
        .arg("-o")
        .arg(&path)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(run.status.code(), Some(68), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("KOR-0"),
        "{run:?}"
    );
}

#[test]
fn builds_std_heap_and_io_object_file() {
    let path = temp_obj("std-heap");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("std_heap_and_io/main.kr"))
        .arg("--emit-obj")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK: wrote object"));
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!bytes.is_empty());
    assert!(
        is_host_object(&bytes),
        "unexpected object header: {bytes:?}"
    );
}

#[test]
fn runs_bitwise_and_bytes_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("bitwise_and_bytes.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 712"),
        "{output:?}"
    );
}

#[test]
fn runs_kor_lex_tool_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("kor_lex_tool/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("LEX_SAMPLE_OK"), "{output:?}");
    assert!(stdout.contains("result = 33"), "{output:?}");
}

#[test]
fn builds_standalone_kor_lex_tool() {
    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-lex-tool{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("kor_lex_tool/main.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let input = fixture("factorial_while.kr");
    let run = Command::new(&exe).arg(&input).output().unwrap();
    let missing = Command::new(&exe)
        .arg("definitely_missing_file_xyz.kr")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("LEX_FILE_OK"), "{run:?}");
    let count = stdout
        .split_whitespace()
        .filter_map(|part| part.parse::<i32>().ok())
        .next()
        .unwrap_or(0);
    assert!(count > 20, "expected more than 20 tokens, got {stdout:?}");
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
}

#[test]
fn runs_subslices_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("subslices.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 24"),
        "{output:?}"
    );
}

#[test]
fn runs_kor1_syntax_sample_mode() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("kor1_syntax/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KOR1_SAMPLE_OK"), "{output:?}");
    assert!(stdout.contains("result = 42"), "{output:?}");
}

#[test]
fn builds_standalone_kor1_syntax_and_parses_files() {
    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-kor1-syntax{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("kor1_syntax/main.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    for (input, min_tokens, min_nodes, min_interned) in [
        (fixture("factorial_while.kr"), 40, 8, 6),
        (fixture("bitwise_and_bytes.kr"), 100, 15, 10),
        (fixture("kor_lex_tool/lex/scanner.kr"), 150, 20, 15),
        (fixture("kor1_syntax/syntax/lexer.kr"), 150, 20, 15),
    ] {
        let run = Command::new(&exe).arg(&input).output().unwrap();
        assert_eq!(run.status.code(), Some(0), "{run:?}");
        let stdout = String::from_utf8_lossy(&run.stdout);
        let mut parts = stdout.split_whitespace();
        assert_eq!(parts.next(), Some("KOR1_FILE_OK"), "{run:?}");
        let numbers = parts
            .map(|part| part.parse::<i32>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(numbers.len(), 4, "{run:?}");
        assert!(
            numbers[0] >= min_tokens,
            "tokens {} < {}: {run:?}",
            numbers[0],
            min_tokens
        );
        assert!(
            numbers[1] >= min_nodes,
            "nodes {} < {}: {run:?}",
            numbers[1],
            min_nodes
        );
        assert!(
            numbers[2] >= min_interned,
            "interned {} < {}: {run:?}",
            numbers[2],
            min_interned
        );
        assert_eq!(numbers[3], 0, "errorCount: {run:?}");
    }
    let missing = Command::new(&exe)
        .arg("definitely_missing_file_xyz.kr")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
}

#[test]
fn runs_slice_params_and_hash_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("slice_params_and_hash.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 63"),
        "{output:?}"
    );
    let path = temp_kbc("slice-params");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("slice_params_and_hash.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
}

#[test]
fn runs_cross_module_nested_agg_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("cross_module_nested_agg/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("result = 67"), "{output:?}");
    let path = temp_kbc("nested-agg");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("cross_module_nested_agg/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");

    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-nested-agg{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("cross_module_nested_agg/main.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(67), "{run:?}");
}

#[test]
fn runs_large_state_machine_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("large_state_machine.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 1467"),
        "{output:?}"
    );
    let path = temp_kbc("state-machine");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("large_state_machine.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");

    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-state-machine{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("large_state_machine.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(run.status.code(), expected_exit(1467), "{run:?}");
}

#[test]
fn emits_and_verifies_kbc_for_kor1_syntax() {
    let path = temp_kbc("kor1-syntax");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("kor1_syntax/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("OK: KBC2 verified"),
        "{verify:?}"
    );
}

#[test]
fn runs_slices_aliases_and_args_on_the_host() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("slices_aliases_and_args/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 126"),
        "{output:?}"
    );
}

#[test]
fn runs_slices_aliases_and_args_with_cli_argument() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("slices_aliases_and_args/main.kr"))
        .arg("--")
        .arg("hello_kor")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 135"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_for_slices_aliases_and_args() {
    let path = temp_kbc("slices-aliases");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("slices_aliases_and_args/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("slice.make"), "{text}");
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

#[test]
fn runs_option_aggregate_and_defer_fixture() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("option_agg_and_defer_linear/main.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 125"),
        "{output:?}"
    );
}

#[test]
fn emits_and_verifies_kbc_for_option_aggregate_fixture() {
    let path = temp_kbc("option-agg");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("option_agg_and_defer_linear/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("option.is_some"), "{text}");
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

#[test]
fn builds_standalone_option_aggregate_executable() {
    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-option-agg{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("option_agg_and_defer_linear/main.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(125), "{run:?}");
}

#[test]
fn emits_and_verifies_kbc_for_kor_lex_tool() {
    let path = temp_kbc("lex-tool");
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("kor_lex_tool/main.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("slice.make"), "{text}");
    assert!(text.contains("extern.call"), "{text}");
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

#[test]
fn fmt_check_write_round_trip_on_a_temp_file() {
    let path = std::env::temp_dir().join(format!("kor-fmt-e2e-{}.kr", std::process::id()));
    std::fs::write(
        &path,
        "module app.main\n\nexport func main():i32{\nconst x=1\nreturn x\n}\n",
    )
    .unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--check")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1), "{check:?}");

    let write = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--write")
        .arg(&path)
        .output()
        .unwrap();
    assert!(write.status.success(), "{write:?}");
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert!(formatted.contains("export func main(): i32 {"));
    assert!(formatted.contains("    const x = 1"));

    let check_again = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--check")
        .arg(&path)
        .output()
        .unwrap();
    assert!(check_again.status.success(), "{check_again:?}");
    let sema = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("check")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(sema.status.success(), "{sema:?}");
}

#[test]
fn lsp_subprocess_serves_hover_and_definition_over_stdio() {
    let main = fixture("units_physics/main.kr");
    let source = std::fs::read_to_string(&main).unwrap();
    let uri = kor_lsp::uri::path_to_file_uri(&main);
    let mut child = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());

    let send = |input: &mut std::process::ChildStdin, value: serde_json::Value| {
        kor_lsp::transport::write_message(input, &value).unwrap();
    };
    send(
        &mut input,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
    );
    send(
        &mut input,
        serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    );
    send(
        &mut input,
        serde_json::json!({
            "jsonrpc":"2.0",
            "method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri,"languageId":"kor","version":1,"text":source}}
        }),
    );
    let hover_offset = source.find("phys.travelPosition").unwrap() + "phys.".len() + 2;
    let hover_pos = kor_lsp::position::byte_offset_to_lsp_pos(&source, hover_offset as u32);
    send(
        &mut input,
        serde_json::json!({
            "jsonrpc":"2.0","id":2,"method":"textDocument/hover",
            "params":{"textDocument":{"uri":uri},"position":{"line":hover_pos.line,"character":hover_pos.character}}
        }),
    );
    let definition_offset = source.find("phys.accelStep").unwrap() + "phys.".len() + 1;
    let definition_pos =
        kor_lsp::position::byte_offset_to_lsp_pos(&source, definition_offset as u32);
    send(
        &mut input,
        serde_json::json!({
            "jsonrpc":"2.0","id":3,"method":"textDocument/definition",
            "params":{"textDocument":{"uri":uri},"position":{"line":definition_pos.line,"character":definition_pos.character}}
        }),
    );
    send(
        &mut input,
        serde_json::json!({"jsonrpc":"2.0","id":4,"method":"shutdown","params":{}}),
    );
    send(
        &mut input,
        serde_json::json!({"jsonrpc":"2.0","method":"exit","params":{}}),
    );
    input.flush().unwrap();
    drop(input);

    let mut hover = None;
    let mut definition = None;
    let mut shutdown = false;
    while let Some(message) = kor_lsp::transport::read_message(&mut output).unwrap() {
        match message.get("id").and_then(|id| id.as_u64()) {
            Some(2) => hover = Some(message),
            Some(3) => definition = Some(message),
            Some(4) => shutdown = true,
            _ => {}
        }
        if shutdown {
            break;
        }
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
    let hover = hover.unwrap();
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("travelPosition")
    );
    let definition = definition.unwrap();
    assert!(
        definition["result"]["uri"]
            .as_str()
            .unwrap()
            .contains("phys/units.kr")
    );
}

#[test]
fn fmt_check_and_write_recurse_through_directories() {
    let root = std::env::temp_dir().join(format!("kor-fmt-dir-{}", std::process::id()));
    let nested = root.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let path = nested.join("main.kr");
    std::fs::write(&path, "module app.main\nfunc main():i32{return 1}\n").unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--check")
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    let write = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--write")
        .arg(&root)
        .output()
        .unwrap();
    assert!(write.status.success(), "{write:?}");
    let check_again = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("fmt")
        .arg("--check")
        .arg(&root)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(check_again.status.success(), "{check_again:?}");
}

fn kor1_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The C-ABI static library is a separate cargo artifact from the rlib, so a
/// fresh `cargo test` may not have it in `target/debug` yet. Build it once per
/// test process before any test asks the linker to embed it into kor1.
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

/// Builds the Stage-1 kor1 binary from the portable seed: `kor ir build`
/// links the seed KBC2 into a first compiler, which then compiles the current
/// `kor1` tree. Stage-0 never parses `kor1/` sources (it graduated to 0.0.2).
fn build_kor1_stage1(label: &str) -> PathBuf {
    ensure_capi_staticlib();
    let exe = temp_exe(label);
    remove_exe_debuginfo(&exe);
    let s1 = temp_exe(&format!("{label}-seed"));
    remove_exe_debuginfo(&s1);
    let root = kor1_root();
    let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    let seed_dir =
        std::env::temp_dir().join(format!("kor-e2e-{}-seed-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed_dir);
    std::fs::create_dir_all(&seed_dir).unwrap();
    let seed_kbc = seed_dir.join("seed.kbc");
    std::fs::write(&seed_kbc, &raw).unwrap();
    let build_s1 = Command::new(env!("CARGO_BIN_EXE_kor"))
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

fn temp_exe(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("kor-e2e-{}-{label}.exe", std::process::id()))
}

fn collect_kr_files(directory: &Path, out: &mut Vec<PathBuf>) {
    let mut entries = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "kr") {
            out.push(path);
        }
    }
}

#[test]
fn runs_kor1_selftest_on_the_host() {
    let exe = build_kor1_stage1("kor1-selftest-host");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.status.code(), Some(42), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KOR1_SELFTEST_OK"), "{output:?}");
}

#[test]
fn emits_and_verifies_kbc_for_kor1_workspace() {
    let path = temp_kbc("kor1-workspace");
    let kor1 = build_kor1_stage1("kor1-emit-ws");
    let emit = Command::new(&kor1)
        .arg("emit")
        .arg(kor1_root().join("kor1/main.kr"))
        .arg("-o")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
}

#[test]
fn builds_standalone_kor1_workspace_and_parses_the_whole_corpus() {
    let exe = build_kor1_stage1("kor1");

    let selftest = Command::new(&exe).output().unwrap();
    assert_eq!(selftest.status.code(), Some(42), "{selftest:?}");
    assert!(
        String::from_utf8_lossy(&selftest.stdout).contains("KOR1_SELFTEST_OK"),
        "{selftest:?}"
    );

    let root = kor1_root();
    let mut files = Vec::new();
    collect_kr_files(&root.join("kor1"), &mut files);
    collect_kr_files(&root.join("tests/conformance/positive"), &mut files);
    assert!(files.len() >= 40, "corpus is unexpectedly small");
    for path in &files {
        let output = Command::new(&exe).arg("parse").arg(path).output().unwrap();
        assert!(output.status.success(), "{}: {output:?}", path.display());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let tokens = stdout.split_whitespace().collect::<Vec<_>>();
        assert_eq!(tokens.first(), Some(&"KOR1_PARSE_OK"), "{}", path.display());
        assert_eq!(
            tokens.last(),
            Some(&"0"),
            "{} has parse errors: {stdout}",
            path.display()
        );
    }

    for hir_path in [
        root.join("kor1/syntax/parser.kr"),
        root.join("tests/conformance/positive/units_physics/phys/units.kr"),
    ] {
        let output = Command::new(&exe)
            .arg("hir")
            .arg(&hir_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}: {output:?}",
            hir_path.display()
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let tokens = stdout.split_whitespace().collect::<Vec<_>>();
        assert_eq!(tokens.first(), Some(&"KOR1_HIR_OK"), "{stdout}");
        let items = tokens.get(1).and_then(|value| value.parse::<i64>().ok());
        let exports = tokens.get(2).and_then(|value| value.parse::<i64>().ok());
        assert!(items.is_some_and(|value| value > 0), "{stdout}");
        assert!(exports.is_some_and(|value| value > 0), "{stdout}");
        assert_eq!(tokens.get(4), Some(&"0"), "{stdout}");
    }

    let ws = Command::new(&exe)
        .arg("ws")
        .arg(root.join("kor1/kor.ws"))
        .output()
        .unwrap();
    assert!(ws.status.success(), "{ws:?}");
    let ws_stdout = String::from_utf8_lossy(&ws.stdout);
    let ws_tokens = ws_stdout.split_whitespace().collect::<Vec<_>>();
    assert_eq!(ws_tokens.first(), Some(&"KOR1_WS_OK"), "{ws_stdout}");
    // Twelve layers since Sprint 67 added the `core` layer; seventeen ceilings
    // are the eight `-Io -Fs` layers (core, syntax, hir, ws, sema, query, kir,
    // fmt) plus the std layer's `-Io` (Sprint 45: std.fs needs Fs).
    assert_eq!(ws_tokens.get(1), Some(&"12"), "{ws_stdout}");
    // 58 since std.sim (Sprint 41 deterministic SimScheduler) joined
    // the std layer manifest; 61 since the three bind modules joined
    // the app layer in Sprint 42; 65 since std.path/std.fs/std.time/
    // std.arena joined the std layer in Sprint 45; 66 since std.context
    // (TLS KorContext helpers + DiagCapture) joined in Sprint 47; 69
    // since ws.pkg (kor.pkg manifest parser) joined the ws layer in
    // Sprint 53; 72 since syntax.doc and app.doc/app.lsp_snapshot joined
    // for v0.0.9 kor doc + LSP v2.
    // 159 after the Sprint 57 monolith split (v0.1.2): the kir/ctrl,
    // sema/body, parser, opt, emit, loader, LSP, ctx and main modules were
    // split into focused files, all listed in kor.ws.
    // 161 after Sprint 58 (v0.1.3): std.alloc and std.list_sort joined
    // the std layer for the checked allocator policy and introsort.
    // 162 after Sprint 59 (v0.1.4): std.slice joined the std layer.
    // 166 after Sprint 60 (v0.1.5): the four sema.effects submodules joined.
    // 170 after Sprint 62 (v0.1.7): Wave-1 collections std.deque,
    // std.flat_map, std.frozen_map and std.slot_map joined the std layer.
    // 175 after Sprint 67 (v0.2.0-rc.1): core.intrinsics and
    // std.hash.blake3 joined the workspace manifest.
    // 180 after Sprint 68 (v0.2.0): sys.pal, rt.{context,panic,start} and
    // the parser_decl_items split joined the workspace manifest.
    // 182 after v0.2.1-alpha.1: sys.pal.contract and app.fs_walk joined.
    // 186 after core.atomic and sema.check_send_share joined (+2);
    // 190 after Sprint 80 added std.lockfree and std.sharded_map (+2);
    // 194 after PR #105 added core.text, core.time, core.time.rate, core.time.civil (+4);
    // 200 after std.raw_table joined the std layer (+1).
    // 212 after std.compute (RFC-0009 compute kernel foundation) joined (+1).
    // 237 after subsequent std modules joined and std.compute split into
    // std.compute.{types,buffer,kernel,graph} (+3 manifest entries).
    assert_eq!(ws_tokens.get(2), Some(&"237"), "{ws_stdout}");
    assert_eq!(ws_tokens.get(3), Some(&"17"), "{ws_stdout}");
    assert_eq!(ws_tokens.get(4), Some(&"0"), "{ws_stdout}");

    let missing = Command::new(&exe)
        .arg("parse")
        .arg(root.join("kor1/does_not_exist.kr"))
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
}

#[test]
fn runs_nested_guard_blocks_fixture() {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(fixture("nested_guard_blocks.kr"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = 58"),
        "{output:?}"
    );
}

#[test]
fn builds_nested_guard_blocks_executable() {
    let exe = std::env::temp_dir().join(format!(
        "kor-e2e-{}-nested-guard{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(fixture("nested_guard_blocks.kr"))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(58), "{run:?}");
}

#[test]
fn emits_and_verifies_kbc_for_nested_guard_blocks() {
    let path = temp_kbc("nested-guard");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(fixture("nested_guard_blocks.kr"))
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(verify.status.success(), "{verify:?}");
}

#[test]
fn kor1_parser_stays_skip_balanced_free() {
    let root = kor1_root();
    let source = std::fs::read_to_string(root.join("kor1/syntax/parser.kr")).unwrap();
    assert!(
        !source.contains("skipBalanced"),
        "kor1/syntax/parser.kr must not contain skipBalanced"
    );
}

fn kor1_stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write_workspace(root: &Path, manifest: &str, files: &[(&str, &str)]) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("kor.ws"), manifest).unwrap();
    for (relative, content) in files {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }
}

// `#compile_fail(...)` is a harness directive, not language syntax: the Rust
// conformance runner consumes it, so kor1 must never see it either.
fn strip_harness_directives(text: &str) -> String {
    text.lines()
        .filter(|line| !line.starts_with("#compile_fail("))
        .collect::<Vec<_>>()
        .join("\n")
}

// Copied fixtures keep their directory tree.
fn copy_sanitized(source: &Path, destination: &Path) {
    std::fs::create_dir_all(destination).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = destination.join(entry.file_name());
        if path.is_dir() {
            copy_sanitized(&path, &target);
        } else if path.extension().is_some_and(|extension| extension == "kr") {
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&target, strip_harness_directives(&text) + "\n").unwrap();
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

#[test]
fn checks_workspaces_with_kor1_sema() {
    let exe = build_kor1_stage1("kor1-sema");
    let root = kor1_root();

    // The kor1 tree itself: every module loads and no diagnostic fires.
    let check = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(root.join("kor1/main.kr"))
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(0), "{check:?}");
    let stdout = kor1_stdout(&check);
    let tokens = stdout.split_whitespace().collect::<Vec<_>>();
    assert_eq!(tokens.first(), Some(&"KOR1_CHECK_OK"), "{stdout}");
    // `moduleCount` is the transitively loaded set, not the manifest size: the thirteen
    // `kir` modules reach it only through `app.main`'s import list, and `fmt`
    // through its own. (51 since the two `lsp` modules joined in Sprint 35;
    // 56 since the text-core and JSON modules joined in Sprints 36-37;
    // 57 since kir.opt imported sys.sync for the parallel passes in
    // Sprint 40; std.sim joined the manifest in Sprint 41 but is a
    // user-facing library app.main does not import, so the loaded set
    // stayed 57; 60 since the bind.kabi/emit/run modules joined the
    // app layer in Sprint 42 (app.main imports bind.run); 61 since
    // bind.thunk joined in Sprint 43 (app.loader imports it for
    // `emit --lib`); 62 since std.list imports std.arena for the
    // Sprint 47 UnmanagedList<T>; 65 since app.audit/app.context import
    // std.path for canonical POSIX paths in Sprint 50; app.main itself
    // is one of the loaded set; 66 since app.loader imports ws.pkg for
    // kor.pkg manifests in Sprint 53; 69 since syntax.doc and
    // app.doc/app.lsp_snapshot joined for v0.0.9 kor doc + LSP v2;
    // 156 after the Sprint 57 v0.1.2 monolith split into focused modules;
    // 158 after Sprint 58 (v0.1.3): std.alloc and std.list_sort joined;
    // 159 after Sprint 59 (v0.1.4): std.slice joined via std.list;
    // 163 after Sprint 60 (v0.1.5): four sema.effects submodules joined;
    // 166 in v0.1.9: compiler-side FlatMap/FrozenMap dogfooding pulls
    // std.flat_map, std.frozen_map and transitively sys.simd into the loaded
    // set (the remaining Wave-1 std modules stay fixture-only).
    // 171 after Sprint 67 (v0.2.0-rc.1): core.intrinsics and
    // std.hash.blake3 joined the transitively loaded set.
    // 175 after Sprint 68 (v0.2.0 final): sys.pal + rt.context/rt.panic/rt.start
    // joined the runtime auto-load path (sys.rt imports them).
    // 177 after v0.2.1-alpha.1: sys.pal.contract and app.fs_walk joined.
    // 178 after v0.2.1 Wave 2: std.io joined via app modules decoupled from sys.rt.
    // 183 after sema.intrinsics and kir.intrinsics joined (+2).
    // 184 after core.text joined via std.text / std.string.
    // 190 after std.flat_core joined via the Wave-1 FlatMap/FrozenMap upgrade.
    // 198 after sema.meta_builder was extracted from sema.meta_eval (RFC-0008).
    assert_eq!(tokens.get(1), Some(&"198"), "{stdout}");
    assert!(
        tokens
            .get(2)
            .and_then(|value| value.parse::<i64>().ok())
            .is_some_and(|value| value > 200),
        "{stdout}"
    );
    assert!(
        tokens
            .get(3)
            .and_then(|value| value.parse::<i64>().ok())
            .is_some_and(|value| value > 60),
        "{stdout}"
    );
    assert_eq!(tokens.get(4), Some(&"0"), "{stdout}");

    // Multi-module conformance programs pass the same way.
    for relative in [
        "tests/conformance/positive/units_physics/main.kr",
        "tests/conformance/positive/generics_and_interfaces/main.kr",
        "tests/conformance/positive/kor_lex_tool/main.kr",
    ] {
        let check = Command::new(&exe)
            .arg("check")
            .arg("--machine")
            .arg(root.join(relative))
            .output()
            .unwrap();
        assert!(check.status.success(), "{relative}: {check:?}");
        let stdout = kor1_stdout(&check);
        assert!(stdout.starts_with("KOR1_CHECK_OK"), "{relative}: {stdout}");
    }

    // Checked-in negatives: missing module, private import, cycle, raw bypass.
    for (name, diag) in [
        (
            "missing_module",
            "KOR1_DIAG E0560 app.missing nonexistent.pkg",
        ),
        (
            "private_import",
            "KOR1_DIAG E0561 app.private_import hidden",
        ),
        ("cyclic_import", "KOR1_DIAG E0562 b.mod_b a.mod_a"),
        ("raw_cannot_bypass_ceiling", "KOR1_DIAG E0572 col.bad sneak"),
    ] {
        let source = root.join("tests/conformance/compile_fail").join(name);
        let temp = std::env::temp_dir().join(format!("kor-e2e-{}-cf-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        copy_sanitized(&source, &temp);
        let check = Command::new(&exe)
            .arg("check")
            .arg("--machine")
            .arg(temp.join("main.kr"))
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp);
        assert_eq!(check.status.code(), Some(1), "{name}: {check:?}");
        let stdout = kor1_stdout(&check);
        assert_eq!(stdout.lines().next(), Some(diag), "{name}: {stdout}");
        assert!(
            stdout.lines().any(|line| line == "KOR1_CHECK_FAIL 1"),
            "{name}: {stdout}"
        );
    }

    // Sprint 21B body diagnostics, asserted against the real conformance corpus.
    // Fixtures are checked one at a time, so a single sanitized file is enough.
    for (name, diag, fails) in [
        ("unary_not_non_bool", "KOR1_DIAG E0201", 2),
        ("non_bool_if", "KOR1_DIAG E0402", 1),
        // `in_param_nested_mut_call` is still accepted by kor1, so the E0311
        // guard is anchored on a fixture the self-hosted checker does reject.
        ("assign_const", "KOR1_DIAG E0311", 1),
        ("use_after_move", "KOR1_DIAG E0302", 1),
        // `overwrite_live_linear_field` is still accepted too; the linear
        // consumption rule is asserted through `unconsumed_linear`.
        ("unconsumed_linear", "KOR1_DIAG E0303", 1),
        ("escape_local_array_slice", "KOR1_DIAG E0320", 1),
    ] {
        let source = root
            .join("tests/conformance/compile_fail")
            .join(format!("{name}.kr"));
        let temp = std::env::temp_dir().join(format!("kor-e2e-{}-body-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        let text = std::fs::read_to_string(&source).unwrap();
        std::fs::write(
            temp.join(format!("{name}.kr")),
            strip_harness_directives(&text) + "\n",
        )
        .unwrap();
        let check = Command::new(&exe)
            .arg("check")
            .arg("--machine")
            .arg(temp.join(format!("{name}.kr")))
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp);
        assert_eq!(check.status.code(), Some(1), "{name}: {check:?}");
        let stdout = kor1_stdout(&check);
        assert!(
            stdout.lines().any(|line| line.starts_with(diag)),
            "{name}: expected {diag} in {stdout}"
        );
        assert!(
            stdout
                .lines()
                .any(|line| line == format!("KOR1_CHECK_FAIL {fails}")),
            "{name}: {stdout}"
        );
    }

    // A layer wall needs exact module names, so build the workspace in temp.
    let wall = std::env::temp_dir().join(format!("kor-e2e-{}-layer-wall", std::process::id()));
    let _ = std::fs::remove_dir_all(&wall);
    write_workspace(
        &wall,
        "workspace \"wall\" {\n    layer core {\n        modules = [\"core.leaf\"]\n        allow = []\n    }\n    layer app {\n        modules = [\"app.main\"]\n        allow = []\n    }\n}\n",
        &[
            (
                "main.kr",
                "module app.main\n\nimport core.leaf { leafValue }\n\nexport func main(): i32 {\n    return leafValue()\n}\n",
            ),
            (
                "core/leaf.kr",
                "module core.leaf\n\nexport func leafValue(): i32 => 41\n",
            ),
        ],
    );
    let check = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(wall.join("main.kr"))
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&wall);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    let stdout = kor1_stdout(&check);
    assert_eq!(
        stdout.lines().next(),
        Some("KOR1_DIAG E0570 app.main core.leaf"),
        "{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line == "KOR1_CHECK_FAIL 1"),
        "{stdout}"
    );

    // A missing entry file is reported separately from parse failures.
    let missing = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(root.join("kor1/does_not_exist.kr"))
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert_eq!(kor1_stdout(&missing).trim(), "KOR1_CHECK_ENTRY_MISSING");

    // A file that does not parse is refused instead of silently passing.
    let broken = std::env::temp_dir().join(format!("kor-e2e-{}-broken.kr", std::process::id()));
    std::fs::write(&broken, "func ( { @").unwrap();
    let broken_check = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(&broken)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&broken);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(broken_check.status.code(), Some(1), "{broken_check:?}");
    assert_eq!(kor1_stdout(&broken_check).trim(), "KOR1_CHECK_PARSE_FAIL");
}

/// Unix process exit codes are 8-bit, so a KOR `i32` return value is
/// truncated by the OS (720 exits as 208, 1467 as 187). Windows keeps
/// the full 32-bit code.
fn expected_exit(code: i32) -> Option<i32> {
    if cfg!(windows) {
        Some(code)
    } else {
        Some(code & 0xFF)
    }
}

fn host_exe(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "kor-e2e-{}-{label}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ))
}

fn remove_exe_debuginfo(exe: &Path) {
    if let Some(stem) = exe.file_stem() {
        let mut parent = exe.parent().unwrap_or(Path::new("")).to_path_buf();
        parent.push(stem);
        parent.set_extension("pdb");
        let _ = std::fs::remove_file(&parent);
    }
    let _ = std::fs::remove_file(exe);
}

fn runs_on_host(source: &Path, expected: &str) {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(source)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(expected),
        "{output:?}"
    );
}

fn builds_executable_returning(source: &Path, label: &str, expected: i32) {
    let exe = host_exe(label);
    remove_exe_debuginfo(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("build")
        .arg(source)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(&exe).output().unwrap();
    remove_exe_debuginfo(&exe);
    assert_eq!(run.status.code(), expected_exit(expected), "{run:?}");
}

fn emits_and_verifies_kbc(source: &Path, label: &str) {
    let path = temp_kbc(label);
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(source)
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
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("OK: KBC2 verified"),
        "{verify:?}"
    );
}

#[test]
fn runs_unary_not_and_coercion_on_the_host() {
    runs_on_host(&fixture("unary_not_and_coercion.kr"), "result = 61");
}

#[test]
fn builds_unary_not_and_coercion_executable() {
    builds_executable_returning(&fixture("unary_not_and_coercion.kr"), "unary-not", 61);
}

#[test]
fn emits_and_verifies_kbc_for_unary_not_and_coercion() {
    emits_and_verifies_kbc(&fixture("unary_not_and_coercion.kr"), "unary-not");
}

#[test]
fn runs_nested_if_early_return_on_the_host() {
    runs_on_host(&fixture("nested_if_early_return.kr"), "result = 244");
}

#[test]
fn builds_nested_if_early_return_executable() {
    builds_executable_returning(&fixture("nested_if_early_return.kr"), "nested-if", 244);
}

#[test]
fn emits_and_verifies_kbc_for_nested_if_early_return() {
    emits_and_verifies_kbc(&fixture("nested_if_early_return.kr"), "nested-if");
}

#[test]
fn runs_defer_in_loop_if_on_the_host() {
    runs_on_host(&fixture("defer_in_loop_if.kr"), "result = 152");
}

#[test]
fn builds_defer_in_loop_if_executable() {
    builds_executable_returning(&fixture("defer_in_loop_if.kr"), "defer-loop-if", 152);
}

#[test]
fn emits_and_verifies_kbc_for_defer_in_loop_if() {
    emits_and_verifies_kbc(&fixture("defer_in_loop_if.kr"), "defer-loop-if");
}

#[test]
fn runs_transitive_method_resolution_on_the_host() {
    runs_on_host(
        &fixture("transitive_method_resolution/main.kr"),
        "result = 42",
    );
}

#[test]
fn builds_transitive_method_resolution_executable() {
    builds_executable_returning(
        &fixture("transitive_method_resolution/main.kr"),
        "transitive-method",
        42,
    );
}

#[test]
fn emits_and_verifies_kbc_for_transitive_method_resolution() {
    emits_and_verifies_kbc(
        &fixture("transitive_method_resolution/main.kr"),
        "transitive-method",
    );
}

// Stage-0 bridge coverage: `kor ir emit` -> `ir verify` -> `ir run` -> `ir build`.
// The `ir run` half is asserted both against a literal expectation and against the
// `kor run` output for the same source, so a JIT-only or bridge-only regression
// turns red. `ir verify` prints the artifact's own blake3 prefix, which is not
// pinned here on purpose: it moves whenever the fixture changes.
#[test]
fn runs_and_builds_verified_kbc_via_kor_ir_subcommands() {
    fn result_line(bytes: &[u8]) -> Option<String> {
        String::from_utf8_lossy(bytes)
            .lines()
            .find(|line| line.starts_with("result = "))
            .map(str::to_owned)
    }

    let source = fixture("factorial_while.kr");
    let path = temp_kbc("ir-bridge");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(&source)
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    assert!(String::from_utf8_lossy(&emit.stdout).contains("omega \"program\""));

    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    assert!(verify.status.success(), "{verify:?}");
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("OK: KBC2 verified"),
        "{verify:?}"
    );

    let host_run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(host_run.status.success(), "{host_run:?}");
    let ir_run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(ir_run.status.success(), "{ir_run:?}");
    let ir_result = result_line(&ir_run.stdout);
    assert_eq!(ir_result.as_deref(), Some("result = 720"), "{ir_run:?}");
    assert_eq!(
        ir_result,
        result_line(&host_run.stdout),
        "kor ir run diverged from kor run"
    );

    let exe = host_exe("ir-bridge");
    remove_exe_debuginfo(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("build")
        .arg(&path)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let native = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&path);
    remove_exe_debuginfo(&exe);
    assert_eq!(native.status.code(), expected_exit(720), "{native:?}");
}

// ---------------------------------------------------------------- Sprint 22A · Stage-0 Q5

/// Writes an inline program next to the other temp artifacts so a regression can
/// be pinned without adding a file to the shared conformance corpus.
fn temp_source(label: &str, body: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("kor-e2e-{}-{label}.kr", std::process::id()));
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(body.as_bytes()).unwrap();
    file.flush().unwrap();
    path
}

fn emit(source: &Path, out: &Path) -> std::process::Output {
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(source)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(out);
    output
}

fn reported_result(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .find(|line| line.starts_with("result = "))
        .map(str::to_owned)
}

/// Stage-0 bug: a record field whose declaration is followed by a comment lost
/// its type annotation, because `parse_qual_ident` claimed the trailing trivia
/// and the node text then carried the comment into the type name. The field
/// interned as `void`, the struct shrank by one field, and every store into it
/// failed Q5 verification with `MemStore type mismatch`.
///
/// The expectation is two-sided: `ir emit` only goes green once the field keeps
/// its `u32`, and the value pins the layout, so a field that silently moved to a
/// different offset turns red even if the emit step passed.
#[test]
fn keeps_record_field_types_across_trailing_and_leading_comments() {
    let source = temp_source(
        "commented-fields",
        r#"module q5.commented_fields

export struct Triple {
    export a: u32 // trailing comment after a scalar field
    export b: u32
    /// doc comment before the next field
    export c: u32
}

export func total(t: Triple): u32 {
    let acc = t.a // comment after a field read
    acc += t.b
    acc += t.c
    return acc
}

export func main(): u32 {
    const t = Triple { a: 10, b: 20, c: 4 }
    return total(t)
}
"#,
    );
    let kbc = temp_kbc("commented-fields");
    let emitted = emit(&source, &kbc);
    assert!(
        emitted.status.success(),
        "ir emit failed: {}",
        String::from_utf8_lossy(&emitted.stderr)
    );

    let run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&source);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        reported_result(&run.stdout).as_deref(),
        Some("result = 34"),
        "{run:?}"
    );
}

/// Stage-0 bug: binding an aggregate local to a read-only place (`let cur = p`
/// where `p` is an `in` parameter) aliased the borrowed pointer while declaring
/// the slot exclusive. A `while` loop carrying that binding then fed a `ptr.ro`
/// initial value to a Theta parameter sized `ptr.rw`, which Q5 rejected with
/// `value type mismatch`. The binding now owns a private copy.
///
/// The count is asserted, not just the exit status: an implementation that
/// skipped the copy step entirely would emit a valid graph and still be wrong,
/// so the loop trip count has to land on the copied value.
#[test]
fn verifies_aggregate_binding_carried_through_a_loop() {
    let source = temp_source(
        "borrowed-carried",
        r#"module q5.borrowed_carried

export struct Pair {
    export lo: i32
    export hi: i32
}

export func climb(p: Pair, steps: i32): i32 {
    let cur = p
    let i = 0
    while i < steps {
        if cur.lo >= 8 {
            break
        }
        cur = Pair { lo: cur.lo + 1, hi: cur.hi }
        i += 1
    }
    return cur.lo + i
}

export func main(): i32 {
    return climb(Pair { lo: 1, hi: 7 }, 10)
}
"#,
    );
    let kbc = temp_kbc("borrowed-carried");
    let emitted = emit(&source, &kbc);
    assert!(
        emitted.status.success(),
        "ir emit failed: {}",
        String::from_utf8_lossy(&emitted.stderr)
    );

    let run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&source);
    assert!(run.status.success(), "{run:?}");
    // cur.lo walks 1..8 over 7 iterations, then breaks with i = 7.
    assert_eq!(
        reported_result(&run.stdout).as_deref(),
        Some("result = 15"),
        "{run:?}"
    );
}

#[test]
fn verifies_nested_early_return_of_aggregate_and_in_param() {
    let source = temp_source(
        "nested-early-agg",
        r#"module q5.nested_early_agg

export struct EVal {
    export f0: i32
    export f1: i32
    export f2: i32
}

func make_val(x: i32): EVal {
    return EVal { f0: x, f1: 1, f2: 2 }
}

func nested(x: i32): EVal {
    if x > 0 {
        if x > 1 {
            return make_val(x)
        }
    }
    return make_val(0)
}

func nested_in(in e: EVal, cond: bool): EVal {
    if cond {
        if true {
            return e
        }
    }
    return e
}

export func main(): i32 {
    let a = nested(5)
    let b = nested_in(a, true)
    return a.f0 + b.f0
}
"#,
    );
    let kbc = temp_kbc("nested-early-agg");
    let emitted = emit(&source, &kbc);
    assert!(
        emitted.status.success(),
        "ir emit failed: {}",
        String::from_utf8_lossy(&emitted.stderr)
    );
    let _ = std::fs::remove_file(&kbc);

    let run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&source);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        reported_result(&run.stdout).as_deref(),
        Some("result = 10"),
        "{run:?}"
    );
}

/// Stage-0 bridge for the Sprint 22A scalar suite: `ir emit` -> `ir verify` ->
/// `ir run` -> `ir build` -> native exit code. Every construct the fixture uses
/// (recursion, byte/int switch ranges, inclusive `for`, guard, wrapping `+%`,
/// short-circuit division guard) has to survive all four steps with the same
/// value, so this is the reference the Stage-1 self-hosting run is measured
/// against.
#[test]
fn bridges_stage1_kir_scalar_suite_via_kor_ir_subcommands() {
    let source = fixture("stage1_kir_scalar_suite.kr");
    let path = temp_kbc("stage1-scalar");
    let emit = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("emit")
        .arg(&source)
        .arg("--out")
        .arg(&path)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    assert!(String::from_utf8_lossy(&emit.stdout).contains("omega \"program\""));

    let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("verify")
        .arg(&path)
        .output()
        .unwrap();
    assert!(verify.status.success(), "{verify:?}");
    assert!(
        String::from_utf8_lossy(&verify.stdout).contains("OK: KBC2 verified"),
        "{verify:?}"
    );

    let host_run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(host_run.status.success(), "{host_run:?}");
    let ir_run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(ir_run.status.success(), "{ir_run:?}");
    let ir_result = reported_result(&ir_run.stdout);
    assert_eq!(ir_result.as_deref(), Some("result = 197"), "{ir_run:?}");
    assert_eq!(
        ir_result,
        reported_result(&host_run.stdout),
        "kor ir run diverged from kor run"
    );

    let exe = host_exe("stage1-scalar");
    remove_exe_debuginfo(&exe);
    let build = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("build")
        .arg(&path)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let native = Command::new(&exe).output().unwrap();
    let _ = std::fs::remove_file(&path);
    remove_exe_debuginfo(&exe);
    assert_eq!(native.status.code(), Some(197), "{native:?}");
}

// ---------------------------------------------------------------- Sprint 22A · Stage-1

/// The full self-hosting chain: kor1 lowers a `.kr` program to KBC2 by itself,
/// and the Rust toolchain only verifies, JITs and links the artifact kor1 wrote.
/// All five steps are asserted separately on purpose. A lowering gap that drops
/// an item out of the module still produces a *verifiable* graph whose `main`
/// returns a wrong constant, so `ir verify` alone proves nothing; the JIT value
/// and the native exit code are what pin the semantics, and the `kor run`
/// cross-check keeps the expectation honest.
///
/// The program list is limited to fixtures inside the Stage-1 lowering domain:
/// scalar-typed functions with `in`-mode parameters, int/bool/range/wildcard
/// switch patterns and no `defer`/`throw`/`raw`/aggregate values. Fixtures that
/// lean on enums, optionals or slices (switch_exhaustive, unary_not_and_coercion,
/// loop_break_continue, large_state_machine) are deliberately absent:
/// `kir/lower.kr` drops items whose signature is outside the scalar domain and
/// `kir/ctrl.kr` turns a never-matching arm into a constant-false condition, so
/// those programs would emit valid graphs with wrong values.
#[test]
fn emits_and_runs_stage1_kir_programs() {
    let kor1 = build_kor1_stage1("kor1-emit");

    for (name, expected, marker) in [
        ("stage1_kir_scalar_suite.kr", 197_i32, None),
        ("factorial_while.kr", 720, None),
        ("nested_if_early_return.kr", 244, None),
        ("arithmetic_modes.kr", 43, None),
        ("ergonomics_switch_and_shorthands.kr", 213, None),
        ("nested_guard_blocks.kr", 58, None),
        ("defer_in_loop_if.kr", 152, None),
        ("unary_not_and_coercion.kr", 61, None),
        ("transitive_method_resolution/main.kr", 42, None),
        (
            "stage1_kir_systems_suite/main.kr",
            172,
            Some("STAGE1_SYS_OK"),
        ),
        ("stage1_generic_nested_suite.kr", 148, None),
        ("kor_lex_tool/main.kr", 33, Some("LEX_SAMPLE_OK")),
        ("kor1/main.kr", 42, Some("KOR1_SELFTEST_OK")),
    ] {
        let source = if name == "kor1/main.kr" {
            kor1_root().join(name)
        } else {
            fixture(name)
        };
        let label = name.trim_end_matches(".kr").replace('/', "-");
        let kbc = temp_kbc(&label);
        let exe = host_exe(&label);
        remove_exe_debuginfo(&exe);

        let emit = Command::new(&kor1)
            .arg("emit")
            .arg(&source)
            .arg("-o")
            .arg(&kbc)
            .output()
            .unwrap();
        assert!(emit.status.success(), "{name}: {emit:?}");
        assert!(
            kor1_stdout(&emit).contains("KOR1_EMIT_OK"),
            "{name}: {emit:?}"
        );

        let verify = Command::new(env!("CARGO_BIN_EXE_kor"))
            .arg("ir")
            .arg("verify")
            .arg(&kbc)
            .output()
            .unwrap();
        assert!(verify.status.success(), "{name}: {verify:?}");
        let verify_stdout = String::from_utf8_lossy(&verify.stdout);
        assert!(
            verify_stdout.contains("OK: KBC2 verified")
                || verify_stdout.contains("OK: KBC3 verified"),
            "{name}: {verify:?}"
        );

        let expected_line = format!("result = {expected}");
        if name != "kor1/main.kr" {
            let reference = Command::new(env!("CARGO_BIN_EXE_kor"))
                .arg("run")
                .arg(&source)
                .output()
                .unwrap();
            assert!(reference.status.success(), "{name}: {reference:?}");
            assert_eq!(
                reported_result(&reference.stdout).as_deref(),
                Some(expected_line.as_str()),
                "{name}: stale Stage-0 expectation"
            );
        }

        let ir_run = Command::new(env!("CARGO_BIN_EXE_kor"))
            .arg("ir")
            .arg("run")
            .arg(&kbc)
            .output()
            .unwrap();
        assert!(ir_run.status.success(), "{name}: {ir_run:?}");
        assert_eq!(
            reported_result(&ir_run.stdout).as_deref(),
            Some(expected_line.as_str()),
            "{name}: kor1 emit produced the wrong value"
        );
        if let Some(needle) = marker {
            assert!(
                String::from_utf8_lossy(&ir_run.stdout).contains(needle),
                "{name}: missing {needle} in ir run stdout: {ir_run:?}"
            );
        }

        let native_build = Command::new(env!("CARGO_BIN_EXE_kor"))
            .arg("ir")
            .arg("build")
            .arg(&kbc)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(native_build.status.success(), "{name}: {native_build:?}");
        let native = Command::new(&exe).output().unwrap();
        let _ = std::fs::remove_file(&kbc);
        remove_exe_debuginfo(&exe);
        assert_eq!(
            native.status.code(),
            expected_exit(expected),
            "{name}: {native:?}"
        );
        if let Some(needle) = marker {
            assert!(
                String::from_utf8_lossy(&native.stdout).contains(needle),
                "{name}: missing {needle} in native stdout: {native:?}"
            );
        }
    }

    let _ = std::fs::remove_file(&kor1);
}

#[test]
fn builds_and_runs_standalone_with_kor1_capi() {
    let kor1 = build_kor1_stage1("kor1-capi");

    let run_scalar = Command::new(&kor1)
        .arg("run")
        .arg(fixture("stage1_kir_scalar_suite.kr"))
        .output()
        .unwrap();
    assert!(run_scalar.status.success(), "{run_scalar:?}");
    assert!(
        kor1_stdout(&run_scalar).contains("result = 197"),
        "{run_scalar:?}"
    );

    let run_sys = Command::new(&kor1)
        .arg("run")
        .arg(fixture("stage1_kir_systems_suite/main.kr"))
        .output()
        .unwrap();
    assert!(run_sys.status.success(), "{run_sys:?}");
    let run_sys_stdout = kor1_stdout(&run_sys);
    assert!(run_sys_stdout.contains("STAGE1_SYS_OK"), "{run_sys:?}");
    assert!(run_sys_stdout.contains("result = 172"), "{run_sys:?}");

    let sys_exe = temp_exe("kor1-capi-sys");
    remove_exe_debuginfo(&sys_exe);
    let build_sys = Command::new(&kor1)
        .arg("build")
        .arg(fixture("stage1_kir_systems_suite/main.kr"))
        .arg("-o")
        .arg(&sys_exe)
        .output()
        .unwrap();
    assert!(build_sys.status.success(), "{build_sys:?}");
    assert!(
        kor1_stdout(&build_sys).contains("KOR1_BUILD_OK"),
        "{build_sys:?}"
    );
    let native = Command::new(&sys_exe).output().unwrap();
    remove_exe_debuginfo(&sys_exe);
    assert_eq!(native.status.code(), Some(172), "{native:?}");
    assert!(
        String::from_utf8_lossy(&native.stdout).contains("STAGE1_SYS_OK"),
        "{native:?}"
    );

    let kbc = temp_kbc("kor1-capi");
    let emit = Command::new(&kor1)
        .arg("emit")
        .arg(fixture("stage1_kir_scalar_suite.kr"))
        .arg("-o")
        .arg(&kbc)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");
    let verify = Command::new(&kor1)
        .arg("verify")
        .arg(&kbc)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&kbc);
    assert!(verify.status.success(), "{verify:?}");
    assert!(
        kor1_stdout(&verify).contains("KOR1_VERIFY_OK"),
        "{verify:?}"
    );

    remove_exe_debuginfo(&kor1);
}

#[test]
fn bootstraps_kor1_standalone_stage1_to_stage2_to_stage3() {
    let kor1_main = kor1_root().join("kor1/main.kr");

    ensure_capi_staticlib();
    let kor1_s1 = host_exe("kor1-s1");
    let kor1_s2 = host_exe("kor1-s2");
    let kor1_s3 = host_exe("kor1-s3");
    let stage2_kbc = temp_kbc("kor1-stage2");
    let stage3_kbc = temp_kbc("kor1-stage3");

    remove_exe_debuginfo(&kor1_s1);
    remove_exe_debuginfo(&kor1_s2);
    remove_exe_debuginfo(&kor1_s3);
    let _ = std::fs::remove_file(&stage2_kbc);
    let _ = std::fs::remove_file(&stage3_kbc);

    // The seed produces only the first self-hosted binary.
    let compressed = std::fs::read(kor1_root().join("seed/kor1.kbc.zlib")).unwrap();
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    let seed_kbc = temp_kbc("kor1-seed-src");
    std::fs::write(&seed_kbc, &raw).unwrap();
    let build_s1 = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("build")
        .arg(&seed_kbc)
        .arg("-o")
        .arg(&kor1_s1)
        .output()
        .unwrap();
    assert!(build_s1.status.success(), "{build_s1:?}");

    // From here on the Rust CLI is never invoked: s1 builds s2, s2 builds s3.
    let build_s2 = Command::new(&kor1_s1)
        .arg("build")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&kor1_s2)
        .output()
        .unwrap();
    assert!(build_s2.status.success(), "{build_s2:?}");
    assert!(
        kor1_stdout(&build_s2).contains("KOR1_BUILD_OK"),
        "{build_s2:?}"
    );

    let build_s3 = Command::new(&kor1_s2)
        .arg("build")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&kor1_s3)
        .output()
        .unwrap();
    assert!(build_s3.status.success(), "{build_s3:?}");
    assert!(
        kor1_stdout(&build_s3).contains("KOR1_BUILD_OK"),
        "{build_s3:?}"
    );

    let selftest_s3 = Command::new(&kor1_s3).output().unwrap();
    assert_eq!(selftest_s3.status.code(), Some(42), "{selftest_s3:?}");
    assert!(
        kor1_stdout(&selftest_s3).contains("KOR1_SELFTEST_OK"),
        "{selftest_s3:?}"
    );

    let check_s3 = Command::new(&kor1_s3)
        .arg("check")
        .arg("--machine")
        .arg(&kor1_main)
        .output()
        .unwrap();
    assert_eq!(check_s3.status.code(), Some(0), "{check_s3:?}");
    let check_stdout = kor1_stdout(&check_s3);
    assert!(check_stdout.starts_with("KOR1_CHECK_OK"), "{check_stdout}");
    assert!(
        !check_stdout
            .lines()
            .any(|line| line.starts_with("KOR1_DIAG")),
        "{check_stdout}"
    );

    let run_s3 = Command::new(&kor1_s3)
        .arg("run")
        .arg(fixture("stage1_kir_systems_suite/main.kr"))
        .output()
        .unwrap();
    assert!(run_s3.status.success(), "{run_s3:?}");
    let run_stdout = kor1_stdout(&run_s3);
    assert!(run_stdout.contains("STAGE1_SYS_OK"), "{run_stdout}");
    assert!(run_stdout.contains("result = 172"), "{run_stdout}");

    // The fixed point: s1 and s2 encode the kor1 source bit-identically.
    let emit_s2 = Command::new(&kor1_s1)
        .arg("emit")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&stage2_kbc)
        .output()
        .unwrap();
    assert!(emit_s2.status.success(), "{emit_s2:?}");
    let emit_s3 = Command::new(&kor1_s2)
        .arg("emit")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&stage3_kbc)
        .output()
        .unwrap();
    assert!(emit_s3.status.success(), "{emit_s3:?}");

    let stage2_bytes = std::fs::read(&stage2_kbc).unwrap();
    let stage3_bytes = std::fs::read(&stage3_kbc).unwrap();
    assert_eq!(
        stage2_bytes,
        stage3_bytes,
        "stage2.kbc ({} bytes) and stage3.kbc ({} bytes) are not bit-identical",
        stage2_bytes.len(),
        stage3_bytes.len()
    );

    remove_exe_debuginfo(&kor1_s1);
    remove_exe_debuginfo(&kor1_s2);
    remove_exe_debuginfo(&kor1_s3);
    let _ = std::fs::remove_file(&stage2_kbc);
    let _ = std::fs::remove_file(&stage3_kbc);
}

#[test]
fn gates_statements_after_if_else_early_return_and_stage1_enum_switch() {
    let source = temp_source(
        "if-else-early-return-enum-switch",
        r#"module q5.early_return_enum_switch

enum K {
    Func
    ExternFunc
    Struct
    Class
    Enum
}

func pushOnFallthrough(kind: i32, flag: bool, inout sum: i32): i32 {
    let base: i32 = 0
    if kind == 0 {
        base = 10
    } else if kind == 1 {
        if flag {
            sum += 100
            return 1
        }
        sum += 200
        return 2
    } else {
        return 3
    }
    sum += base + 1
    return 4
}

func testEnumSwitch(k: K): i32 {
    return switch k {
        K.Enum => 1
        _ => 2
    }
}

export func main(): i32 {
    let sum: i32 = 0
    let r1 = pushOnFallthrough(0, true, inout sum)
    let r2 = pushOnFallthrough(1, true, inout sum)
    let r3 = pushOnFallthrough(2, false, inout sum)
    let sw = testEnumSwitch(K.Func) * 10000
        + testEnumSwitch(K.ExternFunc) * 1000
        + testEnumSwitch(K.Struct) * 100
        + testEnumSwitch(K.Class) * 10
        + testEnumSwitch(K.Enum)
    return sum + r1 + r2 + r3 + sw
}
"#,
    );

    let stage0 = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(stage0.status.success(), "{stage0:?}");
    assert_eq!(
        reported_result(&stage0.stdout).as_deref(),
        Some("result = 22340"),
        "{stage0:?}"
    );

    let kor1 = build_kor1_stage1("kor1-enum-switch");

    let kbc = temp_kbc("enum-switch");
    let emit = Command::new(&kor1)
        .arg("emit")
        .arg(&source)
        .arg("-o")
        .arg(&kbc)
        .output()
        .unwrap();
    assert!(emit.status.success(), "{emit:?}");

    let ir_run = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("run")
        .arg(&kbc)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&kbc);
    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&kor1);
    assert!(ir_run.status.success(), "{ir_run:?}");
    assert_eq!(
        reported_result(&ir_run.stdout).as_deref(),
        Some("result = 22340"),
        "{ir_run:?}"
    );
}

#[test]
fn bootstraps_kor1_from_portable_kbc_seed() {
    use sha2::{Digest, Sha256};

    fn hex_upper(bytes: &[u8]) -> String {
        let mut out = String::new();
        for byte in bytes {
            out.push_str(&format!("{byte:02X}"));
        }
        out
    }

    let root = kor1_root();
    let manifest_text = std::fs::read_to_string(root.join("seed/MANIFEST.toml")).unwrap();
    let manifest: toml::Value = toml::from_str(&manifest_text).unwrap();
    let compressed = std::fs::read(root.join("seed/kor1.kbc.zlib")).unwrap();
    assert_eq!(
        compressed.len() as i64,
        manifest["compressed_bytes"].as_integer().unwrap()
    );
    assert_eq!(
        hex_upper(&Sha256::digest(&compressed)),
        manifest["compressed_sha256"].as_str().unwrap()
    );
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    assert_eq!(
        raw.len() as i64,
        manifest["raw_bytes"].as_integer().unwrap()
    );
    assert_eq!(
        hex_upper(&Sha256::digest(&raw)),
        manifest["raw_sha256"].as_str().unwrap()
    );

    ensure_capi_staticlib();
    let kor1_main = root.join("kor1/main.kr");
    let seed_dir = std::env::temp_dir().join(format!("kor-e2e-{}-seed-boot", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed_dir);
    std::fs::create_dir_all(&seed_dir).unwrap();
    let seed_kbc = seed_dir.join("seed.kbc");
    std::fs::write(&seed_kbc, &raw).unwrap();
    let s1 = host_exe("kor1-seed-s1");
    let s2 = host_exe("kor1-seed-s2");
    let stage2_kbc = temp_kbc("seed-stage2");
    let stage3_kbc = temp_kbc("seed-stage3");
    remove_exe_debuginfo(&s1);
    remove_exe_debuginfo(&s2);
    let _ = std::fs::remove_file(&stage2_kbc);
    let _ = std::fs::remove_file(&stage3_kbc);

    let build_s1 = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("ir")
        .arg("build")
        .arg(&seed_kbc)
        .arg("-o")
        .arg(&s1)
        .output()
        .unwrap();
    assert!(build_s1.status.success(), "{build_s1:?}");

    let build_s2 = Command::new(&s1)
        .arg("build")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&s2)
        .output()
        .unwrap();
    assert!(build_s2.status.success(), "{build_s2:?}");

    let emit_s2 = Command::new(&s1)
        .arg("emit")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&stage2_kbc)
        .output()
        .unwrap();
    assert!(emit_s2.status.success(), "{emit_s2:?}");
    let emit_s3 = Command::new(&s2)
        .arg("emit")
        .arg(&kor1_main)
        .arg("-o")
        .arg(&stage3_kbc)
        .output()
        .unwrap();
    assert!(emit_s3.status.success(), "{emit_s3:?}");
    assert_eq!(
        std::fs::read(&stage2_kbc).unwrap(),
        std::fs::read(&stage3_kbc).unwrap()
    );

    let check = Command::new(&s2)
        .arg("check")
        .arg("--machine")
        .arg(&kor1_main)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(0), "{check:?}");
    let stdout = kor1_stdout(&check);
    assert!(stdout.starts_with("KOR1_CHECK_OK"), "{stdout}");
    assert!(
        !stdout.lines().any(|line| line.starts_with("KOR1_DIAG")),
        "{stdout}"
    );

    remove_exe_debuginfo(&s1);
    remove_exe_debuginfo(&s2);
    let _ = std::fs::remove_file(&stage2_kbc);
    let _ = std::fs::remove_file(&stage3_kbc);
    let _ = std::fs::remove_dir_all(&seed_dir);
}

// The self-hosted formatter must be lossless and strictly idempotent over the
// whole kor1 tree and the 0.0.2 corpus, and `kor1 check` must render spans in
// both its human and machine modes.
#[test]
fn formats_kor1_and_0_0_2_corpus_idempotently_and_renders_spans() {
    let exe = build_kor1_stage1("kor1-fmt-diag");

    let fmt_once = |source: &Path| -> String {
        let out = Command::new(&exe)
            .arg("fmt")
            .arg("--stdout")
            .arg(source)
            .output()
            .unwrap();
        assert!(out.status.success(), "{source:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };

    let scratch = std::env::temp_dir().join(format!("kor-e2e-{}-fmt", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let mut checked = 0;
    let mut sources = Vec::new();
    fn collect_kr(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_kr(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "kr") {
                out.push(path);
            }
        }
    }
    collect_kr(&kor1_root().join("kor1"), &mut sources);
    collect_kr(
        &kor1_root().join("tests/conformance/0.0.2/positive"),
        &mut sources,
    );
    for source in &sources {
        let first = fmt_once(source);
        let second_path = scratch.join(format!("pass2_{checked}.kr"));
        std::fs::write(&second_path, &first).unwrap();
        let second = fmt_once(&second_path);
        assert_eq!(first, second, "not idempotent: {}", source.display());
        checked += 1;
    }
    assert!(checked >= 40, "formatted only {checked} files");

    // 0.0.2 syntax survives byte-for-byte where it is literal text.
    let fmt_fixture =
        kor1_root().join("tests/conformance/0.0.2/positive/fmt_numbers_and_edge_cases/main.kr");
    let fmt_text = fmt_once(&fmt_fixture);
    assert!(
        fmt_text.contains(
            "f\"min={-9223372036854775808} hex={255:04X} pi={3.14159:.2} fill={hi:.>6} pick={if ok { 7 } else { 8 }}\""
        ),
        "{fmt_text}"
    );
    let pal_text = fmt_once(&kor1_root().join("kor1/sys/pal.kr"));
    assert!(pal_text.contains("u8 ro*"), "{pal_text}");

    // A deliberately messy 0.0.2 file: format, then prove the comments and the
    // 0.0.2 syntax survived and the formatted program still runs.
    let ugly = scratch.join("ugly.kr");
    std::fs::write(
        &ugly,
        "module main\n\n\n// keep me\n/* block */\nowned class T {\n    export id: i32\n    export inout func drop() { this.id=0 }\n}\nview struct V {\n    export left: i32[]\n}\nenum First { A, Shared }\nfunc main(): i32 {\n    let a: i32[2] = [1;2]\n    {\n        let t = T { id: 7 }\n    }\n    const f: First = First.Shared\n    if f==.Shared { return a[0]+6 }\n    return 0\n}\n",
    )
    .unwrap();
    let formatted = fmt_once(&ugly);
    for needle in [
        "// keep me",
        "/* block */",
        "owned class T {",
        "view struct V {",
        "f == .Shared",
    ] {
        assert!(
            formatted.contains(needle),
            "missing {needle:?} in\n{formatted}"
        );
    }
    let formatted_path = scratch.join("ugly_formatted.kr");
    std::fs::write(&formatted_path, &formatted).unwrap();
    assert_eq!(fmt_once(&formatted_path), formatted);
    let run = Command::new(&exe)
        .arg("run")
        .arg(&formatted_path)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("result = 7"),
        "{run:?}"
    );

    // Rich diagnostics keep the span: header, arrow, line:col, source line and
    // carets; `--machine` keeps the single-line contract the harness parses.
    let fixture_dir =
        kor1_root().join("tests/conformance/0.0.2/compile_fail/fmt_intlit_precision_err");
    let copied = scratch.join("rich");
    copy_sanitized(&fixture_dir, &copied);
    let target = copied.join("main.kr");
    let rich = Command::new(&exe)
        .arg("check")
        .arg(&target)
        .output()
        .unwrap();
    assert_eq!(rich.status.code(), Some(1), "{rich:?}");
    let rich_text = String::from_utf8_lossy(&rich.stdout);
    for needle in [
        "error[E0201]:",
        "-->",
        ":7:",
        "fmtTo(inout w, f\"{1:.2}\")",
        "^",
    ] {
        assert!(
            rich_text.contains(needle),
            "missing {needle:?} in\n{rich_text}"
        );
    }
    let machine = Command::new(&exe)
        .arg("check")
        .arg("--machine")
        .arg(&target)
        .output()
        .unwrap();
    assert!(machine.status.code() == Some(1), "{machine:?}");
    assert!(
        String::from_utf8_lossy(&machine.stdout).contains("KOR1_DIAG E0201"),
        "{machine:?}"
    );

    let _ = std::fs::remove_dir_all(&scratch);
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn runs_128_bit_scalars_through_the_stage0_pipeline() {
    let path = std::env::temp_dir().join(format!("kor-e2e-wide-{}.kr", std::process::id()));
    std::fs::write(
        &path,
        "module demo.wide\n\nexport func main(): i32 {\n  let a: u128 = 170141183460469231731687303715884105727\n  let b: u128 = 12345678901234567890\n  let q = a / b\n  let r = a % b\n  let mixed = (q << 4) | r\n  return mixed.toI32()\n}\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("run")
        .arg(&path)
        .arg("--stage0")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("result = -839909443"),
        "{output:?}"
    );
}
