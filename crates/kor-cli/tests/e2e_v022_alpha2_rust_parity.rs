#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 77 (0.2.2-alpha.2): KOR-0 Rust parity for tuple types, enum common,
//! strict struct/class rules, and `forward` validation/dispatch.

use std::path::PathBuf;
use std::process::Command;

fn check_source(name: &str, source: &str) -> (i32, Vec<String>) {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("kor-e2e-s77-{}-{name}", std::process::id()));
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

const TUPLE_POSITIVE: &str = r#"module conformance.rfc0004_struct_class_enum_capability

export struct Point {
    export x: i32
    export y: i32
}

export class UniqueToken {
    private v: i32
    export pure in func value(): i32 => this.v
}

export enum ValueTag {
    A(i32)
    B(f32)
}

export pure func copyTrivialValues(in p: Point): i32 {
    const q = p
    const t1: (i32, f32) = (q.x, 1.0)
    const t2 = t1
    const o1: i32? = q.y
    const o2 = o1
    const e1 = ValueTag.A(t2.0)
    const e2 = e1
    const n = o2 ?? 0
    const _ = e2
    return n + t2.0
}

export pure func moveClassOnly(): i32 {
    let t1 = UniqueToken { v: 7 }
    let t2 = move t1
    return t2.value()
}
"#;

const FORWARD_POSITIVE: &str = r#"module conformance.rfc0004_forward_partial_borrow

export struct Vec2 {
    export x: f32
    export y: f32
}

export interface ITransformable {
    pure in func pos(): Vec2
    pure inout func moveBy(in delta: Vec2)
}

export interface ICollidable {
    pure in func radius(): f32
    pure in func intersects(in otherPos: Vec2, in otherRadius: f32): bool
}

export struct Transform2D : ITransformable {
    private p: Vec2
    export pure in func pos(): Vec2 => this.p
    export pure inout func moveBy(in delta: Vec2) {
        this.p.x += delta.x
        this.p.y += delta.y
    }
}

export struct CircleBody : ICollidable {
    private r: f32
    export pure in func radius(): f32 => this.r
    export pure in func intersects(in otherPos: Vec2, in otherRadius: f32): bool {
        return otherRadius >= 0.0
    }
}

export struct Entity {
    private transform: Transform2D forward ITransformable
    private body: CircleBody forward ICollidable
    export hp: i32
}

export pure func stepEntity(inout e: Entity, in vel: Vec2, in hazardPos: Vec2, in hazardR: f32) {
    const before = e.hp
    const r = e.radius()
    const _ = r
    e.moveBy(in vel)
    if e.intersects(in hazardPos, in hazardR) {
        e.hp = before - 10
    }
}
"#;

#[test]
fn rust_parity_tuple_and_move_only_capabilities() {
    let (code, codes) = check_source("tuple-positive", TUPLE_POSITIVE);
    assert_eq!(code, 0, "codes={codes:?}");
    assert!(codes.is_empty());

    let (_, copy_codes) = check_source(
        "tuple-move-only",
        r#"module conformance.rfc0004_implicit_copy_string_opt_and_tuple

export class Text { export v: i32 }

export func badOpt(move text: Text) {
    const opt: Text? = move text
    const dup = opt
    const _ = dup
}

export func badTuple(move text: Text) {
    const pair: (Text, i32) = (move text, 1)
    const dup = pair
    const _ = dup
}
"#,
    );
    assert_eq!(copy_codes, vec!["E0302".to_string()]);
}

#[test]
fn rust_parity_struct_class_split_diagnostics() {
    let (code, codes) = check_source(
        "struct-class-field",
        r#"module conformance.rfc0004_struct_with_class_field

export class UniqueToken {
    private v: i32
    export pure in func value(): i32 => this.v
}

export struct BadValueStruct {
    export token: UniqueToken
    export count: i32
}
"#,
    );
    assert_eq!(code, 1);
    assert_eq!(codes, vec!["E0305".to_string()]);

    let (_, destroy_codes) = check_source(
        "struct-destroy",
        r#"module conformance.rfc0004_struct_with_destroy

export struct BadDestroyStruct {
    export x: i32

    destroy {
    }
}
"#,
    );
    assert_eq!(destroy_codes, vec!["E0325".to_string()]);

    let (_, implicit_copy) = check_source(
        "implicit-copy-class",
        r#"module conformance.rfc0004_implicit_copy_class

export class UniqueToken {
    export v: i32
}

export pure func badImplicitCopy(): i32 {
    const a = UniqueToken { v: 1 }
    const b = a
    return b.v
}
"#,
    );
    assert_eq!(implicit_copy, vec!["E0302".to_string()]);
}

#[test]
fn rust_parity_enum_common_exhaustiveness_ignores_common() {
    let (code, codes) = check_source(
        "enum-common",
        r#"module conformance.rfc0004_enum_common_ui_tree

export struct NodeId { export value: u32 }

export enum UiNode {
    common { export id: NodeId }
    Label { textId: u32 }
    Button { labelId: u32 }
    RichText { docId: NodeId }
    Custom { widgetId: NodeId }
}

export pure func labelIdOf(in node: UiNode): u32 {
    const id = node.id.value
    switch node {
        Label { textId } => return textId
        Button { labelId } => return labelId
        RichText { docId } => {
            const _ = docId
            return id
        }
        Custom { .. } => return id
    }
}
"#,
    );
    assert_eq!(code, 0, "codes={codes:?}");
    assert!(codes.is_empty());

    let (_, missing) = check_source(
        "enum-common-non-exhaustive",
        r#"module conformance.rfc0004_enum_common_non_exhaustive_switch

export struct NodeId { export value: u32 }

export enum UiNode {
    common { export id: NodeId }
    Label { textId: u32 }
    Button { labelId: u32 }
    Custom { widgetId: NodeId }
}

export pure func labelIdOf(in node: UiNode): u32 {
    switch node {
        Label { textId } => return textId
        Button { labelId } => return labelId
    }
}
"#,
    );
    assert_eq!(missing, vec!["E0410".to_string()]);
}

#[test]
fn rust_parity_forward_rules_and_dispatch() {
    let (code, codes) = check_source("forward-positive", FORWARD_POSITIVE);
    assert_eq!(code, 0, "codes={codes:?}");
    assert!(codes.is_empty());

    let (_, empty) = check_source(
        "forward-empty",
        r#"module conformance.rfc0004_forward_without_interface

export struct Vec2 { export x: f32, export y: f32 }
export struct Transform2D { private p: Vec2 }

export struct BadBareForward {
    transform: Transform2D forward
}
"#,
    );
    assert_eq!(empty, vec!["E0285".to_string()]);

    let (_, self_method) = check_source(
        "forward-self",
        r#"module conformance.rfc0004_forward_self_method

export struct Transform2D { private x: f32 }

export interface ICloneable {
    pure in func clone(): Self
}

export struct BadSelfForward {
    inner: Transform2D forward ICloneable
}
"#,
    );
    assert_eq!(self_method, vec!["E0286".to_string()]);

    let (_, move_this) = check_source(
        "forward-move",
        r#"module conformance.rfc0004_forward_move_this

export linear class LinearToken {
    private id: u64
}

export class Text {
    export data: u8
}

export interface IConsumable {
    move func finish(): u64
}

export linear class BadMoveForward {
    inner: LinearToken forward IConsumable
    sibling: Text
}
"#,
    );
    assert_eq!(move_this, vec!["E0287".to_string()]);

    let (_, partial) = check_source(
        "forward-partial",
        r#"module conformance.rfc0004_forward_partial_override

export struct Vec2 { export x: f32, export y: f32 }

export interface ITransformable {
    pure inout func moveBy(in delta: Vec2)
}

export struct Transform2D : ITransformable {
    private p: Vec2
    export pure inout func moveBy(in delta: Vec2) {
        this.p.x += delta.x
        this.p.y += delta.y
    }
}

export struct BadPartialOverride {
    private transform: Transform2D forward ITransformable
    export pure inout func moveBy(in delta: Vec2) {
        this.transform.moveBy(in delta)
    }
}
"#,
    );
    assert_eq!(partial, vec!["E0284".to_string()]);

    let (_, subtype) = check_source(
        "forward-subtype",
        r#"module conformance.rfc0004_forward_no_concrete_subtyping

export struct Vec2 { export x: f32, export y: f32 }

export interface ITransformable {
    pure in func pos(): Vec2
}

export struct Transform2D : ITransformable {
    private p: Vec2
    export pure in func pos(): Vec2 => this.p
}

export struct Entity {
    private transform: Transform2D forward ITransformable
    export hp: i32
}

export pure func badConcreteUpcast(in e: Entity): Transform2D => e
"#,
    );
    assert_eq!(subtype, vec!["E0201".to_string()]);
}
