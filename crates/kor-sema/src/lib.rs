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
mod ownership;
mod stmt;
mod table;
mod ty;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{Arena, FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{HirFuncId, HirModule, ItemTree, PROFILE_GPU, ParamMode, ProfileSet, TypeRefSummary};
use layout::{TypeId, TypeInfo, build_type_table};
use ownership::{LocalInfo, OwnershipState};
use table::{build_enum_table, ty_from_summary_with};
use ty::FunctionInfo;

pub use ty::{EnumId, EnumInfo, FunctionSignature, Ty, TypedFunction, TypedModule};

pub fn check_module(
    hir: &HirModule,
    item_tree: &ItemTree,
    file: FileId,
    interner: &Interner,
) -> (TypedModule, DiagnosticBag) {
    let (enums, enum_ids, mut enum_diagnostics) = build_enum_table(hir, interner, file);
    let (types, type_ids, type_diagnostics) =
        build_type_table(hir, &enums, &enum_ids, interner, file);
    for diagnostic in type_diagnostics.items() {
        enum_diagnostics.push(diagnostic.clone());
    }
    let mut functions = BTreeMap::new();
    for function in &item_tree.functions {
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
        functions.insert(
            function.name,
            FunctionInfo {
                params: function
                    .params
                    .iter()
                    .map(|param| {
                        ty_from_summary_with(Some(&param.ty), &type_ids, &enum_ids, interner)
                    })
                    .collect(),
                param_modes: function.params.iter().map(|param| param.mode).collect(),
                ret: function
                    .ret_ty
                    .as_ref()
                    .map(|ty| ty_from_summary_with(Some(ty), &type_ids, &enum_ids, interner))
                    .unwrap_or(Ty::Void),
                allowed: function.effects.allowed.clone(),
                forbidden: function.effects.forbidden.clone(),
                error_effects,
                error_symbols,
                profiles: function.profiles,
            },
        );
    }
    let mut checker = Checker {
        hir,
        interner,
        functions,
        types,
        type_ids,
        enums,
        enum_ids,
        typed_exprs: vec![Ty::Error; hir.exprs.len()],
        diagnostics: enum_diagnostics,
        current: BTreeMap::new(),
        current_func: None,
        allowed: BTreeSet::new(),
        forbidden: BTreeSet::new(),
        error_effects: BTreeSet::new(),
        profiles: ProfileSet::default(),
        return_ty: Ty::Void,
        defer_depth: 0,
        try_depth: 0,
        catch_depth: 0,
        observed_errors: BTreeSet::new(),
        file,
        typed_functions: Vec::new(),
    };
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
        },
        checker.diagnostics,
    )
}

struct Checker<'a> {
    hir: &'a HirModule,
    interner: &'a Interner,
    functions: BTreeMap<SymId, FunctionInfo>,
    types: Arena<TypeInfo>,
    type_ids: BTreeMap<SymId, TypeId>,
    enums: Arena<EnumInfo>,
    enum_ids: BTreeMap<SymId, EnumId>,
    typed_exprs: Vec<Ty>,
    diagnostics: DiagnosticBag,
    current: BTreeMap<SymId, LocalInfo>,
    current_func: Option<SymId>,
    allowed: BTreeSet<SymId>,
    forbidden: BTreeSet<SymId>,
    error_effects: BTreeSet<EnumId>,
    profiles: ProfileSet,
    return_ty: Ty,
    defer_depth: usize,
    try_depth: usize,
    catch_depth: usize,
    observed_errors: BTreeSet<EnumId>,
    file: FileId,
    typed_functions: Vec<TypedFunction>,
}

impl Checker<'_> {
    fn check_function(&mut self, func_id: HirFuncId, function: &kor_hir::HirFunc) {
        let Some(info) = self.functions.get(&function.name).cloned() else {
            return;
        };
        self.current.clear();
        self.current_func = Some(function.name);
        self.allowed = info.allowed.clone();
        self.forbidden = info.forbidden.clone();
        self.error_effects = info.error_effects.iter().copied().collect();
        self.profiles = info.profiles;
        self.return_ty = info.ret.clone();
        self.defer_depth = 0;
        self.try_depth = 0;
        self.catch_depth = 0;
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
        let mut locals = self.current.clone();
        let _ = self.check_block(&function.body, Some(info.ret.clone()), &mut locals);
        self.current = locals;
        for (name, local) in self.current.clone() {
            if self.is_linear_ty(&local.ty) && local.state == OwnershipState::Live {
                self.error(
                    DiagCode::UnconsumedLinearResource,
                    function.span,
                    format!("linear value `{}` is not consumed", self.resolve(name)),
                );
            }
        }
        self.typed_functions.push(TypedFunction {
            func: func_id,
            name: function.name,
            visibility: function.visibility,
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
        ty_from_summary_with(summary, &self.type_ids, &self.enum_ids, self.interner)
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
