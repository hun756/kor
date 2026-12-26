//! Exhaustive switch checking: patterns, bindings, coverage, and linear symmetry.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, HirPattern, HirSwitchArm};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::Ty;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SwitchKey {
    Variant(SymId),
    Bool(bool),
    Int(i128),
}

/// One arm's state after its patterns have been validated.
struct ArmPlan {
    locals: BTreeMap<SymId, LocalInfo>,
    bindings: Vec<(SymId, Ty)>,
}

/// The result of validating every arm's patterns before any body runs.
struct PatternScan {
    plans: Vec<ArmPlan>,
    covered: BTreeSet<SwitchKey>,
    wildcard_at: Option<usize>,
}

/// How a variant pattern binds its payload fields.
struct VariantBindings<'a> {
    positional: Option<&'a [Option<SymId>]>,
    named_fields: &'a [(SymId, Option<SymId>)],
    has_rest: bool,
}

/// The mutable state threaded through a single pattern's validation.
struct PatternPass<'a> {
    scrutinee_ty: &'a Ty,
    explicit_move: bool,
    covered: &'a mut BTreeSet<SwitchKey>,
    arm_locals: &'a mut BTreeMap<SymId, LocalInfo>,
    bindings: &'a mut Vec<(SymId, Ty)>,
}

impl Checker<'_> {
    pub(crate) fn check_switch(
        &mut self,
        scrutinee: HirExprId,
        arms: &[HirSwitchArm],
        span: TextSpan,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let explicit_move = matches!(
            self.hir.exprs.get(scrutinee).map(|expr| &expr.kind),
            Some(HirExprKind::Move(_))
        );
        let scrutinee_ty = self.check_expr(scrutinee, None, locals);
        if scrutinee_ty == Ty::Error {
            for arm in arms {
                let _ = self.check_expr(arm.body, expected.clone(), locals);
            }
            return Ty::Error;
        }
        let scan = self.scan_switch_patterns(&scrutinee_ty, arms, explicit_move, &*locals);
        self.check_switch_coverage(&scrutinee_ty, &scan, span);
        self.check_switch_arms(arms, scan.plans, span, expected, locals)
    }

    /// Validates every arm's patterns, collecting coverage and per-arm locals.
    fn scan_switch_patterns(
        &mut self,
        scrutinee_ty: &Ty,
        arms: &[HirSwitchArm],
        explicit_move: bool,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> PatternScan {
        let mut covered = BTreeSet::new();
        let mut wildcard_at = None;
        let mut plans = Vec::with_capacity(arms.len());
        for (index, arm) in arms.iter().enumerate() {
            if wildcard_at.is_some() {
                self.error(
                    DiagCode::UnreachableSwitchArm,
                    arm.span,
                    "switch arm is unreachable after a wildcard arm",
                );
            }
            self.reject_payloads_in_multi_pattern_arm(arm);
            let mut arm_locals = locals.clone();
            let mut bindings = Vec::new();
            let mut has_wildcard = false;
            for pattern in &arm.patterns {
                let mut pass = PatternPass {
                    scrutinee_ty,
                    explicit_move,
                    covered: &mut covered,
                    arm_locals: &mut arm_locals,
                    bindings: &mut bindings,
                };
                has_wildcard |= self.scan_pattern(&mut pass, pattern, arm.span);
            }
            plans.push(ArmPlan {
                locals: arm_locals,
                bindings,
            });
            if has_wildcard && wildcard_at.is_none() {
                wildcard_at = Some(index);
            }
        }
        PatternScan {
            plans,
            covered,
            wildcard_at,
        }
    }

    fn reject_payloads_in_multi_pattern_arm(&mut self, arm: &HirSwitchArm) {
        if arm.patterns.len() > 1
            && arm.patterns.iter().any(|pattern| {
                matches!(
                    pattern,
                    HirPattern::Variant {
                        bindings,
                        named_fields,
                        ..
                    } if !bindings.is_empty() || !named_fields.is_empty()
                )
            })
        {
            self.error(
                DiagCode::TypeMismatch,
                arm.span,
                "multi-pattern switch arms cannot bind payloads",
            );
        }
    }

    /// Validates one pattern; returns whether it is the arm's wildcard.
    fn scan_pattern(
        &mut self,
        pass: &mut PatternPass<'_>,
        pattern: &HirPattern,
        span: TextSpan,
    ) -> bool {
        match pattern {
            HirPattern::Wildcard(_) => true,
            HirPattern::IntLit(value, _) => {
                if pass.scrutinee_ty.is_integer() {
                    if !pass.covered.insert(SwitchKey::Int(*value)) {
                        self.error(
                            DiagCode::UnreachableSwitchArm,
                            span,
                            "switch arm repeats an already covered integer pattern",
                        );
                    }
                } else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "integer pattern requires an integer scrutinee",
                    );
                }
                false
            }
            HirPattern::ByteLit(value, _) => {
                if *pass.scrutinee_ty == Ty::U8 {
                    if !pass.covered.insert(SwitchKey::Int(i128::from(*value))) {
                        self.error(
                            DiagCode::UnreachableSwitchArm,
                            span,
                            "switch arm repeats an already covered byte pattern",
                        );
                    }
                } else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "byte pattern requires a u8 scrutinee",
                    );
                }
                false
            }
            HirPattern::BoolLit(value, _) => {
                if *pass.scrutinee_ty == Ty::Bool {
                    if !pass.covered.insert(SwitchKey::Bool(*value)) {
                        self.error(
                            DiagCode::UnreachableSwitchArm,
                            span,
                            "switch arm repeats an already covered bool pattern",
                        );
                    }
                } else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "bool pattern requires a bool scrutinee",
                    );
                }
                false
            }
            HirPattern::StrLit(_, _) => {
                if !matches!(pass.scrutinee_ty, Ty::Slice { elem, .. } if **elem == Ty::U8) {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "string pattern requires a u8 slice scrutinee",
                    );
                }
                false
            }
            HirPattern::Range {
                start,
                end,
                inclusive,
                is_byte,
                ..
            } => {
                self.scan_range_pattern(pass, *start, *end, *inclusive, *is_byte, span);
                false
            }
            HirPattern::Variant {
                enum_name,
                variant,
                bindings: pattern_bindings,
                named_fields,
                has_rest,
                ..
            } => {
                if let Some(enum_name) = enum_name
                    && !matches!(pass.scrutinee_ty, Ty::Enum(id) if self
                        .enums
                        .get(*id)
                        .is_some_and(|info| info.name == *enum_name))
                {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "pattern enum does not match the scrutinee",
                    );
                } else {
                    let bound = self.check_variant_pattern(
                        pass,
                        *enum_name,
                        *variant,
                        &VariantBindings {
                            positional: Some(pattern_bindings.as_slice()),
                            named_fields,
                            has_rest: *has_rest,
                        },
                        span,
                    );
                    *pass.bindings = bound;
                }
                false
            }
            HirPattern::Ident(name, _) => {
                let bound = self.check_variant_pattern(
                    pass,
                    None,
                    *name,
                    &VariantBindings {
                        positional: Some(&[]),
                        named_fields: &[],
                        has_rest: false,
                    },
                    span,
                );
                *pass.bindings = bound;
                false
            }
        }
    }

    fn scan_range_pattern(
        &mut self,
        pass: &mut PatternPass<'_>,
        start: i128,
        end: i128,
        inclusive: bool,
        is_byte: bool,
        span: TextSpan,
    ) {
        if !pass.scrutinee_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "range pattern requires an integer scrutinee",
            );
        } else if is_byte && *pass.scrutinee_ty != Ty::U8 {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "byte range pattern requires a u8 scrutinee",
            );
        }
        let empty = if inclusive { start > end } else { start >= end };
        if empty {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "range pattern is empty or inverted",
            );
        }
    }

    /// Reports the scrutinee's own type and whether the arms cover it.
    fn check_switch_coverage(&mut self, scrutinee_ty: &Ty, scan: &PatternScan, span: TextSpan) {
        let wildcard_at = scan.wildcard_at;
        let covered = &scan.covered;
        match scrutinee_ty {
            Ty::Enum(id) => {
                if wildcard_at.is_none() {
                    let variants = self
                        .enums
                        .get(*id)
                        .map(|info| info.variants.clone())
                        .unwrap_or_default();
                    let missing = variants
                        .iter()
                        .filter(|variant| !covered.contains(&SwitchKey::Variant(variant.name)))
                        .map(|variant| self.resolve(variant.name))
                        .collect::<Vec<_>>();
                    if !missing.is_empty() {
                        self.error(
                            DiagCode::NonExhaustiveSwitch,
                            span,
                            format!("switch is missing variants: {}", missing.join(", ")),
                        );
                    }
                }
            }
            Ty::Bool => {
                if wildcard_at.is_none()
                    && (!covered.contains(&SwitchKey::Bool(true))
                        || !covered.contains(&SwitchKey::Bool(false)))
                {
                    self.error(
                        DiagCode::NonExhaustiveSwitch,
                        span,
                        "bool switch must cover both true and false",
                    );
                }
            }
            Ty::Error => {}
            Ty::Slice { elem, .. } => {
                if **elem != Ty::U8 {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "switch requires an enum, bool, integer or u8 slice scrutinee",
                    );
                } else if wildcard_at.is_none() {
                    self.error(
                        DiagCode::NonExhaustiveSwitch,
                        span,
                        "string switch requires a wildcard arm",
                    );
                }
            }
            other if other.is_integer() => {
                if wildcard_at.is_none() {
                    self.error(
                        DiagCode::NonExhaustiveSwitch,
                        span,
                        "integer switch requires a wildcard arm",
                    );
                }
            }
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "switch requires an enum, bool or integer scrutinee",
                );
            }
        }
    }

    /// Checks every arm body, unifies their types, and merges linear ownership.
    ///
    /// The caller's expected type reaches each arm body so that bare integer
    /// literals adopt it instead of falling back to the default `i32`.
    fn check_switch_arms(
        &mut self,
        arms: &[HirSwitchArm],
        plans: Vec<ArmPlan>,
        span: TextSpan,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let mut common: Option<Ty> = None;
        let mut first_states: Option<BTreeMap<SymId, LocalInfo>> = None;
        let mut common_moves: Option<BTreeMap<SymId, BTreeSet<SymId>>> = None;
        let mut symmetry_reported = BTreeSet::new();
        let parent_holds = self.holds_at();
        let mut hold_branches = Vec::new();
        for (arm, plan) in arms.iter().zip(plans) {
            let mut arm_locals = plan.locals;
            self.set_holds(parent_holds.clone());
            let arm_ty = self.check_expr(arm.body, expected.clone(), &mut arm_locals);
            hold_branches.push((arm_ty.clone(), self.holds_at()));
            self.check_linear_payloads(&plan.bindings, &arm_locals, arm.span);
            common = Some(match common {
                None => arm_ty.clone(),
                Some(previous) => self.unify_branches(previous, arm_ty.clone(), arm.span),
            });
            if arm_ty == Ty::Never {
                continue;
            }
            // A field only counts as moved once every arm moved it, mirroring
            // the branch rule in `merge_linear_branches`.
            common_moves = Some(match common_moves {
                None => arm_locals
                    .iter()
                    .map(|(name, local)| (*name, local.moved_fields.clone()))
                    .collect(),
                Some(previous) => previous
                    .into_iter()
                    .filter_map(|(name, moved)| {
                        arm_locals.get(&name).map(|local| {
                            (
                                name,
                                moved.intersection(&local.moved_fields).copied().collect(),
                            )
                        })
                    })
                    .collect(),
            });
            if first_states.is_none() {
                first_states = Some(arm_locals);
                continue;
            }
            if let Some(first) = &first_states {
                self.compare_linear_symmetry(
                    locals,
                    &arm_locals,
                    first,
                    &mut symmetry_reported,
                    arm.span,
                );
            }
        }
        self.join_hold_branches(&hold_branches, span);
        if let Some(first) = &first_states {
            self.propagate_linear_moves(locals, first, span);
        }
        if let Some(moves) = &common_moves {
            for (name, local) in locals.iter_mut() {
                if let Some(moved) = moves.get(name) {
                    local.moved_fields.clone_from(moved);
                }
            }
        }
        common.unwrap_or(Ty::Void)
    }

    /// Reports linear payload bindings that the arm body never consumed.
    fn check_linear_payloads(
        &mut self,
        bindings: &[(SymId, Ty)],
        arm_locals: &BTreeMap<SymId, LocalInfo>,
        span: TextSpan,
    ) {
        for (name, ty) in bindings {
            let live = matches!(
                arm_locals.get(name).map(|local| local.state),
                Some(OwnershipState::Live)
            );
            if live && self.is_linear_ty(ty) {
                self.error(
                    DiagCode::UnconsumedLinearResource,
                    span,
                    format!(
                        "linear payload `{}` is not consumed in this switch arm",
                        self.resolve(*name)
                    ),
                );
            }
        }
    }

    /// Reports linear locals whose consumption differs between two arms.
    fn compare_linear_symmetry(
        &mut self,
        parent: &BTreeMap<SymId, LocalInfo>,
        arm_locals: &BTreeMap<SymId, LocalInfo>,
        first: &BTreeMap<SymId, LocalInfo>,
        reported: &mut BTreeSet<SymId>,
        span: TextSpan,
    ) {
        let linear_names = parent
            .iter()
            .filter(|(_, local)| self.is_linear_ty(&local.ty))
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        for name in linear_names {
            let first_moved = matches!(
                first.get(&name).map(|local| local.state),
                Some(OwnershipState::Moved(_))
            );
            let arm_moved = matches!(
                arm_locals.get(&name).map(|local| local.state),
                Some(OwnershipState::Moved(_))
            );
            if first_moved != arm_moved && reported.insert(name) {
                self.error(
                    DiagCode::AsymmetricLinearBranch,
                    span,
                    format!(
                        "linear value `{}` is consumed in only some switch arms",
                        self.resolve(name)
                    ),
                );
            }
        }
    }

    /// Marks a linear local moved when every comparable arm moved it.
    fn propagate_linear_moves(
        &self,
        locals: &mut BTreeMap<SymId, LocalInfo>,
        first: &BTreeMap<SymId, LocalInfo>,
        span: TextSpan,
    ) {
        let linear_names = locals
            .iter()
            .filter(|(_, local)| self.is_linear_ty(&local.ty))
            .map(|(name, _)| *name)
            .collect::<Vec<_>>();
        for name in linear_names {
            if matches!(
                first.get(&name).map(|local| local.state),
                Some(OwnershipState::Moved(_))
            ) && let Some(local) = locals.get_mut(&name)
            {
                local.state = OwnershipState::Moved(span);
            }
        }
    }

    /// Validates one variant pattern and binds its payload fields.
    fn check_variant_pattern(
        &mut self,
        pass: &mut PatternPass<'_>,
        enum_name: Option<SymId>,
        variant: SymId,
        bindings: &VariantBindings<'_>,
        span: TextSpan,
    ) -> Vec<(SymId, Ty)> {
        let pattern_bindings = bindings.positional;
        let named_fields = bindings.named_fields;
        let has_rest = bindings.has_rest;
        let Ty::Enum(id) = pass.scrutinee_ty else {
            if *pass.scrutinee_ty != Ty::Error {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "variant pattern requires an enum scrutinee",
                );
            }
            return Vec::new();
        };
        let Some(info) = self.enums.get(*id).cloned() else {
            return Vec::new();
        };
        let Some((_, variant_info)) = info
            .variant(variant)
            .map(|(index, variant)| (index, variant.clone()))
        else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!(
                    "enum `{}` has no variant `{}`",
                    enum_name.map_or_else(|| self.resolve(info.name), |name| self.resolve(name)),
                    self.resolve(variant)
                ),
            );
            return Vec::new();
        };
        if !pass.covered.insert(SwitchKey::Variant(variant)) {
            self.error(
                DiagCode::UnreachableSwitchArm,
                span,
                "switch arm repeats an already covered variant",
            );
        }
        let arity = variant_info.fields.len();
        let explicit_move = pass.explicit_move;
        if !named_fields.is_empty() || has_rest {
            let mut bound = Vec::new();
            let mut covered = BTreeSet::new();
            for (field_name, binding) in named_fields {
                let Some(index) = variant_info.field_index(*field_name) else {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!(
                            "variant `{}` has no field `{}`",
                            self.resolve(variant),
                            self.resolve(*field_name)
                        ),
                    );
                    continue;
                };
                if !covered.insert(index) {
                    self.error(
                        DiagCode::PatternArityMismatch,
                        span,
                        format!(
                            "variant field `{}` is bound more than once",
                            self.resolve(*field_name)
                        ),
                    );
                    continue;
                }
                let field_ty = variant_info.fields[index].clone();
                match binding {
                    Some(name) => {
                        if !explicit_move && self.is_move_only_ty(&field_ty) {
                            self.error(
                                DiagCode::ImplicitCopyOfMoveOnly,
                                span,
                                "switching without `move` would copy a move-only payload",
                            );
                        }
                        pass.arm_locals.insert(
                            *name,
                            LocalInfo {
                                ty: field_ty.clone(),
                                mutable: false,
                                state: OwnershipState::Live,
                                provenance: None,
                                moved_fields: BTreeSet::new(),
                            },
                        );
                        bound.push((*name, field_ty));
                    }
                    None => {
                        if self.is_linear_ty(&field_ty) {
                            self.error(
                                DiagCode::UnconsumedLinearResource,
                                span,
                                format!(
                                    "linear payload field {} of `{}` is discarded",
                                    index,
                                    self.resolve(variant)
                                ),
                            );
                        }
                    }
                }
            }
            if !has_rest && covered.len() != arity {
                self.error(
                    DiagCode::PatternArityMismatch,
                    span,
                    format!(
                        "variant `{}` expects {} field(s), found {}",
                        self.resolve(variant),
                        arity,
                        covered.len()
                    ),
                );
            } else if has_rest {
                for (index, field_ty) in variant_info.fields.iter().enumerate() {
                    if !covered.contains(&index) && self.is_linear_ty(field_ty) {
                        self.error(
                            DiagCode::UnconsumedLinearResource,
                            span,
                            format!(
                                "linear payload field {} of `{}` is discarded",
                                index,
                                self.resolve(variant)
                            ),
                        );
                    }
                }
            }
            return bound;
        }
        let binding_count = pattern_bindings.map(<[Option<SymId>]>::len);
        let arity_ok = match binding_count {
            Some(count) => count == arity,
            None => arity == 0,
        };
        if !arity_ok {
            self.error(
                DiagCode::PatternArityMismatch,
                span,
                format!(
                    "variant `{}` expects {} binding(s), found {}",
                    self.resolve(variant),
                    arity,
                    binding_count.unwrap_or(0)
                ),
            );
        }
        let mut bound = Vec::new();
        for (index, field_ty) in variant_info.fields.iter().enumerate() {
            let binding = pattern_bindings
                .and_then(|bindings| bindings.get(index))
                .copied()
                .flatten();
            match binding {
                Some(name) => {
                    if !explicit_move && self.is_move_only_ty(field_ty) {
                        self.error(
                            DiagCode::ImplicitCopyOfMoveOnly,
                            span,
                            "switching without `move` would copy a move-only payload",
                        );
                    }
                    pass.arm_locals.insert(
                        name,
                        LocalInfo {
                            ty: field_ty.clone(),
                            mutable: false,
                            state: OwnershipState::Live,
                            provenance: None,
                            moved_fields: BTreeSet::new(),
                        },
                    );
                    bound.push((name, field_ty.clone()));
                }
                None => {
                    if self.is_linear_ty(field_ty) {
                        self.error(
                            DiagCode::UnconsumedLinearResource,
                            span,
                            format!(
                                "linear payload field {} of `{}` is discarded",
                                index,
                                self.resolve(variant)
                            ),
                        );
                    }
                }
            }
        }
        bound
    }
}
