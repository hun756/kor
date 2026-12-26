//! Parser losslessness and AST regression tests.

use super::*;
use kor_base::TextSpan;
use kor_syntax::{AstNode, ast};

#[test]
fn parses_module_import_attributes_and_func_losslessly() {
    let source = "@kabi\nmodule math.core\nimport core.mem { MemLayout }\nexport func compute(a: i32, b: i32): i32 uses { Alloc.Heap } forbids { Blocking } {\n  const wrapped = a +% b\n  return wrapped\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    assert!(source_file.module_decl().is_some());
    assert_eq!(source_file.import_decls().count(), 1);
    assert_eq!(source_file.items().count(), 1);
    assert!(source_file.items().next().unwrap().func_decl().is_some());
}

#[test]
fn binary_tree_respects_precedence_and_associativity() {
    let source = "let x = 1 + 2 * 3 - 4;";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors());
    let source_file = ast::SourceFile::cast(root).unwrap();
    let statement = source_file.items().next().unwrap().let_stmt().unwrap();
    let expression = statement.value().unwrap();
    let subtraction = expression.binary_expr().unwrap();
    assert_eq!(subtraction.op().unwrap().kind(), SyntaxKind::Minus);
    let addition = subtraction.left().unwrap().binary_expr().unwrap();
    assert_eq!(addition.op().unwrap().kind(), SyntaxKind::Plus);
    let multiplication = addition.right().unwrap().binary_expr().unwrap();
    assert_eq!(multiplication.op().unwrap().kind(), SyntaxKind::Star);
}

#[test]
fn parses_methods_field_projection_and_this() {
    let source = "struct Vec2 {\n  x: i32\n  export inout(x, y) func add(dx: i32) {\n    this.x += dx\n  }\n  export static func make(x: i32): Vec2 => Vec2 { x: x }\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decl = source_file.items().next().unwrap().struct_decl().unwrap();
    assert_eq!(decl.func_decls().count(), 2);
    let add = decl.func_decls().next().unwrap();
    assert_eq!(add.field_projs().count(), 1);
    assert!(add.param_list().is_some());
    let make = decl.func_decls().nth(1).unwrap();
    assert_eq!(make.field_projs().count(), 0);
    assert!(make.static_s().next().is_some());
}

#[test]
fn parses_move_method_call_and_switch_losslessly() {
    let source = "module flow.switch_demo\n\nexport func classify(n: i32): i32 ! EvalErr {\n    const s = Session { token: 17 }\n    const fin = (move s).finish()\n    return switch n {\n        0 => 100\n        -1 => throw EvalErr.Unsupported\n        _ => n * 10\n    }\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let block = function.body().unwrap();
    let return_value = block
        .stmts()
        .find_map(|statement| statement.return_stmt())
        .and_then(|statement| statement.value())
        .unwrap();
    let switch = return_value.switch_expr().unwrap();
    assert!(switch.scrutinee().is_some());
    let arms = switch.switch_arms().collect::<Vec<_>>();
    assert_eq!(arms.len(), 3);
    assert!(
        arms[0]
            .patterns()
            .next()
            .and_then(|pattern| pattern.literal_pattern())
            .is_some()
    );
    assert!(
        arms[1]
            .patterns()
            .next()
            .and_then(|pattern| pattern.literal_pattern())
            .is_some()
    );
    assert!(
        arms[2]
            .patterns()
            .next()
            .and_then(|pattern| pattern.wildcard_pattern())
            .is_some()
    );
}

#[test]
fn parses_optional_const_bindings_and_loops_losslessly() {
    let source = "func main(): i32 {\n  let maybe: i32? = null\n  guard const v = maybe else { return 0 }\n  if const w = maybe {\n    w\n  }\n  loop {\n    break\n  }\n  return v + 1\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let block = function.body().unwrap();
    let guard = block
        .stmts()
        .find_map(|statement| statement.guard_stmt())
        .unwrap();
    assert!(guard.if_const_binding().is_some());
    let if_statement = block
        .stmts()
        .filter_map(|statement| statement.expr_stmt())
        .filter_map(|statement| statement.expr())
        .find_map(|expression| expression.if_expr())
        .unwrap();
    assert!(if_statement.if_const_binding().is_some());
    let loop_expression = block
        .stmts()
        .filter_map(|statement| statement.expr_stmt())
        .filter_map(|statement| statement.expr())
        .find_map(|expression| expression.loop_expr())
        .unwrap();
    let loop_body = loop_expression.body().unwrap();
    assert!(
        loop_body
            .stmts()
            .any(|statement| statement.break_stmt().is_some())
    );
}

#[test]
fn parses_arrays_slices_index_and_for_losslessly() {
    let source = "func f(s: i32[], inout m: i32[]) {\n  let a: i32[4] = [0; 4]\n  let b: i32[3] = [1, 2, 3]\n  const x = a[0]\n  a[1] = x\n  for i in 0..=3 {\n    a[i] += 1\n  }\n  for j in 0..a.len {\n    if j == 1 { continue }\n  }\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let params: Vec<_> = function.param_list().unwrap().params().collect();
    assert!(
        params[0]
            .ty()
            .unwrap()
            .type_suffixs()
            .any(|s| s.slice_suffix().is_some())
    );
    assert!(
        params[1]
            .ty()
            .unwrap()
            .type_suffixs()
            .any(|s| s.slice_suffix().is_some())
    );
    let block = function.body().unwrap();
    let exprs: Vec<_> = block
        .stmts()
        .filter_map(|statement| statement.expr_stmt())
        .filter_map(|statement| statement.expr())
        .collect();
    let repeat = block
        .stmts()
        .find_map(|statement| statement.let_stmt())
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.array_lit_expr())
        .unwrap();
    assert_eq!(repeat.repeat_count().unwrap().text(), "4");
    assert!(repeat.repeat_value().is_some());
    assert!(exprs.iter().any(|expression| {
        expression
            .binary_expr()
            .and_then(|binary| binary.left())
            .is_some_and(|left| left.index_expr().is_some())
    }));
    let for_expr = exprs
        .iter()
        .find_map(|expression| expression.for_expr())
        .unwrap();
    assert_eq!(for_expr.binding().unwrap().text(), "i");
    let range = for_expr.iterable().unwrap().range_expr().unwrap();
    assert_eq!(range.op().unwrap().kind(), SyntaxKind::DotDotEq);
}

#[test]
fn double_dot_is_lower_than_arithmetic() {
    let source = "func f(n: i32) {\n  for i in 1 + 1..=n - 1 {\n    i\n  }\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let block = function.body().unwrap();
    let for_expr = block
        .stmts()
        .filter_map(|statement| statement.expr_stmt())
        .filter_map(|statement| statement.expr())
        .find_map(|expression| expression.for_expr())
        .unwrap();
    let range = for_expr.iterable().unwrap().range_expr().unwrap();
    assert!(range.start().unwrap().binary_expr().is_some());
    assert!(range.end().unwrap().binary_expr().is_some());
}

#[test]
fn asi_never_emits_missing_tokens() {
    let source = "let x = 1\nlet y = 2\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants_with_tokens()
            .all(|element| element.kind() != SyntaxKind::Missing)
    );
}

#[test]
fn same_line_statement_boundary_emits_e0101() {
    let mut diagnostics = DiagnosticBag::default();
    let _ = parse("let x = 1 let y = 2", FileId(0), &mut diagnostics);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
    );
}

#[test]
fn field_without_identifier_emits_missing_and_e0101() {
    let source = "let x = obj.\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
    );
    assert!(
        root.descendants_with_tokens()
            .any(|element| element.kind() == SyntaxKind::Missing)
    );
}

#[test]
fn postfix_call_on_a_new_line_does_not_attach() {
    let source = "let x = f\n(1)\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants()
            .all(|node| node.kind() != SyntaxKind::CallExpr)
    );
}

#[test]
fn recovers_from_missing_expression_without_losing_text() {
    let source = "let x = ;\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(diagnostics.has_errors());
    assert_eq!(root.to_string(), source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::MissingExpression)
    );
}

#[test]
fn missing_token_has_a_useful_span() {
    let mut diagnostics = DiagnosticBag::default();
    let _ = parse("let = 1;", FileId(0), &mut diagnostics);
    assert!(diagnostics.items().iter().any(|diagnostic| {
        diagnostic.code == DiagCode::UnexpectedToken
            && diagnostic.labels[0].span.span == TextSpan::new(4, 5)
    }));
}

#[test]
fn else_branch_is_optional_and_wrapped() {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse("if a { 1 }\n", FileId(0), &mut diagnostics);
    let if_expr = ast::IfExpr::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::IfExpr)
            .unwrap(),
    )
    .unwrap();
    assert!(if_expr.else_branch().is_none());

    let mut diagnostics = DiagnosticBag::default();
    let root = parse("if a { 1 } else { 2 }\n", FileId(0), &mut diagnostics);
    let if_expr = ast::IfExpr::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::IfExpr)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        if_expr.then_branch().unwrap().syntax().text().to_string(),
        "{ 1 }"
    );
    let else_branch = if_expr.else_branch().unwrap();
    assert_eq!(else_branch.syntax().text().to_string(), "else { 2 }");
}

#[test]
fn arrow_body_is_a_distinct_node() {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse("func f() { return 1 }\n", FileId(0), &mut diagnostics);
    let function = ast::FuncDecl::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::FuncDecl)
            .unwrap(),
    )
    .unwrap();
    assert!(function.body().is_some());
    assert!(function.arrow_body().is_none());

    let mut diagnostics = DiagnosticBag::default();
    let root = parse("func f() => 1\n", FileId(0), &mut diagnostics);
    let function = ast::FuncDecl::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::FuncDecl)
            .unwrap(),
    )
    .unwrap();
    assert!(function.body().is_none());
    assert!(function.arrow_body().is_some());
}

#[test]
fn while_expression_is_lossless() {
    let source =
        "func f(n: i32): i32 {\n  let x = n\n  while x > 0 {\n    x -= 1\n  }\n  return x\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let while_expr = ast::WhileExpr::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::WhileExpr)
            .unwrap(),
    )
    .unwrap();
    assert!(while_expr.cond().is_some());
    assert!(while_expr.body().is_some());
}

#[test]
fn parses_struct_and_linear_class_declarations_losslessly() {
    let source =
        "struct Point {\n  export x: i32\n  export y: i32\n}\n\nlinear class Tx {\n  id: i32\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::StructDecl)
    );
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::ClassDecl)
    );
}

#[test]
fn condition_does_not_swallow_a_struct_literal_as_struct_lit() {
    let source =
        "func f(ready: bool): i32 {\n  if ready { return Point { x: 1, y: 2 } }\n  return 0\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let if_expr = ast::IfExpr::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::IfExpr)
            .unwrap(),
    )
    .unwrap();
    assert!(if_expr.cond().unwrap().ident_ref().is_some());
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::StructLitExpr)
    );
}

#[test]
fn struct_literal_is_parsed_in_value_position() {
    let source = "func f(): i32 {\n  let p = Point { x: 1, y: 2 }\n  return p.x\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::StructLitExpr)
    );
}

#[test]
fn effect_clause_has_uses_and_forbids_constraints() {
    let source =
        "module m\nexport func f(): i32 uses { Alloc.Heap } forbids { Blocking } { return 1 }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let function = ast::FuncDecl::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::FuncDecl)
            .unwrap(),
    )
    .unwrap();
    let clause = function.effect_clause().unwrap();
    assert!(clause.uses().is_some());
    assert!(clause.forbids().is_some());
    assert_eq!(
        clause.constraint_expr().unwrap().constraint_atoms().count(),
        1
    );
    assert!(clause.to_string().contains("Blocking"));
}

#[test]
fn parses_enum_declarations_with_backing_and_variants_losslessly() {
    let source = "export enum MathErr: u8 {\n  DivZero,\n  Negative\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let enum_decl = ast::EnumDecl::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::EnumDecl)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(enum_decl.name().unwrap().text(), "MathErr");
    assert_eq!(
        enum_decl
            .backing()
            .unwrap()
            .syntax()
            .text()
            .to_string()
            .trim(),
        "u8"
    );
    let variants: Vec<_> = enum_decl
        .enum_variants()
        .map(|variant| variant.name().unwrap().text().to_string())
        .collect();
    assert_eq!(variants, ["DivZero", "Negative"]);
}

#[test]
fn guard_and_defer_statements_are_lossless() {
    let source = "func f(v: i32): i32 ! StepErr {\n  defer { v = v + 1 }\n  errdefer { v = 0 }\n  guard v != 0 else { throw StepErr.Boom }\n  return v\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert_eq!(
        root.descendants()
            .filter(|node| node.kind() == SyntaxKind::GuardStmt)
            .count(),
        1
    );
    assert_eq!(
        root.descendants()
            .filter(|node| node.kind() == SyntaxKind::DeferStmt)
            .count(),
        2
    );
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::ThrowExpr)
    );
}

#[test]
fn retired_profile_arith_and_legacy_effects_are_rejected_with_e0101() {
    for source in [
        "@profile(.native)\nmodule m\n",
        "@arith(.wrap)\nmodule m\n",
        "func f(): i32 ! Alloc { return 1 }\n",
        "func f(): i32 ! Boom + Alloc { return 1 }\n",
    ] {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert_eq!(root.to_string(), source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken),
            "expected E0101 for {source:?}"
        );
    }
}

#[test]
fn okdefer_is_rejected_with_e0101_and_keeps_lossless_text() {
    let source = "func f(): i32 {\n  okdefer { }\n  return 0\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    assert!(diagnostics.items().iter().any(|diagnostic| {
        diagnostic.code == DiagCode::UnexpectedToken
            && diagnostic.message.contains("okdefer removed")
    }));
}

#[test]
fn throw_and_catch_bind_correctly() {
    let source = "func f(): i32 {\n  const q = try safeDiv(1, 2)\n  const a = safeDiv(1, 2) catch -1\n  const b = safeDiv(1, 0) catch { return -1 }\n  const c = safeDiv(1, 0) catch throw OtherErr.Wrap\n  return q + a + b + c\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert_eq!(
        root.descendants()
            .filter(|node| node.kind() == SyntaxKind::CatchExpr)
            .count(),
        3
    );
    assert_eq!(
        root.descendants()
            .filter(|node| node.kind() == SyntaxKind::ThrowExpr)
            .count(),
        1
    );
}

#[test]
fn catch_on_a_new_line_continues_the_expression() {
    let source = "func f(): i32 {\n  const v = safeDiv(1, 0)\n    catch 0\n  return v\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::CatchExpr)
    );
}

#[test]
fn comparison_operators_are_not_type_arguments() {
    let source = "func f(a: i32, b: i32, c: i32, d: i32): bool => a < b && c > d\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert_eq!(
        root.descendants()
            .filter(|node| node.kind() == SyntaxKind::TypeInstExpr)
            .count(),
        0
    );
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let body = function.arrow_body().unwrap();
    let and = body.expr().unwrap().binary_expr().unwrap();
    assert_eq!(and.op().unwrap().kind(), SyntaxKind::AmpAmp);
    assert!(and.left().unwrap().binary_expr().is_some());
}

#[test]
fn if_condition_less_than_stays_a_comparison() {
    let source = "func f(x: i32, y: i32): i32 {\n  if x < y { return 1 }\n  return 0\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    assert!(
        root.descendants()
            .all(|node| node.kind() != SyntaxKind::TypeArgList)
    );
}

#[test]
fn generic_call_type_arguments_parse_losslessly() {
    let source = "func f(s: Square): i32 => doubleArea<Square>(s)\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let call = function
        .arrow_body()
        .unwrap()
        .expr()
        .unwrap()
        .call_expr()
        .unwrap();
    let callee = call.callee().unwrap();
    assert!(callee.type_inst_expr().is_some());
}

#[test]
fn generic_method_receiver_parses_type_arguments() {
    let source = "func f(): Pair<i32, i32> => Pair<i32, i32>.make(1, 2)\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let call = function
        .arrow_body()
        .unwrap()
        .expr()
        .unwrap()
        .call_expr()
        .unwrap();
    assert!(call.callee().unwrap().field_expr().is_some());
}

#[test]
fn generic_struct_literal_parses_type_arguments() {
    let source = "func f(r: Rect, s: Square): Pair<Rect, Square> => Pair<Rect, Square> { first: r, second: s }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let literal = function
        .arrow_body()
        .unwrap()
        .expr()
        .unwrap()
        .struct_lit_expr()
        .unwrap();
    assert_eq!(literal.type_arg_list().unwrap().generic_args().count(), 2);
}

#[test]
fn interface_and_generic_declarations_parse_losslessly() {
    let source = "export interface Measurable {\n    func area(): i32\n}\n\nexport struct Pair<A, B> {\n    export first: A\n    export second: B\n}\n\nexport func doubleArea<T: Measurable>(item: T): i32 {\n    return item.area() * 2\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let interface = source_file
        .items()
        .find_map(|item| item.interface_decl())
        .unwrap();
    assert_eq!(
        interface
            .interface_members()
            .filter_map(|member| member.interface_method())
            .count(),
        1
    );
    let decl = source_file
        .items()
        .find_map(|item| item.struct_decl())
        .unwrap();
    assert_eq!(
        decl.generic_param_list().unwrap().generic_params().count(),
        2
    );
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    assert!(
        function
            .generic_param_list()
            .unwrap()
            .generic_params()
            .next()
            .unwrap()
            .type_generic_param()
            .unwrap()
            .type_bound_list()
            .is_some()
    );
}

#[test]
fn meta_const_declaration_parses_losslessly() {
    let source = "export meta const CAP: usize = 4\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    assert!(
        source_file
            .items()
            .next()
            .unwrap()
            .meta_const_decl()
            .is_some()
    );
}

#[test]
fn const_generic_params_and_args_parse_losslessly() {
    let source = "export struct FixedBuf<T, meta const N: usize> {\n    export data: T[N]\n}\n\nfunc f(): FixedBuf<i32, 6> => FixedBuf<i32, 6> { data: [0; 6] }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decl = source_file
        .items()
        .find_map(|item| item.struct_decl())
        .unwrap();
    let kinds = decl
        .generic_param_list()
        .unwrap()
        .generic_params()
        .map(|param| {
            (
                param.type_generic_param().is_some(),
                param.const_generic_param().is_some(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(kinds, vec![(true, false), (false, true)]);
    let field_ty = decl.field_decls().next().unwrap().ty().unwrap();
    let array = field_ty
        .type_suffixs()
        .find_map(|suffix| suffix.array_suffix())
        .unwrap();
    assert!(array.len().is_some());
}

#[test]
fn enum_variant_payloads_parse_losslessly() {
    let source = "export enum Shape { Empty, Circle(i32), Rect(i32, i32), Moved(Vec2, i32) }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decl = source_file
        .items()
        .find_map(|item| item.enum_decl())
        .unwrap();
    let payloads = decl
        .enum_variants()
        .map(|variant| {
            variant
                .variant_payload()
                .map(|payload| payload.type_refs().count())
                .unwrap_or(0)
        })
        .collect::<Vec<_>>();
    assert_eq!(payloads, vec![0, 1, 2, 2]);
}

#[test]
fn switch_variant_patterns_parse_losslessly() {
    let source = "func f(s: Shape): i32 => switch s {\n    .Rect(w, _) => w,\n    Shape.Circle(r) => r,\n    .Empty => 0\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let switch = function
        .arrow_body()
        .unwrap()
        .expr()
        .unwrap()
        .switch_expr()
        .unwrap();
    let arms = switch.switch_arms().collect::<Vec<_>>();
    let variant = arms[0]
        .patterns()
        .next()
        .unwrap()
        .variant_pattern()
        .unwrap();
    assert_eq!(variant.pattern_bindings().count(), 2);
    assert!(
        arms[2]
            .patterns()
            .next()
            .unwrap()
            .variant_pattern()
            .is_some()
    );
}

#[test]
fn raw_extern_declaration_parses_losslessly() {
    let source = "export raw extern \"C\" func kor_rt_alloc(bytes: usize, align: usize): u8* uses { Alloc.Heap }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decl = source_file
        .items()
        .find_map(|item| item.extern_func_decl())
        .unwrap();
    assert_eq!(decl.abi().unwrap().text(), "\"C\"");
    assert_eq!(decl.param_list().unwrap().params().count(), 2);
}

#[test]
fn raw_block_expression_parses_losslessly() {
    let source = "func f() { const p = raw { ptrNull<u8>() } }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let block = function.body().unwrap();
    assert!(block.stmts().any(|stmt| {
        stmt.syntax()
            .descendants()
            .any(|node| ast::RawBlockExpr::can_cast(node.kind()))
    }));
}

#[test]
fn comparison_operators_survive_const_generic_scan() {
    let source = "func f(a: i32, b: i32, c: i32, d: i32): bool => a < b && c > d\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}

#[test]
fn read_only_pointer_and_byte_literals_parse_losslessly() {
    let source = "func take(p: u8 ro*): u8 {\n    return b'A'\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let param = function.param_list().unwrap().params().next().unwrap();
    let suffix = param.ty().unwrap().type_suffixs().next().unwrap();
    let ptr = suffix.ptr_suffix().unwrap();
    assert_eq!(ptr.ro().unwrap().text(), "ro");
    assert!(function.body().unwrap().stmts().any(|stmt| {
        stmt.syntax()
            .descendants()
            .filter_map(ast::Literal::cast)
            .any(|literal| {
                literal
                    .byte_lit()
                    .is_some_and(|token| token.text() == "b'A'")
            })
    }));
}

#[test]
fn nested_generic_shift_close_parses_losslessly() {
    let source = "func f(x: Pair<List<i32>>): i32 {\n    return x << 2\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let param_ty = function
        .param_list()
        .unwrap()
        .params()
        .next()
        .unwrap()
        .ty()
        .unwrap();
    let outer = param_ty.type_arg_list().unwrap();
    assert_eq!(outer.generic_args().count(), 1);
    let inner = outer.generic_args().next().unwrap().type_ref().unwrap();
    assert_eq!(inner.type_arg_list().unwrap().generic_args().count(), 1);
    let body = function.body().unwrap();
    assert!(body.stmts().any(|stmt| {
        stmt.syntax()
            .descendants()
            .filter_map(ast::BinaryExpr::cast)
            .any(|binary| {
                binary
                    .op()
                    .is_some_and(|token| token.kind() == SyntaxKind::Shl)
            })
    }));
}

#[test]
fn bitwise_precedence_binds_tighter_than_comparison() {
    let source = "let x = a & 0xFF == 0;";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let statement = source_file.items().next().unwrap().let_stmt().unwrap();
    let comparison = statement.value().unwrap().binary_expr().unwrap();
    assert_eq!(comparison.op().unwrap().kind(), SyntaxKind::EqEq);
    let bitwise = comparison.left().unwrap().binary_expr().unwrap();
    assert_eq!(bitwise.op().unwrap().kind(), SyntaxKind::Amp);
}

#[test]
fn type_alias_and_default_slice_parse_losslessly() {
    let source =
        "export type Str = u8[]\n\nfunc f(a: i32[], inout out: i32[], args: Str[], p: u8 ro*) {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let alias = source_file
        .items()
        .next()
        .unwrap()
        .type_alias_decl()
        .unwrap();
    assert_eq!(alias.name().unwrap().text(), "Str");
    assert!(
        alias
            .target()
            .unwrap()
            .type_suffixs()
            .next()
            .unwrap()
            .slice_suffix()
            .is_some()
    );
    let function = source_file.items().nth(1).unwrap().func_decl().unwrap();
    let param_list = function.param_list().unwrap();
    let mut params = param_list.params();
    let default_slice = params.next().unwrap();
    assert!(
        default_slice
            .ty()
            .unwrap()
            .type_suffixs()
            .next()
            .unwrap()
            .slice_suffix()
            .is_some()
    );
    let inout_out = params.next().unwrap();
    assert_eq!(inout_out.name().unwrap().text(), "out");
    assert!(inout_out.inout().is_some());
    let args_slice = params.next().unwrap();
    assert_eq!(
        args_slice.ty().unwrap().syntax().text().to_string().trim(),
        "Str[]"
    );
    let pointer = params.next().unwrap();
    assert_eq!(
        pointer
            .ty()
            .unwrap()
            .type_suffixs()
            .next()
            .unwrap()
            .ptr_suffix()
            .unwrap()
            .ro()
            .unwrap()
            .text(),
        "ro"
    );
}

#[test]
fn chained_slice_suffixes_parse_losslessly() {
    let source = "func f(grid: u8[][]): u8 {\n    return grid[0][0]\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let param_ty = function
        .param_list()
        .unwrap()
        .params()
        .next()
        .unwrap()
        .ty()
        .unwrap();
    let slices = param_ty
        .type_suffixs()
        .filter(|suffix| suffix.slice_suffix().is_some())
        .count();
    assert_eq!(slices, 2);
}

#[test]
fn legacy_ro_slice_suffix_is_rejected() {
    let source = "func bad(s: i32 ro[]) {}";
    let mut diagnostics = DiagnosticBag::default();
    let _ = parse(source, FileId(0), &mut diagnostics);
    assert!(diagnostics.has_errors());
}

#[test]
fn legacy_mut_slice_suffix_is_rejected() {
    let source = "func bad(s: u8 mut[]) {}";
    let mut diagnostics = DiagnosticBag::default();
    let _ = parse(source, FileId(0), &mut diagnostics);
    assert!(diagnostics.has_errors());
}

#[test]
fn parses_subslice_ranges_inside_index_expressions_losslessly() {
    let source = "func f(s: u8[]) {\n    const a = s[0..4]\n    const b = s[1..=3]\n    const c = s[start + 1..start + len]\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let ranges = function
        .body()
        .unwrap()
        .stmts()
        .filter_map(|statement| statement.const_stmt())
        .filter_map(|statement| statement.value())
        .filter_map(|value| value.index_expr())
        .map(|index| index.index().unwrap().range_expr().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ranges.len(), 3);
    assert_eq!(ranges[0].op().unwrap().kind(), SyntaxKind::DotDot);
    assert_eq!(ranges[1].op().unwrap().kind(), SyntaxKind::DotDotEq);
    assert!(ranges[2].start().unwrap().binary_expr().is_some());
}

fn parse_clean(source: &str) -> ast::SourceFile {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source, "CST must round-trip losslessly");
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    ast::SourceFile::cast(root).unwrap()
}

#[test]
fn unary_bang_in_if_condition_stays_prefix_and_keeps_block_as_body() {
    let source = "func f(x: bool) {\n  if !x { return }\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let if_expr = func
        .body()
        .unwrap()
        .stmts()
        .find_map(|statement| statement.expr_stmt())
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    let prefix = if_expr.cond().unwrap().prefix_expr().unwrap();
    assert_eq!(prefix.op().unwrap().kind(), SyntaxKind::Bang);
    let operand = prefix.operand().unwrap();
    assert!(operand.ident_ref().is_some());
    assert!(operand.struct_lit_expr().is_none());
    assert_eq!(operand.to_string(), "x");
    let then_branch = if_expr.then_branch().unwrap();
    assert_eq!(then_branch.stmts().count(), 1);
    assert!(then_branch.stmts().next().unwrap().return_stmt().is_some());
}

#[test]
fn unary_bang_in_else_if_and_while_and_for_conditions() {
    let source = "func f(x: bool, y: bool, done: bool, xs: bool[]) {\n  if x {\n  } else if !y { return }\n  while !done { break }\n  for i in !xs { continue }\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let if_expr = stmts[0]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    let else_if = if_expr.else_branch().unwrap().if_expr().unwrap();
    let prefix = else_if.cond().unwrap().prefix_expr().unwrap();
    assert_eq!(prefix.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(prefix.operand().unwrap().to_string(), "y");
    assert_eq!(else_if.then_branch().unwrap().stmts().count(), 1);

    let while_expr = stmts[1]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.while_expr())
        .unwrap();
    let while_prefix = while_expr.cond().unwrap().prefix_expr().unwrap();
    assert_eq!(while_prefix.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(while_prefix.operand().unwrap().to_string(), "done");
    assert_eq!(while_expr.body().unwrap().stmts().count(), 1);

    let for_expr = stmts[2]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.for_expr())
        .unwrap();
    let for_prefix = for_expr.iterable().unwrap().prefix_expr().unwrap();
    assert_eq!(for_prefix.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(for_prefix.operand().unwrap().to_string(), "xs");
    assert_eq!(for_expr.body().unwrap().stmts().count(), 1);
}

#[test]
fn unary_bang_guard_condition_keeps_else_block() {
    let source = "func f(x: bool) {\n  guard !x else { return }\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let guard = func
        .body()
        .unwrap()
        .stmts()
        .find_map(|statement| statement.guard_stmt())
        .unwrap();
    let prefix = guard.cond().unwrap().prefix_expr().unwrap();
    assert_eq!(prefix.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(prefix.operand().unwrap().to_string(), "x");
    assert_eq!(guard.else_block().unwrap().stmts().count(), 1);
}

#[test]
fn unary_bang_binds_tighter_than_logical_and_or() {
    let source = "func f(a: bool, b: bool, x: bool, y: bool) {\n  let c = !a && !b\n  if !x || !y { return }\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let binary = stmts[0]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.binary_expr())
        .unwrap();
    assert_eq!(binary.op().unwrap().kind(), SyntaxKind::AmpAmp);
    let left = binary.left().unwrap().prefix_expr().unwrap();
    let right = binary.right().unwrap().prefix_expr().unwrap();
    assert_eq!(left.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(left.operand().unwrap().to_string(), "a");
    assert_eq!(right.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(right.operand().unwrap().to_string(), "b");

    let if_expr = stmts[1]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    let cond = if_expr.cond().unwrap().binary_expr().unwrap();
    assert_eq!(cond.op().unwrap().kind(), SyntaxKind::PipePipe);
    assert!(cond.left().unwrap().prefix_expr().is_some());
    assert!(cond.right().unwrap().prefix_expr().is_some());
    assert_eq!(if_expr.then_branch().unwrap().stmts().count(), 1);
}

#[test]
fn unary_bang_operand_takes_index_call_and_literal() {
    let source = "func f(arr: i32[], i: i32, x: bool) {\n  let d = !arr[i]\n  let e = !foo(x)\n  let h = !false\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let index = stmts[0]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .and_then(|prefix| prefix.operand())
        .and_then(|operand| operand.index_expr())
        .unwrap();
    assert_eq!(index.base().unwrap().to_string(), "arr");
    assert_eq!(index.index().unwrap().to_string(), "i");

    let call = stmts[1]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .and_then(|prefix| prefix.operand())
        .and_then(|operand| operand.call_expr())
        .unwrap();
    assert_eq!(call.callee().unwrap().to_string(), "foo");
    assert_eq!(call.arg_list().unwrap().args().count(), 1);

    let literal = stmts[2]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .and_then(|prefix| prefix.operand())
        .and_then(|operand| operand.literal())
        .unwrap();
    assert_eq!(literal.to_string(), "false");
}

#[test]
fn repeated_bang_prefixes_nest_one_operand_deep() {
    let source = "func f(x: bool) {\n  let g = !!x\n  let h = !!!x\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let outer = stmts[0]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .unwrap();
    assert_eq!(outer.op().unwrap().kind(), SyntaxKind::Bang);
    let inner = outer.operand().unwrap().prefix_expr().unwrap();
    assert_eq!(inner.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(inner.operand().unwrap().to_string(), "x");
    let triple = stmts[1]
        .let_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .and_then(|prefix| prefix.operand())
        .and_then(|operand| operand.prefix_expr())
        .and_then(|prefix| prefix.operand())
        .and_then(|operand| operand.prefix_expr())
        .unwrap();
    assert_eq!(triple.operand().unwrap().to_string(), "x");
}

#[test]
fn unary_bang_in_const_and_return_positions() {
    let source = "func f(flag: bool): bool {\n  const b = !flag\n  return !flag\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let const_operand = stmts[0]
        .const_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .unwrap();
    assert_eq!(const_operand.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(const_operand.operand().unwrap().to_string(), "flag");
    let return_operand = stmts[1]
        .return_stmt()
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .unwrap();
    assert_eq!(return_operand.op().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(return_operand.operand().unwrap().to_string(), "flag");
}

#[test]
fn minus_and_tilde_prefix_operators_keep_block_as_body() {
    let source = "func f(x: i32, v: i32, y: bool) {\n  if -x { return }\n  if ~v { return }\n  if -x && !y { return }\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    let negated = stmts[0]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    assert_eq!(
        negated
            .cond()
            .unwrap()
            .prefix_expr()
            .unwrap()
            .op()
            .unwrap()
            .kind(),
        SyntaxKind::Minus
    );
    assert_eq!(negated.then_branch().unwrap().stmts().count(), 1);
    let bitnot = stmts[1]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    assert_eq!(
        bitnot
            .cond()
            .unwrap()
            .prefix_expr()
            .unwrap()
            .op()
            .unwrap()
            .kind(),
        SyntaxKind::Tilde
    );
    assert_eq!(bitnot.then_branch().unwrap().stmts().count(), 1);
    let mixed = stmts[2]
        .expr_stmt()
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.if_expr())
        .unwrap();
    let cond = mixed.cond().unwrap().binary_expr().unwrap();
    assert_eq!(cond.op().unwrap().kind(), SyntaxKind::AmpAmp);
    assert_eq!(
        cond.left()
            .unwrap()
            .prefix_expr()
            .unwrap()
            .op()
            .unwrap()
            .kind(),
        SyntaxKind::Minus
    );
    assert_eq!(
        cond.right()
            .unwrap()
            .prefix_expr()
            .unwrap()
            .op()
            .unwrap()
            .kind(),
        SyntaxKind::Bang
    );
    assert_eq!(mixed.then_branch().unwrap().stmts().count(), 1);
}

#[test]
fn struct_literal_after_unary_operator_still_parses_in_value_position() {
    let source = "func f() {\n  let m = !Foo { a: 1 }\n  let n = -Foo { a: 1 }\n  let o = [Foo { a: 1 }]\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let operands = func
        .body()
        .unwrap()
        .stmts()
        .filter_map(|statement| statement.let_stmt())
        .filter_map(|statement| statement.value())
        .filter_map(|expression| expression.prefix_expr())
        .filter_map(|prefix| prefix.operand())
        .collect::<Vec<_>>();
    assert_eq!(operands.len(), 2);
    for operand in &operands {
        assert!(
            operand.struct_lit_expr().is_some(),
            "value position must keep the struct literal: {operand:?}"
        );
    }
    let array = func
        .body()
        .unwrap()
        .stmts()
        .filter_map(|statement| statement.let_stmt())
        .filter_map(|statement| statement.value())
        .filter_map(|expression| expression.array_lit_expr())
        .next()
        .unwrap();
    assert!(
        array
            .exprs()
            .next()
            .and_then(|element| element.struct_lit_expr())
            .is_some()
    );
}

#[test]
fn effect_clause_and_unary_bang_coexist_in_one_function() {
    let source = "export func f(): bool uses { Alloc.Heap } { return !false }\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let clause = func.effect_clause().unwrap();
    assert!(clause.bang().is_none());
    assert!(clause.uses().is_some());
    let atoms = clause
        .constraint_expr()
        .unwrap()
        .constraint_atoms()
        .collect::<Vec<_>>();
    assert_eq!(atoms.len(), 1);
    assert_eq!(atoms[0].to_string().trim(), "Alloc.Heap");
    let prefix = func
        .body()
        .unwrap()
        .stmts()
        .find_map(|statement| statement.return_stmt())
        .and_then(|statement| statement.value())
        .and_then(|expression| expression.prefix_expr())
        .unwrap();
    assert_eq!(prefix.op().unwrap().kind(), SyntaxKind::Bang);
    assert!(prefix.operand().unwrap().literal().is_some());
}

#[test]
fn effect_clause_and_unary_bang_coexist_in_extern_and_interface_signatures() {
    let source = "raw extern func read(p: ptr): i32 uses { Io.Console };\ninterface Reader {\n  func get(x: bool): bool uses { Io.Console }\n}\nfunc use_it(x: bool): bool uses { Io.Console } { return !x }\n";
    let file = parse_clean(source);
    let externs = file
        .items()
        .filter_map(|item| item.extern_func_decl())
        .collect::<Vec<_>>();
    assert_eq!(externs.len(), 1);
    assert!(
        externs[0]
            .effect_clause()
            .is_some_and(|clause| clause.uses().is_some())
    );
    let method = file
        .items()
        .find_map(|item| item.interface_decl())
        .unwrap()
        .interface_members()
        .filter_map(|member| member.interface_method())
        .next()
        .unwrap();
    assert!(
        method
            .effect_clause()
            .is_some_and(|clause| clause.uses().is_some())
    );
    let func = file
        .items()
        .filter_map(|item| item.func_decl())
        .find(|decl| decl.name().is_some_and(|name| name.text() == "use_it"))
        .unwrap();
    assert!(func.effect_clause().is_some());
    assert!(
        func.body()
            .unwrap()
            .stmts()
            .find_map(|statement| statement.return_stmt())
            .and_then(|statement| statement.value())
            .and_then(|expression| expression.prefix_expr())
            .is_some()
    );
}

#[test]
fn signature_bang_without_a_name_is_not_consumed_as_an_effect_clause() {
    let named = "func a(): bool !Err { }\n";
    let file = parse_clean(named);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    assert!(func.effect_clause().is_some());

    let unnamed = "func b(): bool !(Alloc) { }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(unnamed, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), unnamed);
    let func = ast::SourceFile::cast(root)
        .unwrap()
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    assert!(
        func.effect_clause().is_none(),
        "a `!` that opens an expression must not be recorded as an effect clause"
    );
    assert!(
        diagnostics.has_errors(),
        "the malformed signature must still be reported"
    );
}

#[test]
fn lossless_cst_over_every_unary_bang_form() {
    let source = "export func flags(a: bool, b: bool, arr: bool[], n: i32, done: bool): bool ! ErrA | ErrB {\n  const negated = !a\n  const both = !a && !b\n  const element = !arr[n]\n  const call = !ready(n)\n  const twice = !!a\n  if !done { return negated }\n  while !done { break }\n  for row in !arr { continue }\n  guard !both else { return call }\n  return !twice\n}\n";
    let file = parse_clean(source);
    let func = file.items().find_map(|item| item.func_decl()).unwrap();
    let clause = func.effect_clause().unwrap();
    assert_eq!(clause.bang().unwrap().kind(), SyntaxKind::Bang);
    assert_eq!(clause.effect_atoms().count(), 2);
    let body = func.body().unwrap();
    assert_eq!(body.stmts().count(), 10);
    for statement in body.stmts() {
        if let Some(let_stmt) = statement.let_stmt() {
            assert!(
                let_stmt
                    .value()
                    .and_then(|value| value.prefix_expr())
                    .is_some(),
                "{let_stmt:?}"
            );
        }
    }
}

#[test]
fn destroy_blocks_and_pure_functions_parse_losslessly() {
    let source = "export class Lease {\n    export id: i32\n    destroy {\n        noteRelease(this.id)\n    }\n}\npure func noteRelease(id: i32) {}\nexport pure func dropLocal(move x: i32): i32 => x\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decl = source_file.items().next().unwrap().class_decl().unwrap();
    assert_eq!(decl.destroy_decls().count(), 1);
    assert!(source_file.items().nth(1).unwrap().func_decl().is_some());
    assert!(source_file.items().nth(2).unwrap().func_decl().is_some());
}

#[test]
fn multi_pointer_and_optional_pointer_suffixes_parse_losslessly() {
    let source = "func f(a: u8[*], b: u8 ro[*], c: u8[*]?, d: u8*?, e: u8 ro*) {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let params = function.param_list().unwrap().params().collect::<Vec<_>>();
    assert_eq!(params.len(), 5);
    assert!(
        params[0]
            .ty()
            .unwrap()
            .type_suffixs()
            .next()
            .unwrap()
            .ptr_suffix()
            .unwrap()
            .l_bracket()
            .is_some()
    );
    let ro_many = params[1]
        .ty()
        .unwrap()
        .type_suffixs()
        .next()
        .unwrap()
        .ptr_suffix()
        .unwrap();
    assert!(ro_many.ro().is_some() && ro_many.l_bracket().is_some());
    assert!(
        params[2]
            .ty()
            .unwrap()
            .type_suffixs()
            .any(|suffix| suffix.opt_suffix().is_some())
    );
    assert!(
        params[3]
            .ty()
            .unwrap()
            .type_suffixs()
            .any(|suffix| suffix.opt_suffix().is_some())
    );

    let retired = "func f(p: u8 ro[*:0]) {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(retired, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), retired);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
    );
}

#[test]
fn reserved_names_rejected_as_field_and_parameter_names() {
    let reserved = [
        "raw", "move", "in", "inout", "pure", "uses", "forbids", "with", "try",
    ];
    for name in reserved {
        let source = format!("struct S {{\n  {name}: i32\n}}\nfunc f({name}: i32) {{\n}}\n");
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(&source, FileId(0), &mut diagnostics);
        assert_eq!(root.to_string(), source, "CST must round-trip losslessly");
        let messages = diagnostics
            .items()
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
            .map(|diagnostic| diagnostic.message.clone())
            .collect::<Vec<_>>();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("field name")),
            "missing field diagnostic for `{name}`: {messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("parameter name")),
            "missing parameter diagnostic for `{name}`: {messages:?}"
        );
    }
    let source = "struct S {\n  value: i32\n}\nfunc f(inout out: i32, move input: i32) {\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}

#[test]
fn parses_tuple_enum_common_forward_and_variant_patterns_losslessly() {
    let source = "module s77.syntax\n\nexport interface IFoo {\n    pure inout func f(in delta: Vec2)\n}\n\nexport struct Vec2 { export x: f32, export y: f32 }\n\nexport enum UiNode {\n    common {\n        export id: u32\n    }\n    Label { textId: u32 }\n    Custom { widgetId: u32 }\n}\n\nexport struct Entity {\n    private transform: Vec2 forward IFoo, IBar\n    private bare: Vec2 forward\n}\n\nexport func pick(in node: UiNode): u32 {\n    const t: (i32, f32) = (1, 2.0)\n    const first = t.0\n    switch node {\n        Label { textId } => return textId + first\n        Custom { .. } => return 0\n    }\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let entity = source_file
        .items()
        .filter_map(|item| item.struct_decl())
        .find(|decl| {
            decl.field_decls()
                .any(|field| field.forward_clause().is_some())
        })
        .unwrap();
    let fields = entity.field_decls().collect::<Vec<_>>();
    assert_eq!(fields.len(), 2);
    let forward = fields[0].forward_clause().unwrap();
    assert_eq!(forward.type_refs().count(), 2);
    let bare = fields[1].forward_clause().unwrap();
    assert_eq!(bare.type_refs().count(), 0);
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let block = function.body().unwrap();
    let binding = block
        .stmts()
        .find_map(|statement| statement.const_stmt())
        .unwrap();
    let ty = binding.ty().unwrap();
    assert_eq!(ty.tuple_type().unwrap().type_refs().count(), 2);
    let value = binding.value().unwrap();
    assert_eq!(value.tuple_expr().unwrap().exprs().count(), 2);
}

#[test]
fn retired_sprint77_syntax_is_rejected_losslessly() {
    for source in [
        "open class Base {}\n",
        "final class Locked {}\n",
        "mixin Mix { x: i32 }\n",
        "sealed struct Old { case A }\n",
        "virtual func f() {}\n",
        "override func g() {}\n",
    ] {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert_eq!(root.to_string(), source, "lossless for {source:?}");
        assert!(
            diagnostics.has_errors(),
            "expected rejection for {source:?}"
        );
    }
}

#[test]
fn delta_is_contextual_so_parameters_may_use_it() {
    let source = "struct Vec2 {\n    x: f32\n}\ninterface I {\n    pure inout func moveBy(in delta: Vec2)\n}\nfunc f(in delta: Vec2): f32 => delta.x\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}

// ---- Sprint 78: named args, distinct struct, assoc shorthand, poly args ----

#[test]
fn parses_named_call_arguments_losslessly() {
    let source = "func f(x: i32) {\n  g(b: 2, a: 1)\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file
        .items()
        .find_map(|item| item.func_decl())
        .unwrap();
    let call = function
        .body()
        .unwrap()
        .stmts()
        .find_map(|statement| statement.expr_stmt())
        .and_then(|statement| statement.expr())
        .and_then(|expression| expression.call_expr())
        .unwrap();
    let args = call.arg_list().unwrap().args().collect::<Vec<_>>();
    assert_eq!(args.len(), 2);
    assert_eq!(args[0].name().as_ref().map(|token| token.text()), Some("b"));
    assert_eq!(args[0].value().unwrap().to_string(), "2");
    assert_eq!(args[1].name().as_ref().map(|token| token.text()), Some("a"));
    assert_eq!(args[1].value().unwrap().to_string(), "1");
}

#[test]
fn parses_distinct_struct_tuple_and_body_forms() {
    let source =
        "export distinct struct CiEmail(str)\nexport distinct struct RawWrap {\n  value: i32\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let decls = source_file
        .items()
        .filter_map(|item| item.struct_decl())
        .collect::<Vec<_>>();
    assert_eq!(decls.len(), 2);
    assert!(decls[0].distinct().is_some());
    assert!(decls[0].base().is_some());
    assert_eq!(decls[0].field_decls().count(), 0);
    assert!(decls[1].distinct().is_some());
    assert!(decls[1].base().is_none());
    assert_eq!(decls[1].field_decls().count(), 1);
}

#[test]
fn rejects_reserved_raw_field_name_with_e0101() {
    let source = "export distinct struct BadRawId {\n    raw: str\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    let codes = diagnostics
        .items()
        .iter()
        .map(|item| item.code)
        .collect::<Vec<_>>();
    assert!(codes.contains(&DiagCode::UnexpectedToken));
}

#[test]
fn parses_assoc_shorthand_named_poly_args_and_error_union() {
    let source = "export interface IReader {\n    type Err: error = IoErr | ParseErr\n    type Effects = {}\n    inout func read(inout dst: u8[]): usize ! Err uses Effects forbids { Blocking }\n}\ntype Reader = poly<IReader<Err = IoErr | ParseErr, Effects = { Fs.Read }, Forbids = { Blocking }>>\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let interface = source_file
        .items()
        .find_map(|item| item.interface_decl())
        .unwrap();
    let members = interface.interface_members().collect::<Vec<_>>();
    let associated = members
        .iter()
        .filter_map(|member| member.associated_decl())
        .collect::<Vec<_>>();
    assert_eq!(associated.len(), 2);
    assert!(
        associated[0]
            .value()
            .and_then(|value| value.error_union())
            .is_some()
    );
    assert!(
        associated[1]
            .value()
            .and_then(|value| value.constraint_expr())
            .is_some()
    );
    let alias = source_file
        .items()
        .find_map(|item| item.type_alias_decl())
        .unwrap();
    let poly = alias
        .target()
        .and_then(|target| target.poly_type_ref())
        .unwrap();
    let bound = poly
        .type_bound_list()
        .unwrap()
        .type_bounds()
        .next()
        .unwrap();
    let assoc_args = bound
        .type_arg_list()
        .unwrap()
        .generic_args()
        .filter_map(|arg| arg.assoc_eq_arg())
        .collect::<Vec<_>>();
    assert_eq!(assoc_args.len(), 3);
    assert_eq!(
        assoc_args[0].name().as_ref().map(|token| token.text()),
        Some("Err")
    );
    assert_eq!(
        assoc_args[1].name().as_ref().map(|token| token.text()),
        Some("Effects")
    );
    assert_eq!(
        assoc_args[2].name().as_ref().map(|token| token.text()),
        Some("Forbids")
    );
}

// ---- Sprint 79: static mut, @thread_local, Lock effect parity ----

#[test]
fn parses_thread_local_static_mut_losslessly() {
    let source = "module m\n\n@thread_local\nprivate static mut COUNTER: i64 = 0\n\nprivate static mut RAW: u64 = 0\n\nfunc main(): i32 {\n    COUNTER += 1\n    return COUNTER.toI32()\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let statics = source_file
        .items()
        .filter_map(|item| item.static_decl())
        .collect::<Vec<_>>();
    assert_eq!(statics.len(), 2);
    let attrs = statics[0].attrs().collect::<Vec<_>>();
    assert_eq!(attrs.len(), 1);
    assert_eq!(
        attrs[0].name().as_ref().map(|token| token.text()),
        Some("thread_local")
    );
    assert_eq!(
        statics[0].mut_().as_ref().map(|token| token.text()),
        Some("mut")
    );
    assert_eq!(
        statics[0].name().as_ref().map(|token| token.text()),
        Some("COUNTER")
    );
    assert_eq!(statics[0].ty().unwrap().to_string().trim(), "i64");
    assert_eq!(statics[0].value().unwrap().to_string().trim(), "0");
    assert_eq!(statics[1].attrs().count(), 0);
    assert_eq!(
        statics[1].name().as_ref().map(|token| token.text()),
        Some("RAW")
    );
}

#[test]
fn static_func_is_not_confused_with_static_mut() {
    let source = "class C {\n    export static func make(): C => C {}\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let class_decl = source_file
        .items()
        .find_map(|item| item.class_decl())
        .unwrap();
    assert_eq!(class_decl.func_decls().count(), 1);
    assert_eq!(
        source_file
            .items()
            .filter_map(|item| item.static_decl())
            .count(),
        0
    );
}

#[test]
fn accepts_lock_effect_name_in_uses_and_forbids() {
    let source = "module m\n\nexport func hold(): i32 uses { Lock } {\n    return 1\n}\n\nexport func noHold(): i32 forbids { Lock } => 2\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let functions = source_file
        .items()
        .filter_map(|item| item.func_decl())
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 2);
    assert!(functions[0].effect_clause().is_some());
    assert!(functions[1].effect_clause().is_some());
}

#[test]
fn meta_generic_param_makes_const_optional_losslessly() {
    let source = "func a<meta N: u32>() {}\nfunc b<meta const M: u32>() {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let functions = source_file
        .items()
        .filter_map(|item| item.func_decl())
        .collect::<Vec<_>>();
    let parameters = functions[0]
        .generic_param_list()
        .unwrap()
        .generic_params()
        .filter_map(|param| param.const_generic_param())
        .collect::<Vec<_>>();
    assert_eq!(parameters.len(), 1);
    assert!(parameters[0].const_().is_none());
    assert_eq!(parameters[0].name().unwrap().text(), "N");
    let retained = functions[1]
        .generic_param_list()
        .unwrap()
        .generic_params()
        .filter_map(|param| param.const_generic_param())
        .collect::<Vec<_>>();
    assert!(retained[0].const_().is_some());
}

#[test]
fn meta_type_alias_reads_meta_marker_and_generic_params() {
    let source =
        "meta type CompactLen<Cap> = u32\nexport meta type Flags<N: u32> = u32\ntype Plain = u32\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let aliases = source_file
        .items()
        .filter_map(|item| item.type_alias_decl())
        .collect::<Vec<_>>();
    assert_eq!(aliases.len(), 3);
    assert!(aliases[0].meta().is_some());
    assert!(aliases[0].generic_param_list().is_some());
    assert!(aliases[1].meta().is_some());
    assert!(aliases[1].visibility().is_some());
    assert!(aliases[2].meta().is_none());
    assert!(aliases[2].generic_param_list().is_none());
}

#[test]
fn sealed_interface_marks_the_declaration_and_plain_interfaces_stay_unsealed() {
    let source = "export sealed interface IAtomicScalar {\n    func load(): u32\n}\ninterface Open {\n    func ping(): u32\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let interfaces = source_file
        .items()
        .filter_map(|item| item.interface_decl())
        .collect::<Vec<_>>();
    assert_eq!(interfaces.len(), 2);
    assert!(interfaces[0].sealed().is_some());
    assert!(interfaces[0].visibility().is_some());
    assert!(interfaces[1].sealed().is_none());
}

#[test]
fn func_where_clause_and_contract_clauses_parse_losslessly() {
    let source = "func pick(n: u32): u32 where n > 0 requires n != 0 ensures true {\n    n\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    let clause = function.where_clause().unwrap();
    assert_eq!(clause.where_().unwrap().kind(), SyntaxKind::Where);
    assert_eq!(clause.to_string().trim_end(), "where n > 0");
    let contracts = function
        .contract_clauses()
        .map(|contract| {
            if contract.requires().is_some() {
                "requires"
            } else {
                "ensures"
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(contracts, vec!["requires", "ensures"]);
    assert!(function.body().is_some());
}

#[test]
fn bodyless_intrinsic_function_parses_with_and_without_semicolon() {
    let source = "@intrinsic(\"kx_memcpy\") func copy(dst: u32, len: u32)\n@intrinsic(\"kx_pause\") func pause();\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let functions = source_file
        .items()
        .filter_map(|item| item.func_decl())
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 2);
    for function in &functions {
        assert!(function.body().is_none());
        assert!(function.arrow_body().is_none());
    }
    assert_eq!(
        functions[1]
            .syntax()
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| token.kind() == SyntaxKind::Semicolon)
            .count(),
        1
    );
}

#[test]
fn bodyless_function_without_intrinsic_still_reports_missing_brace() {
    let source = "func needs_body()\nfunc other() {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn interface_method_accepts_generics_contracts_and_default_bodies() {
    let source = "interface I {\n    func twice<T>(v: T): T => v\n    func checked(v: u32): u32 where v > 0 requires v != 0 {\n        v\n    }\n    func bare()\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let methods = source_file
        .items()
        .next()
        .unwrap()
        .interface_decl()
        .unwrap()
        .interface_members()
        .filter_map(|member| member.interface_method())
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), 3);
    assert!(methods[0].generic_param_list().is_some());
    assert!(methods[0].arrow_body().is_some());
    assert!(methods[1].where_clause().is_some());
    assert_eq!(methods[1].contract_clauses().count(), 1);
    assert!(methods[1].body().is_some());
    assert!(methods[2].body().is_none());
}

#[test]
fn if_meta_marker_parses_without_disturbing_runtime_if() {
    let source = "meta const W: u32 = if meta A == B { 128 } else { 64 }\nexport func f(x: u32): u32 {\n    if x == 1 { return 1 }\n    return 2\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let items = source_file.items().collect::<Vec<_>>();
    let meta_if = items[0]
        .meta_const_decl()
        .unwrap()
        .value()
        .unwrap()
        .if_expr()
        .unwrap();
    assert!(meta_if.meta().is_some());
    let runtime_if = items[1]
        .func_decl()
        .unwrap()
        .body()
        .unwrap()
        .stmts()
        .filter_map(|stmt| stmt.expr_stmt())
        .filter_map(|stmt| stmt.expr())
        .filter_map(|expr| expr.if_expr())
        .collect::<Vec<_>>();
    assert_eq!(runtime_if.len(), 1);
    assert!(runtime_if[0].meta().is_none());
}

#[test]
fn meta_assert_parses_as_item_and_as_statement() {
    let source = "meta assert(Target.endian == .little)\nexport meta assert(SIZE > 0);\nexport func f() {\n    meta assert(1 == 1)\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let items = source_file.items().collect::<Vec<_>>();
    let first = items[0].meta_assert_decl().unwrap();
    assert_eq!(first.assert().unwrap().text(), "assert");
    assert!(first.cond().is_some());
    assert!(first.semicolon().is_none());
    let second = items[1].meta_assert_decl().unwrap();
    assert!(second.semicolon().is_some());
    assert!(second.visibility().is_some());
    let statements = items[2]
        .func_decl()
        .unwrap()
        .body()
        .unwrap()
        .stmts()
        .collect::<Vec<_>>();
    assert!(statements[0].meta_assert_decl().is_some());
}

#[test]
fn range_refinement_parses_closed_and_half_open_bounds() {
    let source = "type AsciiByte = u8 in 0..=127\ntype Low = u8 in 1..\ntype High = u8 in ..=127\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let refinements = source_file
        .items()
        .filter_map(|item| item.type_alias_decl())
        .map(|alias| alias.target().unwrap().range_refinement().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(refinements.len(), 3);
    assert!(refinements[0].lo().is_some());
    assert!(refinements[0].hi().is_some());
    assert_eq!(refinements[0].op().unwrap().kind(), SyntaxKind::DotDotEq);
    assert!(refinements[1].lo().is_some());
    assert!(refinements[1].hi().is_none());
    assert_eq!(refinements[1].op().unwrap().kind(), SyntaxKind::DotDot);
    // `u8 in ..=127` carries no lower bound: the node's children are `in`,
    // `..=`, then a single bound expression. `lo()`/`hi()` are generated as
    // positional-by-type lookups (first / second `Expr` child), so a low-open
    // refinement surfaces its bound through `lo()`; the `op()` token position
    // is what distinguishes the two cases.
    assert!(refinements[2].op().is_some());
    assert_eq!(refinements[2].syntax().children().count(), 1);
    assert!(refinements[2].hi().is_none());
}

#[test]
fn union_decl_parses_fields_generics_and_conformance() {
    let source = "export union SsoRepr {\n    small: u8[3]\n    heap: u32\n}\nunion Tagged: IRepr {\n    a: u32\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let unions = source_file
        .items()
        .filter_map(|item| item.union_decl())
        .collect::<Vec<_>>();
    assert_eq!(unions.len(), 2);
    assert_eq!(unions[0].name().unwrap().text(), "SsoRepr");
    assert_eq!(unions[0].union().unwrap().text(), "union");
    assert_eq!(unions[0].field_decls().count(), 2);
    assert!(unions[0].visibility().is_some());
    assert!(unions[1].conformance_list().is_some());
}

#[test]
fn contextual_keywords_stay_usable_as_identifiers() {
    let source = "struct Manifest {\n    union: u32\n    requires: u32\n    where: u32\n    assert: u32\n    ensures: u32\n}\nexport func f(mask: u32, other: u32): u32 {\n    const requires = mask\n    union(other)\n    assert(where == 1)\n    return requires.union(other)\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let fields = source_file
        .items()
        .next()
        .unwrap()
        .struct_decl()
        .unwrap()
        .field_decls()
        .map(|field| field.name().unwrap().text().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        vec!["union", "requires", "where", "assert", "ensures"]
    );
}

#[test]
fn union_call_is_not_mistaken_for_a_union_item() {
    let source =
        "union(other)\nexport func g(mask: u32, other: u32) {\n    mask = mask.union(other)\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let items = source_file.items().collect::<Vec<_>>();
    assert!(items[0].union_decl().is_none());
    assert!(items[0].expr_stmt().is_some());
}

#[test]
fn recovers_from_union_without_brace_losslessly() {
    let source = "union Broken\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let union = source_file.items().next().unwrap().union_decl().unwrap();
    assert_eq!(union.name().unwrap().text(), "Broken");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn recovers_from_meta_assert_with_truncated_condition_losslessly() {
    let source = "meta assert(SIZE >\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    assert!(
        source_file
            .items()
            .next()
            .unwrap()
            .meta_assert_decl()
            .is_some()
    );
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn bare_in_after_a_type_is_not_read_as_a_refinement() {
    let source = "type T1 = u8 in 0\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let alias = source_file
        .items()
        .next()
        .unwrap()
        .type_alias_decl()
        .unwrap();
    assert!(alias.target().unwrap().range_refinement().is_none());
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn open_ended_range_refinement_may_omit_the_upper_bound() {
    let source = "type T2 = u8 in 0..=\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let refinement = source_file
        .items()
        .next()
        .unwrap()
        .type_alias_decl()
        .unwrap()
        .target()
        .unwrap()
        .range_refinement()
        .unwrap();
    assert!(refinement.lo().is_some());
    assert!(refinement.hi().is_none());
}

#[test]
fn where_and_contract_clauses_survive_comments_and_newlines() {
    let source = "func f(n: u32): u32\n    // header comment\n    where n > 0\n    requires n != 0\n{\n    n\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let function = source_file.items().next().unwrap().func_decl().unwrap();
    assert!(function.where_clause().is_some());
    assert_eq!(function.contract_clauses().count(), 1);
    assert!(function.body().is_some());
}

#[test]
fn intrinsic_detection_ignores_unrelated_attributes() {
    let source = "@test(\"case\") func probe() {}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}

#[test]
fn intrinsic_attribute_on_nested_paren_args_still_licenses_bodyless() {
    let source = "@intrinsic(\"kx_cas\", (1 + 2)) func cas(a: u32)\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}

#[test]
fn v024_productions_never_lose_text_when_truncated() {
    let fragments = [
        "union\n",
        "union Broken\n",
        "union Broken {\n",
        "union Broken { a\n",
        "union Broken { a: \n",
        "meta assert(\n",
        "meta assert(SIZE\n",
        "meta assert(SIZE >\n",
        "meta assert(SIZE > 0\n",
        "export meta assert()\n",
        "type T = u8 in\n",
        "type T = u8 in ..\n",
        "type T = u8 in ..=\n",
        "type T = u8 in 0..\n",
        "type T = u8 in 0..=\n",
        "type T = u8 in (1+2)..=9\n",
        "func f() where\n",
        "func f() where n >\n",
        "func f() requires\n",
        "func f() ensures\n",
        "func f(): u8 in 0..=3 where\n",
        "@intrinsic( func f()\n",
        "@intrinsic(\"a\" func f()\n",
        "@intrinsic(\"a\") func f()\n",
        "@intrinsic(\"a\")\n",
        "meta type\n",
        "meta type X\n",
        "meta type X<\n",
        "meta type X<T\n",
        "sealed interface\n",
        "export sealed\n",
        "export sealed interface\n",
        "func f() {\n    meta assert(1 ==\n",
        "func f() {\n    if meta\n",
        "func f<meta\n",
        "func f<meta const\n",
    ];
    for source in fragments {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert_eq!(
            root.to_string(),
            source,
            "lossless CST violated for {source:?}"
        );
    }
}

#[test]
fn contextual_keyword_words_survive_as_names_everywhere() {
    let fragments = [
        "export func f(union: u32, where: u32, requires: u32, ensures: u32, assert: u32): u32 {\n    union = where\n    return assert.union(requires).union(ensures)\n}\n",
        "struct Box {\n    union: u32\n    requires: u32\n}\n",
        "enum E {\n    ensures(u32)\n    where\n}\n",
        "export func g() {\n    let assert = 1\n    assert(assert == 1)\n    for i in 0..assert { }\n}\n",
    ];
    for source in fragments {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(
            !diagnostics.has_errors(),
            "{source:?} -> {:?}",
            diagnostics.items()
        );
        assert_eq!(
            root.to_string(),
            source,
            "lossless CST violated for {source:?}"
        );
    }
}

#[test]
fn v024_productions_round_trip_together_in_one_file() {
    let source = "module repr.core\n\nexport sealed interface IRepr {\n    func bits<N: u32>(): u32\n}\n\nexport union SsoRepr {\n    small: u8[3]\n    heap: u32\n}\n\nexport meta type CompactLen<Cap: u32> = u8 in 0..=127\n\nmeta assert(sizeOf<SsoRepr>() == 4)\n\nexport func init<cap: u32>(byte: u8 in 0..=127): u8 where byte != 0 requires byte > 0 ensures true {\n    if meta cap > 1 { return byte }\n    return 0\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    assert!(source_file.module_decl().is_some());
    let items = source_file.items().collect::<Vec<_>>();
    assert_eq!(items.len(), 5);
    assert!(items[0].interface_decl().unwrap().sealed().is_some());
    assert!(items[1].union_decl().is_some());
    assert!(items[2].type_alias_decl().unwrap().meta().is_some());
    assert!(items[3].meta_assert_decl().is_some());
}

#[test]
fn rfc0017_realm_decls_and_func_ceiling_round_trip_losslessly() {
    let source = "module main\n\nexport realm HardPure = allow {}\nexport realm Pure = allow { Reclaim }\nexport realm Realtime = allow { Alloc.Frame, Atomic }\nexport realm AudioDsp = Realtime & ~Atomic | ~{ Fs.Read }\n\nrealm AudioDsp\nexport func mixAudio(inout buf: i32[]): i32 uses { Alloc.Frame } {\n    return buf[0]\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let items = source_file.items().collect::<Vec<_>>();
    assert_eq!(items.len(), 5);
    for item in &items[..4] {
        assert!(item.type_alias_decl().is_some());
    }
    let func = items[4].func_decl().unwrap();
    assert_eq!(func.name().unwrap().text(), "mixAudio");
    assert!(func.effect_clause().is_some());
}

#[test]
fn rfc0017_projected_capability_slice_parses_losslessly() {
    let source = "module main\n\nexport interface Store {\n    in func len(): i32\n    inout func read(x: i32): i32\n    inout func write(x: i32): i32\n}\n\nexport func readOnly(inout s: Store.{read}): i32 {\n    return s.read(42)\n}\n\nexport func paired(inout s: Store.{read, len}): i32 {\n    return s.read(s.len())\n}\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let source_file = ast::SourceFile::cast(root).unwrap();
    let items = source_file.items().collect::<Vec<_>>();
    let read_only = items[1].func_decl().unwrap();
    let ty = read_only
        .param_list()
        .unwrap()
        .params()
        .next()
        .unwrap()
        .ty()
        .unwrap();
    let slice = ty
        .syntax()
        .children()
        .find(|node| node.kind() == SyntaxKind::ConstraintExpr)
        .unwrap();
    let names = ast::ConstraintExpr::cast(slice)
        .unwrap()
        .constraint_atoms()
        .filter_map(|atom| {
            atom.qual_ident()
                .map(|path| path.syntax().text().to_string())
        })
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["read".to_string()]);
    let paired = items[2].func_decl().unwrap();
    let paired_ty = paired
        .param_list()
        .unwrap()
        .params()
        .next()
        .unwrap()
        .ty()
        .unwrap();
    let paired_slice = paired_ty
        .syntax()
        .children()
        .find(|node| node.kind() == SyntaxKind::ConstraintExpr)
        .unwrap();
    let paired_names = ast::ConstraintExpr::cast(paired_slice)
        .unwrap()
        .constraint_atoms()
        .filter_map(|atom| {
            atom.qual_ident()
                .map(|path| path.syntax().text().to_string())
        })
        .collect::<Vec<_>>();
    assert_eq!(paired_names, vec!["read".to_string(), "len".to_string()]);
}

#[test]
fn rfc0017_held_clause_and_hold_release_round_trip_losslessly() {
    let source = concat!(
        "module main\n\n",
        "export realm LockBody = allow { Alloc.Frame, Atomic }\n\n",
        "export in func lock(): yield inout i32\n",
        "    held { realm LockBody }\n",
        "    ! CancelErr uses { Atomic } {\n",
        "    return 0\n",
        "}\n\n",
        "export func transfer(in cond: bool): i32 uses { Fs.Write } {\n",
        "    hold x = try lock()\n",
        "    hold (inout src, inout dst) = (x, x)\n",
        "    // a comment between release tokens\n",
        "    release (src, dst)\n",
        "    release x\n",
        "    return 42\n",
        "}\n",
    );
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let items = ast::SourceFile::cast(root)
        .unwrap()
        .items()
        .collect::<Vec<_>>();
    assert_eq!(items.len(), 3);
    let held = items[1]
        .func_decl()
        .unwrap()
        .syntax()
        .children()
        .find(|node| {
            node.kind() == SyntaxKind::ConstraintExpr && node.text().to_string().contains("held")
        })
        .unwrap();
    assert!(held.text().to_string().contains("realm LockBody"));
    let body = items[2].func_decl().unwrap().body().unwrap();
    let stmts = body.stmts().collect::<Vec<_>>();
    assert_eq!(stmts.len(), 5);
    assert!(
        stmts[0]
            .let_stmt()
            .unwrap()
            .syntax()
            .text()
            .to_string()
            .starts_with("hold x =")
    );
    assert!(
        stmts[1]
            .let_stmt()
            .unwrap()
            .syntax()
            .text()
            .to_string()
            .starts_with("hold (inout src, inout dst) =")
    );
    assert!(
        stmts[2]
            .expr_stmt()
            .unwrap()
            .syntax()
            .text()
            .to_string()
            .contains("release (src, dst)")
    );
    assert_eq!(
        stmts[3]
            .expr_stmt()
            .unwrap()
            .syntax()
            .text()
            .to_string()
            .trim(),
        "release x"
    );
}

#[test]
fn rfc0017_hold_and_release_do_not_capture_ordinary_expressions() {
    let source = concat!(
        "module main\n",
        "export func main(): i32 {\n",
        "    let hold = 3\n",
        "    let release = hold + 1\n",
        "    return release\n",
        "}\n",
    );
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
    let func = ast::SourceFile::cast(root)
        .unwrap()
        .items()
        .next()
        .unwrap()
        .func_decl()
        .unwrap();
    let stmts = func.body().unwrap().stmts().collect::<Vec<_>>();
    assert_eq!(stmts.len(), 3);
    assert!(stmts[0].let_stmt().is_some());
    assert!(stmts[2].return_stmt().is_some());
}

#[test]
fn parses_whitespace_inside_delimiters_and_index_ranges() {
    let source = concat!(
        "import m { }\n",
        "@tag( )\n",
        "func f( ) { }\n",
        "func g(a: i32, ) {\n",
        "    const s = a[ ..2]\n",
        "    const t = a[1 .. ]\n",
        "    const u = a[.. ]\n",
        "    const v = Foo { }\n",
        "    foo( )\n",
        "}\n",
    );
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    assert_eq!(root.to_string(), source);
}
