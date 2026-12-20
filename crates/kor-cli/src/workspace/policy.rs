//! `kor.ws` layer and capability checks over discovered modules.

use std::collections::{BTreeMap, BTreeSet};

use kor_db::WorkspacePolicy;
use kor_diag::{DiagCode, DiagnosticBag};

use super::DiscoveredModule;

pub(super) fn check_policy(
    modules: &[DiscoveredModule],
    policy: &WorkspacePolicy,
    diagnostics: &mut DiagnosticBag,
) {
    let by_name = modules
        .iter()
        .map(|module| (module.name.clone(), module))
        .collect::<BTreeMap<_, _>>();
    for module in modules {
        for import in &module.imports {
            if !policy.edge_allowed(&module.name, &import.path) {
                diagnostics.error(
                    DiagCode::ArchitecturalLayerViolation,
                    module.file,
                    0,
                    1,
                    format!(
                        "layer of `{}` may not import `{}`",
                        module.name, import.path
                    ),
                );
            }
        }
        let mut effects = BTreeSet::new();
        collect_effects(module, &by_name, &mut effects, &mut BTreeSet::new());
        for effect in effects {
            if policy.banned_effect(&module.name, &effect) {
                diagnostics.error(
                    DiagCode::SupplyChainCapabilityBreach,
                    module.file,
                    0,
                    1,
                    format!("`{}` exceeds ceiling `-{effect}`", module.name),
                );
            }
        }
    }
}

fn collect_effects(
    module: &DiscoveredModule,
    by_name: &BTreeMap<String, &DiscoveredModule>,
    effects: &mut BTreeSet<String>,
    _visited: &mut BTreeSet<String>,
) {
    effects.extend(declared_effects(&module.source));
    for import in &module.imports {
        let Some(target) = by_name.get(&import.path) else {
            continue;
        };
        let symbols = symbol_effects(&target.source);
        if import.items.is_empty() {
            for symbol_effects in symbols.values() {
                effects.extend(symbol_effects.iter().cloned());
            }
            continue;
        }
        for (name, _) in &import.items {
            if let Some(symbol_effects) = symbols.get(name) {
                effects.extend(symbol_effects.iter().cloned());
            }
        }
    }
}

fn symbol_effects(source: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut effects = BTreeMap::new();
    for line in source.lines() {
        let Some(func_at) = line.find("func ") else {
            continue;
        };
        let after = &line[func_at + 5..];
        let name = after
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .next()
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        effects.insert(name.to_string(), line_effects(line));
    }
    effects
}

fn insert_effect_tokens(effects: &mut BTreeSet<String>, text: &str) {
    for token in text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')) {
        if token.chars().next().is_some_and(char::is_uppercase) {
            effects.insert(token.to_string());
        }
    }
}

fn line_effects(line: &str) -> BTreeSet<String> {
    let mut effects = BTreeSet::new();
    if let Some(bang) = line.find('!') {
        let rest = &line[bang + 1..];
        let end = rest
            .find('{')
            .or_else(|| rest.find("=>"))
            .unwrap_or(rest.len());
        insert_effect_tokens(&mut effects, &rest[..end]);
    }
    // Modern `uses { ... }` / `uses Alias` effect rows count toward the same
    // workspace capability ceilings as legacy `! Effect` clauses.
    let bytes = line.as_bytes();
    let mut from = 0usize;
    while let Some(offset) = line[from..].find("uses") {
        let at = from + offset;
        let left_ok = at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        let after = at + 4;
        let right_ok =
            after < bytes.len() && !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
        from = after;
        if !left_ok || !right_ok {
            continue;
        }
        let rest = &line[after..];
        if let Some(open) = rest.find('{') {
            let content = &rest[open + 1..];
            let end = content.find('}').unwrap_or(content.len());
            insert_effect_tokens(&mut effects, &content[..end]);
        } else {
            let end = rest
                .find('{')
                .or_else(|| rest.find("=>"))
                .or_else(|| rest.find("forbids"))
                .unwrap_or(rest.len());
            insert_effect_tokens(&mut effects, &rest[..end]);
        }
    }
    effects
}

fn declared_effects(source: &str) -> BTreeSet<String> {
    let mut effects = BTreeSet::new();
    for line in source.lines() {
        effects.extend(line_effects(line));
    }
    effects
}
