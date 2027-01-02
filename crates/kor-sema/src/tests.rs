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

/// One `.kr` module of a synthetic workspace, plus the names it imports.
#[derive(Clone)]
struct Source<'a> {
    path: &'a str,
    code: &'a str,
    imports: &'a [(&'a str, &'a [&'a str])],
}

struct Lowered {
    path: String,
    typed: TypedModule,
    item_tree: ItemTree,
}

/// Checks the last [`Source`] with every earlier module available as an import,
/// mirroring how `kor_db` builds an [`ImportedModuleEnv`] from `import` items.
fn check_workspace(sources: &[Source<'_>]) -> (TypedModule, DiagnosticBag) {
    let interner = Interner::default();
    let mut lowered: Vec<Lowered> = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let file = FileId(u32::try_from(index).unwrap_or(u32::MAX));
        let mut parse_diags = DiagnosticBag::default();
        let root = parse(source.code, file, &mut parse_diags);
        assert!(!parse_diags.has_errors(), "{:?}", parse_diags.items());
        let ast = ast::SourceFile::cast(root).unwrap();
        let (item_tree, _, hir) = lower_cst_to_hir(file, &ast, &interner);
        let mut env = ImportedModuleEnv::default();
        for (path, names) in source.imports {
            let dependency = lowered.iter().find(|module| module.path == *path).unwrap();
            let mut selectors = Vec::new();
            for name in *names {
                let symbol = interner.intern(name);
                let Some(kind) = test_import_kind(&dependency.item_tree, symbol) else {
                    continue;
                };
                selectors.push(ImportedSelector {
                    kind,
                    name: symbol,
                    alias: symbol,
                });
            }
            env.modules.push(ImportedModule {
                path: dependency.path.clone(),
                typed: dependency.typed.clone(),
                item_tree: dependency.item_tree.clone(),
                selectors,
                module_alias: None,
            });
        }
        let (typed, diagnostics) =
            check_module_with_imports(&hir, &item_tree, file, &interner, &env);
        assert!(
            !diagnostics.has_errors() || index + 1 == sources.len(),
            "dependency {:?} unexpectedly failed: {:?}",
            source.path,
            diagnostics.items()
        );
        lowered.push(Lowered {
            path: source.path.to_string(),
            typed: typed.clone(),
            item_tree,
        });
        if index + 1 == sources.len() {
            return (typed, diagnostics);
        }
    }
    unreachable!("a workspace needs at least one module")
}

fn test_import_kind(item: &ItemTree, name: SymId) -> Option<ImportedKind> {
    if item
        .functions
        .iter()
        .any(|function| function.name == name && function.owner_type.is_none())
    {
        return Some(ImportedKind::Function);
    }
    if item.types.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Type);
    }
    if item.enums.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Enum);
    }
    if item.interfaces.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Interface);
    }
    None
}

fn has_code(diagnostics: &DiagnosticBag, code: DiagCode) -> bool {
    diagnostics.items().iter().any(|item| item.code == code)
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
    let source = "module geom.point\n\nexport struct Point {\n    export x: i32\n    export y: i32\n}\n\nexport func swapI32(inout a: i32, inout b: i32) {\n    const tmp = a\n    a = b\n    b = tmp\n}\n\nexport func translate(inout p: Point, dx: i32, dy: i32) {\n    p.x += dx\n    p.y += dy\n}\n\nexport func main(): i32 {\n    let p = Point { x: 10, y: 30 }\n    swapI32(inout p.x, inout p.y)\n    translate(inout p, 2, 10)\n    return p.x + p.y\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
}

#[test]
fn accepts_linear_move_and_consume() {
    let source = "module tx.linear_demo\n\nexport linear class DbTx {\n    export id: i32\n}\n\nexport func commitTx(move tx: DbTx): i32 {\n    const res = tx.id + 100\n    consume(move tx)\n    return res\n}\n\nexport func main(): i32 {\n    const tx = DbTx { id: 42 }\n    return commitTx(move tx)\n}\n";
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

/// Every diagnostic code + message of a run, for assertion failures.
fn codes(diagnostics: &DiagnosticBag) -> Vec<(kor_diag::DiagCode, String)> {
    diagnostics
        .items()
        .iter()
        .map(|diagnostic| (diagnostic.code, diagnostic.message.clone()))
        .collect()
}

// ---- Sprint 21: Bug #4 — transitive method resolution ----

const TREE_MODULE: Source<'_> = Source {
    path: "syntax.tree",
    code: "module syntax.tree\n\nexport linear class SyntaxTree {\n    export tokens: usize\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport func parseFile(n: usize): SyntaxTree {\n    return SyntaxTree { tokens: n }\n}\n",
    imports: &[],
};

#[test]
fn resolves_methods_on_transitively_imported_aggregate() {
    let app = Source {
        path: "app",
        code: "module app\n\nimport syntax.tree { parseFile }\n\nexport func run(): usize {\n    const tree = parseFile(4)\n    const n = tree.tokens\n    (move tree).free()\n    return n\n}\n",
        imports: &[("syntax.tree", &["parseFile"])],
    };
    let (_, diagnostics) = check_workspace(&[TREE_MODULE, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn resolves_methods_on_transitively_imported_generic_app() {
    let container = Source {
        path: "container",
        code: "module container\n\nexport struct Box<T> {\n    export inner: T\n    export tag: usize\n\n    export func kind(): usize => this.tag\n}\n\nexport func makeBox(): Box<u32> {\n    return Box<u32> { inner: 7, tag: 3 }\n}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport container { makeBox }\n\nexport func run(): usize {\n    const b = makeBox()\n    return b.kind()\n}\n",
        imports: &[("container", &["makeBox"])],
    };
    let (_, diagnostics) = check_workspace(&[container, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn transitively_imported_type_name_stays_unlexical() {
    let app = Source {
        path: "app",
        code: "module app\n\nimport syntax.tree { parseFile }\n\nexport func run(): usize {\n    const tree = parseFile(4)\n    const other = SyntaxTree { tokens: 1 }\n    const n = tree.tokens + other.tokens\n    (move tree).free()\n    (move other).free()\n    return n\n}\n",
        imports: &[("syntax.tree", &["parseFile"])],
    };
    let (_, diagnostics) = check_workspace(&[TREE_MODULE, app]);
    assert!(
        has_code(&diagnostics, DiagCode::UndefinedSymbol),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn resolves_methods_through_a_three_module_chain() {
    let leaf = Source {
        path: "leaf",
        code: "module leaf\n\nexport struct Widget {\n    export size: usize\n\n    export func area(): usize => this.size * this.size\n}\n\nexport func build(): Widget {\n    return Widget { size: 3 }\n}\n",
        imports: &[],
    };
    let middle = Source {
        path: "middle",
        code: "module middle\n\nimport leaf { build }\n\nexport func make(): Widget {\n    return build()\n}\n",
        imports: &[("leaf", &["build"])],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport middle { make }\n\nexport func run(): usize {\n    const w = make()\n    return w.area()\n}\n",
        imports: &[("middle", &["make"])],
    };
    let (_, diagnostics) = check_workspace(&[leaf, middle, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn hides_private_members_of_transitively_imported_type() {
    let leaf = Source {
        path: "leaf",
        code: "module leaf\n\nexport struct Widget {\n    secret: usize\n    export size: usize\n\n    func peek(): usize => this.secret\n    export func area(): usize => this.size * this.size\n}\n\nexport func build(): Widget {\n    return Widget { secret: 1, size: 3 }\n}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport leaf { build }\n\nexport func run(): usize {\n    const w = build()\n    const hidden = w.secret\n    const also = w.peek()\n    return hidden + also + w.area()\n}\n",
        imports: &[("leaf", &["build"])],
    };
    let (_, diagnostics) = check_workspace(&[leaf, app]);
    assert!(
        has_code(&diagnostics, DiagCode::SymbolNotExported),
        "{:?}",
        codes(&diagnostics)
    );
}

// ---- Sprint 21: Bug #5 — overwriting a live linear field ----

const LEAK_MODULE: Source<'_> = Source {
    path: "leak.demo",
    code: "module leak.demo\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport class Holder {\n    export slot: Res\n}\n",
    imports: &[],
};

#[test]
fn rejects_overwrite_of_live_linear_field() {
    let app = Source {
        path: "app",
        code: "module app\n\nimport leak.demo { Holder, Res }\n\nexport func fill(inout h: Holder, move next: Res) {\n    h.slot = move next\n}\n",
        imports: &[("leak.demo", &["Holder", "Res"])],
    };
    let (_, diagnostics) = check_workspace(&[LEAK_MODULE, app]);
    assert!(
        has_code(&diagnostics, DiagCode::UnconsumedLinearResource),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn allows_reassignment_after_explicit_field_move() {
    let app = Source {
        path: "app",
        code: "module app\n\nimport leak.demo { Holder, Res }\n\nexport func swap(inout h: Holder, move next: Res) {\n    (move h.slot).free()\n    h.slot = move next\n}\n",
        imports: &[("leak.demo", &["Holder", "Res"])],
    };
    let (_, diagnostics) = check_workspace(&[LEAK_MODULE, app]);
    assert!(
        !has_code(&diagnostics, DiagCode::UnconsumedLinearResource),
        "{:?}",
        codes(&diagnostics)
    );
}

/// Refills a linear field that every switch arm consumed, which the parent
/// frame only learns about if arm ownership reaches it.
#[test]
fn allows_field_refill_after_every_switch_arm_moved_it() {
    let source = "module flow.switchrefill\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport class Holder {\n    export slot: Res\n}\n\nexport enum Mode: u8 {\n    A,\n    B\n}\n\nexport func g(inout h: Holder, move n: Res, mode: Mode) {\n    switch mode {\n        .A => (move h.slot).free()\n        .B => (move h.slot).free()\n    }\n    h.slot = move n\n}\n";
    let (_, diagnostics) = check(source);
    assert!(
        !has_code(&diagnostics, DiagCode::UnconsumedLinearResource),
        "{:?}",
        codes(&diagnostics)
    );
}

/// A field moved in only one arm is still live on the other path, so the
/// refill after the switch must not be accepted.
#[test]
fn rejects_field_refill_after_partial_switch_move() {
    let source = "module flow.switchpartial\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport class Holder {\n    export slot: Res\n}\n\nexport enum Mode: u8 {\n    A,\n    B\n}\n\nexport func g(inout h: Holder, move n: Res, move other: Res, mode: Mode) {\n    switch mode {\n        .A => (move h.slot).free()\n        .B => consume(move other)\n    }\n    h.slot = move n\n}\n";
    let (_, diagnostics) = check(source);
    assert!(
        has_code(&diagnostics, DiagCode::UnconsumedLinearResource),
        "{:?}",
        codes(&diagnostics)
    );
}

/// A field freed behind a condition is still live on the untaken path, so the
/// refill after the `if` is not provably sound and must be reported.
#[test]
fn rejects_field_refill_after_conditional_move() {
    let source = "module flow.conditional\n\nexport linear class Cell {\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport linear class Bag {\n    export a: Cell\n    export b: Cell\n\n    export move func free() {\n        (move this.a).free()\n        (move this.b).free()\n        consume(move this)\n    }\n}\n\nexport func refill(inout bag: Bag, move na: Cell, c: bool) {\n    if c {\n        (move bag.a).free()\n    }\n    bag.a = move na\n}\n";
    let (_, diagnostics) = check(source);
    assert!(
        has_code(&diagnostics, DiagCode::UnconsumedLinearResource),
        "{:?}",
        codes(&diagnostics)
    );
    // The same shape also breaks root-level linearity, which the pre-existing
    // rule already caught; both guards are expected to fire.
    assert!(
        has_code(&diagnostics, DiagCode::AsymmetricLinearBranch),
        "{:?}",
        codes(&diagnostics)
    );
}

/// Moving a linear field on every path keeps the refill legal, which is the
/// `kor1/std/interner.kr` idiom.
#[test]
fn allows_field_refill_after_unconditional_move() {
    let source = "module flow.unconditional\n\nexport linear class Cell {\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport linear class Bag {\n    export a: Cell\n\n    export move func free() {\n        (move this.a).free()\n        consume(move this)\n    }\n}\n\nexport func refill(inout bag: Bag, move na: Cell) {\n    (move bag.a).free()\n    bag.a = move na\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

// ---- Sprint 21: Bug #6 — literal coercion in switch and if ----

#[test]
fn switch_arms_adopt_the_expected_integer_type() {
    let (module, diagnostics) = check(
        "module flow.coerce\n\nexport enum TokKind: u8 {\n    Ident,\n    Punct\n}\n\nexport func code(k: TokKind, n: u8): u8 => switch k {\n    .Ident => n\n    .Punct => 0\n}\n\nexport func byte(k: TokKind): u8 => switch k {\n    .Ident => 1\n    .Punct => 2\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let literals = module
        .expr_types
        .iter()
        .filter(|ty| matches!(**ty, Ty::U8))
        .count();
    assert!(
        literals >= 3,
        "switch arm literals did not adopt u8: {:?}",
        module
            .expr_types
            .iter()
            .map(|ty| ty.name())
            .collect::<Vec<_>>()
    );
}

#[test]
fn switch_arms_in_annotated_binding_adopt_the_declared_type() {
    let (_, diagnostics) = check(
        "module flow.coerce2\n\nexport enum TokKind: u8 {\n    Ident,\n    Punct\n}\n\nexport func code(k: TokKind, n: u32): u32 {\n    const v: u32 = switch k {\n        .Ident => n\n        .Punct => 0\n    }\n    return v\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn if_branch_adopts_sibling_concrete_integer_type() {
    let (module, diagnostics) = check(
        "module flow.ifint\n\nexport func pick(c: bool, n: u32): u32 {\n    const r = if c { n } else { 0 }\n    return r\n}\n\nexport func pickBackwards(c: bool, n: usize): usize {\n    const r = if c { 0 } else { n }\n    return r\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    // Neither branch may keep the default i32 literal type.
    assert!(
        !module.expr_types.contains(&Ty::I32),
        "{:?}",
        module
            .expr_types
            .iter()
            .map(|ty| ty.name())
            .collect::<Vec<_>>()
    );
}

#[test]
fn if_branch_literal_out_of_sibling_range_is_rejected() {
    let (_, diagnostics) = check(
        "module flow.ifrange\n\nexport func pick(c: bool, n: u8): u8 {\n    const r = if c { n } else { 300 }\n    return r\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::IfBranchTypeMismatch),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn if_branches_with_two_concrete_integer_types_still_mismatch() {
    let (_, diagnostics) = check(
        "module flow.ifmix\n\nexport func pick(c: bool, a: u32, b: i32): i32 {\n    const r = if c { a } else { b }\n    return r\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::IfBranchTypeMismatch),
        "{:?}",
        codes(&diagnostics)
    );
}

// ---- Sprint 77: tuple, enum common, strict struct/class, forward ----

#[test]
fn tuples_copy_trivial_values_and_project_fields() {
    let (module, diagnostics) = check(
        "module s77.tuple\n\nexport struct Point { export x: i32, export y: i32 }\n\nexport class Token { export v: i32 }\n\nexport enum ValueTag { A(i32) B(f32) }\n\nexport func f(in p: Point, move t: Token): i32 {\n    const q = p\n    const t1: (i32, f32) = (q.x, 1.0)\n    const t2 = t1\n    const e1 = ValueTag.A(t2.0)\n    const e2 = e1\n    const opt: i32? = q.y\n    const opt2 = opt\n    let owned = move t\n    let moved = move owned\n    const _ = e2\n    return t2.0 + moved.v\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    assert!(
        module
            .expr_types
            .iter()
            .any(|ty| matches!(ty, Ty::Tuple(elements) if elements.len() == 2))
    );
}

#[test]
fn move_only_optional_and_tuple_require_explicit_move() {
    let (_, diagnostics) = check(
        "module s77.moveonly\n\nexport class Text { export v: i32 }\n\nexport func badOpt(move t: Text) {\n    const opt: Text? = move t\n    const dup = opt\n    const _ = dup\n}\n\nexport func badTuple(move t: Text) {\n    const pair: (Text, i32) = (move t, 1)\n    const dup = pair\n    const _ = dup\n}\n",
    );
    let copies = diagnostics
        .items()
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagCode::ImplicitCopyOfMoveOnly)
        .count();
    assert!(copies >= 2, "{:?}", codes(&diagnostics));
}

#[test]
fn class_with_only_i32_fields_is_still_move_only() {
    let (_, diagnostics) = check(
        "module s77.classcopy\n\nexport class UniqueToken { export v: i32 }\n\nexport func bad(): i32 {\n    const a = UniqueToken { v: 1 }\n    const b = a\n    return b.v\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::ImplicitCopyOfMoveOnly),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn value_struct_rejects_class_and_class_containing_enum_fields() {
    let (_, diagnostics) = check(
        "module s77.e0305\n\nexport class Token { export v: i32 }\n\nexport enum MaybeToken { None Some(Token) }\n\nexport struct Bad { export token: Token }\n\nexport struct AlsoBad { export hidden: MaybeToken }\n",
    );
    let count = diagnostics
        .items()
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagCode::ClassFieldInValueStruct)
        .count();
    assert!(count >= 2, "{:?}", codes(&diagnostics));
}

#[test]
fn enum_common_fields_are_not_variants_and_exhaustiveness_checks_variants() {
    let (_, diagnostics) = check(
        "module s77.enumcommon\n\nexport struct NodeId { export value: u32 }\n\nexport enum UiNode {\n    common { export id: NodeId }\n    Label { textId: u32 }\n    Button { labelId: u32 }\n    Custom { widgetId: NodeId }\n}\n\nexport func title(in node: UiNode): u32 {\n    const id = node.id.value\n    switch node {\n        Label { textId } => return textId\n        Button { labelId } => return labelId\n        Custom { .. } => return id\n    }\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let (_, missing) = check(
        "module s77.enumcommon2\n\nexport struct NodeId { export value: u32 }\n\nexport enum UiNode {\n    common { export id: NodeId }\n    Label { textId: u32 }\n    Button { labelId: u32 }\n    Custom { widgetId: NodeId }\n}\n\nexport func labelIdOf(in node: UiNode): u32 {\n    switch node {\n        Label { textId } => return textId\n        Button { labelId } => return labelId\n    }\n}\n",
    );
    assert!(
        has_code(&missing, DiagCode::NonExhaustiveSwitch),
        "{:?}",
        codes(&missing)
    );
}

#[test]
fn enum_common_named_variant_literal_construction_works() {
    let (_, diagnostics) = check(
        "module s77.enumlit\n\nexport enum Shape {\n    common { export id: u32 }\n    Circle { r: f32 }\n    Empty\n}\n\nexport func make(): Shape => Shape.Circle { id: 1, r: 2.0 }\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn forward_synthesizes_methods_and_partial_borrow_passes() {
    let (_, diagnostics) = check(
        "module s77.fwdok\n\nexport struct Vec2 { export x: f32, export y: f32 }\n\nexport interface ITransformable {\n    pure in func pos(): Vec2\n    pure inout func moveBy(in delta: Vec2)\n}\n\nexport interface ICollidable {\n    pure in func radius(): f32\n    pure in func intersects(in otherPos: Vec2, in otherRadius: f32): bool\n}\n\nexport struct Transform2D : ITransformable {\n    private p: Vec2\n    export pure in func pos(): Vec2 => this.p\n    export pure inout func moveBy(in delta: Vec2) {\n        this.p.x += delta.x\n        this.p.y += delta.y\n    }\n}\n\nexport struct CircleBody : ICollidable {\n    private r: f32\n    export pure in func radius(): f32 => this.r\n    export pure in func intersects(in otherPos: Vec2, in otherRadius: f32): bool => otherRadius >= 0.0\n}\n\nexport struct Entity {\n    private transform: Transform2D forward ITransformable\n    private body: CircleBody forward ICollidable\n    export hp: i32\n}\n\nexport pure func step(inout e: Entity, in vel: Vec2, in hazardPos: Vec2, in hazardR: f32) {\n    const before = e.hp\n    const r = e.radius()\n    const _ = r\n    e.moveBy(in vel)\n    if e.intersects(in hazardPos, in hazardR) {\n        e.hp = before - 10\n    }\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn forward_validation_reports_all_five_rule_codes() {
    let (_, empty) = check(
        "module s77.fwdempty\n\nexport struct Vec2 { export x: f32, export y: f32 }\nexport struct Transform2D { private p: Vec2 }\nexport struct Bad { transform: Transform2D forward\n}\n",
    );
    assert!(
        codes(&empty)
            .iter()
            .any(|(code, _)| *code == DiagCode::ForwardWithoutInterface),
        "{:?}",
        codes(&empty)
    );

    let (_, self_method) = check(
        "module s77.fwdself\n\nexport struct Transform2D { private x: f32 }\nexport interface ICloneable { pure in func clone(): Self }\nexport struct Bad { inner: Transform2D forward ICloneable\n}\n",
    );
    assert_eq!(
        codes(&self_method)
            .iter()
            .map(|(code, _)| *code)
            .collect::<Vec<_>>(),
        vec![DiagCode::ForwardSelfMethod]
    );

    let (_, move_this) = check(
        "module s77.fwdmove\n\nexport linear class LinearToken { private id: u64 }\nexport interface IConsumable { move func finish(): u64 }\nexport linear class Bad { inner: LinearToken forward IConsumable\n}\n",
    );
    assert_eq!(
        codes(&move_this)
            .iter()
            .map(|(code, _)| *code)
            .collect::<Vec<_>>(),
        vec![DiagCode::ForwardMoveThis]
    );

    let (_, partial) = check(
        "module s77.fwdpartial\n\nexport struct Vec2 { export x: f32, export y: f32 }\nexport interface ITransformable { pure inout func moveBy(in delta: Vec2) }\nexport struct Transform2D : ITransformable {\n    private p: Vec2\n    export pure inout func moveBy(in delta: Vec2) {\n        this.p.x += delta.x\n    }\n}\nexport struct Bad {\n    private transform: Transform2D forward ITransformable\n    export pure inout func moveBy(in delta: Vec2) {\n        this.transform.moveBy(in delta)\n    }\n}\n",
    );
    assert!(
        codes(&partial)
            .iter()
            .any(|(code, _)| *code == DiagCode::ForwardPartialOverride),
        "{:?}",
        codes(&partial)
    );

    let (_, subtype) = check(
        "module s77.fwdsubtype\n\nexport struct Vec2 { export x: f32, export y: f32 }\nexport interface ITransformable { pure in func pos(): Vec2 }\nexport struct Transform2D : ITransformable {\n    private p: Vec2\n    export pure in func pos(): Vec2 => this.p\n}\nexport struct Entity { private transform: Transform2D forward ITransformable\n    export hp: i32\n}\nexport pure func bad(in e: Entity): Transform2D => e\n",
    );
    assert!(
        has_code(&subtype, DiagCode::TypeMismatch),
        "{:?}",
        codes(&subtype)
    );
}

#[test]
fn struct_destroy_is_rejected_with_e0325() {
    let (_, diagnostics) =
        check("module s77.destroy\n\nexport struct Bad {\n    export x: i32\n    destroy { }\n}\n");
    assert_eq!(
        diagnostics
            .items()
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>(),
        vec![DiagCode::DestroyOnValueStruct]
    );
}

// ---- Sprint 78: named args, distinct struct, generic interface bounds ----

#[test]
fn named_arguments_map_to_parameter_indices() {
    let (_, diagnostics) = check(
        "module s78.named_ok\n\nexport pure func add(a: i32, b: i32): i32 => a + b\n\nexport func ok(): i32 => add(b: 20, a: 22)\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let (_, bad) = check(
        "module s78.named_bad\n\nexport pure func add(a: i32, b: i32): i32 => a + b\n\nexport func bad(): i32 => add(b: 20, 22)\n",
    );
    assert!(has_code(&bad, DiagCode::TypeMismatch), "{:?}", codes(&bad));

    let (_, dup) = check(
        "module s78.named_dup\n\nexport pure func add(a: i32, b: i32): i32 => a + b\n\nexport func bad(): i32 {\n    const x = add(1, a: 2)\n    const y = add(1, bogus: 2)\n    return x + y\n}\n",
    );
    assert!(has_code(&dup, DiagCode::TypeMismatch), "{:?}", codes(&dup));
    assert!(
        has_code(&dup, DiagCode::UndefinedSymbol),
        "{:?}",
        codes(&dup)
    );
}

#[test]
fn distinct_struct_tuple_constructor_value_and_layout() {
    let (module, diagnostics) = check(
        "module s78.distinct_case\n\nexport struct Point {\n    export x: i32\n    export y: i32\n}\n\nexport distinct struct WrappedPoint(Point)\n\nexport pure func wrap(in p: Point): WrappedPoint => WrappedPoint(p)\n\nexport pure func unwrap(in w: WrappedPoint): Point => w.value\n\nexport pure func copy(in w: WrappedPoint): WrappedPoint {\n    const dup = w\n    return dup\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let distinct = module
        .types
        .iter()
        .find(|(_, info)| info.kind == kor_hir::TypeDeclKind::Distinct)
        .map(|(_, info)| info.clone())
        .unwrap();
    let point = module
        .types
        .iter()
        .find(|(_, info)| info.kind == kor_hir::TypeDeclKind::Struct)
        .map(|(_, info)| info.clone())
        .unwrap();
    assert_eq!(distinct.fields.len(), 1);
    assert_eq!(distinct.layout.size, point.layout.size);
    assert_eq!(distinct.layout.align, point.layout.align);
    assert_eq!(distinct.layout.field_offsets, vec![0]);
}

#[test]
fn distinct_struct_rejects_implicit_conversion_both_ways() {
    let (_, diagnostics) = check(
        "module s78.distinct_conv\n\nexport distinct struct CiEmail(str)\n\nexport type str = u8[]\n\nexport pure func toBase(in email: CiEmail): str => email\n\nexport pure func fromBase(in address: str): CiEmail => address\n",
    );
    let mismatches = diagnostics
        .items()
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagCode::TypeMismatch)
        .count();
    assert!(mismatches >= 2, "{:?}", codes(&diagnostics));
}

#[test]
fn distinct_struct_propagates_move_only_from_base() {
    let (_, diagnostics) = check(
        "module s78.distinct_move\n\nexport class Token {\n    export v: i32\n}\n\nexport distinct struct WrappedToken(Token)\n\nexport func bad(move t: Token): i32 {\n    const w = WrappedToken(move t)\n    const dup = w\n    const _ = dup\n    return 1\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::ImplicitCopyOfMoveOnly),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn generic_interface_bound_accepts_declared_comparator_and_rejects_other() {
    let (_, ok) = check(
        "module s78.icmp_ok\n\nexport class List<T> {\n    export len: i32\n}\n\nexport interface ICmp<T> {\n    pure in func less(in a: T, in b: T): bool\n}\n\nexport struct UserRecord {\n    export email: i32\n}\n\nexport struct CaseInsensitiveCmp : ICmp<UserRecord> {\n    export pure in func less(in a: UserRecord, in b: UserRecord): bool => a.email < b.email\n}\n\nexport pure func sortBy<T, C: ICmp<T>>(inout xs: List<T>, by: C) {\n    const _ = by.less(in xs.len, in xs.len)\n}\n\nexport func run() {\n    let users: List<UserRecord> = List<UserRecord> { len: 1 }\n    sortBy(inout users, by: CaseInsensitiveCmp {})\n}\n",
    );
    assert!(!ok.has_errors(), "{:?}", codes(&ok));

    let (_, bad) = check(
        "module s78.icmp_bad\n\nexport class List<T> {\n    export len: i32\n}\n\nexport interface ICmp<T> {\n    pure in func less(in a: T, in b: T): bool\n}\n\nexport struct UserRecord {\n    export email: i32\n}\n\nexport struct NotAComparator {\n    export seed: i32\n}\n\nexport pure func sortBy<T, C: ICmp<T>>(inout xs: List<T>, by: C) {\n    const _ = xs.len\n    const _ = by\n}\n\nexport func run() {\n    let users: List<UserRecord> = List<UserRecord> { len: 1 }\n    sortBy(inout users, by: NotAComparator { seed: 0 })\n}\n",
    );
    assert_eq!(
        bad.items()
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>(),
        vec![DiagCode::UnsatisfiedGenericBound],
        "{:?}",
        codes(&bad)
    );
}

// ---- Sprint 79: Lock effect and @thread_local (E0621) ----

#[test]
fn accepts_lock_effect_and_propagates_it() {
    let (_, ok) = check(
        "module s79.lock_ok\n\nexport func locked(): i32 uses { Lock } => 1\n\nexport func allowed(): i32 uses { Lock } => locked()\n\nexport func negated(): i32 forbids { Lock } => 1\n",
    );
    assert!(!ok.has_errors(), "{:?}", codes(&ok));

    let (_, missing) = check(
        "module s79.lock_missing\n\nfunc locked(): i32 uses { Lock } => 1\n\nexport func bad(): i32 => locked()\n",
    );
    assert!(
        has_code(&missing, DiagCode::UnhandledEffect),
        "{:?}",
        codes(&missing)
    );

    let (_, ceiling) = check(
        "module s79.lock_ceiling\n\nfunc locked(): i32 uses { Lock } => 1\n\nexport func bad(): i32 forbids { Lock } => locked()\n",
    );
    assert!(
        has_code(&ceiling, DiagCode::EffectCeilingBreach),
        "{:?}",
        codes(&ceiling)
    );
}

#[test]
fn accepts_thread_local_scalar_statics_and_mutations() {
    let (_, diagnostics) = check(
        "module s79.tls_ok\n\n@thread_local\nprivate static mut COUNTER: i64 = 0\n\n@thread_local\nprivate static mut RATIO: f64 = 0.0\n\n@thread_local\nprivate static mut READY: bool = false\n\n@thread_local\nprivate static mut OMITTED: u32\n\nprivate static mut PLAIN: u64 = 7\n\nfunc bump(): i64 {\n    COUNTER += 1\n    PLAIN += 1\n    return COUNTER\n}\n\nexport func main(): i32 {\n    let _ = bump()\n    RATIO = 0.0\n    READY = true\n    OMITTED = 1\n    return COUNTER.toI32()\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn rejects_thread_local_on_non_static_target() {
    let (_, diagnostics) = check("module s79.tls_target\n\n@thread_local\nfunc bad() {}\n");
    assert!(
        has_code(&diagnostics, DiagCode::InvalidThreadLocal),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn rejects_thread_local_non_scalar_type_and_non_zero_init() {
    for source in [
        "module s79.tls_aggregate\n\nexport struct Pair { export a: i64, export b: i64 }\n\n@thread_local\nprivate static mut P: Pair = P { a: 0, b: 0 }\n\nfunc main() {}\n",
        "module s79.tls_pointer\n\n@thread_local\nprivate static mut P: i64* = null\n\nfunc main() {}\n",
        "module s79.tls_nonzero\n\n@thread_local\nprivate static mut X: i64 = 7\n\nfunc main() {}\n",
        "module s79.tls_call\n\nfunc runtimeValue(): i64 => 1\n\n@thread_local\nprivate static mut X: i64 = runtimeValue()\n\nfunc main() {}\n",
    ] {
        let (_, diagnostics) = check(source);
        assert!(
            has_code(&diagnostics, DiagCode::InvalidThreadLocal),
            "{:?}",
            codes(&diagnostics)
        );
    }
}

#[test]
fn rejects_thread_local_duplicate_arguments_and_slot_overflow() {
    let (_, duplicate) = check(
        "module s79.tls_dup\n\n@thread_local\n@thread_local\nprivate static mut A: i64 = 0\n\nfunc main() {}\n",
    );
    assert!(
        has_code(&duplicate, DiagCode::InvalidThreadLocal),
        "{:?}",
        codes(&duplicate)
    );

    let (_, with_args) = check(
        "module s79.tls_args\n\n@thread_local(1)\nprivate static mut A: i64 = 0\n\nfunc main() {}\n",
    );
    assert!(
        has_code(&with_args, DiagCode::InvalidThreadLocal),
        "{:?}",
        codes(&with_args)
    );

    let mut overflow = String::from("module s79.tls_overflow\n\n");
    for index in 0..33 {
        overflow.push_str(&format!(
            "@thread_local\nprivate static mut S{index}: i64 = 0\n\n"
        ));
    }
    overflow.push_str("func main() {}\n");
    let (_, diagnostics) = check(&overflow);
    assert!(
        has_code(&diagnostics, DiagCode::InvalidThreadLocal),
        "{:?}",
        codes(&diagnostics)
    );
}

// Rust Stage-0 parity for the Sprint 79 KOR-1 surfaces: `core.atomic` owns
// `Ordering`/`Atomic<T>`, and `sys.sync.Mutex<T>` carries a single type
// parameter (numeric lock rank is retired).
#[test]
fn accepts_core_atomic_module_and_single_parameter_mutex() {
    let atomic = Source {
        path: "core.atomic",
        code: "module core.atomic\n\nexport enum Ordering: u8 { Relaxed, Acquire, Release, AcqRel, SeqCst }\n\nexport class Atomic<T> {\n    private value: T\n\n    export static func new(v: T): Atomic<T> {\n        return Atomic<T> { value: v }\n    }\n\n    export func load(ord: Ordering): T => this.value\n\n    export inout func store(v: T, ord: Ordering) {\n        this.value = v\n    }\n}\n",
        imports: &[],
    };
    let sync = Source {
        path: "sys.sync",
        code: "module sys.sync\n\nexport class Mutex<T> {\n    private handle: u64\n    private value: T\n\n    export static func new(v: T): Mutex<T> {\n        return Mutex<T> { handle: 0, value: v }\n    }\n}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport core.atomic { Atomic, Ordering }\nimport sys.sync { Mutex }\n\nexport func run(): i64 {\n    let a = Atomic<i64>.new(0)\n    let v = a.load(Ordering.Relaxed)\n    a.store(v + 1, Ordering.Release)\n    let m = Mutex<i64>.new(0)\n    return a.load(Ordering.Acquire)\n}\n",
        imports: &[
            ("core.atomic", &["Atomic", "Ordering"]),
            ("sys.sync", &["Mutex"]),
        ],
    };
    let (_, diagnostics) = check_workspace(&[atomic, sync, app]);
    assert!(
        !diagnostics.has_errors(),
        "{:?}",
        diagnostics
            .items()
            .iter()
            .map(|diagnostic| (diagnostic.code, diagnostic.message.clone()))
            .collect::<Vec<_>>()
    );
}

/// Folds a single module-level `meta const` and returns its compile-time value.
fn folded(declaration: &str) -> ConstVal {
    let (typed, diagnostics) = check(declaration);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let values = typed
        .meta_consts
        .values()
        .map(|entry| entry.value.clone())
        .collect::<Vec<_>>();
    assert_eq!(values.len(), 1, "expected exactly one folded meta const");
    values.into_iter().next().unwrap()
}

#[test]
fn meta_consts_fold_integer_comparisons_to_bools() {
    assert_eq!(folded("meta const A: bool = 1 < 2\n"), ConstVal::Bool(true));
    assert_eq!(
        folded("meta const A: bool = 2 <= 2\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = 3 > 4\n"),
        ConstVal::Bool(false)
    );
    assert_eq!(
        folded("meta const A: bool = 5 >= 5\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = 6 == 6\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = 6 != 6\n"),
        ConstVal::Bool(false)
    );
    assert_eq!(
        folded("meta const A: bool = (1 + 2) * 3 >= 9\n"),
        ConstVal::Bool(true)
    );
}

#[test]
fn meta_consts_fold_logical_operators() {
    assert_eq!(
        folded("meta const A: bool = 1 < 2 && 3 > 2\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = 1 > 2 || 3 > 2\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = !(1 > 2)\n"),
        ConstVal::Bool(true)
    );
    assert_eq!(
        folded("meta const A: bool = true && false\n"),
        ConstVal::Bool(false)
    );
    assert_eq!(
        folded("meta const A: bool = !false\n"),
        ConstVal::Bool(true)
    );
}

#[test]
fn meta_consts_fold_bitwise_and_shift_operators() {
    assert_eq!(folded("meta const A: i64 = 12 & 10\n"), ConstVal::Int(8));
    assert_eq!(folded("meta const A: i64 = 12 | 10\n"), ConstVal::Int(14));
    assert_eq!(folded("meta const A: i64 = 12 ^ 10\n"), ConstVal::Int(6));
    assert_eq!(folded("meta const A: i64 = 1 << 7\n"), ConstVal::Int(128));
    assert_eq!(folded("meta const A: i64 = 256 >> 3\n"), ConstVal::Int(32));
}

#[test]
fn meta_consts_fold_shifts_of_referenced_meta_consts() {
    let (typed, diagnostics) = check("meta const BASE: i64 = 2\nmeta const A: i64 = BASE << 3\n");
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let values = typed
        .meta_consts
        .values()
        .map(|entry| entry.value.clone())
        .collect::<Vec<_>>();
    assert!(values.contains(&ConstVal::Int(2)), "{values:?}");
    assert!(values.contains(&ConstVal::Int(16)), "{values:?}");
}

#[test]
fn meta_consts_reject_ordering_on_bools() {
    let (_, diagnostics) = check("meta const A: bool = true < false\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::NonConstantMetaExpr),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn meta_consts_reject_mixed_bool_and_integer_operands() {
    let (_, diagnostics) = check("meta const A: bool = 1 && true\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::NonConstantMetaExpr),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn meta_consts_reject_out_of_range_shift_amounts() {
    let (_, diagnostics) = check("meta const A: u128 = 1 << 128\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::UncheckedShiftAmount),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn meta_const_values_must_fit_their_declared_type() {
    let (_, diagnostics) = check("meta const A: i64 = 1 << 64\n");
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::MetaConstEvalError),
        "{:?}",
        diagnostics.items()
    );

    let (_, diagnostics) = check("meta const A: u128 = 1 << 100\n");
    assert!(
        !diagnostics
            .items()
            .iter()
            .any(|diagnostic| diagnostic.code == DiagCode::MetaConstEvalError),
        "{:?}",
        diagnostics.items()
    );
}

// ---- v0.2.4 forms: sealed interfaces, intrinsics, refinements, meta, where ----

#[test]
fn sealed_interface_conformance_is_module_local() {
    let (_, diagnostics) = check("sealed interface Closed {}\nstruct Local : Closed {}\n");
    assert!(
        !has_code(&diagnostics, DiagCode::SealedInterfaceViolation),
        "{:?}",
        codes(&diagnostics)
    );

    let pkg = Source {
        path: "pkg",
        code: "module pkg\n\nexport sealed interface Closed {}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport pkg { Closed }\n\nstruct Outside : Closed {}\n",
        imports: &[("pkg", &["Closed"])],
    };
    let (_, diagnostics) = check_workspace(&[pkg.clone(), app]);
    assert!(
        has_code(&diagnostics, DiagCode::SealedInterfaceViolation),
        "{:?}",
        codes(&diagnostics)
    );

    // Unions are outside the item-tree type list but follow the same rule.
    let union_app = Source {
        path: "app",
        code: "module app\n\nimport pkg { Closed }\n\nunion Outside : Closed { value: u32 }\n",
        imports: &[("pkg", &["Closed"])],
    };
    let (_, diagnostics) = check_workspace(&[pkg, union_app]);
    assert!(
        has_code(&diagnostics, DiagCode::SealedInterfaceViolation),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn intrinsic_attribute_validation_emits_e0622() {
    let (_, diagnostics) = check("@intrinsic(\"atomic.fence\")\nfunc ok() {}\n");
    assert!(
        !has_code(&diagnostics, DiagCode::InvalidIntrinsic),
        "{:?}",
        codes(&diagnostics)
    );

    for source in [
        "@intrinsic(\"bogus.name\")\nfunc bad() {}\n",
        "@intrinsic(123)\nfunc bad() {}\n",
        "@intrinsic(\"x\")\nstruct NotFunc { v: u32 }\n",
    ] {
        let (_, diagnostics) = check(source);
        assert!(
            has_code(&diagnostics, DiagCode::InvalidIntrinsic),
            "{source}: {:?}",
            codes(&diagnostics)
        );
    }

    let (_, diagnostics) = check("@intrinsic(\"atomic.fence\")\nfunc bodyless()\n");
    assert!(
        !has_code(&diagnostics, DiagCode::InvalidIntrinsic),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn bodyless_function_without_intrinsic_is_recorded() {
    let mut parse_diagnostics = DiagnosticBag::default();
    let root = parse("func orphan()\n", FileId(0), &mut parse_diagnostics);
    assert!(parse_diagnostics.has_errors());
    let ast = ast::SourceFile::cast(root).unwrap();
    let interner = Interner::default();
    let (item_tree, _, hir) = lower_cst_to_hir(FileId(0), &ast, &interner);
    let (_, diagnostics) = check_module(&hir, &item_tree, FileId(0), &interner);
    assert!(
        has_code(&diagnostics, DiagCode::InvalidIntrinsic),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn refinement_bounds_are_checked() {
    for source in [
        "type Ok = u8 in 0..=127\n",
        "type LowOpen = u8 in ..=127\n",
        "type HighOpen = u8 in 0..\n",
        "type ExclusiveFull = u8 in 0..256\n",
    ] {
        let (_, diagnostics) = check(source);
        assert!(
            !has_code(&diagnostics, DiagCode::RefinementRangeViolation),
            "{source}: {:?}",
            codes(&diagnostics)
        );
    }
    for source in [
        "type Out = u8 in ..=300\n",
        "type Inverted = u8 in 10..=5\n",
        "type Negative = u8 in -1..=5\n",
        "type Empty = u8 in 5..5\n",
        "type LoAbove = u8 in 300..\n",
    ] {
        let (_, diagnostics) = check(source);
        assert!(
            has_code(&diagnostics, DiagCode::RefinementRangeViolation),
            "{source}: {:?}",
            codes(&diagnostics)
        );
    }
}

#[test]
fn refinement_values_are_checked_against_the_range() {
    let (_, diagnostics) = check("export func f() { let x: u8 in 0..=10 = 5 }\n");
    assert!(
        !has_code(&diagnostics, DiagCode::RefinementRangeViolation),
        "{:?}",
        codes(&diagnostics)
    );

    for source in [
        "export func f() { let x: u8 in 0..=10 = 11 }\n",
        "export func f() { let x: u8 in 0..=10 = 255 }\n",
        "meta const X: u8 in 0..=10 = 11\n",
    ] {
        let (_, diagnostics) = check(source);
        assert!(
            has_code(&diagnostics, DiagCode::RefinementRangeViolation),
            "{source}: {:?}",
            codes(&diagnostics)
        );
    }
}

#[test]
fn refinement_values_are_checked_on_fields_and_call_args() {
    let source = "type Month = u8 in 1..=12\nstruct Date { m: Month }\nfunc take(m: Month) {}\nexport func f() {\n let ok = Date { m: 5 }\n take(5)\n}\n";
    let (_, diagnostics) = check(source);
    assert!(
        !has_code(&diagnostics, DiagCode::RefinementRangeViolation),
        "{:?}",
        codes(&diagnostics)
    );

    let source = "type Month = u8 in 1..=12\nstruct Date { m: Month }\nfunc take(m: Month) {}\nexport func f() {\n let bad = Date { m: 13 }\n take(0)\n}\n";
    let (_, diagnostics) = check(source);
    let violations = diagnostics
        .items()
        .iter()
        .filter(|item| item.code == DiagCode::RefinementRangeViolation)
        .count();
    assert_eq!(violations, 2, "{:?}", codes(&diagnostics));

    // A refinement written directly on the field type is honoured too.
    let (_, diagnostics) =
        check("struct Small { x: u8 in 0..=10 }\nexport func f() { let s = Small { x: 11 } }\n");
    assert!(
        has_code(&diagnostics, DiagCode::RefinementRangeViolation),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn struct_can_conform_to_multiple_interfaces() {
    let source = "interface IClock { in func now(): u64 }\ninterface IWallClock { in func wallNow(): u64 }\nstruct SimClock : IClock + IWallClock {\n in func now(): u64 { return 1 }\n in func wallNow(): u64 { return 2 }\n}\n";
    let (_, diagnostics) = check(source);
    assert!(
        !has_code(&diagnostics, DiagCode::InterfaceMethodMissing),
        "{:?}",
        codes(&diagnostics)
    );

    // Conformance stays per-interface: a missing method of either one reports.
    let (_, diagnostics) = check(
        "interface IClock { in func now(): u64 }\ninterface IWallClock { in func wallNow(): u64 }\nstruct Broken : IClock + IWallClock {\n in func now(): u64 { return 1 }\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::InterfaceMethodMissing),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn where_constraints_survive_imported_signatures() {
    let pkg = Source {
        path: "pkg",
        code: "module pkg\n\nexport func need<meta N: usize>() where N > 0 {}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport pkg { need }\n\nexport func f() { need<0>() }\n",
        imports: &[("pkg", &["need"])],
    };
    let (_, diagnostics) = check_workspace(&[pkg, app]);
    assert!(
        has_code(&diagnostics, DiagCode::UnsatisfiedWhereConstraint),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn refinements_survive_imported_signatures() {
    let pkg = Source {
        path: "pkg",
        code: "module pkg\n\nexport type Month = u8 in 1..=12\n\nexport func take(m: Month) {}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "module app\n\nimport pkg { take }\n\nexport func f() { take(13) }\n",
        imports: &[("pkg", &["take"])],
    };
    let (_, diagnostics) = check_workspace(&[pkg, app]);
    assert!(
        has_code(&diagnostics, DiagCode::RefinementRangeViolation),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn wide_integers_have_16_byte_scalar_layout() {
    let (module, diagnostics) = check(
        "struct Wide { a: u128, b: i128 }\nexport func f(x: u128, y: i128): u128 { return x }\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let info = module
        .types
        .iter()
        .map(|(_, info)| info)
        .find(|info| info.layout.field_offsets.len() == 2)
        .unwrap_or_else(|| panic!("Wide is missing from the type table"));
    assert_eq!(info.layout.field_offsets, vec![0, 16]);
    assert_eq!(info.layout.size, 32);
    assert_eq!(info.layout.align, 16);
    assert_eq!(
        layout::ty_size_align(&Ty::U128, &module.types, &module.enums),
        (16, 16)
    );
    assert_eq!(
        layout::ty_size_align(&Ty::I128, &module.types, &module.enums),
        (16, 16)
    );
}

#[test]
fn wide_integers_type_check_and_bound_shifts() {
    let (_, diagnostics) = check(
        "export func f(a: u128, b: i128): u128 {\n const wide = a << 100\n const signed = b >> 127\n return wide\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let (_, diagnostics) =
        check("export func f(a: u128): u128 { const bad = a << 128\n return a }\n");
    assert!(
        has_code(&diagnostics, DiagCode::UncheckedShiftAmount),
        "{:?}",
        codes(&diagnostics)
    );

    let (_, diagnostics) = check("export func g(n: u64): u128 { return n }\n");
    assert!(
        has_code(&diagnostics, DiagCode::ImplicitNumericConversion),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn target_descriptor_maps_arch_endian_and_pal() {
    use crate::const_eval::{TargetArch, TargetDesc, TargetEndian};

    let arm = TargetDesc::from_names(Some("aarch64"), None, None);
    assert_eq!(arm.arch, TargetArch::Aarch64);
    assert_eq!(arm.endian, TargetEndian::Little);

    let wasm = TargetDesc::from_names(None, None, Some("wasm32"));
    assert_eq!(wasm.arch, TargetArch::Wasm32);

    let big = TargetDesc::from_names(Some("aarch64"), Some("big"), None);
    assert_eq!(big.endian, TargetEndian::Big);

    let host = TargetDesc::host();
    assert_eq!(TargetDesc::from_names(None, None, None), host);
}

#[test]
fn meta_if_folds_target_arch_and_endian() {
    use crate::const_eval::{TargetDesc, TargetEndian};
    use crate::ty::ConstVal;

    let host = TargetDesc::host();
    let expected = if host.endian == TargetEndian::Little {
        64
    } else {
        128
    };
    let (module, diagnostics) =
        check("meta const LINE: usize = if meta Target.endian == .little { 64 } else { 128 }\n");
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let value = module
        .meta_consts
        .values()
        .next()
        .map(|constant| constant.value.clone());
    assert_eq!(value, Some(ConstVal::Int(expected)));

    // A comparison against the arch that the host is *not* folds to the else
    // branch, proving both sides of the descriptor reach the evaluator.
    let other_arch = if host.arch.name() == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };
    let source = format!(
        "meta const LINE: usize = if meta Target.arch == .{other_arch} {{ 128 }} else {{ 64 }}\n"
    );
    let (module, diagnostics) = check(&source);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let value = module
        .meta_consts
        .values()
        .next()
        .map(|constant| constant.value.clone());
    assert_eq!(value, Some(ConstVal::Int(64)));
}

#[test]
fn union_decl_layout_is_c_style_and_reachable() {
    let (module, diagnostics) = check(
        "union SsoRepr { word: u64, heap: u32 }\nexport func read(x: SsoRepr): u32 { return x.heap }\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let info = module
        .types
        .iter()
        .map(|(_, info)| info)
        .find(|info| info.layout.field_offsets.len() == 2)
        .unwrap_or_else(|| panic!("union type is missing from the type table"));
    assert_eq!(info.layout.field_offsets, vec![0, 0]);
    assert_eq!(info.layout.size, 8);
    assert_eq!(info.layout.align, 8);
}

#[test]
fn union_fields_must_be_trivial_and_void_is_zero_sized() {
    let (_, diagnostics) = check("class Owned {}\nunion Bad { owned: Owned }\n");
    assert!(
        has_code(&diagnostics, DiagCode::TypeMismatch),
        "{:?}",
        codes(&diagnostics)
    );

    let (module, diagnostics) = check("union Voided { empty: void, byte: u8 }\n");
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
    let info = module
        .types
        .iter()
        .map(|(_, info)| info)
        .find(|info| info.layout.field_offsets.len() == 2)
        .unwrap_or_else(|| panic!("union type is missing from the type table"));
    assert_eq!(info.layout.field_offsets, vec![0, 0]);
    assert_eq!(info.layout.size, 1);
    assert_eq!(info.layout.align, 1);
}

#[test]
fn meta_asserts_are_evaluated() {
    let (_, diagnostics) = check("meta assert(1 + 1 == 2)\n");
    assert!(
        !has_code(&diagnostics, DiagCode::MetaConstEvalError),
        "{:?}",
        codes(&diagnostics)
    );

    let (_, diagnostics) = check("meta assert(1 > 2)\n");
    assert!(
        has_code(&diagnostics, DiagCode::MetaConstEvalError),
        "{:?}",
        codes(&diagnostics)
    );

    // Conditions depending on unresolved generic bindings are deferred.
    let (_, diagnostics) = check("func generic<meta N: usize>() { meta assert(N > 0) }\n");
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    // `Target.*` resolves against the descriptor; a runtime `if meta` is
    // rejected because it cannot be folded outside a meta context.
    let (_, diagnostics) =
        check("meta assert(Target.endian == .little || Target.endian == .big)\n");
    assert!(
        !has_code(&diagnostics, DiagCode::MetaConstEvalError),
        "{:?}",
        codes(&diagnostics)
    );
    let (_, diagnostics) = check("export func f() { if meta true {} }\n");
    assert!(
        has_code(&diagnostics, DiagCode::NonConstantMetaExpr),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn where_constraints_are_checked_at_declaration_and_instantiation() {
    let (_, diagnostics) = check("func ok() where 1 > 0 {}\n");
    assert!(
        !has_code(&diagnostics, DiagCode::UnsatisfiedWhereConstraint),
        "{:?}",
        codes(&diagnostics)
    );

    let (_, diagnostics) = check("func bad() where 1 > 2 {}\n");
    assert!(
        has_code(&diagnostics, DiagCode::UnsatisfiedWhereConstraint),
        "{:?}",
        codes(&diagnostics)
    );

    let (_, diagnostics) =
        check("func need<meta N: usize>() where N > 0 {}\nfunc main() { need<0>() }\n");
    assert!(
        has_code(&diagnostics, DiagCode::UnsatisfiedWhereConstraint),
        "{:?}",
        codes(&diagnostics)
    );

    let (_, diagnostics) =
        check("func need<meta N: usize>() where N > 0 {}\nfunc main() { need<1>() }\n");
    assert!(
        !has_code(&diagnostics, DiagCode::UnsatisfiedWhereConstraint),
        "{:?}",
        codes(&diagnostics)
    );
}

#[test]
fn rfc0017_realm_algebra_and_fail_closed_enforcement() {
    let (_, diagnostics) = check(
        "export realm HardPure = allow {}\nexport realm Realtime = allow { Alloc.Frame, Atomic }\nexport realm AudioDsp = Realtime & ~Atomic\nexport realm Wide = AudioDsp | allow { Fs.Read }\n\nrealm HardPure\nfunc hardPure(): i32 => 1\n\nrealm Wide\nfunc wide(): i32 uses { Fs.Read } => 2\n\nfunc main(): i32 uses { Fs.Read } => hardPure() + wide()\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let (_, diagnostics) = check(
        "export realm HardPure = allow {}\nrealm HardPure\nfunc bad(): i32 uses { Fs.Read } => 1\n",
    );
    assert!(has_code(&diagnostics, DiagCode::EffectPropertyForbidden));
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|d| d.message.contains("HardPure") && d.message.contains("Fs.Read")),
        "{:?}",
        diagnostics.items()
    );

    let (_, diagnostics) = check(
        "export realm A = allow { Atomic }\nexport realm B = A & ~{ Atomic }\nrealm B\nfunc bad() uses { Atomic } {}\n",
    );
    assert!(has_code(&diagnostics, DiagCode::EffectPropertyForbidden));
}

#[test]
fn rfc0017_realm_cycles_and_unknown_names_report_cleanly() {
    let (_, diagnostics) = check("export realm A = B\nexport realm B = A\n");
    assert!(has_code(&diagnostics, DiagCode::CyclicDefinition));

    let (_, diagnostics) = check("export realm A = Missing & allow { Atomic }\n");
    assert!(has_code(&diagnostics, DiagCode::UndefinedSymbol));

    let (_, diagnostics) = check("export realm A = allow { NotAnEffect }\n");
    assert!(has_code(&diagnostics, DiagCode::InvalidEffectOrProperty));
}

#[test]
fn rfc0017_projected_capability_slices_enforce_pola() {
    let base = "export interface Store {\n    in func len(): i32\n    inout func read(x: i32): i32\n    inout func write(x: i32): i32\n}\nexport struct MemStore : Store {\n    export val: i32\n    export in func len(): i32 => 1\n    export inout func read(x: i32): i32 => this.val + x\n    export inout func write(x: i32): i32 { this.val = x\n        return x }\n}\n";
    let (_, diagnostics) = check(&format!(
        "{base}export func readOnly(inout s: Store.{{read}}): i32 => s.read(42)\nexport func main(): i32 {{ let m = MemStore {{ val: 0 }}\n    return readOnly(inout m) }}\n"
    ));
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let (_, diagnostics) = check(&format!(
        "{base}export func badWrite(inout s: Store.{{read}}): i32 => s.write(1)\n"
    ));
    assert!(has_code(&diagnostics, DiagCode::UnsatisfiedGenericBound));
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|d| d.message.contains("write") && d.message.contains("Store.{read}")),
        "{:?}",
        diagnostics.items()
    );

    let (_, diagnostics) = check(&format!(
        "{base}export func badSlice(inout s: Store.{{nope}}): i32 => s.read(42)\n"
    ));
    assert!(has_code(&diagnostics, DiagCode::InterfaceMethodMissing));
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|d| d.message.contains("nope") && d.message.contains("Store.{nope}")),
        "{:?}",
        diagnostics.items()
    );

    let (_, diagnostics) = check(&format!(
        "{base}export func empty(inout s: Store.{{}}): i32 => s.read(42)\n"
    ));
    assert!(has_code(&diagnostics, DiagCode::UnsatisfiedGenericBound));
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|d| d.message.contains("Store.{}")),
        "{:?}",
        diagnostics.items()
    );

    let (_, diagnostics) = check(&format!(
        "{base}export func badReturn(): Store.{{read}} => MemStore {{ val: 0 }}\n"
    ));
    assert!(has_code(&diagnostics, DiagCode::TypeMismatch));
}

const HOLD_BASE: &str = concat!(
    "export realm Base = allow { Alloc.Frame, Atomic, Fs.Write }\n",
    "export realm LockBody = allow { Alloc.Frame, Atomic }\n",
    "func fsSync() uses { Fs.Write } {}\n",
    "func atomicTick() uses { Atomic } {}\n",
    "func acquire(): i32 held { realm LockBody } uses { Atomic } => 1\n",
    "func acquirePair(): (i32, i32) held { realm LockBody } uses { Atomic } => (1, 2)\n",
);

fn hold_check(body: &str) -> DiagnosticBag {
    check(&format!("{HOLD_BASE}{body}")).1
}

#[test]
fn rfc0017_hold_realm_intersection_and_release_restore() {
    let diagnostics = hold_check(
        "export func transfer(in cond: bool): i32 uses { Fs.Write, Atomic } {\n\
             hold x = acquire()\n\
             atomicTick()\n\
             if cond { release x\n                 return 0 }\n\
             release x\n\
             fsSync()\n\
             return 42\n\
         }\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));

    let diagnostics = hold_check(
        "export func tupleHold(): i32 uses { Fs.Write, Atomic } {\n\
             hold (inout src, inout dst) = acquirePair()\n\
             atomicTick()\n\
             const saved = src\n\
             release (src, dst)\n\
             fsSync()\n\
             return saved\n\
         }\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn rfc0017_hold_rejects_conditional_origin_and_narrowed_effect() {
    let diagnostics = hold_check(
        "export func conditional(in cond: bool): i32 {\n\
             hold x = if cond { acquire() } else { acquire() }\n\
             release x\n\
             return 0\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::UnexpectedToken));

    let diagnostics = hold_check(
        "export func narrowed(): i32 {\n\
             hold x = acquire()\n\
             fsSync()\n\
             release x\n\
             return 0\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::EffectPropertyForbidden));
    assert!(
        diagnostics
            .items()
            .iter()
            .any(|d| d.message.contains("LockBody") && d.message.contains("Fs.Write")),
        "{:?}",
        diagnostics.items()
    );
}

#[test]
fn rfc0017_hold_enforces_escape_lifo_and_uniform_join() {
    let diagnostics = hold_check(
        "export func escape(): i32 {\n\
             hold x = acquire()\n\
             return x\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::RegionEscapeViolation));

    let diagnostics = hold_check(
        "export func postRelease(): i32 {\n\
             hold x = acquire()\n\
             release x\n\
             return x\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::RegionEscapeViolation));

    let diagnostics = hold_check(
        "export func outOfOrder(): i32 {\n\
             hold a = acquire()\n\
             hold b = acquire()\n\
             release a\n\
             release b\n\
             return 0\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::LockRankOrderViolation));

    let diagnostics = hold_check(
        "export func asymmetric(in cond: bool): i32 {\n\
             hold x = acquire()\n\
             if cond { release x }\n\
             return 0\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::AsymmetricLinearBranch));
}

#[test]
fn generic_bound_checked_when_meta_const_precedes_type_param() {
    let source = concat!(
        "module main\n",
        "interface Draw { func draw(): i32 }\n",
        "struct Plain { x: i32 }\n",
        "func render<meta const N: usize, T: Draw>(in item: T): i32 => item.draw()\n",
        "export func main(): i32 => render<4, Plain>(Plain { x: 1 })\n",
    );
    let (_, diagnostics) = check(source);
    assert!(
        has_code(&diagnostics, DiagCode::UnsatisfiedGenericBound),
        "expected UnsatisfiedGenericBound, got {:?}",
        diagnostics.items()
    );
}

#[test]
fn held_binding_escape_through_if_and_method_receiver_is_rejected() {
    let diagnostics = hold_check(
        "export func escapeIf(in cond: bool): i32 {\n\
             hold x = acquire()\n\
             return if cond { x } else { 0 }\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::RegionEscapeViolation));

    let diagnostics = hold_check(
        "export func escapeMethod(): i32 {\n\
             hold x = acquire()\n\
             return x.toI32()\n\
         }\n",
    );
    assert!(has_code(&diagnostics, DiagCode::RegionEscapeViolation));
}

#[test]
fn uses_type_method_projection_parses_and_checks() {
    let source = concat!(
        "module main\n",
        "interface IReader {\n",
        "    inout func read(inout dst: u8[]): usize uses _\n",
        "}\n",
        "interface IAllocator {\n",
        "    in func allocate(size: usize): u8[*] uses _\n",
        "    in func deallocate(ptr: u8[*], size: usize): void uses _\n",
        "}\n",
        "struct BufReader<R: IReader> {\n",
        "    inner: R\n",
        "    inout func read(inout dst: u8[]): usize uses R::read {\n",
        "        return this.inner.read(inout dst)\n",
        "    }\n",
        "}\n",
        "struct Cursor<A: IAllocator> {\n",
        "    alloc: A\n",
        "    in func reserve(size: usize): u8[*] uses { A::allocate, A::deallocate } {\n",
        "        const p = this.alloc.allocate(size)\n",
        "        this.alloc.deallocate(p, size)\n",
        "        return p\n",
        "    }\n",
        "}\n",
    );
    let (module, diagnostics) = check(source);
    assert!(
        diagnostics.items().is_empty(),
        "expected no diagnostics for uses R::method projection, got {:?}",
        diagnostics.items()
    );
    assert!(!module.functions.is_empty());
}
