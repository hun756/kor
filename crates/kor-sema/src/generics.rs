//! Interface conformance (E0251) and generic bound validation helpers.

use std::collections::BTreeMap;

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::ItemTree;

use crate::Checker;
use crate::ty::Ty;

impl Checker<'_> {
    pub(crate) fn check_conformances(&mut self, item_tree: &ItemTree) {
        for decl in &item_tree.types {
            for bound in &decl.conforms_to {
                let Some(interface) = self.interfaces.get(bound).cloned() else {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        decl.span,
                        format!("unknown interface `{}`", self.resolve(*bound)),
                    );
                    continue;
                };
                for required in &interface.methods {
                    let Some(actual) = self.methods.get(&(decl.name, required.name)).cloned()
                    else {
                        self.error(
                            DiagCode::InterfaceMethodMissing,
                            decl.span,
                            format!(
                                "type `{}` does not implement `{}` required by interface `{}`",
                                self.resolve(decl.name),
                                self.resolve(required.name),
                                self.resolve(*bound)
                            ),
                        );
                        continue;
                    };
                    if actual.receiver_mode != required.receiver_mode
                        || actual.params.len() != required.signature.params.len()
                        || !actual
                            .allowed
                            .is_subset(&required.signature.allowed_effects)
                    {
                        self.error(
                            DiagCode::InterfaceMethodMissing,
                            decl.span,
                            format!(
                                "method `{}` does not match interface `{}`",
                                self.resolve(required.name),
                                self.resolve(*bound)
                            ),
                        );
                    }
                }
            }
        }
    }

    /// Checks `concrete` against every interface listed in `bounds`.
    pub(crate) fn check_bounds(&mut self, concrete: &Ty, bounds: &[SymId], span: TextSpan) {
        if matches!(concrete, Ty::Error) {
            return;
        }
        for bound in bounds {
            if !self.type_conforms(concrete, *bound) {
                self.error(
                    DiagCode::UnsatisfiedGenericBound,
                    span,
                    format!(
                        "type `{}` does not satisfy bound `{}`",
                        concrete.name(),
                        self.resolve(*bound)
                    ),
                );
            }
        }
    }

    pub(crate) fn type_conforms(&self, concrete: &Ty, interface: SymId) -> bool {
        let Some(info) = self.interfaces.get(&interface) else {
            return false;
        };
        let owner = match concrete {
            Ty::Aggregate(id) => self.types.get(*id).map(|info| info.name),
            Ty::GenericApp { base, .. } => self.types.get(*base).map(|info| info.name),
            _ => None,
        };
        let Some(owner) = owner else {
            return false;
        };
        info.methods
            .iter()
            .all(|method| self.methods.contains_key(&(owner, method.name)))
    }

    /// Infers or resolves concrete type/const arguments for a generic call.
    pub(crate) fn resolve_generic_args(
        &mut self,
        info: &crate::ty::FunctionInfo,
        site: &crate::call::CallSite<'_>,
        locals: &mut BTreeMap<SymId, crate::ownership::LocalInfo>,
    ) -> Vec<crate::ty::GenericArgVal> {
        let explicit = site.type_args;
        let args = site.args;
        let span = site.span;
        let count = info.generic_params.len();
        if !explicit.is_empty() {
            if explicit.len() != count {
                self.error(
                    DiagCode::GenericArityMismatch,
                    span,
                    format!(
                        "expected {count} generic argument(s), found {}",
                        explicit.len()
                    ),
                );
                return vec![crate::ty::GenericArgVal::Ty(Ty::Error); count];
            }
            let mut concrete = Vec::with_capacity(count);
            for (param, arg) in info.generic_params.iter().zip(explicit) {
                concrete.push(self.resolve_explicit_arg(param, arg, span));
            }
            return concrete;
        }
        let mut resolved = BTreeMap::<u32, Ty>::new();
        for (index, arg) in args.iter().enumerate() {
            let Some(param) = info.params.get(index) else {
                break;
            };
            let actual = self.check_expr(*arg, None, locals);
            let mut conflict = false;
            self.unify_generic(param, &actual, &mut resolved, &mut conflict);
            if conflict {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "conflicting generic type inference",
                );
            }
        }
        let mut concrete = vec![crate::ty::GenericArgVal::Ty(Ty::Error); count];
        for (position, param) in info.generic_params.iter().enumerate() {
            match param {
                crate::ty::GenericParamInfo::Type { name, .. } => {
                    match resolved.get(&(u32::try_from(position).unwrap_or(u32::MAX))) {
                        Some(ty) => concrete[position] = crate::ty::GenericArgVal::Ty(ty.clone()),
                        None => self.error(
                            DiagCode::TypeMismatch,
                            span,
                            format!("cannot infer generic parameter `{}`", self.resolve(*name)),
                        ),
                    }
                }
                crate::ty::GenericParamInfo::MetaConst { name, .. } => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        format!(
                            "cannot infer const generic parameter `{}`",
                            self.resolve(*name)
                        ),
                    );
                }
            }
        }
        concrete
    }

    pub(crate) fn resolve_explicit_arg(
        &mut self,
        param: &crate::ty::GenericParamInfo,
        arg: &kor_hir::HirGenericArg,
        span: TextSpan,
    ) -> crate::ty::GenericArgVal {
        match param {
            crate::ty::GenericParamInfo::Type { .. } => match arg {
                kor_hir::HirGenericArg::Type(summary) => {
                    crate::ty::GenericArgVal::Ty(self.ty_from_summary(Some(summary)))
                }
                kor_hir::HirGenericArg::Int(_) | kor_hir::HirGenericArg::Bool(_) => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "expected a type argument, found a constant",
                    );
                    crate::ty::GenericArgVal::Ty(Ty::Error)
                }
            },
            crate::ty::GenericParamInfo::MetaConst { ty, name } => {
                match self.const_arg_value(arg) {
                    Some(value) => {
                        let matches = match (&value, ty) {
                            (crate::ty::ConstVal::Int(_), declared) => declared.is_integer(),
                            (crate::ty::ConstVal::Bool(_), declared) => *declared == Ty::Bool,
                            (crate::ty::ConstVal::Param(_), declared) => declared.is_integer(),
                        };
                        if !matches {
                            self.error(
                                DiagCode::TypeMismatch,
                                span,
                                format!(
                                    "const argument for `{}` has the wrong type",
                                    self.resolve(*name)
                                ),
                            );
                        }
                        crate::ty::GenericArgVal::Const(value)
                    }
                    None => {
                        self.error(
                            DiagCode::NonConstantMetaExpr,
                            span,
                            format!(
                                "generic argument for `{}` must be a compile-time constant",
                                self.resolve(*name)
                            ),
                        );
                        crate::ty::GenericArgVal::Const(crate::ty::ConstVal::Int(0))
                    }
                }
            }
        }
    }

    fn const_arg_value(&self, arg: &kor_hir::HirGenericArg) -> Option<crate::ty::ConstVal> {
        match arg {
            kor_hir::HirGenericArg::Int(value) => Some(crate::ty::ConstVal::Int(*value)),
            kor_hir::HirGenericArg::Bool(value) => Some(crate::ty::ConstVal::Bool(*value)),
            kor_hir::HirGenericArg::Type(summary) => {
                let symbol = self.interner.intern(summary.name.trim());
                if let Some(index) = self.const_params.get(&symbol) {
                    return Some(crate::ty::ConstVal::Param(*index));
                }
                self.meta_values.get(&symbol).cloned()
            }
        }
    }

    fn unify_generic(
        &self,
        param: &Ty,
        actual: &Ty,
        resolved: &mut BTreeMap<u32, Ty>,
        conflict: &mut bool,
    ) {
        match (param, actual) {
            (Ty::TypeParam { index, .. }, actual) => match resolved.get(index) {
                Some(bound) if bound != actual => *conflict = true,
                Some(_) => {}
                None => {
                    resolved.insert(*index, actual.clone());
                }
            },
            (
                Ty::GenericApp {
                    base,
                    args: param_args,
                },
                Ty::GenericApp {
                    base: actual_base,
                    args: actual_args,
                },
            ) if base == actual_base => {
                for (param_arg, actual_arg) in param_args.iter().zip(actual_args) {
                    if let (
                        crate::ty::GenericArgVal::Ty(param_ty),
                        crate::ty::GenericArgVal::Ty(actual_ty),
                    ) = (param_arg, actual_arg)
                    {
                        self.unify_generic(param_ty, actual_ty, resolved, conflict);
                    }
                }
            }
            (Ty::Ptr { inner, .. }, Ty::Ptr { inner: other, .. })
            | (Ty::Option(inner), Ty::Option(other)) => {
                self.unify_generic(inner, other, resolved, conflict);
            }
            _ => {}
        }
    }
}
