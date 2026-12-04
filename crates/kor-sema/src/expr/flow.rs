//! Control flow and effect-flow expressions: blocks, branches, loops, `try`,
//! `throw`, `catch`, and optional unwrapping.

use std::collections::BTreeMap;

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirBlock, HirElse, HirExprId, HirExprKind};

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
                "throw is forbidden inside defer/errdefer/okdefer",
            );
        }
        let err_ty = self.check_expr(value, None, locals);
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
        let cond_ty = self.check_expr(cond, Some(Ty::Bool), locals);
        if cond_ty != Ty::Bool && cond_ty != Ty::Error {
            self.error(
                DiagCode::NonBoolCondition,
                span,
                "if condition must be bool",
            );
        }
        let mut then_locals = locals.clone();
        let then_ty = self.check_block(then_block, expected.clone(), &mut then_locals);
        let (else_ty, else_locals) = match else_branch {
            Some(HirElse::Block(block)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_block(block, expected.clone(), &mut else_locals);
                (else_ty, else_locals)
            }
            Some(HirElse::If(if_expr)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_expr(*if_expr, expected.clone(), &mut else_locals);
                (else_ty, else_locals)
            }
            None => (Ty::Void, locals.clone()),
        };
        self.merge_linear_branches(locals, &then_locals, &else_locals, span);
        self.unify_branches(then_ty, else_ty, span)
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
            },
        );
        self.loop_depth += 1;
        self.check_block(body, None, &mut body_locals);
        self.loop_depth -= 1;
        Ty::Void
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
            },
        );
        let then_ty = self.check_block(then_block, expected.clone(), &mut then_locals);
        let (else_ty, else_locals) = match else_branch {
            Some(HirElse::Block(block)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_block(block, expected.clone(), &mut else_locals);
                (else_ty, else_locals)
            }
            Some(HirElse::If(if_expr)) => {
                let mut else_locals = locals.clone();
                let else_ty = self.check_expr(*if_expr, expected.clone(), &mut else_locals);
                (else_ty, else_locals)
            }
            None => (Ty::Void, locals.clone()),
        };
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
