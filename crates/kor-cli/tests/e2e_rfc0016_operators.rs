use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kor_rfc0016_{name}_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    path
}

#[test]
fn rfc0016_operators_and_symmetric_left_to_right_order() {
    let src = r#"module main

export struct Vec2 {
    export x: i32
    export y: i32
}

export pure func (in a: Vec2) + (in b: Vec2): Vec2 {
    return Vec2 { x: a.x + b.x, y: a.y + b.y }
}

@symmetric
export pure func (in s: i32) * (in v: Vec2): Vec2 {
    return Vec2 { x: s * v.x, y: s * v.y }
}

export func getVec(inout log: i32): Vec2 {
    log = log * 10 + 1
    return Vec2 { x: 2, y: 3 }
}

export func getScale(inout log: i32): i32 {
    log = log * 10 + 2
    return 4
}

export func main(): i32 {
    let a = Vec2 { x: 1, y: 2 }
    let b = Vec2 { x: 3, y: 4 }
    let c = a + b
    let d = 2 * a
    let log: i32 = 0
    let e = getVec(inout log) * getScale(inout log)
    if log != 12 { return -1 }
    return c.x + c.y + d.x + d.y + e.x + e.y + 6
}
"#;
    let path = write_temp_kr("sym", src);
    let out = match Command::new(kor_bin())
        .args(["run", "--stage0"])
        .arg(&path)
        .output()
    {
        Ok(output) => output,
        Err(err) => panic!("run kor: {err}"),
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout={stdout}\nstderr={stderr}");
    assert!(
        stdout.contains("result = 42"),
        "stdout={stdout}\nstderr={stderr}"
    );
}

#[test]
fn rfc0016_reject_emits_custom_reason_and_symmetric_validates() {
    let src = r#"module main

export struct Vec2 {
    export x: i32
    export y: i32
}

@reject("Vec2 * Vec2 is ambiguous; use dot or cross")
export pure func (in a: Vec2) * (in b: Vec2): i32

@symmetric
export pure func (in a: Vec2) - (in b: i32): Vec2 {
    return a
}

export func main(): i32 {
    let a = Vec2 { x: 1, y: 2 }
    let b = Vec2 { x: 3, y: 4 }
    return a * b
}
"#;
    let path = write_temp_kr("rej", src);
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
    assert!(!out.status.success(), "expected failure, got: {combined}");
    assert!(
        combined.contains("Vec2 * Vec2 is ambiguous; use dot or cross"),
        "missing custom reject reason: {combined}"
    );
    assert!(
        combined.contains("@symmetric is not allowed on this operator"),
        "missing symmetric operator error: {combined}"
    );
}
