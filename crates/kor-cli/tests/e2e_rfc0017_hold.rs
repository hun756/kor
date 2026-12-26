//! RFC-0017 Phase 3: `held { realm R }` + `hold` / `release` realm-narrowing
//! leases in the Stage-0 Rust pipeline.

use std::process::Command;

fn kor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kor")
}

fn write_temp_kr(name: &str, source: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("kor_rfc0017_hold_{name}_{}", std::process::id()));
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

fn check(name: &str, source: &str) -> (bool, String) {
    let path = write_temp_kr(name, source);
    run_kor(&["check", "--stage0"], &path)
}

fn run(name: &str, source: &str) -> (bool, String) {
    let path = write_temp_kr(name, source);
    run_kor(&["run", "--stage0"], &path)
}

const PRELUDE: &str = r#"module main

export realm Base = allow { Alloc.Frame, Atomic, Fs.Write, Reclaim }
export realm LockBody = allow { Alloc.Frame, Atomic }
export realm OuterBody = LockBody | allow { Reclaim }

enum CancelErr { Busy }
enum LedgerErr { Empty }
struct Box { v: i32 }

func fsSync() uses { Fs.Write } {}
func atomicTick() uses { Atomic } {}
func reclaimTick() uses { Reclaim } {}

func acquire(): i32 held { realm LockBody } uses { Atomic } => 7
func acquireOuter(): i32 held { realm OuterBody } uses { Atomic, Reclaim } => 35
func tryAcquire(): i32 held { realm LockBody } ! LedgerErr uses { Atomic } => 7
"#;

fn src(body: &str) -> String {
    format!("{PRELUDE}\n{body}")
}

#[test]
fn rfc0017_hold_single_lease_narrows_realm_and_restores_after_release() {
    let source = src(r#"realm Base
export func transfer(): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    atomicTick()
    const saved = x
    release x
    fsSync()
    return saved + 35
}

export func main(): i32 uses { Fs.Write, Atomic } => transfer()
"#);
    let (ok, text) = run("single_lease", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_nested_intersection_restores_in_lifo_order() {
    let source = src(r#"realm Base
export func nested(): i32 uses { Fs.Write, Atomic, Reclaim } {
    hold a = acquireOuter()
    hold b = acquire()
    atomicTick()
    release b
    reclaimTick()
    release a
    fsSync()
    return 42
}

export func main(): i32 uses { Fs.Write, Atomic, Reclaim } => nested()
"#);
    let (ok, text) = run("nested", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_early_return_branch_is_allowed() {
    let source = src(r#"realm Base
export func early(in cond: bool): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    if cond { release x
        return 0 }
    atomicTick()
    const saved = x
    release x
    fsSync()
    return saved + 35
}

export func main(): i32 uses { Fs.Write, Atomic } => early(false)
"#);
    let (ok, text) = run("early_return", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_symmetric_branches_release_uniformly() {
    let source = src(r#"realm Base
export func symmetric(in cond: bool): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    if cond { release x } else { release x }
    fsSync()
    return 42
}

export func main(): i32 uses { Fs.Write, Atomic } => symmetric(false)
"#);
    let (ok, text) = run("symmetric", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_tuple_pattern_and_release_check_cleanly() {
    let source = format!(
        "{PRELUDE}\nfunc acquirePair(): (i32, i32) held {{ realm LockBody }} uses {{ Atomic }} => (7, 35)\n{}",
        r#"realm Base
export func tupleHold(): i32 uses { Fs.Write, Atomic } {
    hold (inout src, inout dst) = acquirePair()
    atomicTick()
    const a = src
    const b = dst
    release (src, dst)
    fsSync()
    return a + b
}
"#,
    );
    let (ok, text) = check("tuple_pattern", &source);
    assert!(ok, "expected clean check, got: {text}");
}

#[test]
fn rfc0017_hold_try_direct_call_origin_is_allowed() {
    let source = src(r#"realm Base
export func fallibleHold(): i32 ! LedgerErr uses { Fs.Write, Atomic } {
    hold x = try tryAcquire()
    atomicTick()
    const saved = x
    release x
    fsSync()
    return saved + 35
}

export func main(): i32 uses { Fs.Write, Atomic } {
    const ok = fallibleHold() catch 0
    return ok
}
"#);
    let (ok, text) = run("try_origin", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_switch_arms_release_uniformly() {
    let source = src(r#"realm Base
export func switchHold(in tag: i32): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    switch tag {
        0 => { release x
            0 }
        _ => { release x
            42 }
    }
}

export func main(): i32 uses { Fs.Write, Atomic } => switchHold(1)
"#);
    let (ok, text) = run("switch_join", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_narrows_without_a_base_realm_ceiling() {
    let source = src(
        r#"export func holdWithoutBase(): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    atomicTick()
    const saved = x
    release x
    fsSync()
    return saved + 35
}

export func main(): i32 uses { Fs.Write, Atomic } => holdWithoutBase()
"#,
    );
    let (ok, text) = run("no_base", &source);
    assert!(ok, "expected clean run, got: {text}");
    assert!(text.contains("result = 42"), "expected result = 42: {text}");
}

#[test]
fn rfc0017_hold_rejects_conditional_if_origin() {
    let source = src(r#"export func conditional(in cond: bool): i32 {
    hold x = if cond { acquire() } else { acquire() }
    release x
    return 0
}
"#);
    let (ok, text) = check("if_origin", &source);
    assert!(!ok, "expected E0101 failure, got: {text}");
    assert!(text.contains("E0101"), "missing E0101: {text}");
    assert!(text.contains("direct yield call"), "missing reason: {text}");
}

#[test]
fn rfc0017_hold_rejects_switch_origin() {
    let source = src(r#"export func matchOrigin(in tag: i32): i32 {
    hold x = switch tag {
        0 => acquire()
        _ => acquire()
    }
    release x
    return 0
}
"#);
    let (ok, text) = check("switch_origin", &source);
    assert!(!ok, "expected E0101 failure, got: {text}");
    assert!(text.contains("E0101"), "missing E0101: {text}");
}

#[test]
fn rfc0017_hold_rejects_non_direct_binary_origin() {
    let source = src(r#"export func binaryOrigin(): i32 {
    hold x = acquire() + acquire()
    release x
    return 0
}
"#);
    let (ok, text) = check("binary_origin", &source);
    assert!(!ok, "expected E0101 failure, got: {text}");
    assert!(text.contains("E0101"), "missing E0101: {text}");
}

#[test]
fn rfc0017_hold_narrowed_realm_rejects_fs_write() {
    let source = src(r#"realm Base
export func bad(): i32 uses { Fs.Write, Atomic } {
    hold x = acquire()
    fsSync()
    release x
    return 0
}
"#);
    let (ok, text) = check("narrowed_fs", &source);
    assert!(!ok, "expected E0274 failure, got: {text}");
    assert!(text.contains("E0274"), "missing E0274: {text}");
    assert!(text.contains("LockBody"), "held realm not named: {text}");
    assert!(
        text.contains("Fs.Write"),
        "offending effect not named: {text}"
    );
}

#[test]
fn rfc0017_nested_holds_intersect_both_held_realms() {
    let source = src(r#"realm Base
export func bad(): i32 uses { Atomic, Reclaim } {
    hold a = acquireOuter()
    hold b = acquire()
    reclaimTick()
    release b
    release a
    return 0
}
"#);
    let (ok, text) = check("nested_intersection", &source);
    assert!(!ok, "expected E0274 failure, got: {text}");
    assert!(text.contains("E0274"), "missing E0274: {text}");
    assert!(
        text.contains("LockBody"),
        "narrowing realm not named: {text}"
    );
    assert!(
        text.contains("Reclaim"),
        "offending effect not named: {text}"
    );
}

#[test]
fn rfc0017_hold_cannot_be_returned() {
    let source = src(r#"export func escape(): i32 {
    hold x = acquire()
    return x
}
"#);
    let (ok, text) = check("return_held", &source);
    assert!(!ok, "expected E0365 failure, got: {text}");
    assert!(text.contains("E0365"), "missing E0365: {text}");
    assert!(text.contains("escape"), "missing escape reason: {text}");
}

#[test]
fn rfc0017_hold_cannot_be_stored_in_a_struct() {
    let source = src(r#"export func store(): Box uses { Atomic } {
    hold x = acquire()
    release x
    return Box { v: 0 }
}
"#);
    let (ok, text) = check("store_held_placeholder", &source);
    assert!(ok, "baseline should check cleanly: {text}");

    let source = src(r#"export func store(): Box uses { Atomic } {
    hold x = acquire()
    let b = Box { v: x }
    release x
    return b
}
"#);
    let (ok, text) = check("store_held", &source);
    assert!(!ok, "expected E0365 failure, got: {text}");
    assert!(text.contains("E0365"), "missing E0365: {text}");
}

#[test]
fn rfc0017_released_hold_cannot_be_used() {
    let source = src(r#"export func postRelease(): i32 {
    hold x = acquire()
    release x
    return x
}
"#);
    let (ok, text) = check("post_release", &source);
    assert!(!ok, "expected E0365 failure, got: {text}");
    assert!(text.contains("E0365"), "missing E0365: {text}");
    assert!(
        text.contains("released held binding"),
        "missing reason: {text}"
    );
}

#[test]
fn rfc0017_hold_release_is_strict_lifo() {
    let source = src(r#"export func outOfOrder(): i32 {
    hold a = acquire()
    hold b = acquire()
    release a
    release b
    return 0
}
"#);
    let (ok, text) = check("lifo", &source);
    assert!(!ok, "expected E0601 failure, got: {text}");
    assert!(text.contains("E0601"), "missing E0601: {text}");
    assert!(text.contains("LIFO"), "missing LIFO reason: {text}");
}

#[test]
fn rfc0017_double_and_unknown_release_are_rejected() {
    let source = src(r#"export func doubleRelease(): i32 {
    hold x = acquire()
    release x
    release x
    return 0
}
"#);
    let (ok, text) = check("double_release", &source);
    assert!(!ok, "expected E0301 failure, got: {text}");
    assert!(text.contains("E0301"), "missing E0301: {text}");

    let source = src(r#"export func unknownRelease(): i32 {
    release ghost
    return 0
}
"#);
    let (ok, text) = check("unknown_release", &source);
    assert!(!ok, "expected E0301 failure, got: {text}");
    assert!(text.contains("E0301"), "missing E0301: {text}");
}

#[test]
fn rfc0017_asymmetric_release_without_else_is_rejected() {
    let source = src(r#"export func asymmetric(in cond: bool): i32 {
    hold x = acquire()
    if cond { release x }
    return 0
}
"#);
    let (ok, text) = check("asymmetric_no_else", &source);
    assert!(!ok, "expected E0304 failure, got: {text}");
    assert!(text.contains("E0304"), "missing E0304: {text}");
    assert!(
        text.contains("asymmetric hold release"),
        "missing reason: {text}"
    );
}

#[test]
fn rfc0017_asymmetric_release_with_else_is_rejected() {
    let source = src(r#"export func asymmetric(in cond: bool): i32 {
    hold x = acquire()
    if cond { release x } else {}
    return 0
}
"#);
    let (ok, text) = check("asymmetric_else", &source);
    assert!(!ok, "expected E0304 failure, got: {text}");
    assert!(text.contains("E0304"), "missing E0304: {text}");
}

#[test]
fn rfc0017_unknown_held_realm_is_rejected() {
    let source = src("export func bad(): i32 held { realm Missing } => 1\n");
    let (ok, text) = check("unknown_held_realm", &source);
    assert!(!ok, "expected E0203 failure, got: {text}");
    assert!(text.contains("E0203"), "missing E0203: {text}");
    assert!(text.contains("Missing"), "missing realm name: {text}");
}
