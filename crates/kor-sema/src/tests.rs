//! Semantic checker regression tests.

use super::*;
use kor_diag::DiagnosticBag;
use kor_hir::lower_cst_to_hir;
use kor_parser::parse;
use kor_syntax::{AstNode, ast};

fn check(source: &str) -> (TypedModule, DiagnosticBag) {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let ast = ast::SourceFile::cast(root).unwrap();
    let interner = Interner::default();
    let (item_tree, _, hir) = lower_cst_to_hir(FileId(0), &ast, &interner);
    check_module(&hir, &item_tree, FileId(0), &interner)
}

#[test]
fn rejects_const_assignment() {
    let (_, diagnostics) = check("export func f(): i32 { const x = 1\n x = 2\n return x }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::AssignToImmutable)
    );
}

#[test]
fn rejects_non_numeric_binding_type() {
    let (_, diagnostics) = check("export func f(): i32 { let x: i32 = true\n return x }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::TypeMismatch)
    );
}

#[test]
fn accepts_struct_field_and_disjoint_inout_access() {
    let source = "@profile(.native)\nmodule geom.point\n\nexport struct Point {\n    export x: i32\n    export y: i32\n}\n\nexport func swapI32(inout a: i32, inout b: i32) {\n    const tmp = a\n    a = b\n    b = tmp\n}\n\nexport func translate(inout p: Point, dx: i32, dy: i32) {\n    p.x += dx\n    p.y += dy\n}\n\nexport func main(): i32 {\n    let p = Point { x: 10, y: 30 }\n    swapI32(inout p.x, inout p.y)\n    translate(inout p, 2, 10)\n    return p.x + p.y\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
}

#[test]
fn accepts_linear_move_and_consume() {
    let source = "@profile(.native)\nmodule tx.linear_demo\n\nexport linear class DbTx {\n    export id: i32\n}\n\nexport func commitTx(move tx: DbTx): i32 {\n    const res = tx.id + 100\n    consume(move tx)\n    return res\n}\n\nexport func main(): i32 {\n    const tx = DbTx { id: 42 }\n    return commitTx(move tx)\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
}

#[test]
fn rejects_non_bool_condition() {
    let (_, diagnostics) = check("export func f(): i32 { if 1 { return 1 }\n return 0 }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::NonBoolCondition)
    );
}

#[test]
fn rejects_mixed_integer_widths() {
    let (_, diagnostics) = check("export func f(a: i32, b: i64): i32 { return a + b }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::ImplicitNumericConversion)
    );
}

#[test]
fn accepts_factorial_while() {
    let (module, diagnostics) = check(
        "export func main(): i32 {\n  let n = 6\n  let result = 1\n  while n > 0 {\n    result *= n\n    n -= 1\n  }\n  return result\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(module.functions.len(), 1);
}

#[test]
fn accepts_error_guard_and_catch() {
    let source = "export enum MathErr: u8 {\n    DivZero,\n    Negative\n}\n\nexport func safeDiv(a: i32, b: i32): i32 ! MathErr {\n    guard b != 0 else { throw MathErr.DivZero }\n    guard a >= 0 else { throw MathErr.Negative }\n    return a / b\n}\n\nexport func chainDiv(a: i32, b: i32): i32 ! MathErr {\n    const q = try safeDiv(a, b)\n    return q + 10\n}\n\nexport func main(): i32 {\n    const okVal = chainDiv(60, 2) catch -1\n    const errVal = chainDiv(60, 0) catch 2\n    return okVal + errVal\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
}

#[test]
fn rejects_guard_without_diverge() {
    let (_, diagnostics) =
        check("export func f(x: i32): i32 { guard x > 0 else { const y = 1 }\n return x }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::GuardElseMustDiverge)
    );
}

#[test]
fn rejects_unhandled_error_call() {
    let source = "export enum E: u8 { Bad }\nexport func g(): i32 ! E { throw E.Bad }\nexport func f(): i32 { return g() }\n";
    let (_, diagnostics) = check(source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnhandledErrorCall)
    );
}

#[test]
fn rejects_redundant_try() {
    let source = "export func pureAdd(a: i32, b: i32): i32 { return a + b }\nexport func f(): i32 { return try pureAdd(1, 2) }\n";
    let (_, diagnostics) = check(source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::RedundantTry)
    );
}

#[test]
fn rejects_defer_return() {
    let (_, diagnostics) = check("export func f(): i32 { defer { return 1 }\n return 0 }\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::ControlFlowEscapesDefer)
    );
}

#[test]
fn rejects_throw_with_undeclared_error() {
    let source =
        "export enum MathErr: u8 { DivZero }\nexport func f(): i32 { throw MathErr.DivZero }\n";
    let (_, diagnostics) = check(source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnhandledEffect)
    );
}
