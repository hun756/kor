//! RFC-0017 Phase 1 fail-closed effect realms.
//!
//! Stage-0 tracks effects as interned symbol sets (`uses { ... }`). Realms
//! resolve those names into a fail-closed bitmask: every registered effect
//! owns one bit, and any unregistered (present or future) effect maps to
//! `UNKNOWN`, which no realm allow-list can ever contain. Set algebra (`|`,
//! `&`, `~`) is implemented directly as bitwise operations over the known
//! universe, so complement never widens the allow-list to unknown bits.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{ItemTree, RealmDeclItem, RealmExpr};

use crate::Checker;

/// Canonical Stage-0 effect registry, shared by realm expressions and call
/// checking. Adding an effect here grants it a stable bit position.
const EFFECT_NAMES: &[&str] = &[
    "Alloc",
    "Alloc.Frame",
    "Alloc.Heap",
    "Atomic",
    "Blocking",
    "Clock",
    "Env",
    "Foreign",
    "Fs",
    "Fs.Read",
    "Fs.Write",
    "Io.Console",
    "Lock",
    "MainThread",
    "Net",
    "Net.Connect",
    "Net.Listen",
    "Nondeterministic",
    "Observability",
    "Rand",
    "Reclaim",
    "Spawn",
    "Suspend",
    "Thread",
    "Unbounded",
];

const KNOWN_ALL: u128 = (1u128 << EFFECT_NAMES.len()) - 1;
const UNKNOWN: u128 = 1u128 << 127;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub(crate) struct EffectMask(u128);

impl EffectMask {
    pub(crate) const EMPTY: Self = Self(0);

    /// Bit of a single effect name; unregistered names fail closed.
    pub(crate) fn bit(name: &str) -> Self {
        match EFFECT_NAMES.iter().position(|candidate| *candidate == name) {
            Some(index) => Self(1u128 << index),
            None => Self(UNKNOWN),
        }
    }

    pub(crate) fn is_known(self) -> bool {
        self.0 & UNKNOWN == 0
    }

    pub(crate) fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub(crate) fn complement(self) -> Self {
        Self(KNOWN_ALL & !self.0)
    }

    pub(crate) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Resolves every realm declaration into its fail-closed allow-list mask.
/// Cycles are reported with `E0180`, unknown realm names with `E0203`, and
/// unregistered effect names in `allow { ... }` with `E0276`.
pub(crate) fn build_realm_env(
    item_tree: &ItemTree,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) -> BTreeMap<SymId, EffectMask> {
    let mut decls = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    for decl in &item_tree.realms {
        if decls.insert(decl.name, decl).is_some() {
            diagnostics.error(
                DiagCode::InvalidEffectOrProperty,
                file,
                decl.span.start,
                decl.span.end,
                format!(
                    "duplicate realm `{}`",
                    interner.resolve(decl.name, str::to_string)
                ),
            );
        }
    }
    let names = decls.keys().copied().collect::<Vec<_>>();
    for name in names {
        let mut visiting = BTreeSet::new();
        resolve_realm(
            name,
            &decls,
            &mut visiting,
            &mut resolved,
            interner,
            file,
            diagnostics,
        );
    }
    resolved
}

fn resolve_realm(
    name: SymId,
    decls: &BTreeMap<SymId, &RealmDeclItem>,
    visiting: &mut BTreeSet<SymId>,
    resolved: &mut BTreeMap<SymId, EffectMask>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) -> Option<EffectMask> {
    if let Some(mask) = resolved.get(&name).copied() {
        return Some(mask);
    }
    let decl = *decls.get(&name)?;
    if !visiting.insert(name) {
        diagnostics.error(
            DiagCode::CyclicDefinition,
            file,
            decl.span.start,
            decl.span.end,
            format!(
                "cyclic realm definition involving `{}`",
                interner.resolve(name, str::to_string)
            ),
        );
        return None;
    }
    let mask = eval_realm_expr(
        &decl.expr,
        decl,
        decls,
        visiting,
        resolved,
        interner,
        file,
        diagnostics,
    )
    .unwrap_or(EffectMask::EMPTY);
    visiting.remove(&name);
    resolved.insert(name, mask);
    Some(mask)
}

fn eval_realm_expr(
    expr: &RealmExpr,
    decl: &RealmDeclItem,
    decls: &BTreeMap<SymId, &RealmDeclItem>,
    visiting: &mut BTreeSet<SymId>,
    resolved: &mut BTreeMap<SymId, EffectMask>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) -> Option<EffectMask> {
    match expr {
        RealmExpr::Allow(effects) => {
            let mut mask = EffectMask::EMPTY;
            for symbol in effects {
                let name = interner.resolve(*symbol, str::to_string);
                let bit = EffectMask::bit(&name);
                if !bit.is_known() {
                    diagnostics.error(
                        DiagCode::InvalidEffectOrProperty,
                        file,
                        decl.span.start,
                        decl.span.end,
                        format!(
                            "unknown effect `{name}` in realm `{}`",
                            interner.resolve(decl.name, str::to_string)
                        ),
                    );
                    continue;
                }
                mask = mask.union(bit);
            }
            Some(mask)
        }
        RealmExpr::Ref(name) => {
            let text = interner.resolve(*name, str::to_string);
            if decls.contains_key(name) {
                resolve_realm(
                    *name,
                    decls,
                    visiting,
                    resolved,
                    interner,
                    file,
                    diagnostics,
                )
            } else {
                let bit = EffectMask::bit(&text);
                if bit.is_known() {
                    // Bare effect name shorthand: `~Atomic` == `~{ Atomic }`.
                    Some(bit)
                } else {
                    diagnostics.error(
                        DiagCode::UndefinedSymbol,
                        file,
                        decl.span.start,
                        decl.span.end,
                        format!("unknown realm or effect `{text}`"),
                    );
                    None
                }
            }
        }
        RealmExpr::Complement(inner) => eval_realm_expr(
            inner,
            decl,
            decls,
            visiting,
            resolved,
            interner,
            file,
            diagnostics,
        )
        .map(EffectMask::complement),
        RealmExpr::Intersect(lhs, rhs) => {
            let left = eval_realm_expr(
                lhs,
                decl,
                decls,
                visiting,
                resolved,
                interner,
                file,
                diagnostics,
            )
            .unwrap_or(EffectMask::EMPTY);
            let right = eval_realm_expr(
                rhs,
                decl,
                decls,
                visiting,
                resolved,
                interner,
                file,
                diagnostics,
            )
            .unwrap_or(EffectMask::EMPTY);
            Some(left.intersect(right))
        }
        RealmExpr::Union(lhs, rhs) => {
            let left = eval_realm_expr(
                lhs,
                decl,
                decls,
                visiting,
                resolved,
                interner,
                file,
                diagnostics,
            )
            .unwrap_or(EffectMask::EMPTY);
            let right = eval_realm_expr(
                rhs,
                decl,
                decls,
                visiting,
                resolved,
                interner,
                file,
                diagnostics,
            )
            .unwrap_or(EffectMask::EMPTY);
            Some(left.union(right))
        }
    }
}

impl Checker<'_> {
    /// Emits `E0274` for every effect in `effects` outside the active realm's
    /// fail-closed allow-list, naming both the offending effect and the realm.
    pub(crate) fn check_realm_effects(&mut self, span: TextSpan, effects: &BTreeSet<SymId>) {
        let Some((realm, allow)) = self.realm_mask else {
            return;
        };
        let realm_name = self.resolve(realm);
        let mut offending = effects
            .iter()
            .map(|symbol| self.resolve(*symbol))
            .filter(|name| !allow.contains(EffectMask::bit(name)))
            .collect::<Vec<_>>();
        if offending.is_empty() {
            return;
        }
        offending.sort();
        offending.dedup();
        self.error(
            DiagCode::EffectPropertyForbidden,
            span,
            format!(
                "realm `{realm_name}` does not allow effect(s) {} (fail-closed allow-list)",
                offending.join(", ")
            ),
        );
    }
}
