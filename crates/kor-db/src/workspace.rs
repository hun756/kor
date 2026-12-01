//! RFC-0010 `kor.ws` declarative workspace policy parsing.

use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePolicy {
    pub name: String,
    pub layers: Vec<LayerPolicy>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerPolicy {
    pub name: String,
    pub modules: Vec<String>,
    pub allow: BTreeSet<String>,
    pub ceilings: Vec<String>,
}

impl WorkspacePolicy {
    pub fn parse(source: &str) -> Result<Self, String> {
        let mut policy = WorkspacePolicy::default();
        let mut current: Option<LayerPolicy> = None;
        let mut depth = 0usize;
        for raw in source.lines() {
            let line = raw.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("workspace ") {
                policy.name = first_string(line).unwrap_or_default();
                depth = depth.max(1);
                continue;
            }
            if line.starts_with("layer ") {
                let name = line
                    .trim_start_matches("layer ")
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                current = Some(LayerPolicy {
                    name,
                    ..LayerPolicy::default()
                });
                depth = depth.max(2);
                continue;
            }
            if line == "}" {
                if let Some(layer) = current.take() {
                    policy.layers.push(layer);
                }
                continue;
            }
            if line.starts_with("modules")
                && let Some(layer) = current.as_mut()
            {
                layer.modules.extend(strings(line));
            } else if line.starts_with("allow")
                && let Some(layer) = current.as_mut()
            {
                layer.allow.extend(strings(line));
            } else if line.starts_with("ceilings")
                && let Some(layer) = current.as_mut()
            {
                layer.ceilings.extend(strings(line));
            }
        }
        if let Some(layer) = current {
            policy.layers.push(layer);
        }
        let _ = depth;
        Ok(policy)
    }

    pub fn layer_for(&self, module: &str) -> Option<&LayerPolicy> {
        self.layers.iter().find(|layer| {
            layer.modules.iter().any(|pattern| {
                pattern == module
                    || pattern
                        .strip_suffix(".*")
                        .is_some_and(|prefix| module.starts_with(prefix))
            })
        })
    }

    pub fn edge_allowed(&self, from: &str, to: &str) -> bool {
        let Some(from_layer) = self.layer_for(from) else {
            return true;
        };
        let Some(to_layer) = self.layer_for(to) else {
            return true;
        };
        from_layer.name == to_layer.name || from_layer.allow.contains(&to_layer.name)
    }

    pub fn banned_effect(&self, module: &str, effect: &str) -> bool {
        self.layer_for(module).is_some_and(|layer| {
            layer
                .ceilings
                .iter()
                .any(|ceiling| ceiling.strip_prefix('-') == Some(effect))
        })
    }
}

fn first_string(line: &str) -> Option<String> {
    let start = line.find('"')? + 1;
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn strings(line: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        values.push(after[..end].to_string());
        rest = &after[end + 1..];
    }
    values
}
