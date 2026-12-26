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

#[test]
fn rfc0016_dps_operators_three_case_alias_contract() {
    let src = r#"module main

export struct Mat2 {
    export m0: i32
    export m1: i32
    export m2: i32
    export m3: i32
}

export pure func (in a: Mat2) * (in b: Mat2) -> (dst: Mat2) {
    dst.m0 = a.m0 * b.m0 + a.m1 * b.m2
    dst.m1 = a.m0 * b.m1 + a.m1 * b.m3
    dst.m2 = a.m2 * b.m0 + a.m3 * b.m2
    dst.m3 = a.m2 * b.m1 + a.m3 * b.m3
}

export func main(): i32 {
    let a = Mat2 { m0: 1, m1: 2, m2: 3, m3: 4 }
    let b = Mat2 { m0: 5, m1: 6, m2: 7, m3: 8 }
    // Case 1: fresh binding — pass `&res` directly, zero temporaries.
    let res = a * b
    // Case 2: provably disjoint local — pass `&res2` directly.
    let res2 = Mat2 { m0: 0, m1: 0, m2: 0, m3: 0 }
    res2 = a * b
    // Case 3: aliasing self-assign — temp then assign, exact product, zero UB.
    let m = Mat2 { m0: 1, m1: 2, m2: 3, m3: 4 }
    m = m * b
    if res.m0 != 19 { return -1 }
    if res.m1 != 22 { return -2 }
    if res.m2 != 43 { return -3 }
    if res.m3 != 50 { return -4 }
    if res2.m0 != 19 { return -5 }
    if res2.m1 != 22 { return -6 }
    if res2.m2 != 43 { return -7 }
    if res2.m3 != 50 { return -8 }
    if m.m0 != 19 { return -9 }
    if m.m1 != 22 { return -10 }
    if m.m2 != 43 { return -11 }
    if m.m3 != 50 { return -12 }
    // Aggregate `let` may alias its initializer: slot-based disjointness
    // detection must still fall back to a temp for exact results.
    let alias = a
    alias = alias * b
    if alias.m0 != 19 { return -13 }
    if alias.m1 != 22 { return -14 }
    if alias.m2 != 43 { return -15 }
    if alias.m3 != 50 { return -16 }
    return res.m0 + res2.m1 + m.m2 - 42
}
"#;
    let path = write_temp_kr("dps", src);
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
fn rfc0016_dps_rejects_class_destination() {
    let src = r#"module main

export class Box {
    export x: i32
}

export pure func (in a: Box) * (in b: Box) -> (dst: Box) {
    dst.x = a.x + b.x
}

export func main(): i32 {
    let a = Box { x: 1 }
    let b = Box { x: 2 }
    let c = a * b
    return c.x
}
"#;
    let path = write_temp_kr("dps_class", src);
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
        combined.contains("DPS destination must be a plain value (Trivial) struct type"),
        "missing non-Trivial DPS destination error: {combined}"
    );
}

#[test]
fn rfc0016_dps_requires_definite_init() {
    let src = r#"module main

export struct Pair {
    export x: i32
    export y: i32
}

export pure func (in a: Pair) + (in b: Pair) -> (dst: Pair) {
    dst.x = a.x + b.x
}

export func main(): i32 {
    let a = Pair { x: 1, y: 2 }
    let b = Pair { x: 3, y: 4 }
    let c = a + b
    return c.x
}
"#;
    let path = write_temp_kr("dps_init", src);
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
        combined.contains("not definitely initialized"),
        "missing definite-init error: {combined}"
    );
}

#[test]
fn rfc0016_dps_partial_if_then_finish_and_no_else_preserve_state() {
    let src = r#"module main

export struct Pair {
    export x: i32
    export y: i32
}

export pure func (in a: Pair) + (in b: Pair) -> (dst: Pair) {
    if a.x > b.x {
        dst.x = a.x
    } else {
        dst.x = b.x
    }
    if a.y > b.y {
        dst.y = a.y
    }
    dst.y = a.y + b.y
}

export func main(): i32 {
    let a = Pair { x: 1, y: 2 }
    let b = Pair { x: 3, y: 4 }
    let c = a + b
    return c.x + c.y
}
"#;
    let path = write_temp_kr("dps_partial_if", src);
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
    assert!(out.status.success(), "expected success, got: {combined}");
}

#[test]
fn rfc0016_dps_rejects_partial_branch_without_finish() {
    let src = r#"module main

export struct Pair {
    export x: i32
    export y: i32
}

export pure func (in a: Pair) + (in b: Pair) -> (dst: Pair) {
    if a.x > b.x {
        dst.x = a.x
        dst.y = a.y
    } else {
        dst.x = b.x
    }
}

export func main(): i32 {
    let a = Pair { x: 1, y: 2 }
    let b = Pair { x: 3, y: 4 }
    let c = a + b
    return c.x
}
"#;
    let path = write_temp_kr("dps_partial_fail", src);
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
        combined.contains("not definitely initialized"),
        "missing definite-init error: {combined}"
    );
}

#[test]
fn rfc0016_dps_block_init_is_tracked() {
    let src = r#"module main

export struct Pair {
    export x: i32
    export y: i32
}

export pure func (in a: Pair) + (in b: Pair) -> (dst: Pair) {
    {
        dst.x = a.x + b.x
        dst.y = a.y + b.y
    }
}

export func main(): i32 {
    let a = Pair { x: 1, y: 2 }
    let b = Pair { x: 3, y: 4 }
    let c = a + b
    return c.x + c.y
}
"#;
    let path = write_temp_kr("dps_block_init", src);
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
    assert!(out.status.success(), "expected success, got: {combined}");
}
