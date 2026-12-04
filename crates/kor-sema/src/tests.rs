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
    code: "@profile(.native)\nmodule syntax.tree\n\nexport linear class SyntaxTree {\n    export tokens: usize\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport func parseFile(n: usize): SyntaxTree {\n    return SyntaxTree { tokens: n }\n}\n",
    imports: &[],
};

#[test]
fn resolves_methods_on_transitively_imported_aggregate() {
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport syntax.tree { parseFile }\n\nexport func run(): usize {\n    const tree = parseFile(4)\n    const n = tree.tokens\n    (move tree).free()\n    return n\n}\n",
        imports: &[("syntax.tree", &["parseFile"])],
    };
    let (_, diagnostics) = check_workspace(&[TREE_MODULE, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn resolves_methods_on_transitively_imported_generic_app() {
    let container = Source {
        path: "container",
        code: "@profile(.native)\nmodule container\n\nexport struct Box<T> {\n    export inner: T\n    export tag: usize\n\n    export func kind(): usize => this.tag\n}\n\nexport func makeBox(): Box<u32> {\n    return Box<u32> { inner: 7, tag: 3 }\n}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport container { makeBox }\n\nexport func run(): usize {\n    const b = makeBox()\n    return b.kind()\n}\n",
        imports: &[("container", &["makeBox"])],
    };
    let (_, diagnostics) = check_workspace(&[container, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn transitively_imported_type_name_stays_unlexical() {
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport syntax.tree { parseFile }\n\nexport func run(): usize {\n    const tree = parseFile(4)\n    const other = SyntaxTree { tokens: 1 }\n    const n = tree.tokens + other.tokens\n    (move tree).free()\n    (move other).free()\n    return n\n}\n",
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
        code: "@profile(.native)\nmodule leaf\n\nexport struct Widget {\n    export size: usize\n\n    export func area(): usize => this.size * this.size\n}\n\nexport func build(): Widget {\n    return Widget { size: 3 }\n}\n",
        imports: &[],
    };
    let middle = Source {
        path: "middle",
        code: "@profile(.native)\nmodule middle\n\nimport leaf { build }\n\nexport func make(): Widget {\n    return build()\n}\n",
        imports: &[("leaf", &["build"])],
    };
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport middle { make }\n\nexport func run(): usize {\n    const w = make()\n    return w.area()\n}\n",
        imports: &[("middle", &["make"])],
    };
    let (_, diagnostics) = check_workspace(&[leaf, middle, app]);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn hides_private_members_of_transitively_imported_type() {
    let leaf = Source {
        path: "leaf",
        code: "@profile(.native)\nmodule leaf\n\nexport struct Widget {\n    secret: usize\n    export size: usize\n\n    func peek(): usize => this.secret\n    export func area(): usize => this.size * this.size\n}\n\nexport func build(): Widget {\n    return Widget { secret: 1, size: 3 }\n}\n",
        imports: &[],
    };
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport leaf { build }\n\nexport func run(): usize {\n    const w = build()\n    const hidden = w.secret\n    const also = w.peek()\n    return hidden + also + w.area()\n}\n",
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
    code: "@profile(.native)\nmodule leak.demo\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport struct Holder {\n    export slot: Res\n}\n",
    imports: &[],
};

#[test]
fn rejects_overwrite_of_live_linear_field() {
    let app = Source {
        path: "app",
        code: "@profile(.native)\nmodule app\n\nimport leak.demo { Holder, Res }\n\nexport func fill(inout h: Holder, move next: Res) {\n    h.slot = move next\n}\n",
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
        code: "@profile(.native)\nmodule app\n\nimport leak.demo { Holder, Res }\n\nexport func swap(inout h: Holder, move next: Res) {\n    (move h.slot).free()\n    h.slot = move next\n}\n",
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
    let source = "@profile(.native)\nmodule flow.switchrefill\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport struct Holder {\n    export slot: Res\n}\n\nexport enum Mode: u8 {\n    A,\n    B\n}\n\nexport func g(inout h: Holder, move n: Res, mode: Mode) {\n    switch mode {\n        .A => (move h.slot).free()\n        .B => (move h.slot).free()\n    }\n    h.slot = move n\n}\n";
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
    let source = "@profile(.native)\nmodule flow.switchpartial\n\nexport linear class Res {\n    export id: i32\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport struct Holder {\n    export slot: Res\n}\n\nexport enum Mode: u8 {\n    A,\n    B\n}\n\nexport func g(inout h: Holder, move n: Res, move other: Res, mode: Mode) {\n    switch mode {\n        .A => (move h.slot).free()\n        .B => consume(move other)\n    }\n    h.slot = move n\n}\n";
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
    let source = "@profile(.native)\nmodule flow.conditional\n\nexport linear class Cell {\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport linear class Bag {\n    export a: Cell\n    export b: Cell\n\n    export move func free() {\n        (move this.a).free()\n        (move this.b).free()\n        consume(move this)\n    }\n}\n\nexport func refill(inout bag: Bag, move na: Cell, c: bool) {\n    if c {\n        (move bag.a).free()\n    }\n    bag.a = move na\n}\n";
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
    let source = "@profile(.native)\nmodule flow.unconditional\n\nexport linear class Cell {\n    export move func free() {\n        consume(move this)\n    }\n}\n\nexport linear class Bag {\n    export a: Cell\n\n    export move func free() {\n        (move this.a).free()\n        consume(move this)\n    }\n}\n\nexport func refill(inout bag: Bag, move na: Cell) {\n    (move bag.a).free()\n    bag.a = move na\n}\n";
    let (_, diagnostics) = check(source);
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

// ---- Sprint 21: Bug #6 — literal coercion in switch and if ----

#[test]
fn switch_arms_adopt_the_expected_integer_type() {
    let (module, diagnostics) = check(
        "@profile(.native)\nmodule flow.coerce\n\nexport enum TokKind: u8 {\n    Ident,\n    Punct\n}\n\nexport func code(k: TokKind, n: u8): u8 => switch k {\n    .Ident => n\n    .Punct => 0\n}\n\nexport func byte(k: TokKind): u8 => switch k {\n    .Ident => 1\n    .Punct => 2\n}\n",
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
        "@profile(.native)\nmodule flow.coerce2\n\nexport enum TokKind: u8 {\n    Ident,\n    Punct\n}\n\nexport func code(k: TokKind, n: u32): u32 {\n    const v: u32 = switch k {\n        .Ident => n\n        .Punct => 0\n    }\n    return v\n}\n",
    );
    assert!(!diagnostics.has_errors(), "{:?}", codes(&diagnostics));
}

#[test]
fn if_branch_adopts_sibling_concrete_integer_type() {
    let (module, diagnostics) = check(
        "@profile(.native)\nmodule flow.ifint\n\nexport func pick(c: bool, n: u32): u32 {\n    const r = if c { n } else { 0 }\n    return r\n}\n\nexport func pickBackwards(c: bool, n: usize): usize {\n    const r = if c { 0 } else { n }\n    return r\n}\n",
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
        "@profile(.native)\nmodule flow.ifrange\n\nexport func pick(c: bool, n: u8): u8 {\n    const r = if c { n } else { 300 }\n    return r\n}\n",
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
        "@profile(.native)\nmodule flow.ifmix\n\nexport func pick(c: bool, a: u32, b: i32): i32 {\n    const r = if c { a } else { b }\n    return r\n}\n",
    );
    assert!(
        has_code(&diagnostics, DiagCode::IfBranchTypeMismatch),
        "{:?}",
        codes(&diagnostics)
    );
}
