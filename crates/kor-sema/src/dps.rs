//! RFC-0016 Phase 1.5 destination-passing operator checks.

use std::collections::BTreeSet;

use kor_base::SymId;
use kor_diag::DiagCode;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, HirFunc, HirStmtId, HirStmtKind};

use crate::{Checker, ty::Ty};

#[derive(Clone, Default)]
struct InitState {
    /// The whole `dst` value was assigned (a direct `dst = ...`).
    whole: bool,
    /// Fields of `dst` assigned so far on this path.
    fields: BTreeSet<SymId>,
}

impl InitState {
    fn cover(&self, required: &Option<BTreeSet<SymId>>) -> BTreeSet<SymId> {
        if self.whole {
            required.clone().unwrap_or_default()
        } else {
            self.fields.clone()
        }
    }

    fn is_complete(&self, required: &Option<BTreeSet<SymId>>) -> bool {
        match required {
            Some(fields) => self.whole || fields.is_subset(&self.fields),
            None => self.whole,
        }
    }

    fn intersect(self, other: Self, required: &Option<BTreeSet<SymId>>) -> Self {
        Self {
            whole: self.whole && other.whole,
            fields: self
                .cover(required)
                .intersection(&other.cover(required))
                .copied()
                .collect(),
        }
    }
}

pub(super) fn check_definite_init(checker: &mut Checker<'_>, function: &HirFunc, out_ty: &Ty) {
    let Some((dst, _)) = function.dps_dest else {
        return;
    };
    let Some(required) = required_fields(checker, out_ty) else {
        return;
    };
    let state = walk_stmts(
        checker,
        &function.body.stmts,
        dst,
        &required,
        InitState::default(),
    );
    if !state.is_complete(&required) {
        checker.error(
            DiagCode::TypeMismatch,
            function.span,
            format!(
                "DPS destination `{}` is not definitely initialized on all exit paths",
                checker.resolve(dst)
            ),
        );
    }
}

fn required_fields(checker: &Checker<'_>, ty: &Ty) -> Option<Option<BTreeSet<SymId>>> {
    let Ty::Aggregate(id) = ty else {
        return Some(None);
    };
    let info = checker.types.get(*id)?;
    if matches!(
        info.kind,
        kor_hir::TypeDeclKind::Struct | kor_hir::TypeDeclKind::Distinct
    ) {
        return Some(Some(info.fields.iter().map(|(name, _)| *name).collect()));
    }
    Some(None)
}

fn dst_ref(checker: &Checker<'_>, expr: HirExprId, dst: SymId) -> bool {
    match checker.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::LocalRef(name)) => *name == dst,
        Some(HirExprKind::Inout(inner) | HirExprKind::Move(inner)) => dst_ref(checker, *inner, dst),
        _ => false,
    }
}

fn dst_field(checker: &Checker<'_>, expr: HirExprId, dst: SymId) -> Option<SymId> {
    match checker.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::FieldAccess { base, field }) if dst_ref(checker, *base, dst) => {
            Some(*field)
        }
        Some(HirExprKind::Inout(inner) | HirExprKind::Move(inner)) => {
            dst_field(checker, *inner, dst)
        }
        _ => None,
    }
}

fn note_assignment(
    checker: &mut Checker<'_>,
    expr: HirExprId,
    dst: SymId,
    required: &Option<BTreeSet<SymId>>,
    state: InitState,
) -> InitState {
    let Some(node) = checker.hir.exprs.get(expr).cloned() else {
        return state;
    };
    match &node.kind {
        HirExprKind::Binary {
            op: BinaryOp::Assign,
            lhs,
            ..
        } => {
            let mut state = state;
            if dst_ref(checker, *lhs, dst) {
                state.whole = true;
                if let Some(fields) = required {
                    state.fields = fields.clone();
                }
            } else if let Some(field) = dst_field(checker, *lhs, dst) {
                state.fields.insert(field);
            }
            state
        }
        HirExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            let then_state = walk_stmts(checker, &then_block.stmts, dst, required, state.clone());
            let else_state = match else_branch {
                Some(kor_hir::HirElse::Block(block)) => {
                    walk_stmts(checker, &block.stmts, dst, required, state.clone())
                }
                Some(kor_hir::HirElse::If(else_expr)) => {
                    note_assignment(checker, *else_expr, dst, required, state)
                }
                None => InitState::default(),
            };
            if !then_state.is_complete(required) || !else_state.is_complete(required) {
                checker.error(
                    DiagCode::TypeMismatch,
                    node.span,
                    format!(
                        "DPS destination `{}` is not definitely initialized on all exit paths",
                        checker.resolve(dst)
                    ),
                );
            }
            then_state.intersect(else_state, required)
        }
        _ => state,
    }
}

fn walk_stmts(
    checker: &mut Checker<'_>,
    stmts: &[HirStmtId],
    dst: SymId,
    required: &Option<BTreeSet<SymId>>,
    mut state: InitState,
) -> InitState {
    for stmt_id in stmts {
        let Some(stmt) = checker.hir.stmts.get(*stmt_id).cloned() else {
            continue;
        };
        match stmt.kind {
            HirStmtKind::Expr { expr } => {
                state = note_assignment(checker, expr, dst, required, state);
            }
            HirStmtKind::Return { .. } => {
                if !state.is_complete(required) {
                    checker.error(
                        DiagCode::TypeMismatch,
                        stmt.span,
                        format!(
                            "DPS destination `{}` is not definitely initialized before return",
                            checker.resolve(dst)
                        ),
                    );
                }
                state = InitState {
                    whole: true,
                    fields: required.clone().unwrap_or_default(),
                };
            }
            _ => {}
        }
    }
    state
}
