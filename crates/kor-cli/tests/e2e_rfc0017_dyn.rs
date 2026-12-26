//! RFC-0017 §2.3: explicit dynamic capability slices (`dyn Iface.{m1, m2}`),
//! slice-level object-safety, and storable value positions.

use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn check(name: &str, source: &str) -> (bool, String) {
    let dir = std::env::temp_dir().join(format!("kor_rfc0017_dyn_{name}_{}", std::process::id()));
    if let Err(err) = std::fs::create_dir_all(&dir) {
        panic!("create temp dir: {err}");
    }
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    let out = match Command::new(kor_bin())
        .args(["check", "--stage0"])
        .arg(&path)
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("run kor: {err}"),
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

const PRELUDE: &str = r#"module main

export realm Realtime = allow { Alloc.Frame, Atomic }

export interface Store {
    in func len(): usize
    inout func read(inout dst: i32): i32
    inout func write(src: i32): i32
    in func map<U>(x: U): U
}

struct MemStore: Store {
    v: i32

    in func len(): usize => 1
    inout func read(inout dst: i32): i32 {
        dst = this.v
        return 1
    }
    inout func write(src: i32): i32 {
        this.v = src
        return 1
    }
    in func map<U>(x: U): U => x
}
"#;

#[test]
fn rfc0017_dyn_slice_ignores_unprojected_generic_method() {
    let source = format!(
        "{PRELUDE}\n{}",
        r#"export func isEmpty(in s: dyn Store.{len}): bool => s.len() == 0
export type ReadPlugin = dyn Store.{len} realm Realtime
"#,
    );
    let (ok, text) = check("ignores_generic", &source);
    assert!(ok, "expected clean check, got: {text}");
}

#[test]
fn rfc0017_dyn_slice_enforces_pola_on_unprojected_method() {
    let source = format!(
        "{PRELUDE}\n{}",
        r#"export func badWrite(inout s: dyn Store.{read}): i32 => s.write(1)
"#,
    );
    let (ok, text) = check("pola_denied", &source);
    assert!(!ok, "expected POLA rejection, got: {text}");
    assert!(
        text.contains("not in") || text.contains("E0250") || text.contains("E0251"),
        "unexpected diagnostic: {text}"
    );
}

#[test]
fn rfc0017_dyn_slice_rejects_generic_method_in_slice() {
    let source = format!(
        "{PRELUDE}\n{}",
        r#"export type BadPlugin = dyn Store.{map}
"#,
    );
    let (ok, text) = check("generic_in_slice", &source);
    assert!(!ok, "expected object-safety failure, got: {text}");
    assert!(
        text.contains("not object-safe") && text.contains("map"),
        "unexpected diagnostic: {text}"
    );
}

#[test]
fn rfc0017_dyn_slice_rejects_empty_slice() {
    let source = format!(
        "{PRELUDE}\n{}",
        r#"export type EmptyPlugin = dyn Store.{}
"#,
    );
    let (ok, text) = check("empty_slice", &source);
    assert!(!ok, "expected empty-slice rejection, got: {text}");
    assert!(text.contains("empty"), "unexpected diagnostic: {text}");
}

#[test]
fn rfc0017_dyn_slice_rejects_unknown_method_and_interface() {
    let bad_method = format!("{PRELUDE}\nexport type M = dyn Store.{{missing}}\n");
    let (ok, text) = check("unknown_method", &bad_method);
    assert!(!ok, "expected E0251, got: {text}");
    assert!(text.contains("E0251"), "missing E0251: {text}");

    let bad_iface = format!("{PRELUDE}\nexport type I = dyn NoSuch.{{read}}\n");
    let (ok, text) = check("unknown_iface", &bad_iface);
    assert!(!ok, "expected E0203, got: {text}");
    assert!(text.contains("E0203"), "missing E0203: {text}");
}
