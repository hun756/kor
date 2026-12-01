//! Exhaustive switch checking: patterns, coverage, and linear symmetry.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirSwitchArm, HirSwitchPattern};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::Ty;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SwitchKey {
    Variant(SymId),
    Bool(bool),
    Int(i128),
}

impl Checker<'_> {
    pub(crate) fn check_switch(
        &mut self,
        scrutinee: HirExprId,
        arms: &[HirSwitchArm],
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let scrutinee_ty = self.check_expr(scrutinee, None, locals);
        if scrutinee_ty == Ty::Error {
            for arm in arms {
                let _ = self.check_expr(arm.body, None, locals);
            }
            return Ty::Error;
        }

        let mut covered = BTreeSet::new();
        let mut wildcard_at = None;
        for (index, arm) in arms.iter().enumerate() {
            if wildcard_at.is_some() {
                self.error(
                    DiagCode::UnreachableSwitchArm,
                    arm.span,
                    "switch arm is unreachable after a wildcard arm",
                );
            }
            match &arm.pattern {
                HirSwitchPattern::Wildcard => {
                    if wildcard_at.is_none() {
                        wildcard_at = Some(index);
                    }
                }
                HirSwitchPattern::DotVariant(name) => {
                    self.check_variant_pattern(&scrutinee_ty, *name, arm.span, &mut covered);
                }
                HirSwitchPattern::EnumVariant { enum_name, variant } => match &scrutinee_ty {
                    Ty::Enum(id) => {
                        let matches_enum = self
                            .enums
                            .get(*id)
                            .is_some_and(|info| info.name == *enum_name);
                        if matches_enum {
                            self.check_variant_pattern(
                                &scrutinee_ty,
                                *variant,
                                arm.span,
                                &mut covered,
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
                        .filter(|variant| !covered.contains(&SwitchKey::Variant(**variant)))
                        .map(|variant| self.resolve(*variant))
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
        for arm in arms {
            let mut arm_locals = locals.clone();
            let arm_ty = self.check_expr(arm.body, None, &mut arm_locals);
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

    fn check_variant_pattern(
        &mut self,
        scrutinee_ty: &Ty,
        variant: SymId,
        span: TextSpan,
        covered: &mut BTreeSet<SwitchKey>,
    ) {
        match scrutinee_ty {
            Ty::Enum(id) => {
                let known = self
                    .enums
                    .get(*id)
                    .is_some_and(|info| info.variants.contains(&variant));
                if !known {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("unknown enum variant `{}`", self.resolve(variant)),
                    );
                    return;
                }
                if !covered.insert(SwitchKey::Variant(variant)) {
                    self.error(
                        DiagCode::UnreachableSwitchArm,
                        span,
                        "switch arm repeats an already covered variant",
                    );
                }
            }
            Ty::Error => {}
            _ => self.error(
                DiagCode::TypeMismatch,
                span,
                "variant pattern requires an enum scrutinee",
            ),
        }
    }
}
