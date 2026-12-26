//! Type-reference lowering: qualified names, pointer/slice/array suffixes,
//! generic parameters and arguments, and unit expression factors.

use kor_base::{Interner, SymId};
use kor_syntax::{AstNode, NodeOrToken, SyntaxKind, ast};

use crate::hir::{HirGenericParam, HirGenericParamKind, HirRangeRefinement};
use crate::item::{ArrayLenSummary, GenericParamSummary, HirGenericArg, TypeRefSummary};

use super::{HirLowerer, span_of};

impl HirLowerer<'_> {
    pub(super) fn generic_params(
        &self,
        list: Option<ast::GenericParamList>,
    ) -> (Vec<GenericParamSummary>, Vec<HirGenericParam>) {
        let Some(list) = list else {
            return (Vec::new(), Vec::new());
        };
        let mut summaries = Vec::new();
        let mut hirs = Vec::new();
        for param in list.generic_params() {
            if let Some(meta) = param.const_generic_param() {
                let Some(token) = meta.name() else {
                    continue;
                };
                let name = self.interner.intern(token.text());
                let meta_ty = type_ref_summary(meta.ty().as_ref());
                summaries.push(GenericParamSummary {
                    name,
                    bounds: Vec::new(),
                    meta_ty: Some(meta_ty.clone()),
                });
                hirs.push(HirGenericParam {
                    name,
                    kind: HirGenericParamKind::MetaConst { ty: meta_ty },
                    span: span_of(param.syntax()),
                });
                continue;
            }
            let Some(plain) = param.type_generic_param() else {
                continue;
            };
            let Some(token) = plain.name() else {
                continue;
            };
            let name = self.interner.intern(token.text());
            let bounds = plain
                .type_bound_list()
                .map(|list| self.bound_list(&list))
                .unwrap_or_default();
            summaries.push(GenericParamSummary {
                name,
                bounds: bounds.clone(),
                meta_ty: None,
            });
            hirs.push(HirGenericParam {
                name,
                kind: HirGenericParamKind::Type {
                    bounds: vec![bounds],
                },
                span: span_of(param.syntax()),
            });
        }
        (summaries, hirs)
    }

    fn bound_list(&self, list: &ast::TypeBoundList) -> Vec<SymId> {
        list.type_bounds()
            .filter_map(|bound| bound.qual_ident())
            .map(|path| {
                self.interner
                    .intern(path.syntax().text().to_string().trim())
            })
            .collect()
    }

    pub(super) fn conformance(&self, list: Option<ast::ConformanceList>) -> Vec<Vec<SymId>> {
        list.and_then(|list| list.type_bound_list())
            .map(|list| vec![self.bound_list(&list)])
            .unwrap_or_default()
    }

    pub(super) fn generic_args(&mut self, list: &ast::TypeArgList) -> Vec<HirGenericArg> {
        list.generic_args()
            .map(|arg| {
                if let Some(ty) = arg.type_ref() {
                    HirGenericArg::Type(self.type_ref(Some(&ty)))
                } else if let Some(literal) = arg.literal() {
                    generic_arg_literal(&literal)
                } else {
                    HirGenericArg::Type(type_ref_summary(None))
                }
            })
            .collect()
    }

    /// Splits a `Type<T>`-style instantiation expression into its base
    /// expression and the lowered generic arguments.
    pub(super) fn split_type_inst(
        &mut self,
        expression: Option<ast::Expr>,
    ) -> (Option<ast::Expr>, Vec<HirGenericArg>) {
        if let Some(expression) = &expression
            && let Some(inst) = expression.type_inst_expr()
        {
            let type_args = inst
                .type_arg_list()
                .map(|list| self.generic_args(&list))
                .unwrap_or_default();
            return (inst.base(), type_args);
        }
        (expression, Vec::new())
    }

    pub(super) fn type_ref(&mut self, ty: Option<&ast::TypeRef>) -> TypeRefSummary {
        let Some(ty) = ty else {
            return type_ref_summary(None);
        };
        let tuple = ty.tuple_type().map(|tuple| {
            tuple
                .type_refs()
                .map(|inner| self.type_ref(Some(&inner)))
                .collect::<Vec<_>>()
        });
        let dyn_iface = dyn_type_ref_name(ty);
        let is_dyn = dyn_iface.is_some();
        let poly = ty.poly_type_ref().is_some() || ty.thin_type_ref().is_some();
        let name = dyn_iface.unwrap_or_else(|| {
            ty.qual_ident()
                .map(|path| path.syntax().text().to_string())
                .unwrap_or_else(|| {
                    if tuple.is_some() || poly {
                        String::new()
                    } else {
                        "i32".into()
                    }
                })
        });
        let type_args = ty
            .type_arg_list()
            .map(|list| self.generic_args(&list))
            .unwrap_or_default();
        let array_len = self.array_len(ty);
        let refinement = ty
            .range_refinement()
            .map(|refinement| self.lower_range_refinement(&refinement, &name));
        TypeRefSummary {
            refinement,
            name,
            type_args,
            pointer: ty
                .type_suffixs()
                .any(|suffix| suffix.ptr_suffix().is_some()),
            pointer_mutable: ty
                .type_suffixs()
                .find_map(|suffix| suffix.ptr_suffix())
                .is_none_or(|suffix| suffix.ro().is_none()),
            pointer_many: ty
                .type_suffixs()
                .find_map(|suffix| suffix.ptr_suffix())
                .is_some_and(|suffix| suffix.l_bracket().is_some()),
            optional: ty
                .type_suffixs()
                .any(|suffix| suffix.opt_suffix().is_some()),
            slice: ty
                .type_suffixs()
                .any(|suffix| suffix.slice_suffix().is_some())
                .then_some(false),
            array_len,
            tuple,
            projected_methods: projected_slice_methods(ty),
            is_dyn,
        }
    }

    /// Lowers the `[..]` / `[N]` suffix of a type reference. A literal length
    /// stays a constant; anything else is lowered as a meta expression.
    fn array_len(&mut self, ty: &ast::TypeRef) -> Option<ArrayLenSummary> {
        let array = ty.type_suffixs().find_map(|suffix| suffix.array_suffix())?;
        let len = array.len()?;
        if let Some(literal) = len.literal()
            && let Some(token) = literal.int_number()
            && let Some(value) = super::parse_int(token.text())
            && let Ok(value) = u64::try_from(value)
        {
            return Some(ArrayLenSummary::Literal(value));
        }
        let text = len.syntax().text().to_string().trim().to_string();
        let expr = self.lower_expr(&len);
        Some(ArrayLenSummary::Expr { expr, text })
    }

    /// Records a `T in lo..=hi` refinement. Bounds are assigned by child order
    /// relative to the range operator because the generated `lo()`/`hi()`
    /// accessors are positional by node type: for `u8 in ..=127`, `lo()` would
    /// return `127`.
    fn lower_range_refinement(
        &mut self,
        refinement: &ast::RangeRefinement,
        base: &str,
    ) -> crate::item::TypeRefinementSummary {
        let span = span_of(refinement.syntax());
        let mut seen_op = false;
        let mut inclusive = false;
        let mut lo = None;
        let mut hi = None;
        for element in refinement.syntax().children_with_tokens() {
            match element {
                NodeOrToken::Token(token) => match token.kind() {
                    SyntaxKind::DotDot => seen_op = true,
                    SyntaxKind::DotDotEq => {
                        seen_op = true;
                        inclusive = true;
                    }
                    _ => {}
                },
                NodeOrToken::Node(node) => {
                    let Some(expression) = ast::Expr::cast(node) else {
                        continue;
                    };
                    let lowered = self.lower_expr(&expression);
                    if seen_op {
                        hi.get_or_insert(lowered);
                    } else {
                        lo.get_or_insert(lowered);
                    }
                }
            }
        }
        let base = self.interner.intern(base.trim());
        self.module.refinements.push(HirRangeRefinement {
            base,
            lo,
            hi,
            inclusive,
            span,
        });
        crate::item::TypeRefinementSummary {
            lo,
            hi,
            inclusive,
            span,
        }
    }
}

pub(super) fn type_ref_summary(ty: Option<&ast::TypeRef>) -> TypeRefSummary {
    let Some(ty) = ty else {
        return TypeRefSummary {
            name: "i32".into(),
            type_args: Vec::new(),
            pointer: false,
            pointer_mutable: true,
            pointer_many: false,
            optional: false,
            slice: None,
            array_len: None,
            tuple: None,
            refinement: None,
            projected_methods: None,
            is_dyn: false,
        };
    };
    let has_tuple = ty.tuple_type().is_some();
    TypeRefSummary {
        refinement: None,
        name: ty
            .qual_ident()
            .map(|path| path.syntax().text().to_string())
            .unwrap_or_else(|| {
                if has_tuple {
                    String::new()
                } else {
                    "i32".into()
                }
            }),
        type_args: ty
            .type_arg_list()
            .map(|list| {
                list.generic_args()
                    .map(|arg| {
                        if let Some(inner) = arg.type_ref() {
                            HirGenericArg::Type(type_ref_summary(Some(&inner)))
                        } else if let Some(literal) = arg.literal() {
                            generic_arg_literal(&literal)
                        } else {
                            HirGenericArg::Type(type_ref_summary(None))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        pointer: ty
            .type_suffixs()
            .any(|suffix| suffix.ptr_suffix().is_some()),
        pointer_mutable: ty
            .type_suffixs()
            .find_map(|suffix| suffix.ptr_suffix())
            .is_none_or(|suffix| suffix.ro().is_none()),
        pointer_many: ty
            .type_suffixs()
            .find_map(|suffix| suffix.ptr_suffix())
            .is_some_and(|suffix| suffix.l_bracket().is_some()),
        optional: ty
            .type_suffixs()
            .any(|suffix| suffix.opt_suffix().is_some()),
        slice: ty
            .type_suffixs()
            .any(|suffix| suffix.slice_suffix().is_some())
            .then_some(false),
        array_len: summary_array_len(ty),
        tuple: ty.tuple_type().map(|tuple| {
            tuple
                .type_refs()
                .map(|inner| type_ref_summary(Some(&inner)))
                .collect()
        }),
        projected_methods: projected_slice_methods(ty),
        is_dyn: dyn_type_ref_name(ty).is_some(),
    }
}

/// Returns the interface name when `ty` is an RFC-0017 `dyn Iface.{...}` box
/// stored inside a `PolyTypeRef` envelope.
fn dyn_type_ref_name(ty: &ast::TypeRef) -> Option<String> {
    let poly = ty.poly_type_ref()?;
    let first = poly
        .syntax()
        .children_with_tokens()
        .find(|el| el.kind() == SyntaxKind::Poly)?;
    if first.as_token()?.text() != "dyn" {
        return None;
    }
    let qual = poly
        .syntax()
        .children()
        .find(|node| node.kind() == SyntaxKind::QualIdent)?;
    Some(qual.text().to_string().trim().to_string())
}

/// Reads the optional RFC-0017 `Interface.{m1, m2}` projection from a type
/// reference's `ConstraintExpr` CST envelope (or inside a `dyn` `PolyTypeRef`).
fn projected_slice_methods(ty: &ast::TypeRef) -> Option<Vec<String>> {
    let parent = ty
        .poly_type_ref()
        .filter(|_| dyn_type_ref_name(ty).is_some())
        .map(|p| p.syntax().clone())
        .unwrap_or_else(|| ty.syntax().clone());
    let slice = parent.children().find(|node| {
        node.kind() == SyntaxKind::ConstraintExpr
            && node
                .children_with_tokens()
                .any(|element| element.kind() == SyntaxKind::Dot)
    })?;
    let expr = ast::ConstraintExpr::cast(slice)?;
    let methods = expr
        .constraint_atoms()
        .filter_map(|atom| {
            atom.qual_ident()
                .map(|path| path.syntax().text().to_string().trim().to_string())
        })
        .collect::<Vec<_>>();
    Some(methods)
}

fn summary_array_len(ty: &ast::TypeRef) -> Option<ArrayLenSummary> {
    ty.type_suffixs()
        .find_map(|suffix| suffix.array_suffix())
        .and_then(|array| array.len())
        .and_then(|expr| {
            let literal = expr.literal()?;
            let token = literal.int_number()?;
            let value = u64::try_from(super::parse_int(token.text())?).ok()?;
            Some(ArrayLenSummary::Literal(value))
        })
}

pub(super) fn generic_arg_literal(literal: &ast::Literal) -> HirGenericArg {
    if let Some(token) = literal.int_number() {
        HirGenericArg::Int(super::parse_int(token.text()).unwrap_or(0))
    } else if literal.true_().is_some() {
        HirGenericArg::Bool(true)
    } else if literal.false_().is_some() {
        HirGenericArg::Bool(false)
    } else {
        HirGenericArg::Type(type_ref_summary(None))
    }
}

pub(super) fn unit_factors(expr: &ast::UnitExpr, interner: &Interner) -> Vec<(String, i8)> {
    let mut factors = Vec::new();
    let mut sign = 1i8;
    for element in expr.syntax().children_with_tokens() {
        match element {
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Star => sign = 1,
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Slash => sign = -1,
            NodeOrToken::Node(node) => {
                let Some(factor) = ast::UnitFactor::cast(node) else {
                    continue;
                };
                let Some(unit) = factor.unit() else {
                    continue;
                };
                let exponent = factor
                    .exp()
                    .and_then(|token| token.text().parse::<i8>().ok())
                    .unwrap_or(1);
                let exponent = if factor.neg().is_some() {
                    exponent.saturating_neg()
                } else {
                    exponent
                };
                factors.push((
                    unit.syntax().text().to_string().trim().to_string(),
                    sign.saturating_mul(exponent),
                ));
            }
            _ => {}
        }
    }
    let _ = interner;
    factors
}
