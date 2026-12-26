use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kor_rfc0008_meta_for_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    path
}

fn run_check(name: &str, source: &str) -> (bool, String) {
    let path = write_temp_kr(name, source);
    let out = match Command::new(kor_bin())
        .args(["check", "--stage0"])
        .arg(&path)
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("run kor check: {err}"),
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), combined)
}

#[test]
fn meta_for_struct_fields_type_wrapper_and_shorthand() {
    let src = r#"module main

export struct Point {
    export x: i32
    private tag: i32
    export y: i32
    private pad: i32
}

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<Point>.fields {
        if f.isExport {
            total = total + f.index
        }
        if f.name == "y" {
            total = total + 1
        }
    }
    meta for f in Point.fields {
        total = total + f.index
    }
    return total
}
"#;
    let (ok, out) = run_check("struct_fields", src);
    assert!(ok, "expected check to succeed, got:\n{out}");
}

#[test]
fn meta_for_class_fields_ok() {
    let src = r#"module main

export class Node {
    export id: i32
    private next: i32
}

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<Node>.fields {
        if f.isExport {
            total = total + f.index
        }
    }
    return total
}
"#;
    let (ok, out) = run_check("class_fields", src);
    assert!(ok, "expected check to succeed, got:\n{out}");
}

#[test]
fn meta_for_enum_variants_ok() {
    let src = r#"module main

export enum Color {
    Red
    Green
    Blue
    Black
}

export func main(): i32 {
    let total: i32 = 0
    meta for v in Type<Color>.variants {
        if v.name == "Blue" {
            total = total + v.index
        }
    }
    meta for v in Color.variants {
        total = total + v.index + 1
    }
    return total
}
"#;
    let (ok, out) = run_check("enum_variants", src);
    assert!(ok, "expected check to succeed, got:\n{out}");
}

#[test]
fn meta_for_nested_loops_and_binding_restore() {
    let src = r#"module main

export struct Outer {
    export a: i32
    export b: i32
}

export struct Inner {
    export x: i32
    export y: i32
}

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<Outer>.fields {
        meta for g in Type<Inner>.fields {
            total = total + f.index + g.index
        }
        if f.isExport {
            total = total + 1
        }
    }
    return total
}
"#;
    let (ok, out) = run_check("nested", src);
    assert!(ok, "expected check to succeed, got:\n{out}");
}

#[test]
fn meta_for_rejects_variants_on_struct() {
    let src = r#"module main

export struct Point {
    export x: i32
    export y: i32
}

export func main(): i32 {
    let total: i32 = 0
    meta for v in Type<Point>.variants {
        total = total + v.index
    }
    return total
}
"#;
    let (ok, out) = run_check("non_enum", src);
    assert!(!ok, "expected failure, got:\n{out}");
    assert!(
        out.contains("E0260"),
        "expected E0260 diagnostic, got:\n{out}"
    );
}

#[test]
fn meta_for_rejects_fields_on_enum() {
    let src = r#"module main

export enum Color {
    Red
    Blue
}

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<Color>.fields {
        total = total + f.index
    }
    return total
}
"#;
    let (ok, out) = run_check("enum_fields", src);
    assert!(!ok, "expected failure, got:\n{out}");
    assert!(
        out.contains("E0260"),
        "expected E0260 diagnostic, got:\n{out}"
    );
}

#[test]
fn meta_for_rejects_fields_on_primitive() {
    let src = r#"module main

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<i32>.fields {
        total = total + f.index
    }
    return total
}
"#;
    let (ok, out) = run_check("primitive_fields", src);
    assert!(!ok, "expected failure, got:\n{out}");
    assert!(
        out.contains("E0260"),
        "expected E0260 diagnostic, got:\n{out}"
    );
}

#[test]
fn meta_for_rejects_unknown_reflection_member() {
    let src = r#"module main

export struct Point {
    export x: i32
}

export func main(): i32 {
    let total: i32 = 0
    meta for f in Type<Point>.unknown {
        total = total + 1
    }
    return total
}
"#;
    let (ok, out) = run_check("unknown_member", src);
    assert!(!ok, "expected failure, got:\n{out}");
    assert!(
        out.contains("E0260"),
        "expected E0260 diagnostic, got:\n{out}"
    );
}
