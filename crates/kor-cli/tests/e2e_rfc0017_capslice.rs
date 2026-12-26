//! RFC-0017 Phase 2: projected capability slices (`s: Store.{read}`) with
//! least-privilege (POLA) enforcement in the Stage-0 Rust pipeline.

use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kor_rfc0017_capslice_{name}_{}",
        std::process::id()
    ));
    if let Err(err) = std::fs::create_dir_all(&dir) {
        panic!("create temp dir: {err}");
    }
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    path
}

fn run_kor(args: &[&str], path: &std::path::Path) -> (bool, String) {
    let mut cmd = Command::new(kor_bin());
    for arg in args {
        cmd.arg(arg);
    }
    let out = match cmd.arg(path).output() {
        Ok(output) => output,
        Err(err) => panic!("run kor: {err}"),
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

const STORE_BASE: &str = r#"module main

export interface Store {
    in func len(): i32
    inout func read(x: i32): i32
    inout func write(x: i32): i32
}

export struct MemStore : Store {
    export val: i32
    export count: i32

    export in func len(): i32 => this.count
    export inout func read(x: i32): i32 => this.val + x
    export inout func write(x: i32): i32 {
        this.val = x
        return x
    }
}
"#;

#[test]
fn rfc0017_capslice_projected_read_and_len_run_monomorphically() {
    let src = format!(
        "{STORE_BASE}
export func readOnly(inout s: Store.{{read}}): i32 {{
    return s.read(42)
}}

export func isEmpty(in s: Store.{{len}}): i32 {{
    return s.len()
}}

export func main(): i32 {{
    let m = MemStore {{ val: 0, count: 1 }}
    return readOnly(inout m) + isEmpty(in m) - 1
}}
"
    );
    let path = write_temp_kr("positive", &src);
    let (ok, text) = run_kor(&["run", "--stage0"], &path);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_capslice_multi_method_projection_runs_cleanly() {
    let src = format!(
        "{STORE_BASE}
export func readSized(inout s: Store.{{read, len}}): i32 {{
    return s.read(s.len())
}}

export func main(): i32 {{
    let m = MemStore {{ val: 40, count: 2 }}
    return readSized(inout m)
}}
"
    );
    let path = write_temp_kr("multi", &src);
    let (ok, text) = run_kor(&["run", "--stage0"], &path);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_capslice_rejects_method_outside_projection() {
    let src = format!(
        "{STORE_BASE}
export func badWrite(inout s: Store.{{read}}): i32 {{
    return s.write(1)
}}

export func main(): i32 => 0
"
    );
    let path = write_temp_kr("denied_method", &src);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected E0250 failure, got: {text}");
    assert!(text.contains("E0250"), "missing E0250: {text}");
    assert!(text.contains("write"), "offending method not named: {text}");
    assert!(text.contains("Store.{read}"), "slice not named: {text}");
}

#[test]
fn rfc0017_capslice_rejects_nonexistent_projected_method() {
    let src = format!(
        "{STORE_BASE}
export func badSlice(inout s: Store.{{nope}}): i32 {{
    return s.read(42)
}}

export func main(): i32 => 0
"
    );
    let path = write_temp_kr("unknown_method", &src);
    let (ok, text) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected E0251 failure, got: {text}");
    assert!(text.contains("E0251"), "missing E0251: {text}");
    assert!(text.contains("nope"), "offending method not named: {text}");
    assert!(text.contains("Store.{nope}"), "slice not named: {text}");
}
