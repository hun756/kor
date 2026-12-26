//! RFC-0017 Phase 3 realm-narrowing leases (`hold` / `release`).
//!
//! Active holds form a strict LIFO stack. The effective realm at any program
//! point is `BaseRealm ∩ ⋂ HeldRealm(h)` over active holds; no hold can ever
//! widen the allowance. Branches carry their own hold stacks and must agree on
//! the active hold set at a join unless they diverge.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, HoldBinding, HoldBindingMode};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::realms::EffectMask;
use crate::ty::Ty;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveHold {
    pub(crate) id: u32,
    pub(crate) names: Vec<SymId>,
    pub(crate) realm: Option<(SymId, EffectMask)>,
    pub(crate) span: TextSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct HoldState {
    pub(crate) stack: Vec<ActiveHold>,
    /// Active held binding name -> owning hold id.
    pub(crate) bindings: BTreeMap<SymId, u32>,
    /// Names whose hold was explicitly released (use after release is E0365).
    pub(crate) released: BTreeMap<SymId, TextSpan>,
}

impl Checker<'_> {
    /// Effective realm at the current program point: base ceiling intersected
    /// with every active hold's `held { realm R }` ceiling.
    pub(crate) fn effective_realm(&self) -> Option<(String, EffectMask)> {
        let (mut names, mut mask) = match self.realm_mask {
            Some((realm, base)) => (vec![self.resolve(realm)], base),
            None => (Vec::new(), EffectMask::ALL),
        };
        for hold in &self.holds.stack {
            if let Some((realm, held)) = hold.realm {
                names.push(self.resolve(realm));
                mask = mask.intersect(held);
            }
        }
        if names.is_empty() {
            None
        } else {
            Some((names.join(" & "), mask))
        }
    }

    pub(crate) fn check_hold_stmt(
        &mut self,
        bindings: &[HoldBinding],
        value: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        // E0317 (reused E0101): only a single direct call, optionally wrapped
        // in `try`, can originate a lease. Conditional/multi-source origins
        // would require a hidden discriminant.
        let mut origin = self.hir.exprs.get(value).map(|expr| &expr.kind);
        if let Some(HirExprKind::Try(inner)) = origin {
            origin = self.hir.exprs.get(*inner).map(|expr| &expr.kind);
        }
        let callee = match origin {
            Some(HirExprKind::Call { callee, .. }) => Some(*callee),
            Some(HirExprKind::MethodCall { method, .. }) => Some(*method),
            _ => None,
        };
        if callee.is_none() {
            self.error(
                DiagCode::UnexpectedToken,
                span,
                "hold RHS must be a single direct yield call (optional `try`)",
            );
        }
        let value_ty = self.check_expr(value, None, locals);
        if bindings.is_empty() {
            self.error(
                DiagCode::UnexpectedToken,
                span,
                "hold requires at least one binding",
            );
            return Ty::Void;
        }
        let held = callee
            .and_then(|name| self.held_realms.get(&name).copied())
            .map(|realm| match self.realms.get(&realm).copied() {
                Some(mask) => (realm, mask),
                None => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("unknown held realm `{}`", self.resolve(realm)),
                    );
                    (realm, EffectMask::EMPTY)
                }
            });
        let id = self.next_hold_id;
        self.next_hold_id = self.next_hold_id.saturating_add(1);
        let names = bindings.iter().map(|binding| binding.name).collect();
        self.holds.stack.push(ActiveHold {
            id,
            names,
            realm: held,
            span,
        });
        let tuple_elems = match &value_ty {
            Ty::Tuple(elems) if bindings.len() == elems.len() => Some(elems.clone()),
            _ => None,
        };
        for (index, binding) in bindings.iter().enumerate() {
            let ty = if bindings.len() == 1 {
                value_ty.clone()
            } else {
                tuple_elems
                    .as_ref()
                    .and_then(|elems| elems.get(index))
                    .cloned()
                    .unwrap_or(Ty::Error)
            };
            self.holds.bindings.insert(binding.name, id);
            self.holds.released.remove(&binding.name);
            locals.insert(
                binding.name,
                LocalInfo {
                    ty,
                    mutable: binding.mode != HoldBindingMode::In,
                    state: OwnershipState::Live,
                    provenance: None,
                    moved_fields: BTreeSet::new(),
                },
            );
        }
        Ty::Void
    }

    pub(crate) fn check_release_stmt(&mut self, names: &[SymId], span: TextSpan) -> Ty {
        if names.is_empty() {
            self.error(
                DiagCode::UnexpectedToken,
                span,
                "release requires at least one held binding",
            );
            return Ty::Void;
        }
        let mut valid = true;
        for name in names {
            match self.holds.bindings.get(name).copied() {
                Some(id) if self.holds.stack.last().is_some_and(|hold| hold.id == id) => {}
                Some(_) => {
                    self.error(
                        DiagCode::LockRankOrderViolation,
                        span,
                        format!(
                            "hold release must be LIFO: `{}` is not the innermost active hold",
                            self.resolve(*name)
                        ),
                    );
                    valid = false;
                }
                None if self.holds.released.contains_key(name) => {
                    self.error(
                        DiagCode::UseAfterMove,
                        span,
                        format!(
                            "held binding `{}` was already released",
                            self.resolve(*name)
                        ),
                    );
                    valid = false;
                }
                None => {
                    self.error(
                        DiagCode::UseAfterMove,
                        span,
                        format!("`{}` is not an active held binding", self.resolve(*name)),
                    );
                    valid = false;
                }
            }
        }
        if !valid {
            return Ty::Void;
        }
        let Some(top) = self.holds.stack.last().cloned() else {
            return Ty::Void;
        };
        if names != top.names.as_slice() {
            self.error(
                DiagCode::LockRankOrderViolation,
                span,
                "release bindings must match the active hold pattern in order",
            );
            return Ty::Void;
        }
        self.holds.stack.pop();
        for name in &top.names {
            self.holds.bindings.remove(name);
            self.holds.released.insert(*name, span);
        }
        Ty::Void
    }

    /// E0365 (reused for `hold` escape / post-release use): a released held
    /// binding dies at the release point in the CFG.
    pub(crate) fn check_released_hold_use(&mut self, name: SymId, span: TextSpan) {
        if let Some(released) = self.holds.released.get(&name).copied() {
            self.error(
                DiagCode::RegionEscapeViolation,
                span,
                format!(
                    "released held binding `{}` cannot be used (released at byte {})",
                    self.resolve(name),
                    released.start
                ),
            );
        }
    }

    /// Rejects returning or storing an active held binding outside its lease.
    pub(crate) fn check_held_escape(&mut self, expr: HirExprId, span: TextSpan) {
        let mut locals = Vec::new();
        self.collect_held_refs(expr, &mut locals);
        for name in locals {
            if self.holds.bindings.contains_key(&name) {
                self.error(
                    DiagCode::RegionEscapeViolation,
                    span,
                    format!(
                        "held binding `{}` cannot escape its lease scope",
                        self.resolve(name)
                    ),
                );
            }
        }
    }

    fn collect_held_refs(&self, expr: HirExprId, out: &mut Vec<SymId>) {
        let Some(node) = self.hir.exprs.get(expr) else {
            return;
        };
        match &node.kind {
            HirExprKind::LocalRef(name) => out.push(*name),
            HirExprKind::Unary { operand, .. }
            | HirExprKind::Try(operand)
            | HirExprKind::Move(operand)
            | HirExprKind::Inout(operand)
            | HirExprKind::Deref(operand)
            | HirExprKind::Throw(operand)
            | HirExprKind::ArrayRepeat { value: operand, .. } => {
                self.collect_held_refs(*operand, out)
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            }
            | HirExprKind::Range {
                start: lhs,
                end: rhs,
                ..
            }
            | HirExprKind::Coalesce { lhs, rhs }
            | HirExprKind::Catch {
                expr: lhs,
                fallback: rhs,
            } => {
                self.collect_held_refs(*lhs, out);
                self.collect_held_refs(*rhs, out);
            }
            HirExprKind::Call { args, .. } => {
                for arg in args {
                    self.collect_held_refs(*arg, out);
                }
            }
            HirExprKind::MethodCall { receiver, args, .. } => {
                self.collect_held_refs(*receiver, out);
                for arg in args {
                    self.collect_held_refs(*arg, out);
                }
            }
            HirExprKind::SubSlice { base, .. }
            | HirExprKind::TypeInst { base, .. }
            | HirExprKind::FieldAccess { base, .. }
            | HirExprKind::TupleField { base, .. } => self.collect_held_refs(*base, out),
            HirExprKind::Tuple(elems) | HirExprKind::ArrayLit(elems) => {
                for elem in elems {
                    self.collect_held_refs(*elem, out);
                }
            }
            HirExprKind::StructLit { fields, .. } => {
                for (_, field) in fields {
                    self.collect_held_refs(*field, out);
                }
            }
            HirExprKind::Block(block) | HirExprKind::RawBlock(block) => {
                if let Some(stmt) = block.stmts.last().and_then(|id| self.hir.stmts.get(*id))
                    && let kor_hir::HirStmtKind::Expr { expr } = stmt.kind
                {
                    self.collect_held_refs(expr, out);
                }
            }
            HirExprKind::If {
                then_block,
                else_branch,
                ..
            }
            | HirExprKind::IfConst {
                then_block,
                else_branch,
                ..
            } => {
                if let Some(stmt) = then_block
                    .stmts
                    .last()
                    .and_then(|id| self.hir.stmts.get(*id))
                    && let kor_hir::HirStmtKind::Expr { expr } = stmt.kind
                {
                    self.collect_held_refs(expr, out);
                }
                match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        if let Some(stmt) =
                            block.stmts.last().and_then(|id| self.hir.stmts.get(*id))
                            && let kor_hir::HirStmtKind::Expr { expr } = stmt.kind
                        {
                            self.collect_held_refs(expr, out);
                        }
                    }
                    Some(kor_hir::HirElse::If(expr)) => self.collect_held_refs(*expr, out),
                    None => {}
                }
            }
            HirExprKind::Switch { arms, .. } => {
                for arm in arms {
                    self.collect_held_refs(arm.body, out);
                }
            }
            _ => {}
        }
    }

    /// Uniform-join CFG check (E0304): branches that reach the same join must
    /// have identical active hold sets. Diverging branches (return/throw) do
    /// not constrain the join.
    pub(crate) fn join_hold_branches(&mut self, branches: &[(Ty, HoldState)], span: TextSpan) {
        let live = branches
            .iter()
            .filter(|(ty, _)| *ty != Ty::Never)
            .collect::<Vec<_>>();
        let Some((_, first)) = live.first() else {
            return;
        };
        if live.len() == 1 {
            self.holds = (*first).clone();
            return;
        }
        let mut differing = BTreeSet::new();
        for (_, state) in &live {
            if state.stack == first.stack {
                continue;
            }
            for name in state.bindings.keys().chain(first.bindings.keys()) {
                if state.bindings.get(name) != first.bindings.get(name) {
                    differing.insert(*name);
                }
            }
            if differing.is_empty() {
                differing.extend(
                    state
                        .stack
                        .iter()
                        .flat_map(|hold| hold.names.iter().copied()),
                );
                differing.extend(
                    first
                        .stack
                        .iter()
                        .flat_map(|hold| hold.names.iter().copied()),
                );
            }
        }
        if !differing.is_empty() {
            let names = differing
                .iter()
                .map(|name| self.resolve(*name))
                .collect::<Vec<_>>()
                .join(", ");
            self.error(
                DiagCode::AsymmetricLinearBranch,
                span,
                format!("asymmetric hold release across join for `{names}`"),
            );
            return;
        }
        self.holds.stack.clone_from(&first.stack);
        self.holds.bindings.clone_from(&first.bindings);
        let mut released = BTreeMap::new();
        for (_, state) in &live {
            released.extend(state.released.clone());
        }
        self.holds.released = released;
    }
}
