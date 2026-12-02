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

    /// Infers or resolves concrete type arguments for a generic call.
    pub(crate) fn resolve_generic_args(
        &mut self,
        info: &crate::ty::FunctionInfo,
        explicit: &[kor_hir::TypeRefSummary],
        args: &[kor_hir::HirExprId],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, crate::ownership::LocalInfo>,
    ) -> Vec<Ty> {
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
                return vec![Ty::Error; count];
            }
            return explicit
                .iter()
                .map(|summary| self.ty_from_summary(Some(summary)))
                .collect();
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
        let mut concrete = vec![Ty::Error; count];
        for (name, param) in &info.generic_params {
            let Ty::TypeParam { index, .. } = param else {
                continue;
            };
            let Some(slot) = concrete.get_mut(*index as usize) else {
                continue;
            };
            match resolved.get(index).cloned() {
                Some(ty) => *slot = ty,
                None => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        format!("cannot infer generic parameter `{}`", self.resolve(*name)),
                    );
                }
            }
        }
        concrete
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
                    self.unify_generic(param_arg, actual_arg, resolved, conflict);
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
