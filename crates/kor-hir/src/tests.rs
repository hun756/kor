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
    let HirPattern::Variant { bindings, .. } = &arms[1].patterns[0] else {
        panic!("expected payload bindings, found {:?}", arms[1].patterns);
    };
    assert_eq!(bindings.len(), 1);
    assert!(bindings[0].is_some());
}

#[test]
fn static_mut_and_thread_local_lower_with_metadata() {
    let (_, _, module) = lower(
        "module m\n\n@thread_local\nprivate static mut COUNTER: i64 = 0\n\nprivate static mut RAW: u64 = 0\n\nfunc main(): i32 {\n    COUNTER += 1\n    return COUNTER.toI32()\n}\n",
    );
    let statics = module
        .statics
        .iter()
        .map(|(_, decl)| decl)
        .collect::<Vec<_>>();
    assert_eq!(statics.len(), 2);
    assert!(statics[0].ty.is_some());
    assert!(statics[0].ty_span.is_some());
    assert!(statics[0].init.is_some());
    assert!(statics[0].init_span.is_some());
    assert_eq!(statics[0].thread_local_count, 1);
    assert!(!statics[0].thread_local_args);
    assert!(statics[0].thread_local_span.is_some());
    assert_eq!(statics[1].thread_local_count, 0);
    assert!(!statics[1].thread_local_args);
    assert!(statics[1].thread_local_span.is_none());
    assert!(module.thread_local_invalid_targets.is_empty());
}

#[test]
fn thread_local_duplicate_and_argument_attributes_are_retained() {
    let (_, _, module) = lower(
        "module m\n\n@thread_local\n@thread_local\nprivate static mut A: i64 = 0\n\n@thread_local(1)\nprivate static mut B: i64 = 0\n",
    );
    let statics = module
        .statics
        .iter()
        .map(|(_, decl)| decl)
        .collect::<Vec<_>>();
    assert_eq!(statics.len(), 2);
    assert_eq!(statics[0].thread_local_count, 2);
    assert!(!statics[0].thread_local_args);
    assert_eq!(statics[1].thread_local_count, 1);
    assert!(statics[1].thread_local_args);
}

#[test]
fn thread_local_attribute_on_non_static_item_is_recorded() {
    let (_, _, module) = lower("module m\n\n@thread_local\nfunc bad() {}\n");
    assert!(module.statics.iter().next().is_none());
    assert_eq!(module.thread_local_invalid_targets.len(), 1);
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

#[test]
fn sealed_interface_flag_lowers_to_hir_and_item_tree() {
    let (item_tree, interface, module) = lower("sealed interface Closed {}\ninterface Open {}\n");
    let sealed = module
        .interfaces
        .iter()
        .map(|(_, decl)| decl.is_sealed)
        .collect::<Vec<_>>();
    assert_eq!(sealed, vec![true, false]);
    let summaries = item_tree
        .interfaces
        .iter()
        .map(|decl| decl.is_sealed)
        .collect::<Vec<_>>();
    assert_eq!(summaries, vec![true, false]);
    assert_eq!(interface.exported_interfaces.len(), 0);
}

#[test]
fn union_decl_lowers_minimally_instead_of_being_dropped() {
    let (item_tree, _, module) = lower("union Bits {\n  small: u32\n  large: u64\n}\n");
    assert!(item_tree.types.is_empty());
    let unions = module
        .unions
        .iter()
        .map(|(_, decl)| decl)
        .collect::<Vec<_>>();
    assert_eq!(unions.len(), 1);
    assert_eq!(unions[0].fields.len(), 2);
}

#[test]
fn meta_asserts_lower_from_item_and_statement_position() {
    let (_, _, module) = lower("meta assert(1 + 1 == 2)\nfunc f() {\n  meta assert(true)\n}\n");
    assert_eq!(module.meta_asserts.len(), 2);
}

#[test]
fn range_refinement_bounds_are_decoded_by_operator_position() {
    let (_, _, module) = lower(
        "type Closed = u8 in 0..=127\ntype LowOpen = u8 in ..=127\ntype HighOpen = u8 in 1..\n",
    );
    let refinements = module.refinements.clone();
    assert_eq!(refinements.len(), 3);
    assert!(refinements[0].lo.is_some() && refinements[0].hi.is_some());
    assert!(refinements[0].inclusive);
    assert!(
        refinements[1].lo.is_none(),
        "127 must not be read as the low bound"
    );
    assert!(refinements[1].inclusive);
    assert_eq!(
        module.exprs[refinements[1].hi.unwrap()].kind,
        HirExprKind::IntLit(127)
    );
    assert!(refinements[2].lo.is_some() && refinements[2].hi.is_none());
    assert!(!refinements[2].inclusive);
}

#[test]
fn if_meta_lowers_to_its_own_kind_and_refinements_attach_to_type_refs() {
    let (_, _, module) = lower(
        "meta const LINE: usize = if meta Target.endian == .little { 64 } else { 128 }\ntype Ascii = u8 in 0..=127\n",
    );
    let meta = module.meta_consts.iter().next().unwrap().1;
    assert!(matches!(
        module.exprs[meta.value].kind,
        HirExprKind::IfMeta { .. }
    ));
    let refinement = module.refinements.first().unwrap();
    let alias = module.type_aliases.iter().next().unwrap().1;
    let summary = &alias.target.refinement;
    assert!(
        summary.is_some(),
        "refinement must ride on the type summary"
    );
    assert_eq!(summary.as_ref().unwrap().span, refinement.span);
}

#[test]
fn intrinsic_attributes_and_where_clauses_lower() {
    let (_, _, module) = lower(
        "@intrinsic(\"atomic.fence\")\nfunc fence() {}\n@intrinsic(123)\nfunc bad() {}\n@intrinsic(\"x\")\nstruct NotFunc { v: u32 }\nfunc generic() where 1 > 0 {}\n",
    );
    let attrs = module.intrinsic_attrs.clone();
    assert_eq!(attrs.len(), 3);
    assert!(attrs[0].present && attrs[0].name.is_some() && attrs[0].target_is_func);
    assert!(attrs[1].present && attrs[1].name.is_none());
    assert!(attrs[2].present && !attrs[2].target_is_func);
    assert_eq!(module.where_clauses.len(), 1);
}

#[test]
fn rfc0017_realms_and_func_ceiling_lower_into_item_tree() {
    let (tree, _, module) = lower(
        "export realm HardPure = allow {}\nexport realm Realtime = allow { Alloc.Frame, Atomic }\nexport realm AudioDsp = Realtime & ~Atomic\n\nrealm AudioDsp\nexport func mixAudio(): i32 => 42\n",
    );
    assert_eq!(tree.realms.len(), 3);
    assert!(matches!(tree.realms[0].expr, RealmExpr::Allow(ref set) if set.is_empty()));
    assert!(matches!(tree.realms[2].expr, RealmExpr::Intersect(_, _)));
    assert_eq!(tree.functions.len(), 1);
    assert!(tree.functions[0].realm.is_some());
    let hir_func = module.functions.iter().next().unwrap().1;
    assert_eq!(hir_func.name, tree.functions[0].name);
    assert_eq!(hir_func.realm, tree.functions[0].realm);
}

#[test]
fn rfc0017_projected_capability_slices_lower_into_type_summaries() {
    let (tree, _, _) = lower(
        "export interface Store {\n    in func len(): i32\n    inout func read(x: i32): i32\n}\nexport func readOnly(inout s: Store.{read}): i32 => s.read(42)\nexport func sized(inout s: Store.{read, len}): i32 => s.len()\n",
    );
    assert_eq!(tree.functions.len(), 2);
    assert_eq!(tree.functions[0].params[0].ty.name, "Store");
    assert_eq!(
        tree.functions[0].params[0].ty.projected_methods.as_deref(),
        Some(&["read".to_string()][..])
    );
    assert_eq!(
        tree.functions[1].params[0].ty.projected_methods.as_deref(),
        Some(&["read".to_string(), "len".to_string()][..])
    );
    let (other, _, _) = lower("export func plain(inout s: Store): i32 => s.read(42)\n");
    assert_eq!(other.functions[0].params[0].ty.projected_methods, None);
}

#[test]
fn rfc0017_held_realm_hold_and_release_lower_cleanly() {
    let interner = Interner::default();
    let source = concat!(
        "module main\n",
        "export realm LockBody = allow { Alloc.Frame }\n",
        "export in func lock(): yield inout i32 held { realm LockBody } uses { Alloc.Frame } {\n",
        "    return 0\n",
        "}\n",
        "export func transfer(): i32 {\n",
        "    hold x = try lock()\n",
        "    hold (inout src, move dst) = (x, x)\n",
        "    release (src, dst)\n",
        "    release x\n",
        "    return 42\n",
        "}\n",
    );
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
    let ast = ast::SourceFile::cast(root).unwrap();
    let (tree, kri, module) = lower_cst_to_hir(FileId(0), &ast, &interner);
    assert_eq!(tree.functions.len(), 2);
    let lock_name = interner.intern("lock");
    let lock_sig = tree
        .functions
        .iter()
        .find(|func| func.name == lock_name)
        .unwrap();
    assert_eq!(
        lock_sig
            .held_realm
            .map(|name| interner.resolve(name, str::to_string)),
        Some("LockBody".to_string())
    );
    assert_eq!(
        kri.exported_functions
            .iter()
            .find(|func| func.name == lock_name)
            .and_then(|func| func.held_realm)
            .map(|name| interner.resolve(name, str::to_string)),
        Some("LockBody".to_string())
    );
    let transfer = module
        .functions
        .iter()
        .find(|(_, func)| func.name == interner.intern("transfer"))
        .map(|(_, func)| func)
        .unwrap();
    let kinds = transfer
        .body
        .stmts
        .iter()
        .map(|id| module.stmts.get(*id).map(|stmt| &stmt.kind))
        .collect::<Vec<_>>();
    let Some(HirStmtKind::Hold { bindings, .. }) = kinds[0] else {
        panic!("expected Hold statement");
    };
    assert_eq!(bindings.len(), 1);
    assert_eq!(interner.resolve(bindings[0].name, str::to_string), "x");
    assert_eq!(bindings[0].mode, HoldBindingMode::In);
    let Some(HirStmtKind::Hold { bindings, .. }) = kinds[1] else {
        panic!("expected tuple Hold statement");
    };
    assert_eq!(bindings.len(), 2);
    assert_eq!(interner.resolve(bindings[0].name, str::to_string), "src");
    assert_eq!(bindings[0].mode, HoldBindingMode::Inout);
    assert_eq!(bindings[1].mode, HoldBindingMode::Move);
    let Some(HirStmtKind::Release { names, .. }) = kinds[2] else {
        panic!("expected tuple Release statement");
    };
    assert_eq!(names.len(), 2);
    assert_eq!(interner.resolve(names[0], str::to_string), "src");
    assert_eq!(interner.resolve(names[1], str::to_string), "dst");
    assert!(matches!(kinds[3], Some(HirStmtKind::Release { names, .. }) if names.len() == 1));
}

#[test]
fn multi_operand_realm_algebra_preserves_all_terms() {
    let (tree, _, _) = lower(
        "realm A = allow { Alloc.Frame }\nrealm B = allow { Atomic }\nrealm C = allow { Clock }\nrealm All = A | B | C\nrealm Common = A & B & C\n",
    );
    assert_eq!(tree.realms.len(), 5);
    assert!(matches!(tree.realms[3].expr, RealmExpr::Union(_, _)));
    assert!(matches!(tree.realms[4].expr, RealmExpr::Intersect(_, _)));
}

#[test]
fn typed_numeric_literals_and_array_len_separators_preserve_values() {
    let (tree, _, module) = lower(
        "type Big = u8[1_000]\nfunc vals() {\n  const a = 42i64\n  const b = 0xFFu8\n  const c = 2.5f32\n}\n",
    );
    assert_eq!(
        tree.type_aliases[0].target.array_len,
        Some(ArrayLenSummary::Literal(1000))
    );
    let func = module.functions.iter().next().unwrap().1;
    let inits = func
        .body
        .stmts
        .iter()
        .filter_map(|id| match module.stmts[*id].kind {
            HirStmtKind::Binding { init, .. } => Some(&module.exprs[init].kind),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(inits[0], &HirExprKind::IntLit(42));
    assert_eq!(inits[1], &HirExprKind::IntLit(255));
    assert_eq!(inits[2], &HirExprKind::FloatLit(2.5));
}

#[test]
fn operator_metadata_and_refinements_affect_item_tree_hash() {
    let add = lower("struct V { x: i32 }\nfunc (in a: V) + (in b: V): V => a\n");
    let sub = lower("struct V { x: i32 }\nfunc (in a: V) - (in b: V): V => a\n");
    assert_ne!(add.0.hash, sub.0.hash);
    let r_incl = lower("type R = i32 in 0..=10\n");
    let r_excl = lower("type R = i32 in 0..10\n");
    assert_ne!(r_incl.0.hash, r_excl.0.hash);
}
