#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Semantic analysis for KOR-0 expressions, effects, and profiles.
//!
//! The checker is split by concern: types live in [`ty`], table construction
//! in [`table`], ownership and place analysis in [`ownership`], expression
//! checking in [`expr`], statement checking in [`stmt`], and call/effect
//! checking in [`call`]. This module keeps the driver, the shared checker
//! state, and the diagnostic helpers.

pub mod layout;

mod call;
mod const_eval;
mod dps;
mod expr;
mod generics;
mod holds;
mod imports;
mod ownership;
mod realms;
mod statics;
mod stmt;
mod switch;
mod table;
mod ty;
mod units;
mod v024;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::Visibility;
use kor_hir::{
    FuncSigItem, GenericParamSummary, HirExprId, HirFuncId, HirModule, ItemTree, PROFILE_GPU,
    ParamMode, ProfileSet, ReceiverMode, TypeRefSummary,
};
use layout::{GenericBinding, TypeId, TypeInfo, build_type_table};
use ownership::{LocalInfo, OwnershipState, SliceProvenance};
use table::{TypeResolveCtx, build_enum_ids, fill_enum_table};
use ty::{FunctionInfo, MetaConstValue};

pub use imports::{ImportedKind, ImportedModule, ImportedModuleEnv, ImportedSelector};
pub use ty::{
    ArrayLen, ConstVal, EnumId, EnumInfo, EnumVariantInfo, ForwardMethodInfo, FunctionSignature,
    GenericArgVal, GenericParamInfo, ImportedFunction, InterfaceInfo, InterfaceKey,
    InterfaceMethodInfo, QualifiedSymbol, Ty, TypedExtern, TypedFunction, TypedModule,
    TypedTypeAlias, substitute_fields, substitute_ty,
};

pub fn check_module(
    hir: &HirModule,
    item_tree: &ItemTree,
    file: FileId,
    interner: &Interner,
) -> (TypedModule, DiagnosticBag) {
    check_module_with_imports(
        hir,
        item_tree,
        file,
        interner,
        &ImportedModuleEnv::default(),
    )
}

pub fn check_module_with_imports(
    hir: &HirModule,
    item_tree: &ItemTree,
    file: FileId,
    interner: &Interner,
    imports: &ImportedModuleEnv,
) -> (TypedModule, DiagnosticBag) {
    let mut diagnostics = DiagnosticBag::default();
    let mut imported_meta = BTreeMap::new();
    for module in &imports.modules {
        for (name, value) in &module.typed.meta_consts {
            imported_meta.insert(*name, value.value.clone());
        }
    }
    let meta_values =
        const_eval::collect_meta_consts(hir, &imported_meta, file, &mut diagnostics, interner);
    let type_aliases = collect_type_aliases(hir, interner, file, &mut diagnostics);
    let alias_refinements = collect_alias_refinements(hir);
    let target = crate::const_eval::TargetDesc::from_env();
    let (mut enums, enum_ids) = build_enum_ids(hir);
    let (types, type_ids, type_diagnostics) = build_type_table(
        hir,
        &enums,
        &enum_ids,
        &meta_values,
        interner,
        file,
        layout::TypeScope {
            aliases: &type_aliases,
            alias_refinements: &alias_refinements,
            target,
        },
    );
    for diagnostic in type_diagnostics.items() {
        diagnostics.push(diagnostic.clone());
    }
    let units = units::build_unit_table(item_tree, &type_ids, &enum_ids, &meta_values, interner);
    let interfaces = build_interface_table(
        hir,
        &TypeResolveCtx {
            type_ids: &type_ids,
            enum_ids: &enum_ids,
            interner,
            units: &units,
            meta: &meta_values,
            aliases: &type_aliases,
            module_aliases: &table::NO_MODULE_ALIASES,
        },
    );
    fill_enum_table(
        &table::EnumTableCtx {
            hir,
            ids: &enum_ids,
            types: &types,
            resolve: TypeResolveCtx {
                type_ids: &type_ids,
                enum_ids: &enum_ids,
                interner,
                units: &units,
                meta: &meta_values,
                aliases: &table::NO_ALIASES,
                module_aliases: &table::NO_MODULE_ALIASES,
            },
            file,
        },
        &mut enums,
        &mut diagnostics,
    );
    let mut meta_consts = BTreeMap::new();
    let mut meta_types = BTreeMap::new();
    for module in &imports.modules {
        for (name, value) in &module.typed.meta_consts {
            meta_types.insert(*name, value.ty.clone());
        }
    }
    for (_, decl) in hir.meta_consts.iter() {
        let value = meta_values
            .get(&decl.name)
            .cloned()
            .unwrap_or(ConstVal::Int(0));
        let ty = layout::primitive_type(&decl.ty.name).unwrap_or(Ty::Error);
        meta_types.insert(decl.name, ty.clone());
        meta_consts.insert(
            decl.name,
            MetaConstValue {
                ty,
                value,
                visibility: decl.visibility,
            },
        );
    }
    let realms = realms::build_realm_env(item_tree, interner, file, &mut diagnostics);
    let mut checker = Checker {
        hir,
        interner,
        realms,
        realm_mask: None,
        holds: holds::HoldState::default(),
        next_hold_id: 0,
        held_realms: hir
            .functions
            .iter()
            .filter_map(|(_, function)| function.held_realm.map(|realm| (function.name, realm)))
            .collect(),
        functions: BTreeMap::new(),
        methods: BTreeMap::new(),
        units,
        interfaces,
        current_generics: BTreeMap::new(),
        const_params: BTreeMap::new(),
        meta_values: meta_values.clone(),
        meta_types,
        meta_consts: meta_consts.clone(),
        static_globals: BTreeMap::new(),
        meta_refs: BTreeMap::new(),
        const_param_refs: BTreeMap::new(),
        variant_calls: BTreeMap::new(),
        instantiated_calls: BTreeMap::new(),
        instantiated_types: BTreeMap::new(),
        types,
        type_ids,
        enums,
        enum_ids,
        typed_exprs: vec![Ty::Error; hir.exprs.len()],
        expr_provenance: vec![None; hir.exprs.len()],
        diagnostics,
        current: BTreeMap::new(),
        current_func: None,
        current_receiver: None,
        allowed: BTreeSet::new(),
        forbidden: BTreeSet::new(),
        error_effects: BTreeSet::new(),
        profiles: ProfileSet::default(),
        return_ty: Ty::Void,
        defer_depth: 0,
        defer_consumed: BTreeSet::new(),
        errdefer_consumed: BTreeSet::new(),
        defer_used: BTreeSet::new(),
        defer_referenced: BTreeSet::new(),
        pointer_consumed: BTreeSet::new(),
        try_depth: 0,
        catch_depth: 0,
        loop_depth: 0,
        observed_errors: BTreeSet::new(),
        file,
        typed_functions: Vec::new(),
        imported_functions: BTreeMap::new(),
        imported_methods: BTreeMap::new(),
        module_functions: BTreeMap::new(),
        module_aliases: BTreeSet::new(),
        external_types: BTreeSet::new(),
        external_private_fields: BTreeSet::new(),
        external_private_methods: BTreeSet::new(),
        in_raw_context: false,
        in_destroy_contract: false,
        externs: BTreeMap::new(),
        type_aliases,
        alias_refinements,
        module_type_aliases: BTreeMap::new(),
        forward_methods: BTreeMap::new(),
        operator_functions: BTreeMap::new(),
        symmetric_operators: BTreeSet::new(),
        commutative_operators: BTreeSet::new(),
        reject_operators: BTreeMap::new(),
        meta_for_bindings: BTreeMap::new(),
        target,
    };
    checker.merge_imports(imports);
    checker.check_union_conformances();
    checker.check_intrinsic_attrs();
    checker.check_refinements();
    checker.check_refinement_values();
    checker.check_meta_const_ranges();
    checker.check_meta_asserts();
    checker.check_where_decls();
    layout::refresh_type_fields(
        &layout::LayoutInputs {
            hir: checker.hir,
            ids: &checker.type_ids,
            enums: &checker.enums,
            enum_ids: &checker.enum_ids,
            meta: &checker.meta_values,
            interner: checker.interner,
            file: checker.file,
            aliases: &checker.type_aliases,
            alias_refinements: &checker.alias_refinements,
            target: checker.target,
        },
        &mut checker.types,
    );
    checker.check_union_fields();
    checker.check_statics();
    let function_ctx = TypeResolveCtx {
        type_ids: &checker.type_ids,
        enum_ids: &checker.enum_ids,
        interner,
        units: &checker.units,
        meta: &checker.meta_values,
        aliases: &checker.type_aliases,
        module_aliases: &checker.module_type_aliases,
    };
    for function in &item_tree.functions {
        let mut info = function_info(function, &[], &function_ctx);
        info.param_refinements = param_refinements(
            hir,
            &function.params,
            &checker.meta_values,
            checker.interner,
            checker.target,
            &checker.alias_refinements,
        );
        info.portable_where = portable_where_conds(
            hir,
            &function.where_conds,
            &info.generic_params,
            &checker.meta_values,
        );
        checker.functions.insert(function.name, info);
    }
    for extern_func in &item_tree.extern_funcs {
        checker.register_extern(extern_func);
    }
    let method_ctx = TypeResolveCtx {
        type_ids: &checker.type_ids,
        enum_ids: &checker.enum_ids,
        interner,
        units: &checker.units,
        meta: &checker.meta_values,
        aliases: &checker.type_aliases,
        module_aliases: &checker.module_type_aliases,
    };
    for item in &item_tree.types {
        let owner_generics = item.generic_params.clone();
        for method in &item.methods {
            let mut info = function_info(method, &owner_generics, &method_ctx);
            info.param_refinements = param_refinements(
                hir,
                &method.params,
                &checker.meta_values,
                checker.interner,
                checker.target,
                &checker.alias_refinements,
            );
            info.portable_where = portable_where_conds(
                hir,
                &method.where_conds,
                &info.generic_params,
                &checker.meta_values,
            );
            checker.methods.insert((item.name, method.name), info);
        }
    }
    let destroy_methods = hir
        .types
        .iter()
        .filter_map(|(_, decl)| {
            let destroy_id = decl.destroy?;
            let function = hir.functions.get(destroy_id)?;
            Some((decl.name, function.name))
        })
        .collect::<Vec<_>>();
    for (owner, name) in destroy_methods {
        checker
            .methods
            .insert((owner, name), destroy_contract_info(interner));
    }
    checker.check_struct_fields();
    checker.check_forwards(item_tree);
    checker.check_conformances(item_tree);
    checker.check_projected_slices(item_tree);
    let function_snapshot = hir
        .functions
        .iter()
        .map(|(id, function)| (id, function.clone()))
        .collect::<Vec<_>>();
    // Register RFC-0016 operator declarations before checking function bodies.
    for function in &item_tree.functions.clone() {
        if !function.is_operator {
            if function.is_commutative {
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@commutative is only valid on binary operator declarations".to_string(),
                );
            }
            continue;
        }
        let Some(info) = checker.functions.get(&function.name).cloned() else {
            continue;
        };
        if info.params.len() < 2 {
            if function.is_commutative {
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@commutative is only valid on binary operator declarations".to_string(),
                );
            }
            continue;
        }
        let lhs_ty = &info.params[0];
        let rhs_ty = &info.params[1];
        let op = function.operator.unwrap_or(kor_hir::BinaryOp::Other);
        let lhs_key = checker.operator_type_key(lhs_ty);
        let rhs_key = checker.operator_type_key(rhs_ty);
        let mut sym_valid = function.is_symmetric;
        if function.is_symmetric {
            if !is_algebraic_commutative_op(op) {
                sym_valid = false;
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@symmetric is not allowed on this operator".to_string(),
                );
            }
            if lhs_key == rhs_key {
                sym_valid = false;
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@symmetric requires L != R".to_string(),
                );
            }
        }
        let mut comm_valid = function.is_commutative;
        if function.is_commutative {
            if function.is_symmetric {
                comm_valid = false;
                sym_valid = false;
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@commutative and @symmetric cannot be combined on the same operator"
                        .to_string(),
                );
            }
            if !is_algebraic_commutative_op(op) {
                comm_valid = false;
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@commutative is not allowed on this operator".to_string(),
                );
            }
            if lhs_key != rhs_key {
                comm_valid = false;
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "@commutative requires homogeneous operands (L == R); use @symmetric for L != R"
                        .to_string(),
                );
            }
        }
        if let Some(reason) = &function.reject_reason {
            let key = format!("{}|{:?}|{}", lhs_key, op, rhs_key);
            checker.reject_operators.insert(key, reason.clone());
            continue;
        }
        // RFC-0016 Phase 1.5: validate `-> (dst: Out)` destination-passing operators.
        if let Some((dst_name, dest_ty_summary)) = &function.dps_dest {
            if info.params.len() != 2 || info.param_modes.iter().any(|mode| *mode != ParamMode::In)
            {
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "DPS operator operands must be `in`",
                );
            }
            if info.param_names.iter().any(|param| param == dst_name) {
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "DPS destination name conflicts with an operand",
                );
            }
            let dest_ty = checker.ty_from_summary(Some(dest_ty_summary));
            if dest_ty != Ty::Error
                && (!checker.is_dps_value_type(&dest_ty) || !checker.is_trivial_ty(&dest_ty))
            {
                checker.error(
                    DiagCode::TypeMismatch,
                    function.span,
                    "DPS destination must be a plain value (Trivial) struct type",
                );
            }
        }
        let key = format!("{}|{:?}|{}", lhs_key, op, rhs_key);

        checker
            .operator_functions
            .insert(key.clone(), function.name);
        if sym_valid {
            let rev_key = format!("{}|{:?}|{}", rhs_key, op, lhs_key);
            checker
                .operator_functions
                .insert(rev_key.clone(), function.name);
            checker.symmetric_operators.insert(rev_key);
        }
        if comm_valid {
            checker.commutative_operators.insert(key);
        }
    }

    for (func_id, function) in function_snapshot {
        if function.reject_reason.is_some() {
            continue;
        }
        checker.check_function(func_id, &function);
    }

    checker.diagnostics.sort_deterministic();
    (
        TypedModule {
            module_path: item_tree.module_path.clone(),
            profiles: item_tree.profiles,
            functions: checker.typed_functions,
            expr_types: checker.typed_exprs,
            types: checker.types,
            enums: checker.enums,
            enum_ids: checker.enum_ids,
            units: checker.units,
            imported_functions: checker.imported_functions,
            imported_methods: checker.imported_methods,
            module_functions: checker.module_functions,
            module_aliases: checker.module_aliases,
            interfaces: checker.interfaces,
            meta_consts: checker.meta_consts.clone(),
            meta_refs: checker.meta_refs.clone(),
            const_param_refs: checker.const_param_refs.clone(),
            variant_calls: checker.variant_calls.clone(),
            instantiated_calls: checker.instantiated_calls,
            instantiated_types: checker.instantiated_types,
            externs: checker.externs.into_values().collect(),
            type_aliases: checker
                .type_aliases
                .iter()
                .map(|(name, ty)| {
                    let local = item_tree
                        .type_aliases
                        .iter()
                        .find(|alias| alias.name == *name);
                    TypedTypeAlias {
                        name: *name,
                        target: ty.clone(),
                        exported: local
                            .map(|alias| alias.visibility == Visibility::Export)
                            .unwrap_or(true),
                        span: local.map(|alias| alias.span).unwrap_or(TextSpan::new(0, 0)),
                    }
                })
                .collect(),
            module_type_aliases: checker.module_type_aliases,
            forward_methods: checker.forward_methods,
            operator_functions: checker.operator_functions.clone(),
            symmetric_operators: checker.symmetric_operators.clone(),
            commutative_operators: checker.commutative_operators.clone(),
        },
        checker.diagnostics,
    )
}

fn is_algebraic_commutative_op(op: kor_hir::BinaryOp) -> bool {
    matches!(
        op,
        kor_hir::BinaryOp::Add
            | kor_hir::BinaryOp::AddWrap
            | kor_hir::BinaryOp::AddSat
            | kor_hir::BinaryOp::AddChecked
            | kor_hir::BinaryOp::Mul
            | kor_hir::BinaryOp::MulWrap
            | kor_hir::BinaryOp::MulSat
            | kor_hir::BinaryOp::MulChecked
            | kor_hir::BinaryOp::BitAnd
            | kor_hir::BinaryOp::BitOr
            | kor_hir::BinaryOp::BitXor
            | kor_hir::BinaryOp::Eq
    )
}

fn destroy_contract_info(interner: &Interner) -> FunctionInfo {
    let forbidden = ["Alloc.Heap", "Unbounded", "Blocking", "Suspend", "Spawn"]
        .into_iter()
        .map(|name| interner.intern(name))
        .collect::<BTreeSet<_>>();
    FunctionInfo {
        is_raw: false,
        is_extern: false,
        params: Vec::new(),
        param_modes: Vec::new(),
        param_names: Vec::new(),
        ret: Ty::Void,
        allowed: BTreeSet::new(),
        forbidden,
        error_effects: Vec::new(),
        error_symbols: BTreeSet::new(),
        profiles: ProfileSet::default(),
        receiver_mode: Some(ReceiverMode::Inout),
        generic_params: Vec::new(),
        param_refinements: Vec::new(),
        portable_where: Vec::new(),
        where_conds: Vec::new(),
    }
}

fn is_c_abi_ty(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::Isize
            | Ty::Usize
            | Ty::F32
            | Ty::F64
            | Ty::Ptr { .. }
    )
}

struct Checker<'a> {
    hir: &'a HirModule,
    interner: &'a Interner,
    realms: BTreeMap<SymId, realms::EffectMask>,
    /// Base fail-closed realm allowance while checking a `realm R` function.
    realm_mask: Option<(SymId, realms::EffectMask)>,
    /// RFC-0017 Phase 3 active lease stack and post-release binding state.
    holds: holds::HoldState,
    next_hold_id: u32,
    /// Declared `held { realm R }` ceilings indexed by function/method name.
    held_realms: BTreeMap<SymId, SymId>,
    functions: BTreeMap<SymId, FunctionInfo>,
    methods: BTreeMap<(SymId, SymId), FunctionInfo>,
    units: BTreeMap<String, Ty>,
    interfaces: BTreeMap<SymId, InterfaceInfo>,
    current_generics: BTreeMap<SymId, GenericBinding>,
    const_params: BTreeMap<SymId, u32>,
    meta_values: BTreeMap<SymId, ConstVal>,
    meta_types: BTreeMap<SymId, Ty>,
    meta_consts: BTreeMap<SymId, MetaConstValue>,
    static_globals: BTreeMap<SymId, Ty>,
    meta_refs: BTreeMap<HirExprId, ConstVal>,
    const_param_refs: BTreeMap<HirExprId, u32>,
    variant_calls: BTreeMap<HirExprId, (EnumId, u32)>,
    instantiated_calls: BTreeMap<HirExprId, Vec<GenericArgVal>>,
    instantiated_types: BTreeMap<HirExprId, Vec<GenericArgVal>>,
    types: Arena<TypeInfo>,
    type_ids: BTreeMap<SymId, TypeId>,
    enums: Arena<EnumInfo>,
    enum_ids: BTreeMap<SymId, EnumId>,
    typed_exprs: Vec<Ty>,
    expr_provenance: Vec<Option<SliceProvenance>>,
    diagnostics: DiagnosticBag,
    current: BTreeMap<SymId, LocalInfo>,
    current_func: Option<SymId>,
    current_receiver: Option<ReceiverMode>,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    error_effects: BTreeSet<EnumId>,
    profiles: ProfileSet,
    return_ty: Ty,
    defer_depth: usize,
    defer_consumed: BTreeSet<SymId>,
    errdefer_consumed: BTreeSet<SymId>,
    /// Linear bindings referenced by a defer/errdefer live in the current scope.
    defer_used: BTreeSet<SymId>,
    /// Bindings observed inside the defer body currently being checked.
    defer_referenced: BTreeSet<SymId>,
    /// Local roots whose pointee slot was consumed by `readMove`/`dropInPlace`.
    pointer_consumed: BTreeSet<SymId>,
    try_depth: usize,
    catch_depth: usize,
    loop_depth: usize,
    observed_errors: BTreeSet<EnumId>,
    file: FileId,
    typed_functions: Vec<TypedFunction>,
    imported_functions: BTreeMap<SymId, ImportedFunction>,
    imported_methods: BTreeMap<(SymId, SymId), ImportedFunction>,
    module_functions: BTreeMap<(SymId, SymId), ImportedFunction>,
    module_aliases: BTreeSet<SymId>,
    external_types: BTreeSet<TypeId>,
    external_private_fields: BTreeSet<(SymId, SymId)>,
    external_private_methods: BTreeSet<(SymId, SymId)>,
    in_raw_context: bool,
    /// True while checking the body of a `destroy` block.
    in_destroy_contract: bool,
    externs: BTreeMap<SymId, TypedExtern>,
    type_aliases: BTreeMap<SymId, Ty>,
    /// Range refinements declared on type aliases, keyed by alias name.
    alias_refinements: BTreeMap<SymId, kor_hir::TypeRefinementSummary>,
    module_type_aliases: BTreeMap<(SymId, SymId), Ty>,
    forward_methods: BTreeMap<(SymId, SymId), ty::ForwardMethodInfo>,
    operator_functions: BTreeMap<String, SymId>,
    symmetric_operators: BTreeSet<String>,
    commutative_operators: BTreeSet<String>,
    reject_operators: BTreeMap<String, String>,
    meta_for_bindings: BTreeMap<SymId, MetaForKind>,
    /// Active compile target, exposed to meta evaluation as `Target.*`.
    target: crate::const_eval::TargetDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetaForKind {
    Field,
    Variant,
}

impl Checker<'_> {
    fn check_struct_fields(&mut self) {
        let mut diagnostics = Vec::new();
        for (_, decl) in self.hir.types.iter() {
            if decl.kind != kor_hir::TypeDeclKind::Struct {
                continue;
            }
            let Some(type_id) = self.type_ids.get(&decl.name).copied() else {
                continue;
            };
            let Some(info) = self.types.get(type_id) else {
                continue;
            };
            for (field_name, field_ty) in &info.fields {
                let mut visited = BTreeSet::new();
                if self.ty_contains_class_field(field_ty, &mut visited) {
                    diagnostics.push((decl.name, *field_name, decl.span));
                }
            }
        }
        for (owner, field, span) in diagnostics {
            self.error(
                DiagCode::ClassFieldInValueStruct,
                span,
                format!(
                    "value struct `{}` cannot contain class field `{}`",
                    self.resolve(owner),
                    self.resolve(field)
                ),
            );
        }
    }

    /// Union fields must be `Trivial`: an untagged union has no active-variant
    /// tag, so it cannot decide which field to drop.
    fn check_union_fields(&mut self) {
        let unions = self
            .hir
            .unions
            .iter()
            .map(|(_, decl)| (decl.name, decl.span))
            .collect::<Vec<_>>();
        let mut diagnostics = Vec::new();
        for (name, span) in unions {
            let Some(type_id) = self.type_ids.get(&name).copied() else {
                continue;
            };
            let Some(info) = self.types.get(type_id) else {
                continue;
            };
            for (field, ty) in &info.fields {
                if !self.is_trivial_ty(ty) {
                    diagnostics.push((name, *field, span));
                }
            }
        }
        for (owner, field, span) in diagnostics {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!(
                    "union `{}` field `{}` must be Trivial",
                    self.resolve(owner),
                    self.resolve(field)
                ),
            );
        }
    }

    fn ty_contains_class_field(&self, ty: &Ty, visited: &mut BTreeSet<TypeId>) -> bool {
        match ty {
            Ty::Option(inner) => self.ty_contains_class_field(inner, visited),
            Ty::Array { elem, .. } | Ty::Slice { elem, .. } => {
                self.ty_contains_class_field(elem, visited)
            }
            Ty::Tuple(elements) => elements
                .iter()
                .any(|element| self.ty_contains_class_field(element, visited)),
            Ty::Aggregate(id) => {
                let Some(info) = self.types.get(*id) else {
                    return false;
                };
                if info.kind != kor_hir::TypeDeclKind::Struct
                    && info.kind != kor_hir::TypeDeclKind::Distinct
                {
                    return true;
                }
                if !visited.insert(*id) {
                    return false;
                }
                info.fields
                    .iter()
                    .any(|(_, field)| self.ty_contains_class_field(field, visited))
            }
            Ty::GenericApp { base, args } => {
                let Some(info) = self.types.get(*base) else {
                    return false;
                };
                if info.kind != kor_hir::TypeDeclKind::Struct
                    && info.kind != kor_hir::TypeDeclKind::Distinct
                {
                    return true;
                }
                let fields = ty::substitute_fields(&info.fields, args);
                fields
                    .iter()
                    .any(|(_, field)| self.ty_contains_class_field(field, visited))
            }
            Ty::Enum(id) => self.enums.get(*id).is_some_and(|info| {
                info.common_fields
                    .iter()
                    .any(|(_, field)| self.ty_contains_class_field(field, visited))
                    || info.variants.iter().any(|variant| {
                        variant
                            .fields
                            .iter()
                            .any(|field| self.ty_contains_class_field(field, visited))
                    })
            }),
            _ => false,
        }
    }

    fn register_extern(&mut self, item: &kor_hir::ExternFuncItem) {
        if !item.abi.is_empty() && item.abi != "C" {
            self.error(
                DiagCode::InvalidExternSignature,
                item.span,
                "only the C ABI is supported for raw extern declarations",
            );
        }
        let mut params = Vec::with_capacity(item.params.len());
        let mut param_modes = Vec::with_capacity(item.params.len());
        for param in &item.params {
            if param.mode != ParamMode::In {
                self.error(
                    DiagCode::InvalidExternSignature,
                    item.span,
                    "raw extern parameters cannot use inout, out or move modes",
                );
            }
            let ty = self.ty_from_summary(Some(&param.ty));
            if ty != Ty::Error && !is_c_abi_ty(&ty) {
                self.error(
                    DiagCode::InvalidExternSignature,
                    item.span,
                    "raw extern parameters must be C-ABI scalar or pointer types",
                );
            }
            params.push(ty);
            param_modes.push(param.mode);
        }
        let ret = item
            .ret_ty
            .as_ref()
            .map(|ty| self.ty_from_summary(Some(ty)))
            .unwrap_or(Ty::Void);
        if ret != Ty::Void && ret != Ty::Error && !is_c_abi_ty(&ret) {
            self.error(
                DiagCode::InvalidExternSignature,
                item.span,
                "raw extern return types must be C-ABI scalar, pointer or void",
            );
        }
        let signature = FunctionSignature {
            params: params.clone(),
            param_modes: param_modes.clone(),
            param_names: item.params.iter().map(|param| param.name).collect(),
            ret: ret.clone(),
            allowed_effects: item.effects.allowed.clone(),
            forbidden_effects: item.effects.forbidden.clone(),
            error_effects: Vec::new(),
        };
        self.functions.insert(
            item.name,
            FunctionInfo {
                is_raw: false,
                is_extern: true,
                params,
                param_modes,
                param_names: item.params.iter().map(|param| param.name).collect(),
                ret,
                allowed: item.effects.allowed.clone(),
                forbidden: item.effects.forbidden.clone(),
                error_effects: Vec::new(),
                error_symbols: BTreeSet::new(),
                profiles: ProfileSet::default(),
                receiver_mode: None,
                generic_params: Vec::new(),
                param_refinements: Vec::new(),
                portable_where: Vec::new(),
                where_conds: Vec::new(),
            },
        );
        self.externs.insert(
            item.name,
            TypedExtern {
                name: item.name,
                symbol: self.resolve(item.name),
                abi: item.abi.clone(),
                signature,
            },
        );
    }

    fn check_function(&mut self, func_id: HirFuncId, function: &kor_hir::HirFunc) {
        let info = match function.owner_type {
            Some(owner) => self.methods.get(&(owner, function.name)).cloned(),
            None => self.functions.get(&function.name).cloned(),
        };
        let Some(info) = info else {
            return;
        };
        self.current.clear();
        for (name, ty) in &self.static_globals {
            self.current.insert(
                *name,
                LocalInfo {
                    ty: ty.clone(),
                    mutable: true,
                    state: OwnershipState::Live,
                    provenance: None,
                    moved_fields: BTreeSet::new(),
                },
            );
        }
        self.current_func = Some(function.name);
        self.current_receiver = function.receiver_mode.clone();
        self.allowed = info.allowed.clone();
        self.forbidden = info.forbidden.clone();
        self.realm_mask = None;
        self.holds = holds::HoldState::default();
        self.next_hold_id = 0;
        if let Some(realm) = function.realm {
            if let Some(mask) = self.realms.get(&realm).copied() {
                self.realm_mask = Some((realm, mask));
            } else {
                self.error(
                    DiagCode::UndefinedSymbol,
                    function.span,
                    format!("unknown realm `{}`", self.resolve(realm)),
                );
            }
        }
        if let Some(held) = function.held_realm
            && !self.realms.contains_key(&held)
        {
            self.error(
                DiagCode::UndefinedSymbol,
                function.span,
                format!("unknown held realm `{}`", self.resolve(held)),
            );
        }
        let direct_effects = info
            .allowed
            .difference(&info.error_symbols)
            .copied()
            .collect::<BTreeSet<_>>();
        self.check_realm_effects(function.span, &direct_effects);
        if function.is_verify {
            if function.is_raw {
                self.error(
                    DiagCode::EffectPropertyForbidden,
                    function.span,
                    "@verify cannot be applied to raw functions".to_string(),
                );
            }
            if !direct_effects.is_empty() {
                let mut names = direct_effects
                    .iter()
                    .map(|eff| self.resolve(*eff))
                    .collect::<Vec<_>>();
                names.sort();
                self.error(
                    DiagCode::EffectPropertyForbidden,
                    function.span,
                    format!(
                        "@verify requires a pure function without side effects; found uses {{ {} }}",
                        names.join(", ")
                    ),
                );
            }
        }
        self.error_effects = info.error_effects.iter().copied().collect();
        self.profiles = info.profiles;
        self.current_generics.clear();
        self.const_params.clear();
        for (index, param) in info.generic_params.iter().enumerate() {
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            match param {
                GenericParamInfo::Type { name, bounds } => {
                    self.current_generics.insert(
                        *name,
                        GenericBinding::Type(Ty::TypeParam {
                            index,
                            name: *name,
                            bounds: bounds.clone(),
                            allowed_methods: None,
                        }),
                    );
                }
                GenericParamInfo::MetaConst { name, ty } => {
                    self.current_generics.insert(
                        *name,
                        GenericBinding::Const {
                            index,
                            ty: ty.clone(),
                        },
                    );
                    self.const_params.insert(*name, index);
                }
            }
        }
        // A DPS operator has no expression return: its payload goes through `dst`.
        self.return_ty = if function.dps_dest.is_some() {
            Ty::Void
        } else {
            info.ret.clone()
        };
        self.defer_depth = 0;
        self.defer_consumed.clear();
        self.errdefer_consumed.clear();
        self.defer_used.clear();
        self.defer_referenced.clear();
        self.pointer_consumed.clear();
        self.try_depth = 0;
        self.catch_depth = 0;
        self.loop_depth = 0;
        self.observed_errors.clear();
        self.in_raw_context = info.is_raw;
        self.in_destroy_contract = function.is_destroy;
        if function.is_destroy
            && let Some(owner) = function.owner_type
            && let Some(type_id) = self.type_ids.get(&owner).copied()
            && self.types.get(type_id).is_some_and(|type_info| {
                matches!(
                    type_info.kind,
                    kor_hir::TypeDeclKind::Struct | kor_hir::TypeDeclKind::Distinct
                )
            })
        {
            self.error(
                DiagCode::DestroyOnValueStruct,
                function.span,
                "a value struct cannot declare a destroy block",
            );
        }

        if self.allowed.intersection(&self.forbidden).next().is_some() {
            self.error(
                DiagCode::EffectCeilingBreach,
                function.span,
                "function effects intersect its negative ceiling",
            );
        }
        if self.profiles.contains(PROFILE_GPU) && self.effects_contain("Alloc") {
            self.error(
                DiagCode::ProfileEffectForbidden,
                function.span,
                "gpu profile forbids the Alloc effect",
            );
        }

        for (param, ty) in function.params.iter().zip(&info.params) {
            let writable = param.mode == ParamMode::Inout
                || matches!(
                    ty,
                    Ty::Slice { mutable: true, .. } | Ty::Ptr { mutable: true, .. }
                );
            self.current.insert(
                param.name,
                LocalInfo {
                    ty: ty.clone(),
                    mutable: writable,
                    state: OwnershipState::Live,
                    provenance: matches!(ty, Ty::Slice { .. }).then_some(SliceProvenance::Param),
                    moved_fields: BTreeSet::new(),
                },
            );
        }
        // The `dst` of a DPS operator is the writable destination output.
        if let Some((dst_name, _)) = function.dps_dest {
            self.current.insert(
                dst_name,
                LocalInfo {
                    ty: info.ret.clone(),
                    mutable: true,
                    state: OwnershipState::Live,
                    provenance: None,
                    moved_fields: BTreeSet::new(),
                },
            );
        }
        if let (Some(owner), Some(mode)) = (function.owner_type, &function.receiver_mode)
            && *mode != ReceiverMode::Static
            && let Some(type_id) = self.type_ids.get(&owner).copied()
        {
            let this_symbol = self.interner.intern("this");
            self.current.insert(
                this_symbol,
                LocalInfo {
                    ty: Ty::Aggregate(type_id),
                    mutable: !matches!(mode, ReceiverMode::In),
                    state: OwnershipState::Live,
                    provenance: Some(SliceProvenance::Param),
                    moved_fields: BTreeSet::new(),
                },
            );
            if let ReceiverMode::InoutFields(fields) = mode {
                let known = self
                    .types
                    .get(type_id)
                    .map(|info| {
                        info.fields
                            .iter()
                            .map(|(name, _)| *name)
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                for field in fields {
                    if !known.contains(field) {
                        self.error(
                            DiagCode::UndefinedSymbol,
                            function.span,
                            format!(
                                "unknown field `{}` in inout projection",
                                self.resolve(*field)
                            ),
                        );
                    }
                }
            }
        }
        let mut locals = std::mem::take(&mut self.current);
        let body_ty = self.check_block(&function.body, Some(self.return_ty.clone()), &mut locals);
        if function.dps_dest.is_none() && info.ret != Ty::Void && info.ret != Ty::Error {
            self.require_type_span(body_ty, info.ret.clone(), function.span);
        }
        if function.dps_dest.is_some() {
            dps::check_definite_init(self, function, &info.ret);
        }
        let this_symbol = self.interner.intern("this");
        let borrowed_params = function
            .params
            .iter()
            .filter(|param| param.mode != ParamMode::Move)
            .map(|param| param.name)
            .collect::<BTreeSet<_>>();
        for (name, local) in &locals {
            if *name == this_symbol && function.receiver_mode != Some(kor_hir::ReceiverMode::Move) {
                continue;
            }
            if borrowed_params.contains(name) || self.static_globals.contains_key(name) {
                continue;
            }
            let consumed = matches!(local.state, OwnershipState::Moved(_))
                || self.defer_consumed.contains(name);
            if self.is_linear_ty(&local.ty) && !consumed {
                self.error(
                    DiagCode::UnconsumedLinearResource,
                    function.span,
                    format!("linear value `{}` is not consumed", self.resolve(*name)),
                );
            }
        }
        self.typed_functions.push(TypedFunction {
            func: func_id,
            name: function.name,
            is_operator: function.is_operator,
            operator: function.operator,
            is_symmetric: function.is_symmetric,
            is_commutative: function.is_commutative,
            is_verify: function.is_verify,
            reject_reason: function.reject_reason.clone(),
            dps_dest: function.dps_dest.as_ref().map(|(name, _)| *name),
            visibility: function.visibility,
            owner_type: function.owner_type,
            generic_params: info.generic_params.clone(),
            receiver_mode: function.receiver_mode.clone(),
            signature: FunctionSignature {
                params: info.params,
                param_modes: info.param_modes,
                param_names: info.param_names,
                ret: info.ret,
                allowed_effects: info.allowed,
                forbidden_effects: info.forbidden,
                error_effects: info.error_effects,
            },
            param_refinements: info.param_refinements.clone(),
            portable_where: info.portable_where.clone(),
            is_raw: info.is_raw,
            is_extern: info.is_extern,
        });
    }

    pub(crate) fn unify_branches(&mut self, then_ty: Ty, else_ty: Ty, span: TextSpan) -> Ty {
        if then_ty == Ty::Error || else_ty == Ty::Error {
            return Ty::Error;
        }
        if then_ty == Ty::Never {
            return else_ty;
        }
        if else_ty == Ty::Never {
            return then_ty;
        }
        if let Ty::Option(inner) = &then_ty
            && **inner == else_ty
        {
            return then_ty;
        }
        if let Ty::Option(inner) = &else_ty
            && **inner == then_ty
        {
            return else_ty;
        }
        if then_ty == else_ty {
            then_ty
        } else if then_ty.is_numeric() && else_ty.is_numeric() {
            self.error(
                DiagCode::IfBranchTypeMismatch,
                span,
                "if branches have incompatible numeric types",
            );
            Ty::Error
        } else {
            self.error(
                DiagCode::IfBranchTypeMismatch,
                span,
                "if branches have incompatible types",
            );
            Ty::Error
        }
    }

    pub(crate) fn require_type(&mut self, actual: Ty, expected: Ty, expr: kor_hir::HirExprId) {
        let span = self
            .hir
            .exprs
            .get(expr)
            .map(|expr| expr.span)
            .unwrap_or(TextSpan::new(0, 0));
        self.require_type_span(actual, expected, span);
    }

    pub(crate) fn require_type_span(&mut self, actual: Ty, expected: Ty, span: TextSpan) {
        if actual == expected
            || actual == Ty::Error
            || expected == Ty::Error
            || actual == Ty::Never
            || expected == Ty::Never
        {
            return;
        }
        if let Ty::Option(inner) = &expected
            && **inner == actual
        {
            return;
        }
        if let (
            Ty::Ptr {
                inner: expected_inner,
                mutable: false,
                many: expected_many,
            },
            Ty::Ptr {
                inner: actual_inner,
                mutable: true,
                many: actual_many,
            },
        ) = (&expected, &actual)
            && expected_inner == actual_inner
            && expected_many == actual_many
        {
            return;
        }
        if let Ty::Slice {
            elem,
            mutable: expected_mutable,
        } = &expected
        {
            let coerces = match &actual {
                Ty::Array {
                    elem: actual_elem, ..
                } => actual_elem == elem,
                Ty::Slice {
                    elem: actual_elem,
                    mutable: actual_mutable,
                } => actual_elem == elem && (*actual_mutable || !expected_mutable),
                _ => false,
            };
            if coerces {
                return;
            }
        }
        if actual.is_numeric() && expected.is_numeric() {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                format!(
                    "cannot implicitly convert `{}` to `{}`",
                    actual.name(),
                    expected.name()
                ),
            );
        } else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!("expected `{}`, found `{}`", expected.name(), actual.name()),
            );
        }
    }

    pub(crate) fn ty_from_summary(&self, summary: Option<&TypeRefSummary>) -> Ty {
        let ctx = TypeResolveCtx {
            type_ids: &self.type_ids,
            enum_ids: &self.enum_ids,
            interner: self.interner,
            units: &self.units,
            meta: &self.meta_values,
            aliases: &self.type_aliases,
            module_aliases: &self.module_type_aliases,
        };
        table::ty_from_summary(&ctx, summary, &self.current_generics)
    }

    fn effects_contain(&self, name: &str) -> bool {
        self.allowed
            .iter()
            .chain(self.forbidden.iter())
            .any(|symbol| self.resolve(*symbol) == name)
    }

    pub(crate) fn resolve(&self, symbol: SymId) -> String {
        self.interner.resolve(symbol, str::to_string)
    }

    pub(crate) fn error(&mut self, code: DiagCode, span: TextSpan, message: impl Into<String>) {
        self.diagnostics
            .error(code, self.file, span.start, span.end, message);
    }
}

fn collect_type_aliases(
    hir: &HirModule,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) -> BTreeMap<SymId, Ty> {
    let known = hir
        .type_aliases
        .iter()
        .map(|(_, decl)| decl.name)
        .collect::<BTreeSet<_>>();
    let mut resolved = BTreeMap::new();
    loop {
        let pending = hir
            .type_aliases
            .iter()
            .filter(|(_, decl)| !resolved.contains_key(&decl.name))
            .map(|(_, decl)| decl)
            .collect::<Vec<_>>();
        if pending.is_empty() {
            break;
        }
        let mut progress = false;
        for decl in &pending {
            if !alias_deps_resolved(&decl.target, &known, &resolved, interner) {
                continue;
            }
            let ty = table::ty_from_summary(
                &TypeResolveCtx {
                    aliases: &resolved,
                    ..TypeResolveCtx::bare(interner)
                },
                Some(&decl.target),
                &table::NO_GENERICS,
            );
            resolved.insert(decl.name, ty);
            progress = true;
        }
        if !progress {
            for decl in pending {
                diagnostics.error(
                    DiagCode::CyclicDefinition,
                    file,
                    decl.span.start,
                    decl.span.end,
                    "cyclic type alias",
                );
                resolved.insert(decl.name, Ty::Error);
            }
            break;
        }
    }
    resolved
}

/// Portable forms of a `where` clause list, dropping conditions outside the
/// cross-module subset.
fn portable_where_conds(
    hir: &HirModule,
    conds: &[HirExprId],
    generic_params: &[ty::GenericParamInfo],
    meta: &BTreeMap<SymId, ty::ConstVal>,
) -> Vec<kor_hir::WhereExpr> {
    conds
        .iter()
        .filter_map(|cond| v024::portable_where(hir, *cond, generic_params, meta))
        .collect()
}

/// Constant range refinements of a parameter list, parallel to it.
fn param_refinements(
    hir: &HirModule,
    params: &[kor_hir::ParamSig],
    meta: &BTreeMap<SymId, ty::ConstVal>,
    interner: &Interner,
    target: crate::const_eval::TargetDesc,
    alias_refinements: &BTreeMap<SymId, kor_hir::TypeRefinementSummary>,
) -> Vec<Option<ty::RefinementBounds>> {
    let consts = BTreeMap::new();
    params
        .iter()
        .map(|param| {
            v024::bounds_of_ref(
                hir,
                &param.ty,
                meta,
                &consts,
                interner,
                target,
                alias_refinements,
            )
        })
        .collect()
}

/// Range refinements declared on type aliases, keyed by alias name, so a use
/// site of the alias (`nanos: SubsecNanos`) can re-check the bounds.
fn collect_alias_refinements(hir: &HirModule) -> BTreeMap<SymId, kor_hir::TypeRefinementSummary> {
    let mut refinements = BTreeMap::new();
    for (_, decl) in hir.type_aliases.iter() {
        if let Some(refinement) = &decl.target.refinement {
            refinements.insert(decl.name, refinement.clone());
        }
    }
    refinements
}

fn alias_deps_resolved(
    summary: &TypeRefSummary,
    known: &BTreeSet<SymId>,
    resolved: &BTreeMap<SymId, Ty>,
    interner: &Interner,
) -> bool {
    let symbol = interner.intern(summary.name.trim());
    if known.contains(&symbol) && !resolved.contains_key(&symbol) {
        return false;
    }
    if let Some(elements) = &summary.tuple
        && !elements
            .iter()
            .all(|element| alias_deps_resolved(element, known, resolved, interner))
    {
        return false;
    }
    summary.type_args.iter().all(|arg| match arg {
        kor_hir::HirGenericArg::Type(inner) => {
            alias_deps_resolved(inner, known, resolved, interner)
        }
        _ => true,
    })
}

fn function_info(
    function: &FuncSigItem,
    owner_generics: &[GenericParamSummary],
    ctx: &TypeResolveCtx<'_>,
) -> FunctionInfo {
    let mut generic_params = Vec::new();
    let mut bindings = BTreeMap::new();
    for (index, param) in owner_generics
        .iter()
        .chain(function.generic_params.iter())
        .enumerate()
    {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        match &param.meta_ty {
            Some(meta_ty) => {
                let ty = layout::primitive_type(&meta_ty.name).unwrap_or(Ty::Error);
                generic_params.push(GenericParamInfo::MetaConst {
                    name: param.name,
                    ty: ty.clone(),
                });
                bindings.insert(param.name, GenericBinding::Const { index, ty });
            }
            None => {
                generic_params.push(GenericParamInfo::Type {
                    name: param.name,
                    bounds: param.bounds.clone(),
                });
                bindings.insert(
                    param.name,
                    GenericBinding::Type(Ty::TypeParam {
                        index,
                        name: param.name,
                        bounds: param.bounds.clone(),
                        allowed_methods: None,
                    }),
                );
            }
        }
    }
    let error_symbols = function
        .effects
        .allowed
        .iter()
        .filter(|symbol| ctx.enum_ids.contains_key(symbol))
        .copied()
        .collect::<BTreeSet<_>>();
    let error_effects = error_symbols
        .iter()
        .filter_map(|symbol| ctx.enum_ids.get(symbol).copied())
        .collect::<Vec<_>>();
    let mut params = function
        .params
        .iter()
        .map(|param| table::ty_from_summary(ctx, Some(&param.ty), &bindings))
        .collect::<Vec<_>>();
    // RFC-0017 Phase 2: a projected capability slice `I.{m1, m2}` behaves as
    // an implicit type parameter bounded by `I`, so call sites specialize it
    // monomorphically to the concrete implementor (no vtable or thunk).
    let mut projected_index = generic_params.len();
    for (ty, param) in params.iter_mut().zip(&function.params) {
        let Some(methods) = &param.ty.projected_methods else {
            if param.mode == ParamMode::Inout
                && let Ty::Slice { mutable, .. } = ty
            {
                *mutable = true;
            }
            continue;
        };
        let index = u32::try_from(projected_index).unwrap_or(u32::MAX);
        let interface = ctx.interner.intern(param.ty.name.trim());
        let synthetic = format!("$capslice_{projected_index}");
        let name = ctx.interner.intern(&synthetic);
        let allowed_methods = methods
            .iter()
            .map(|method| ctx.interner.intern(method.trim()))
            .collect::<Vec<_>>();
        *ty = Ty::TypeParam {
            index,
            name,
            bounds: vec![interface],
            allowed_methods: Some(allowed_methods),
        };
        generic_params.push(GenericParamInfo::Type {
            name,
            bounds: vec![interface],
        });
        projected_index += 1;
    }
    FunctionInfo {
        is_raw: function.is_raw,
        is_extern: false,
        params,
        param_modes: function.params.iter().map(|param| param.mode).collect(),
        param_names: function.params.iter().map(|param| param.name).collect(),
        ret: function
            .ret_ty
            .as_ref()
            .map(|ty| table::ty_from_summary(ctx, Some(ty), &bindings))
            .unwrap_or(Ty::Void),
        allowed: function.effects.allowed.clone(),
        forbidden: function.effects.forbidden.clone(),
        error_effects,
        error_symbols,
        profiles: function.profiles,
        receiver_mode: function.receiver_mode.clone(),
        generic_params,
        param_refinements: Vec::new(),
        portable_where: Vec::new(),
        where_conds: function.where_conds.clone(),
    }
}

fn build_interface_table(
    hir: &HirModule,
    ctx: &TypeResolveCtx<'_>,
) -> BTreeMap<SymId, InterfaceInfo> {
    let mut interfaces = BTreeMap::new();
    for (_, decl) in hir.interfaces.iter() {
        let methods = decl
            .methods
            .iter()
            .map(|method| InterfaceMethodInfo {
                name: method.name,
                receiver_mode: method.receiver_mode.clone(),
                signature: FunctionSignature {
                    params: method
                        .params
                        .iter()
                        .map(|param| ctx.resolve(Some(&param.ty)))
                        .collect(),
                    param_modes: method.params.iter().map(|param| param.mode).collect(),
                    param_names: method.params.iter().map(|param| param.name).collect(),
                    ret: method
                        .ret_ty
                        .as_ref()
                        .map(|ty| ctx.resolve(Some(ty)))
                        .unwrap_or(Ty::Void),
                    allowed_effects: method.effects.allowed.clone(),
                    forbidden_effects: method.effects.forbidden.clone(),
                    error_effects: Vec::new(),
                },
            })
            .collect();
        interfaces.insert(
            decl.name,
            InterfaceInfo {
                name: decl.name,
                visibility: decl.visibility,
                is_sealed: decl.is_sealed,
                is_external: false,
                methods,
            },
        );
    }
    interfaces
}

impl Checker<'_> {
    pub(crate) fn operator_type_key(&self, ty: &Ty) -> String {
        match ty {
            Ty::Aggregate(id) | Ty::GenericApp { base: id, .. } => self
                .type_ids
                .iter()
                .find(|(_, value)| *value == id)
                .map(|(name, _)| self.resolve(*name))
                .unwrap_or_else(|| format!("{:?}", ty)),
            Ty::Enum(id) => self
                .enum_ids
                .iter()
                .find(|(_, value)| *value == id)
                .map(|(name, _)| self.resolve(*name))
                .unwrap_or_else(|| format!("{:?}", ty)),
            other => format!("{:?}", other),
        }
    }
}
