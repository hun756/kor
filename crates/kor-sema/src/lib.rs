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
mod expr;
mod imports;
mod ownership;
mod stmt;
mod switch;
mod table;
mod ty;
mod units;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    FuncSigItem, HirFuncId, HirModule, ItemTree, PROFILE_GPU, ParamMode, ProfileSet, ReceiverMode,
    TypeRefSummary,
};
use layout::{TypeId, TypeInfo, build_type_table};
use ownership::{LocalInfo, OwnershipState};
use table::{build_enum_table, ty_from_summary_with};
use ty::FunctionInfo;

pub use imports::{ImportedKind, ImportedModule, ImportedModuleEnv, ImportedSelector};
pub use ty::{
    EnumId, EnumInfo, FunctionSignature, ImportedFunction, QualifiedSymbol, Ty, TypedFunction,
    TypedModule,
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
    let (enums, enum_ids, mut enum_diagnostics) = build_enum_table(hir, interner, file);
    let (types, type_ids, type_diagnostics) =
        build_type_table(hir, &enums, &enum_ids, interner, file);
    for diagnostic in type_diagnostics.items() {
        enum_diagnostics.push(diagnostic.clone());
    }
    let units = units::build_unit_table(item_tree, &type_ids, &enum_ids, interner);
    let mut checker = Checker {
        hir,
        interner,
        functions: BTreeMap::new(),
        methods: BTreeMap::new(),
        units,
        types,
        type_ids,
        enums,
        enum_ids,
        typed_exprs: vec![Ty::Error; hir.exprs.len()],
        diagnostics: enum_diagnostics,
        current: BTreeMap::new(),
        current_func: None,
        current_receiver: None,
        allowed: BTreeSet::new(),
        forbidden: BTreeSet::new(),
        error_effects: BTreeSet::new(),
        profiles: ProfileSet::default(),
        return_ty: Ty::Void,
        defer_depth: 0,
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
    };
    checker.merge_imports(imports);
    for function in &item_tree.functions {
        let info = function_info(
            function,
            &checker.type_ids,
            &checker.enum_ids,
            interner,
            &checker.units,
        );
        checker.functions.insert(function.name, info);
    }
    for item in &item_tree.types {
        for method in &item.methods {
            let info = function_info(
                method,
                &checker.type_ids,
                &checker.enum_ids,
                interner,
                &checker.units,
            );
            checker.methods.insert((item.name, method.name), info);
        }
    }
    let function_snapshot = hir
        .functions
        .iter()
        .map(|(id, function)| (id, function.clone()))
        .collect::<Vec<_>>();
    for (func_id, function) in function_snapshot {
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
        },
        checker.diagnostics,
    )
}

struct Checker<'a> {
    hir: &'a HirModule,
    interner: &'a Interner,
    functions: BTreeMap<SymId, FunctionInfo>,
    methods: BTreeMap<(SymId, SymId), FunctionInfo>,
    units: BTreeMap<String, Ty>,
    types: Arena<TypeInfo>,
    type_ids: BTreeMap<SymId, TypeId>,
    enums: Arena<EnumInfo>,
    enum_ids: BTreeMap<SymId, EnumId>,
    typed_exprs: Vec<Ty>,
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
}

impl Checker<'_> {
    fn check_function(&mut self, func_id: HirFuncId, function: &kor_hir::HirFunc) {
        let info = match function.owner_type {
            Some(owner) => self.methods.get(&(owner, function.name)).cloned(),
            None => self.functions.get(&function.name).cloned(),
        };
        let Some(info) = info else {
            return;
        };
        self.current.clear();
        self.current_func = Some(function.name);
        self.current_receiver = function.receiver_mode.clone();
        self.allowed = info.allowed.clone();
        self.forbidden = info.forbidden.clone();
        self.error_effects = info.error_effects.iter().copied().collect();
        self.profiles = info.profiles;
        self.return_ty = info.ret.clone();
        self.defer_depth = 0;
        self.try_depth = 0;
        self.catch_depth = 0;
        self.loop_depth = 0;
        self.observed_errors.clear();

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
            self.current.insert(
                param.name,
                LocalInfo {
                    ty: ty.clone(),
                    mutable: param.mode == ParamMode::Inout,
                    state: OwnershipState::Live,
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
        let _ = self.check_block(&function.body, Some(info.ret.clone()), &mut locals);
        for (name, local) in &locals {
            if self.is_linear_ty(&local.ty) && local.state == OwnershipState::Live {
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
            visibility: function.visibility,
            owner_type: function.owner_type,
            receiver_mode: function.receiver_mode.clone(),
            signature: FunctionSignature {
                params: info.params,
                param_modes: info.param_modes,
                ret: info.ret,
                allowed_effects: info.allowed,
                forbidden_effects: info.forbidden,
                error_effects: info.error_effects,
            },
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
        let span = self
            .hir
            .exprs
            .get(expr)
            .map(|expr| expr.span)
            .unwrap_or(TextSpan::new(0, 0));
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
        ty_from_summary_with(
            summary,
            &self.type_ids,
            &self.enum_ids,
            self.interner,
            &self.units,
        )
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

fn function_info(
    function: &FuncSigItem,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
) -> FunctionInfo {
    let error_symbols = function
        .effects
        .allowed
        .iter()
        .filter(|symbol| enum_ids.contains_key(symbol))
        .copied()
        .collect::<BTreeSet<_>>();
    let error_effects = error_symbols
        .iter()
        .filter_map(|symbol| enum_ids.get(symbol).copied())
        .collect::<Vec<_>>();
    FunctionInfo {
        params: function
            .params
            .iter()
            .map(|param| ty_from_summary_with(Some(&param.ty), type_ids, enum_ids, interner, units))
            .collect(),
        param_modes: function.params.iter().map(|param| param.mode).collect(),
        ret: function
            .ret_ty
            .as_ref()
            .map(|ty| ty_from_summary_with(Some(ty), type_ids, enum_ids, interner, units))
            .unwrap_or(Ty::Void),
        allowed: function.effects.allowed.clone(),
        forbidden: function.effects.forbidden.clone(),
        error_effects,
        error_symbols,
        profiles: function.profiles,
        receiver_mode: function.receiver_mode.clone(),
    }
}
