#![allow(clippy::unwrap_used)]

use std::io::{BufReader, Write};
use std::path::PathBuf;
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
        String::from_utf8_lossy(&output.stdout).contains("result = 32154"),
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
        String::from_utf8_lossy(&output.stdout).contains("result = 32432"),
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
    assert_eq!(run.status.code(), Some(1467), "{run:?}");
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
