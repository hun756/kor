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
    pub(crate) const ALL: Self = Self(KNOWN_ALL);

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
    let mut resolver = RealmResolver {
        decls: BTreeMap::new(),
        visiting: BTreeSet::new(),
        resolved: BTreeMap::new(),
        interner,
        file,
        diagnostics,
    };
    for decl in &item_tree.realms {
        if resolver.decls.insert(decl.name, decl).is_some() {
            resolver.error(
                DiagCode::InvalidEffectOrProperty,
                decl.span,
                format!(
                    "duplicate realm `{}`",
                    interner.resolve(decl.name, str::to_string)
                ),
            );
        }
    }
    let names = resolver.decls.keys().copied().collect::<Vec<_>>();
    for name in names {
        resolver.visiting.clear();
        resolver.resolve(name);
    }
    resolver.resolved
}

struct RealmResolver<'a> {
    decls: BTreeMap<SymId, &'a RealmDeclItem>,
    visiting: BTreeSet<SymId>,
    resolved: BTreeMap<SymId, EffectMask>,
    interner: &'a Interner,
    file: FileId,
    diagnostics: &'a mut DiagnosticBag,
}

impl RealmResolver<'_> {
    fn error(&mut self, code: DiagCode, span: TextSpan, message: impl Into<String>) {
        self.diagnostics
            .error(code, self.file, span.start, span.end, message);
    }

    fn name(&self, symbol: SymId) -> String {
        self.interner.resolve(symbol, str::to_string)
    }

    fn resolve(&mut self, name: SymId) -> Option<EffectMask> {
        if let Some(mask) = self.resolved.get(&name).copied() {
            return Some(mask);
        }
        let decl = *self.decls.get(&name)?;
        if !self.visiting.insert(name) {
            self.error(
                DiagCode::CyclicDefinition,
                decl.span,
                format!("cyclic realm definition involving `{}`", self.name(name)),
            );
            return None;
        }
        let mask = self.eval(&decl.expr, decl).unwrap_or(EffectMask::EMPTY);
        self.visiting.remove(&name);
        self.resolved.insert(name, mask);
        Some(mask)
    }

    fn eval(&mut self, expr: &RealmExpr, decl: &RealmDeclItem) -> Option<EffectMask> {
        match expr {
            RealmExpr::Allow(effects) => {
                let mut mask = EffectMask::EMPTY;
                for symbol in effects {
                    let name = self.name(*symbol);
                    let bit = EffectMask::bit(&name);
                    if !bit.is_known() {
                        self.error(
                            DiagCode::InvalidEffectOrProperty,
                            decl.span,
                            format!(
                                "unknown effect `{name}` in realm `{}`",
                                self.name(decl.name)
                            ),
                        );
                        continue;
                    }
                    mask = mask.union(bit);
                }
                Some(mask)
            }
            RealmExpr::Ref(name) => {
                let text = self.name(*name);
                if self.decls.contains_key(name) {
                    self.resolve(*name)
                } else {
                    let bit = EffectMask::bit(&text);
                    if bit.is_known() {
                        // Bare effect name shorthand: `~Atomic` == `~{ Atomic }`.
                        Some(bit)
                    } else {
                        self.error(
                            DiagCode::UndefinedSymbol,
                            decl.span,
                            format!("unknown realm or effect `{text}`"),
                        );
                        None
                    }
                }
            }
            RealmExpr::Complement(inner) => self.eval(inner, decl).map(EffectMask::complement),
            RealmExpr::Intersect(lhs, rhs) => {
                let left = self.eval(lhs, decl).unwrap_or(EffectMask::EMPTY);
                let right = self.eval(rhs, decl).unwrap_or(EffectMask::EMPTY);
                Some(left.intersect(right))
            }
            RealmExpr::Union(lhs, rhs) => {
                let left = self.eval(lhs, decl).unwrap_or(EffectMask::EMPTY);
                let right = self.eval(rhs, decl).unwrap_or(EffectMask::EMPTY);
                Some(left.union(right))
            }
        }
    }
}

impl Checker<'_> {
    /// Emits `E0274` for every effect in `effects` outside the effective
    /// realm's fail-closed allow-list (`BaseRealm ∩ ⋂ ActiveHolds`), naming
    /// both the offending effect and the active realm(s).
    pub(crate) fn check_realm_effects(&mut self, span: TextSpan, effects: &BTreeSet<SymId>) {
        let Some((realm_name, allow)) = self.effective_realm() else {
            return;
        };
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
