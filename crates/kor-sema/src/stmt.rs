//! Statement and block checking, including guard and defer rules.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::SymId;
use kor_diag::DiagCode;
use kor_hir::{DeferKind, HirBlock, HirExprKind, HirStmt, HirStmtKind};

use crate::Checker;
use crate::holds::HoldState;
use crate::ownership::{LocalInfo, OwnershipState, SliceProvenance};
use crate::ty::Ty;

impl Checker<'_> {
    pub(crate) fn check_block(
        &mut self,
        block: &HirBlock,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let holds_snapshot = self.holds.clone();
        let ty = self.check_branch_block(block, expected, locals);
        self.holds = holds_snapshot;
        ty
    }

    /// Checks a block while leaving the active hold state at its exit for
    /// uniform-join analysis; callers restore the parent state as needed.
    pub(crate) fn check_branch_block(
        &mut self,
        block: &HirBlock,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let errdefer_snapshot = self.errdefer_consumed.clone();
        let defer_used_snapshot = self.defer_used.clone();
        let mut last = Ty::Void;
        let hir = self.hir;
        for stmt_id in &block.stmts {
            let Some(stmt) = hir.stmts.get(*stmt_id) else {
                continue;
            };
            last = self.check_stmt(stmt, expected.clone(), locals);
        }
        self.errdefer_consumed = errdefer_snapshot;
        self.defer_used = defer_used_snapshot;
        last
    }

    pub(crate) fn holds_at(&self) -> HoldState {
        self.holds.clone()
    }

    pub(crate) fn set_holds(&mut self, state: HoldState) {
        self.holds = state;
    }

    fn check_stmt(
        &mut self,
        stmt: &HirStmt,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        match &stmt.kind {
            HirStmtKind::Binding {
                is_mut,
                name,
                ty,
                init,
            } => {
                let declared = ty
                    .as_ref()
                    .map(|summary| self.ty_from_summary(Some(summary)));
                let init_ty = self.check_expr(*init, declared.clone(), locals);
                if let Some(declared) = declared.clone() {
                    self.require_type(init_ty.clone(), declared, *init);
                }
                if let Some(summary) = ty {
                    self.check_refined_value(summary, *init, stmt.span);
                }
                let explicit_move = matches!(
                    self.hir.exprs.get(*init).map(|expr| &expr.kind),
                    Some(HirExprKind::Move(_) | HirExprKind::Inout(_))
                );
                if !explicit_move
                    && self.is_move_only_ty(&init_ty)
                    && self.place_path(*init).is_some()
                {
                    self.error(
                        DiagCode::ImplicitCopyOfMoveOnly,
                        stmt.span,
                        "move-only value requires an explicit `move`",
                    );
                    self.move_root(*init, stmt.span, locals);
                }
                let binding_ty = declared.unwrap_or(init_ty);
                locals.insert(
                    *name,
                    LocalInfo {
                        ty: binding_ty,
                        mutable: *is_mut,
                        state: OwnershipState::Live,
                        provenance: self.expr_provenance(*init),
                        moved_fields: BTreeSet::new(),
                    },
                );
                Ty::Void
            }
            HirStmtKind::MetaConst { name, ty, value } => {
                let declared = self.ty_from_summary(Some(ty));
                let env = crate::const_eval::ConstEnv {
                    meta: &self.meta_values,
                    consts: &self.const_params,
                    interner: self.interner,
                    target: self.target,
                };
                match crate::const_eval::eval_const_expr(self.hir, *value, &env) {
                    Ok(crate::ty::ConstVal::Int(_)) if !declared.is_integer() => {
                        self.error(
                            DiagCode::TypeMismatch,
                            stmt.span,
                            "meta const value does not match its declared type",
                        );
                    }
                    Ok(crate::ty::ConstVal::Bool(_)) if declared != Ty::Bool => {
                        self.error(
                            DiagCode::TypeMismatch,
                            stmt.span,
                            "meta const value does not match its declared type",
                        );
                    }
                    Ok(crate::ty::ConstVal::Param(_)) => {
                        self.error(
                            DiagCode::NonConstantMetaExpr,
                            stmt.span,
                            "meta const cannot depend on a generic parameter",
                        );
                    }
                    Ok(evaluated) => {
                        self.meta_values.insert(*name, evaluated);
                        self.meta_types.insert(*name, declared);
                        self.check_refined_value(ty, *value, stmt.span);
                    }
                    Err(code) => {
                        self.error(
                            code,
                            stmt.span,
                            "meta const value must be a compile-time constant",
                        );
                    }
                }
                Ty::Void
            }
            HirStmtKind::Return { value } => {
                if self.defer_depth > 0 {
                    self.error(
                        DiagCode::ControlFlowEscapesDefer,
                        stmt.span,
                        "return is forbidden inside defer/errdefer",
                    );
                }
                match value {
                    Some(value) => {
                        self.check_held_escape(*value, stmt.span);
                        if let Some(path) = self.place_path(*value)
                            && self.this_projection_violation(&path)
                        {
                            self.error(
                                DiagCode::FieldProjectionViolation,
                                stmt.span,
                                "`this` must not be returned as a whole value inside an inout(...) method",
                            );
                        }
                        let actual = self.check_expr(*value, Some(self.return_ty.clone()), locals);
                        if let Some(SliceProvenance::Local(owners)) = self.expr_provenance(*value)
                            && !owners.is_empty()
                            && !matches!(self.return_ty, Ty::Array { .. })
                        {
                            self.error(
                                DiagCode::EscapingLocalSlice,
                                stmt.span,
                                "slice borrowing a local value cannot escape the function",
                            );
                        }
                        self.require_type(actual, self.return_ty.clone(), *value);
                        if let Some(path) = self.place_path(*value)
                            && path.segments.is_empty()
                            && let Some(local) = locals.get_mut(&path.root)
                            && self.is_move_only_ty(&local.ty)
                        {
                            local.state = OwnershipState::Moved(stmt.span);
                        }
                    }
                    None if self.return_ty != Ty::Void => {
                        self.error(
                            DiagCode::TypeMismatch,
                            stmt.span,
                            format!("expected return value of type `{}`", self.return_ty.name()),
                        );
                    }
                    None => {}
                }
                Ty::Never
            }
            HirStmtKind::Guard {
                cond,
                else_block,
                span: guard_span,
            } => {
                let cond_ty = self.check_expr(*cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        *guard_span,
                        "guard condition must be bool",
                    );
                }
                let mut else_locals = locals.clone();
                let else_ty = self.check_block(else_block, None, &mut else_locals);
                if else_ty != Ty::Never {
                    self.error(
                        DiagCode::GuardElseMustDiverge,
                        *guard_span,
                        "guard else block must diverge with return or throw",
                    );
                }
                if let Some((name, false)) = self.null_condition(*cond) {
                    Self::narrow_option_pointer_local(locals, name);
                }
                Ty::Void
            }
            HirStmtKind::GuardConst {
                name,
                value,
                else_block,
                span: guard_span,
            } => {
                let value_ty = self.check_expr(*value, None, locals);
                let inner = value_ty.option_inner().cloned();
                if inner.is_none() {
                    self.error(
                        DiagCode::ExpectedOptionalType,
                        *guard_span,
                        "'guard const' requires an optional value",
                    );
                }
                let mut else_locals = locals.clone();
                let else_ty = self.check_block(else_block, None, &mut else_locals);
                if else_ty != Ty::Never {
                    self.error(
                        DiagCode::GuardElseMustDiverge,
                        *guard_span,
                        "guard else block must diverge with return or throw",
                    );
                }
                if let Some(inner) = inner {
                    locals.insert(
                        *name,
                        LocalInfo {
                            ty: inner,
                            mutable: false,
                            state: OwnershipState::Live,
                            provenance: None,
                            moved_fields: BTreeSet::new(),
                        },
                    );
                }
                Ty::Void
            }
            HirStmtKind::Break { span } | HirStmtKind::Continue { span } => {
                if self.defer_depth > 0 {
                    self.error(
                        DiagCode::ControlFlowEscapesDefer,
                        *span,
                        "break and continue are forbidden inside defer/errdefer",
                    );
                } else if self.loop_depth == 0 {
                    self.error(
                        DiagCode::BreakOrContinueOutsideLoop,
                        *span,
                        "break and continue are only allowed inside a loop",
                    );
                }
                Ty::Never
            }
            HirStmtKind::Defer { kind, body, span } => {
                let mut defer_locals = locals.clone();
                let saved_refs = std::mem::take(&mut self.defer_referenced);
                self.defer_depth += 1;
                let _ = self.check_expr(*body, None, &mut defer_locals);
                self.defer_depth -= 1;
                let referenced = std::mem::replace(&mut self.defer_referenced, saved_refs);
                for name in &referenced {
                    if locals.get(name).is_some_and(|local| {
                        self.is_linear_ty(&local.ty) || self.is_move_only_ty(&local.ty)
                    }) {
                        self.defer_used.insert(*name);
                    }
                }
                for (name, local) in locals.iter() {
                    if !self.is_linear_ty(&local.ty) {
                        continue;
                    }
                    let consumed = defer_locals.get(name).is_some_and(|defer_local| {
                        matches!(defer_local.state, OwnershipState::Moved(_))
                    });
                    if !consumed {
                        continue;
                    }
                    if self.defer_consumed.contains(name) || self.errdefer_consumed.contains(name) {
                        self.error(
                            DiagCode::UseAfterMove,
                            *span,
                            format!(
                                "linear value `{}` already has a deferred cleanup",
                                self.resolve(*name)
                            ),
                        );
                        continue;
                    }
                    match kind {
                        DeferKind::Defer => self.defer_consumed.insert(*name),
                        DeferKind::Errdefer => self.errdefer_consumed.insert(*name),
                    };
                }
                Ty::Void
            }
            HirStmtKind::Hold {
                bindings,
                value,
                span,
            } => self.check_hold_stmt(bindings, *value, *span, locals),
            HirStmtKind::Release { names, span } => self.check_release_stmt(names, *span),
            HirStmtKind::Expr { expr } => self.check_expr(*expr, expected, locals),
        }
    }
}
