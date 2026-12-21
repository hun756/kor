#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 78 (0.2.2): KOR-0 Rust parity for named call arguments,
//! `distinct struct` tuple/body forms, and generic interface bounds.

use std::path::PathBuf;
use std::process::Command;

fn check_source(name: &str, source: &str) -> (i32, Vec<String>) {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("kor-e2e-s78-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.kr");
    std::fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kor"))
        .arg("check")
        .arg("--json")
        .arg(&path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut codes = stdout
        .lines()
        .filter_map(|line| {
            let start = line.find("\"code\":\"")? + "\"code\":\"".len();
            let rest = &line[start..];
            rest.find('"').map(|end| rest[..end].to_string())
        })
        .collect::<Vec<_>>();
    codes.sort();
    codes.dedup();
    let _ = std::fs::remove_dir_all(&dir);
    (output.status.code().unwrap_or(-1), codes)
}

const DISTINCT_AND_BY_POSITIVE: &str = r#"module conformance.rfc0004_distinct_struct_and_by

export type str = u8[]

export class List<T> {
    export len: i32
}

export struct UserRecord {
    export email: str
    export display: str
}

export distinct struct CiEmail(str)

export interface ICmp<T> {
    pure in func less(in a: T, in b: T): bool
}

export pure func asciiLowerLess(in a: str, in b: str): bool {
    return a.len < b.len
}

export struct CaseInsensitiveCmp : ICmp<UserRecord> {
    export pure in func less(in a: UserRecord, in b: UserRecord): bool {
        return asciiLowerLess(in a.email, in b.email)
    }
}

export pure func emailText(in email: CiEmail): str => email.value

export pure func canonicalEmail(in address: str): str {
    const wrapped = CiEmail(address)
    return wrapped.value
}

export pure func sortBy<T, C: ICmp<T>>(inout xs: List<T>, by: C) {
    const _ = xs.len
    const _ = by.less(in xs.len, in xs.len)
}

export func loadAndSortUsers(inout users: List<UserRecord>) {
    sortBy(inout users, by: CaseInsensitiveCmp {})
}
"#;

#[test]
fn rust_parity_named_args_distinct_struct_and_generic_comparator_positive() {
    let (code, codes) = check_source("distinct-by-positive", DISTINCT_AND_BY_POSITIVE);
    assert_eq!(code, 0, "codes={codes:?}");
    assert!(codes.is_empty(), "codes={codes:?}");
}

#[test]
fn rust_parity_named_argument_rejections() {
    let (code, positional) = check_source(
        "named-positional",
        r#"module conformance.rfc0004_named_positional

export pure func add(a: i32, b: i32): i32 => a + b

export func bad(): i32 => add(b: 20, 22)
"#,
    );
    assert_eq!(code, 1);
    assert_eq!(positional, vec!["E0201".to_string()]);

    let (_, duplicate) = check_source(
        "named-duplicate",
        r#"module conformance.rfc0004_named_duplicate

export pure func add(a: i32, b: i32): i32 => a + b

export func bad(): i32 {
    const x = add(1, a: 2)
    const y = add(1, bogus: 2)
    return x + y
}
"#,
    );
    assert_eq!(duplicate, vec!["E0201".to_string(), "E0203".to_string()]);
}

#[test]
fn rust_parity_comparator_bound_rejects_non_conforming_type() {
    let (code, codes) = check_source(
        "comparator-bound",
        r#"module conformance.rfc0004_by_wrong_comparator_rejected

export class List<T> {
    export len: i32
}

export interface ICmp<T> {
    pure in func less(in a: T, in b: T): bool
}

export struct UserRecord {
    export email: i32
}

export struct NotAComparator {
    export seed: i32
}

export pure func sortBy<T, C: ICmp<T>>(inout xs: List<T>, by: C) {
    const _ = xs.len
    const _ = by
}

export func badComparatorShape() {
    let users: List<UserRecord> = List<UserRecord> { len: 0 }
    sortBy(inout users, by: NotAComparator { seed: 0 })
}
"#,
    );
    assert_eq!(code, 1);
    assert_eq!(codes, vec!["E0250".to_string()]);
}

#[test]
fn rust_parity_distinct_missing_move_and_raw_field() {
    let (_, no_conversion) = check_source(
        "distinct-no-conversion",
        r#"module conformance.rfc0004_distinct_no_implicit_conversion

export type str = u8[]

export distinct struct CiEmail(str)

export pure func needsStr(in s: str): str => s

export pure func badImplicitConversion(in email: CiEmail): str {
    return needsStr(in email)
}
"#,
    );
    assert_eq!(no_conversion, vec!["E0201".to_string()]);

    let (_, raw_field) = check_source(
        "distinct-raw-field",
        r#"module conformance.rfc0004_distinct_forbidden_raw_field

export distinct struct BadRawId {
    raw: str
}
"#,
    );
    assert_eq!(raw_field, vec!["E0101".to_string()]);

    let (_, move_only) = check_source(
        "distinct-move-only",
        r#"module conformance.rfc0004_distinct_move_only

export class Token {
    export v: i32
}

export distinct struct WrappedToken(Token)

export func bad(move t: Token): i32 {
    const w = WrappedToken(move t)
    const dup = w
    const _ = dup
    return 1
}
"#,
    );
    assert_eq!(move_only, vec!["E0302".to_string()]);
}
