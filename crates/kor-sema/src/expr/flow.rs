//! Control flow and effect-flow expressions: blocks, branches, loops, `try`,
//! `throw`, `catch`, and optional unwrapping.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirBlock, HirElse, HirExprId, HirExprKind, HirStmtKind};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::Ty;

/// The bodies of a conditional expression, shared by `if` and `if const`.
pub(super) struct Branches<'a> {
    pub(super) then_block: &'a HirBlock,
    pub(super) else_branch: &'a Option<HirElse>,
}

impl Checker<'_> {
    pub(super) fn check_try(
        &mut self,
        inner: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let saved = std::mem::take(&mut self.observed_errors);
        self.try_depth += 1;
        let ty = self.check_expr(inner, None, locals);
        self.try_depth -= 1;
        let observed = std::mem::replace(&mut self.observed_errors, saved);
        if observed.is_empty() && ty != Ty::Error {
            self.error(
                DiagCode::RedundantTry,
                span,
                "try applied to an expression that cannot fail",
            );
        }
        ty
    }

    pub(super) fn check_throw(
        &mut self,
        value: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if self.defer_depth > 0 {
            self.error(
                DiagCode::ControlFlowEscapesDefer,
                span,
                "throw is forbidden inside defer/errdefer",
            );
        }
        let err_ty = self.check_expr(value, None, locals);
        if self.in_destroy_contract {
            self.error(
                DiagCode::EffectPropertyForbidden,
                span,
                "throw is forbidden in destroy; the contract is `! never`",
            );
            return Ty::Never;
        }
        match err_ty {
            Ty::Enum(id) => {
                if !self.error_effects.contains(&id) {
                    self.error(
                        DiagCode::UnhandledEffect,
                        span,
                        "thrown error effect is not declared by the caller",
                    );
                }
            }
            Ty::Error => {}
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "throw requires an enum error value",
                );
            }
        }
        Ty::Never
    }

    pub(super) fn check_catch(
        &mut self,
        inner: HirExprId,
        fallback: HirExprId,
        expected: Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        self.catch_depth += 1;
        let ty = self.check_expr(inner, expected.clone(), locals);
        self.catch_depth -= 1;
        let fallback_ty = self.check_expr(fallback, Some(ty.clone()), locals);
        self.unify_branches(ty, fallback_ty, span)
    }

    pub(crate) fn null_condition(&self, cond: HirExprId) -> Option<(SymId, bool)> {
        let HirExprKind::Binary {
            op: op @ (kor_hir::BinaryOp::Eq | kor_hir::BinaryOp::Ne),
            lhs,
            rhs,
        } = self.hir.exprs.get(cond).map(|node| &node.kind)?
        else {
            return None;
        };
        let is_eq = *op == kor_hir::BinaryOp::Eq;
        let local_name = |expr: HirExprId| match self.hir.exprs.get(expr).map(|node| &node.kind) {
            Some(HirExprKind::LocalRef(name)) => Some(*name),
            _ => None,
        };
        if self.is_null_expr(*rhs) {
            local_name(*lhs).map(|name| (name, is_eq))
        } else if self.is_null_expr(*lhs) {
            local_name(*rhs).map(|name| (name, is_eq))
        } else {
            None
        }
    }

    pub(crate) fn narrow_option_pointer_local(
        locals: &mut BTreeMap<SymId, LocalInfo>,
        name: SymId,
    ) {
        if let Some(local) = locals.get_mut(&name)
            && let Ty::Option(inner) = &local.ty
            && matches!(inner.as_ref(), Ty::Ptr { .. })
        {
            local.ty = (**inner).clone();
        }
    }

    fn propagate_narrowed_local(
        &self,
        locals: &mut BTreeMap<SymId, LocalInfo>,
        source: &BTreeMap<SymId, LocalInfo>,
        name: SymId,
    ) {
        if let Some(child) = source.get(&name)
            && matches!(child.ty, Ty::Ptr { .. })
            && let Some(parent) = locals.get_mut(&name)
            && matches!(parent.ty, Ty::Option(_))
        {
            parent.ty = child.ty.clone();
        }
    }

    pub(super) fn check_if(
        &mut self,
        cond: HirExprId,
        branches: &Branches<'_>,
        expected: Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let then_block = branches.then_block;
        let else_branch = branches.else_branch;
        let null_test = self.null_condition(cond);
        let cond_ty = self.check_expr(cond, Some(Ty::Bool), locals);
        if cond_ty != Ty::Bool && cond_ty != Ty::Error {
            self.error(
                DiagCode::NonBoolCondition,
                span,
                "if condition must be bool",
            );
        }
        let mut then_locals = locals.clone();
        let mut else_locals_base = locals.clone();
        if let Some((name, is_eq)) = null_test {
            if is_eq {
                Self::narrow_option_pointer_local(&mut else_locals_base, name);
            } else {
                Self::narrow_option_pointer_local(&mut then_locals, name);
            }
        }
        let parent_holds = self.holds_at();
        self.set_holds(parent_holds.clone());
        let mut then_ty = self.check_branch_block(then_block, expected.clone(), &mut then_locals);
        let then_holds = self.holds_at();
        self.set_holds(parent_holds.clone());
        let (mut else_ty, mut else_locals, else_holds) = match else_branch {
            Some(HirElse::Block(block)) => {
                let mut else_locals = else_locals_base;
                let else_ty = self.check_branch_block(block, expected.clone(), &mut else_locals);
                let holds = self.holds_at();
                (else_ty, else_locals, holds)
            }
            Some(HirElse::If(if_expr)) => {
                let mut else_locals = else_locals_base;
                let else_ty = self.check_expr(*if_expr, expected.clone(), &mut else_locals);
                let holds = self.holds_at();
                (else_ty, else_locals, holds)
            }
            None => (Ty::Void, else_locals_base, parent_holds.clone()),
        };
        self.join_hold_branches(
            &[(then_ty.clone(), then_holds), (else_ty.clone(), else_holds)],
            span,
        );
        if expected.is_none() && then_ty != else_ty {
            let then_literal = self.block_int_literal(then_block);
            let else_literal = match else_branch {
                Some(HirElse::Block(block)) => self.block_int_literal(block),
                _ => None,
            };
            if let Some(coerced) = self.coerce_int_literal(then_literal, &else_ty, &mut then_locals)
            {
                then_ty = coerced;
            } else if let Some(coerced) =
                self.coerce_int_literal(else_literal, &then_ty, &mut else_locals)
            {
                else_ty = coerced;
            }
        }
        if let Some((name, is_eq)) = null_test {
            if then_ty == Ty::Never && is_eq {
                self.propagate_narrowed_local(locals, &else_locals, name);
            } else if else_ty == Ty::Never && !is_eq {
                self.propagate_narrowed_local(locals, &then_locals, name);
            }
        }
        self.merge_linear_branches(locals, &then_locals, &else_locals, span);
        self.unify_branches(then_ty, else_ty, span)
    }

    /// Returns the block's tail expression when it is a bare integer literal,
    /// which carries no type of its own until an expectation gives it one.
    fn block_int_literal(&self, block: &HirBlock) -> Option<HirExprId> {
        let last = *block.stmts.last()?;
        let stmt = self.hir.stmts.get(last)?;
        let HirStmtKind::Expr { expr } = stmt.kind else {
            return None;
        };
        matches!(
            self.hir.exprs.get(expr).map(|node| &node.kind),
            Some(HirExprKind::IntLit(_))
        )
        .then_some(expr)
    }

    /// Adopts a sibling branch's concrete integer type for a bare literal whose
    /// value fits it, so `if c { someU32 } else { 0 }` needs no explicit
    /// conversion. A literal that does not fit keeps its default type and the
    /// usual branch mismatch diagnostic fires.
    fn coerce_int_literal(
        &mut self,
        literal: Option<HirExprId>,
        sibling: &Ty,
        branch_locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let literal = literal?;
        let value = match self.hir.exprs.get(literal).map(|node| &node.kind) {
            Some(HirExprKind::IntLit(value)) => *value,
            _ => return None,
        };
        let (low, high) = sibling.int_range()?;
        if value < low || value > high {
            return None;
        }
        let coerced = self.check_expr(literal, Some(sibling.clone()), branch_locals);
        (coerced == *sibling).then_some(coerced)
    }

    pub(super) fn check_while(
        &mut self,
        cond: HirExprId,
        body: &HirBlock,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let cond_ty = self.check_expr(cond, Some(Ty::Bool), locals);
        if cond_ty != Ty::Bool && cond_ty != Ty::Error {
            self.error(
                DiagCode::NonBoolCondition,
                span,
                "while condition must be bool",
            );
        }
        let mut body_locals = locals.clone();
        self.loop_depth += 1;
        self.check_block(body, None, &mut body_locals);
        self.loop_depth -= 1;
        Ty::Void
    }

    pub(super) fn check_loop(
        &mut self,
        body: &HirBlock,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let mut body_locals = locals.clone();
        self.loop_depth += 1;
        self.check_block(body, None, &mut body_locals);
        self.loop_depth -= 1;
        Ty::Void
    }

    pub(super) fn check_for(
        &mut self,
        binding: SymId,
        iterable: HirExprId,
        body: &HirBlock,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let range = self.hir.exprs.get(iterable).map(|expr| expr.kind.clone());
        let Some(HirExprKind::Range { start, end, .. }) = range else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "`for` iterable must be an integer range",
            );
            return Ty::Error;
        };
        let end_ty = self.check_expr(end, None, locals);
        let start_expected = end_ty.is_integer().then(|| end_ty.clone());
        let start_ty = self.check_expr(start, start_expected, locals);
        let loop_ty = if start_ty == Ty::Error || end_ty == Ty::Error {
            Ty::Error
        } else if start_ty == end_ty && start_ty.is_integer() {
            start_ty
        } else {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "`for` range bounds must share one integer type",
            );
            Ty::Error
        };
        let mut body_locals = locals.clone();
        body_locals.insert(
            binding,
            LocalInfo {
                ty: loop_ty,
                mutable: false,
                state: OwnershipState::Live,
                provenance: None,
                moved_fields: BTreeSet::new(),
            },
        );
        self.loop_depth += 1;
        self.check_block(body, None, &mut body_locals);
        self.loop_depth -= 1;
        Ty::Void
    }

    pub(super) fn check_meta_for(
        &mut self,
        binding: SymId,
        iterable: HirExprId,
        body: &HirBlock,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some((target_name, kind)) = self.resolve_meta_for_iterable(iterable) else {
            self.error(
                DiagCode::NonConstantMetaExpr,
                span,
                "`meta for` iterable must be `Type<T>.fields` or `Type<E>.variants`",
            );
            return Ty::Error;
        };
        let valid = match kind {
            crate::MetaForKind::Variant => self
                .enum_ids
                .keys()
                .any(|sym| self.resolve(*sym) == target_name),
            crate::MetaForKind::Field => self
                .type_ids
                .keys()
                .any(|sym| self.resolve(*sym) == target_name),
        };
        if !valid {
            let message = match kind {
                crate::MetaForKind::Variant => {
                    format!("`meta for` `.variants` requires an enum type, found `{target_name}`")
                }
                crate::MetaForKind::Field => {
                    format!(
                        "`meta for` `.fields` requires a struct or class type, found `{target_name}`"
                    )
                }
            };
            self.error(DiagCode::NonConstantMetaExpr, span, message);
            return Ty::Error;
        }
        let prev = self.meta_for_bindings.insert(binding, kind);
        let mut body_locals = locals.clone();
        body_locals.insert(
            binding,
            LocalInfo {
                ty: Ty::Void,
                mutable: false,
                state: OwnershipState::Live,
                provenance: None,
                moved_fields: BTreeSet::new(),
            },
        );
        self.check_block(body, None, &mut body_locals);
        match prev {
            Some(old) => {
                self.meta_for_bindings.insert(binding, old);
            }
            None => {
                self.meta_for_bindings.remove(&binding);
            }
        }
        Ty::Void
    }

    fn resolve_meta_for_iterable(
        &self,
        iterable: HirExprId,
    ) -> Option<(String, crate::MetaForKind)> {
        let HirExprKind::FieldAccess { base, field } =
            self.hir.exprs.get(iterable).map(|node| &node.kind)?
        else {
            return None;
        };
        let kind = match self.resolve(*field).as_str() {
            "fields" => crate::MetaForKind::Field,
            "variants" => crate::MetaForKind::Variant,
            _ => return None,
        };
        let base_expr = self.hir.exprs.get(*base)?;
        let target_name = match &base_expr.kind {
            HirExprKind::TypeInst {
                base: type_base,
                type_args,
            } => {
                let HirExprKind::LocalRef(wrapper) =
                    self.hir.exprs.get(*type_base).map(|node| &node.kind)?
                else {
                    return None;
                };
                if self.resolve(*wrapper) != "Type" || type_args.len() != 1 {
                    return None;
                }
                match &type_args[0] {
                    kor_hir::HirGenericArg::Type(ty_ref) => ty_ref.name.clone(),
                    _ => return None,
                }
            }
            HirExprKind::LocalRef(name) => self.resolve(*name),
            _ => return None,
        };
        Some((target_name, kind))
    }

    pub(super) fn check_if_const(
        &mut self,
        name: SymId,
        value: HirExprId,
        branches: &Branches<'_>,
        expected: &Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let then_block = branches.then_block;
        let else_branch = branches.else_branch;
        let value_ty = self.check_expr(value, None, locals);
        let Some(inner) = value_ty.option_inner().cloned() else {
            self.error(
                DiagCode::ExpectedOptionalType,
                span,
                "'if const' requires an optional value",
            );
            return Ty::Error;
        };
        let mut then_locals = locals.clone();
        then_locals.insert(
            name,
            LocalInfo {
                ty: inner.clone(),
                mutable: false,
                state: OwnershipState::Live,
                provenance: None,
                moved_fields: BTreeSet::new(),
            },
        );
        let parent_holds = self.holds_at();
        self.set_holds(parent_holds.clone());
        let then_ty = self.check_branch_block(then_block, expected.clone(), &mut then_locals);
        let then_holds = self.holds_at();
        self.set_holds(parent_holds.clone());
        let (else_ty, else_locals, else_holds) = match else_branch {
            Some(HirElse::Block(block)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_branch_block(block, expected.clone(), &mut else_locals);
                let holds = self.holds_at();
                (else_ty, else_locals, holds)
            }
            Some(HirElse::If(if_expr)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_expr(*if_expr, expected.clone(), &mut else_locals);
                let holds = self.holds_at();
                (else_ty, else_locals, holds)
            }
            None => (Ty::Void, locals.clone(), parent_holds.clone()),
        };
        self.join_hold_branches(
            &[(then_ty.clone(), then_holds), (else_ty.clone(), else_holds)],
            span,
        );
        self.merge_linear_branches(locals, &then_locals, &else_locals, span);
        self.unify_branches(then_ty, else_ty, span)
    }

    pub(super) fn check_coalesce(
        &mut self,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let lhs_ty = self.check_expr(lhs, None, locals);
        let Some(inner) = lhs_ty.option_inner().cloned() else {
            let _ = self.check_expr(rhs, None, locals);
            self.error(
                DiagCode::ExpectedOptionalType,
                span,
                "left side of '??' must be optional",
            );
            return Ty::Error;
        };
        let rhs_ty = self.check_expr(rhs, Some(inner.clone()), locals);
        if rhs_ty == Ty::Never || rhs_ty == inner {
            inner
        } else if rhs_ty == Ty::Option(Box::new(inner.clone())) {
            Ty::Option(Box::new(inner))
        } else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "'??' operands have incompatible types",
            );
            Ty::Error
        }
    }

    pub(super) fn check_raw_block(
        &mut self,
        block: &HirBlock,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let saved = self.in_raw_context;
        self.in_raw_context = true;
        let value = self.check_block(block, expected, locals);
        self.in_raw_context = saved;
        value
    }
}
