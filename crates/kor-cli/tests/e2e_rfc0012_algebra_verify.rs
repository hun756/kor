use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kor_rfc0012_{name}_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("main.kr");
    if let Err(err) = std::fs::write(&path, source) {
        panic!("write temp .kr: {err}");
    }
    path
}

fn run_kor(args: &[&str], path: &std::path::Path) -> (bool, String) {
    let out = match Command::new(kor_bin()).args(args).arg(path).output() {
        Ok(output) => output,
        Err(err) => panic!("run kor {:?}: {err}", args),
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), combined)
}

#[test]
fn rfc0012_commutative_homogeneous_operator_passes_and_runs() {
    let src = r#"module main

export struct BitMask {
    export bits: i32
}

@commutative
@verify
export pure func (in a: BitMask) | (in b: BitMask): BitMask {
    return BitMask { bits: a.bits | b.bits }
}

export func main(): i32 {
    let a = BitMask { bits: 34 }
    let b = BitMask { bits: 10 }
    let c = a | b
    return c.bits
}
"#;
    let path = write_temp_kr("comm_ok", src);
    let (ok, output) = run_kor(&["run", "--stage0"], &path);
    assert!(ok, "expected success, got:\n{output}");
    assert!(
        output.contains("result = 42"),
        "expected result = 42, got:\n{output}"
    );
}

#[test]
fn rfc0012_commutative_rejects_heterogeneous_operator() {
    let src = r#"module main

export struct Vec2 {
    export x: i32
    export y: i32
}

@commutative
export pure func (in s: i32) * (in v: Vec2): Vec2 {
    return Vec2 { x: s * v.x, y: s * v.y }
}

export func main(): i32 => 0
"#;
    let path = write_temp_kr("comm_het", src);
    let (ok, output) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected failure, got:\n{output}");
    assert!(
        output.contains("@commutative requires homogeneous operands"),
        "missing heterogeneous error:\n{output}"
    );
}

#[test]
fn rfc0012_commutative_rejects_non_operator_and_symmetric_combo() {
    let src = r#"module main

export struct Mask {
    export v: i32
}

@commutative
export pure func notAnOp(in a: i32, in b: i32): i32 => a + b

@commutative
@symmetric
export pure func (in a: Mask) + (in b: Mask): Mask {
    return Mask { v: a.v + b.v }
}

@commutative
export pure func (in a: Mask) - (in b: Mask): Mask {
    return Mask { v: a.v - b.v }
}

export func main(): i32 => 0
"#;
    let path = write_temp_kr("comm_bad", src);
    let (ok, output) = run_kor(&["check", "--stage0"], &path);
    assert!(!ok, "expected failure, got:\n{output}");
    assert!(
        output.contains("@commutative is only valid on binary operator declarations"),
        "missing non-operator error:\n{output}"
    );
    assert!(
        output.contains("@commutative and @symmetric cannot be combined"),
        "missing combo error:\n{output}"
    );
    assert!(
        output.contains("@commutative is not allowed on this operator"),
        "missing disallowed operator error:\n{output}"
    );
}

#[test]
fn rfc0012_verify_accepts_pure_and_rejects_effectful_or_raw() {
    let ok_src = r#"module main

@verify
export pure func clampPositive(in x: i32): i32 {
    if x < 0 { return 0 }
    return x
}

export func main(): i32 => clampPositive(42)
"#;
    let ok_path = write_temp_kr("verify_ok", ok_src);
    let (ok, output) = run_kor(&["check", "--stage0"], &ok_path);
    assert!(ok, "expected success, got:\n{output}");

    let bad_src = r#"module main

@verify
export func readThing(): i32 uses { Fs.Read } => 1

@verify
export raw func unsafeThing(): i32 => 2

export func main(): i32 => 0
"#;
    let bad_path = write_temp_kr("verify_bad", bad_src);
    let (ok, output) = run_kor(&["check", "--stage0"], &bad_path);
    assert!(!ok, "expected failure, got:\n{output}");
    assert!(
        output.contains("E0274"),
        "expected E0274 for @verify violations:\n{output}"
    );
    assert!(
        output.contains("@verify requires a pure function without side effects"),
        "missing effectful @verify error:\n{output}"
    );
    assert!(
        output.contains("@verify cannot be applied to raw functions"),
        "missing raw @verify error:\n{output}"
    );
}

#[test]
fn rfc0008_field_lens_positive_and_negative_validation() {
    let ok_src = r#"module main

export struct Camera {
    export fov: f32
}

export struct Scene {
    export camera: Camera
}

export pure func checkLenses(): i32 {
    let _cam = Scene::camera
    let _fov = Scene::camera::fov
    return 0
}

export func main(): i32 => checkLenses()
"#;
    let ok_path = write_temp_kr("lens_ok", ok_src);
    let (ok, output) = run_kor(&["check", "--stage0"], &ok_path);
    assert!(ok, "expected success for valid lenses, got:\n{output}");

    let bad_src = r#"module main

export struct Point {
    export x: i32
    export y: i32
}

export pure func badLenses(in p: Point): i32 {
    let _missing = Point::z
    let _prim = i32::x
    let _val = p::x
    return 0
}

export func main(): i32 => 0
"#;
    let bad_path = write_temp_kr("lens_bad", bad_src);
    let (ok, output) = run_kor(&["check", "--stage0"], &bad_path);
    assert!(!ok, "expected failure for invalid lenses, got:\n{output}");
    assert!(
        output.contains("unknown field `z` on type `Point`"),
        "missing unknown field error:\n{output}"
    );
    assert!(
        output.contains("field lens requires an aggregate type, got `i32`"),
        "missing non-aggregate error:\n{output}"
    );
    assert!(
        output.contains("field lens base `p` must be a type name, not a value"),
        "missing value base error:\n{output}"
    );
}

#[test]
fn rfc0008_field_lens_rejects_private_external_field() {
    let dir = std::env::temp_dir().join(format!("kor_rfc0008_lens_priv_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let lib_path = dir.join("account.kr");
    let main_path = dir.join("main.kr");
    let lib_src = r#"module account

export struct Account {
    export id: i32
    private secret: i32
}
"#;
    let main_src = r#"module main
import account { Account }

export pure func leak(): i32 {
    let _ok = Account::id
    let _bad = Account::secret
    return 0
}

export func main(): i32 => 0
"#;
    if let Err(err) = std::fs::write(&lib_path, lib_src) {
        panic!("write account.kr: {err}");
    }
    if let Err(err) = std::fs::write(&main_path, main_src) {
        panic!("write main.kr: {err}");
    }
    let (ok, output) = run_kor(&["check", "--stage0"], &main_path);
    assert!(
        !ok,
        "expected failure for private field lens, got:\n{output}"
    );
    assert!(
        output.contains("private field `secret` is not accessible outside its module"),
        "missing private field lens error:\n{output}"
    );
    assert!(
        output.contains("E0561"),
        "expected E0561 for private field lens:\n{output}"
    );
}
