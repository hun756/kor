//! Exhaustive switch checking: patterns, bindings, coverage, and linear symmetry.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, HirSwitchArm, HirSwitchPattern};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::Ty;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SwitchKey {
    Variant(SymId),
    Bool(bool),
    Int(i128),
}

struct ArmPlan {
    locals: BTreeMap<SymId, LocalInfo>,
    bindings: Vec<(SymId, Ty)>,
}

impl Checker<'_> {
    pub(crate) fn check_switch(
        &mut self,
        scrutinee: HirExprId,
        arms: &[HirSwitchArm],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let explicit_move = matches!(
            self.hir.exprs.get(scrutinee).map(|expr| &expr.kind),
            Some(HirExprKind::Move(_))
        );
        let scrutinee_ty = self.check_expr(scrutinee, None, locals);
        if scrutinee_ty == Ty::Error {
            for arm in arms {
                let _ = self.check_expr(arm.body, None, locals);
            }
            return Ty::Error;
        }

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
            let mut arm_locals = locals.clone();
            let mut bindings = Vec::new();
            match &arm.pattern {
                HirSwitchPattern::Wildcard => {
                    if wildcard_at.is_none() {
                        wildcard_at = Some(index);
                    }
                }
                HirSwitchPattern::DotVariant {
                    variant,
                    bindings: pattern_bindings,
                } => {
                    bindings = self.check_variant_pattern(
                        &scrutinee_ty,
                        None,
                        *variant,
                        pattern_bindings.as_deref(),
                        arm.span,
                        explicit_move,
                        &mut covered,
                        &mut arm_locals,
                    );
                }
                HirSwitchPattern::EnumVariant {
                    enum_name,
                    variant,
                    bindings: pattern_bindings,
                } => match &scrutinee_ty {
                    Ty::Enum(id) => {
                        let matches_enum = self
                            .enums
                            .get(*id)
                            .is_some_and(|info| info.name == *enum_name);
                        if matches_enum {
                            bindings = self.check_variant_pattern(
                                &scrutinee_ty,
                                Some(*enum_name),
                                *variant,
                                pattern_bindings.as_deref(),
                                arm.span,
                                explicit_move,
                                &mut covered,
                                &mut arm_locals,
                            );
                        } else {
                            self.error(
                                DiagCode::TypeMismatch,
                                arm.span,
                                "pattern enum does not match the scrutinee",
                            );
                        }
                    }
                    _ => self.error(
                        DiagCode::TypeMismatch,
                        arm.span,
                        "enum pattern requires an enum scrutinee",
                    ),
                },
                HirSwitchPattern::BoolLit(value) => {
                    if scrutinee_ty == Ty::Bool {
                        if !covered.insert(SwitchKey::Bool(*value)) {
                            self.error(
                                DiagCode::UnreachableSwitchArm,
                                arm.span,
                                "switch arm repeats an already covered bool pattern",
                            );
                        }
                    } else {
                        self.error(
                            DiagCode::TypeMismatch,
                            arm.span,
                            "bool pattern requires a bool scrutinee",
                        );
                    }
                }
                HirSwitchPattern::IntLit(value) => {
                    if scrutinee_ty.is_integer() {
                        if !covered.insert(SwitchKey::Int(*value)) {
                            self.error(
                                DiagCode::UnreachableSwitchArm,
                                arm.span,
                                "switch arm repeats an already covered integer pattern",
                            );
                        }
                    } else {
                        self.error(
                            DiagCode::TypeMismatch,
                            arm.span,
                            "integer pattern requires an integer scrutinee",
                        );
                    }
                }
            }
            plans.push(ArmPlan {
                locals: arm_locals,
                bindings,
            });
        }

        match &scrutinee_ty {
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

        let mut common: Option<Ty> = None;
        let mut first_states: Option<BTreeMap<SymId, LocalInfo>> = None;
        let mut symmetry_reported = BTreeSet::new();
        for (arm, plan) in arms.iter().zip(plans) {
            let mut arm_locals = plan.locals;
            let arm_ty = self.check_expr(arm.body, None, &mut arm_locals);
            for (name, ty) in &plan.bindings {
                let live = matches!(
                    arm_locals.get(name).map(|local| local.state),
                    Some(OwnershipState::Live)
                );
                if live && self.is_linear_ty(ty) {
                    self.error(
                        DiagCode::UnconsumedLinearResource,
                        arm.span,
                        format!(
                            "linear payload `{}` is not consumed in this switch arm",
                            self.resolve(*name)
                        ),
                    );
                }
            }
            common = Some(match common {
                None => arm_ty.clone(),
                Some(previous) => self.unify_branches(previous, arm_ty.clone(), arm.span),
            });
            if arm_ty == Ty::Never {
                continue;
            }
            if first_states.is_none() {
                first_states = Some(arm_locals);
                continue;
            }
            let linear_names = locals
                .iter()
                .filter(|(_, local)| self.is_linear_ty(&local.ty))
                .map(|(name, _)| *name)
                .collect::<Vec<_>>();
            if let Some(first) = &first_states {
                for name in linear_names {
                    let first_moved = matches!(
                        first.get(&name).map(|local| local.state),
                        Some(OwnershipState::Moved(_))
                    );
                    let arm_moved = matches!(
                        arm_locals.get(&name).map(|local| local.state),
                        Some(OwnershipState::Moved(_))
                    );
                    if first_moved != arm_moved && symmetry_reported.insert(name) {
                        self.error(
                            DiagCode::AsymmetricLinearBranch,
                            arm.span,
                            format!(
                                "linear value `{}` is consumed in only some switch arms",
                                self.resolve(name)
                            ),
                        );
                    }
                }
            }
        }
        if let Some(first) = &first_states {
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
        common.unwrap_or(Ty::Void)
    }

    /// Validates one variant pattern and binds its payload fields.
    #[allow(clippy::too_many_arguments)]
    fn check_variant_pattern(
        &mut self,
        scrutinee_ty: &Ty,
        enum_name: Option<SymId>,
        variant: SymId,
        pattern_bindings: Option<&[Option<SymId>]>,
        span: TextSpan,
        explicit_move: bool,
        covered: &mut BTreeSet<SwitchKey>,
        arm_locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Vec<(SymId, Ty)> {
        let Ty::Enum(id) = scrutinee_ty else {
            if *scrutinee_ty != Ty::Error {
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
        if !covered.insert(SwitchKey::Variant(variant)) {
            self.error(
                DiagCode::UnreachableSwitchArm,
                span,
                "switch arm repeats an already covered variant",
            );
        }
        let arity = variant_info.fields.len();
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
                    arm_locals.insert(
                        name,
                        LocalInfo {
                            ty: field_ty.clone(),
                            mutable: false,
                            state: OwnershipState::Live,
                            provenance: None,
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
