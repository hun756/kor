//! Parser losslessness and AST regression tests.

use super::*;
use kor_base::TextSpan;
use kor_syntax::{AstNode, ast};

#[test]
fn parses_module_import_attributes_and_func_losslessly() {
    let source = "@profile(.native | .gpu)\nmodule math.core\nimport core.mem { MemLayout }\nexport func compute(a: i32, b: i32): i32 ! Alloc - Blocking {\n  const wrapped = a +% b\n  return wrapped\n}\n";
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
    let source = "@profile(.native)\nmodule flow.switch_demo\n\nexport func classify(n: i32): i32 ! EvalErr {\n    const s = Session { token: 17 }\n    const fin = (move s).finish()\n    return switch n {\n        0 => 100\n        -1 => throw EvalErr.Unsupported\n        _ => n * 10\n    }\n}\n";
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
fn effect_clause_has_two_atoms() {
    let source = "@profile(.native | .gpu)\nmodule m\nexport func f(): i32 ! Alloc - Blocking { return 1 }\n";
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let function = ast::FuncDecl::cast(
        root.descendants()
            .find(|node| node.kind() == SyntaxKind::FuncDecl)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(function.effect_clause().unwrap().effect_atoms().count(), 2);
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
    let source = "func f(v: i32): i32 ! StepErr {\n  defer { v = v + 1 }\n  errdefer { v = 0 }\n  okdefer { v = 2 }\n  guard v != 0 else { throw StepErr.Boom }\n  return v\n}\n";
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
        3
    );
    assert!(
        root.descendants()
            .any(|node| node.kind() == SyntaxKind::ThrowExpr)
    );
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
    assert_eq!(interface.interface_methods().count(), 1);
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
    let source =
        "export raw extern \"C\" func kor_rt_alloc(bytes: usize, align: usize): u8* ! Alloc\n";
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
