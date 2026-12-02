//! HIR lowering and early-cut barrier regression tests.

use super::*;
use kor_base::{FileId, Interner};
use kor_diag::DiagnosticBag;
use kor_parser::parse;
use kor_syntax::{AstNode, ast};

fn lower(source: &str) -> (ItemTree, KriInterface, HirModule) {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let ast = ast::SourceFile::cast(root).unwrap();
    let interner = Interner::default();
    lower_cst_to_hir(FileId(0), &ast, &interner)
}

#[test]
fn item_hash_ignores_function_bodies() {
    let first = lower("export func f(): i32 { return 1 }\n");
    let second = lower("export func f(): i32 { return 2 }\n");
    assert_eq!(first.0.hash, second.0.hash);
    assert_eq!(first.1.kri_hash, second.1.kri_hash);
}

#[test]
fn private_signature_changes_item_tree_but_not_kri() {
    let first = lower("export func f(): i32 { return 1 }\nprivate func g(x: i32) {}\n");
    let second = lower("export func f(): i32 { return 1 }\nprivate func g(x: i64) {}\n");
    assert_ne!(first.0.hash, second.0.hash);
    assert_eq!(first.1.kri_hash, second.1.kri_hash);
}

#[test]
fn export_signature_changes_kri() {
    let first = lower("export func f(): i32 { return 1 }\n");
    let second = lower("export func f(): i64 { return 1 }\n");
    assert_ne!(first.1.kri_hash, second.1.kri_hash);
}

#[test]
fn private_enum_changes_item_tree_but_not_kri() {
    let first = lower("export enum E: u8 { A }\nprivate enum P: u8 { X }\n");
    let second = lower("export enum E: u8 { A }\nprivate enum P: u8 { Y }\n");
    assert_ne!(first.0.hash, second.0.hash);
    assert_eq!(first.1.kri_hash, second.1.kri_hash);
    assert_eq!(first.1.exported_enums.len(), 1);
}

#[test]
fn export_enum_changes_kri() {
    let first = lower("export enum E: u8 { A }\n");
    let second = lower("export enum E: u8 { A, B }\n");
    assert_ne!(first.1.kri_hash, second.1.kri_hash);
    assert_eq!(second.1.exported_enums[0].variants.len(), 2);
}

#[test]
fn private_class_fields_lower_with_names() {
    let (item_tree, _, _) =
        lower("export class Box {\n  private ptr: u8*\n  private count: usize\n}\n");
    let names = item_tree.types[0]
        .fields
        .iter()
        .map(|field| field.name)
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
}

#[test]
fn switch_payload_bindings_lower_to_hir() {
    let (_, _, module) = lower(
        "enum Shape: u8 { Empty, Circle(i32) }\nfunc area(s: Shape): i32 {\n  return switch s {\n    .Empty => 0\n    .Circle(r) => r\n  }\n}\n",
    );
    let function = module.functions.iter().next().unwrap().1;
    let return_stmt = module.stmts[function.body.stmts[0]].kind.clone();
    let HirStmtKind::Return { value: Some(value) } = return_stmt else {
        panic!("expected a return value");
    };
    let HirExprKind::Switch { arms, .. } = &module.exprs[value].kind else {
        panic!("expected a switch expression");
    };
    let HirSwitchPattern::DotVariant {
        bindings: Some(bindings),
        ..
    } = &arms[1].pattern
    else {
        panic!("expected payload bindings, found {:?}", arms[1].pattern);
    };
    assert_eq!(bindings.len(), 1);
    assert!(bindings[0].is_some());
}

#[test]
fn guard_defer_throw_catch_lower_to_hir() {
    let (_, _, module) = lower(
        "func f(): i32 ! E {\n  defer { let a = 1 }\n  guard true else { throw E.Bad }\n  return try g() catch 0\n}\n",
    );
    let function = module.functions.iter().next().unwrap().1;
    assert_eq!(function.body.stmts.len(), 3);
    let kinds = function
        .body
        .stmts
        .iter()
        .map(|id| module.stmts[*id].kind.clone())
        .collect::<Vec<_>>();
    assert!(matches!(kinds[0], HirStmtKind::Defer { .. }));
    assert!(matches!(kinds[1], HirStmtKind::Guard { .. }));
    assert!(matches!(kinds[2], HirStmtKind::Return { .. }));
}
