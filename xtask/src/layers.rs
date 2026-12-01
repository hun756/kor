use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Debug, Deserialize)]
struct Package {
    name: String,
    manifest_path: String,
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Dependency {
    name: String,
}

fn layer(name: &str) -> Option<u8> {
    match name {
        "kor-base" | "kor-diag" => Some(0),
        "kor-syntax" | "kor-lexer" | "kor-parser" => Some(1),
        "kor-hir" | "kor-sema" | "kor-db" => Some(2),
        "kor-kir" | "kor-kir-capi" | "kor-codegen-cranelift" => Some(3),
        "kor-lsp" | "kor-fmt" | "kor-cli" => Some(4),
        _ => None,
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Color {
    White,
    Gray,
    Black,
}

fn visit(
    node: &str,
    graph: &BTreeMap<String, Vec<String>>,
    colors: &mut BTreeMap<String, Color>,
    stack: &mut Vec<String>,
) -> Result<(), String> {
    colors.insert(node.to_string(), Color::Gray);
    stack.push(node.to_string());
    if let Some(dependencies) = graph.get(node) {
        for dependency in dependencies {
            match colors.get(dependency).copied().unwrap_or(Color::White) {
                Color::White => visit(dependency, graph, colors, stack)?,
                Color::Gray => {
                    let start = stack
                        .iter()
                        .position(|entry| entry == dependency)
                        .unwrap_or(0);
                    let mut cycle = stack[start..].to_vec();
                    cycle.push(dependency.clone());
                    return Err(format!("dependency cycle: {}", cycle.join(" -> ")));
                }
                Color::Black => {}
            }
        }
    }
    stack.pop();
    colors.insert(node.to_string(), Color::Black);
    Ok(())
}

fn validate_edge(
    source: &str,
    source_layer: u8,
    dependency: &str,
    dependency_layer: u8,
) -> Result<(), String> {
    if dependency_layer > source_layer {
        return Err(format!(
            "{source} (L{source_layer}) depends upward on {dependency} (L{dependency_layer})"
        ));
    }
    if source_layer == 3 && !matches!(dependency_layer, 0 | 3) {
        return Err(format!(
            "{source} (L3) depends on frontend crate {dependency} (L{dependency_layer})"
        ));
    }
    Ok(())
}

pub(crate) fn run() -> Result<(), String> {
    let root = crate::workspace_root();
    let output = Command::new("cargo")
        .current_dir(&root)
        .args(["metadata", "--format-version", "1"])
        .output()
        .map_err(|error| format!("failed to run cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("failed to parse cargo metadata: {error}"))?;

    let mut graph = BTreeMap::<String, Vec<String>>::new();
    for package in &metadata.packages {
        let Some(package_layer) = layer(&package.name) else {
            continue;
        };
        graph.entry(package.name.clone()).or_default();
        for dependency in &package.dependencies {
            let Some(dependency_layer) = layer(&dependency.name) else {
                continue;
            };
            validate_edge(
                &package.name,
                package_layer,
                &dependency.name,
                dependency_layer,
            )?;
            graph
                .entry(package.name.clone())
                .or_default()
                .push(dependency.name.clone());
        }
    }

    let mut colors = BTreeMap::new();
    for package in graph.keys() {
        if colors.get(package).copied().unwrap_or(Color::White) == Color::White {
            visit(package, &graph, &mut colors, &mut Vec::new())?;
        }
    }

    for package in &metadata.packages {
        if package.name == "xtask" || layer(&package.name).is_none() {
            continue;
        }
        let manifest = Path::new(&package.manifest_path);
        let directory = manifest
            .parent()
            .ok_or_else(|| format!("invalid manifest path for {}", package.name))?;
        let source = [directory.join("src/lib.rs"), directory.join("src/main.rs")]
            .into_iter()
            .find_map(|path| fs::read_to_string(&path).ok())
            .ok_or_else(|| format!("no crate root found for {}", package.name))?;
        if package.name == "kor-kir-capi" {
            if !source.contains("#![allow(unsafe_code)]") {
                return Err("kor-kir-capi must explicitly allow its C ABI unsafe boundary".into());
            }
        } else if package.name == "kor-codegen-cranelift" {
            if !source.contains("#![forbid(unsafe_code)]") {
                // The backend must not forbid unsafe crate-wide because its
                // single JIT invocation boundary needs a controlled allowance.
                let jit_path = directory.join("src/jit.rs");
                let jit = fs::read_to_string(&jit_path)
                    .map_err(|error| format!("missing {}: {error}", jit_path.display()))?;
                if !jit.contains("#![allow(unsafe_code)]") {
                    return Err(
                        "kor-codegen-cranelift/src/jit.rs must explicitly allow unsafe".into(),
                    );
                }
                let mut modules = Vec::new();
                collect_rust_sources(&directory.join("src"), &mut modules)?;
                for path in modules {
                    if path.file_name().is_some_and(|name| name == "jit.rs") {
                        continue;
                    }
                    let contents = fs::read_to_string(&path)
                        .map_err(|error| format!("missing {}: {error}", path.display()))?;
                    if contains_unsafe_block(&contents) {
                        return Err(format!(
                            "{} must not contain unsafe code; only jit.rs may",
                            path.display()
                        ));
                    }
                }
            } else {
                return Err("kor-codegen-cranelift must keep unsafe isolated to jit.rs".into());
            }
        } else if !source.contains("#![forbid(unsafe_code)]") {
            return Err(format!(
                "{} is missing #![forbid(unsafe_code)]",
                package.name
            ));
        }
    }

    let mut names = graph.keys().cloned().collect::<Vec<_>>();
    names.sort();
    println!("layer DAG verified for {} crates", names.len());
    Ok(())
}

fn collect_rust_sources(directory: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
    out.sort();
    Ok(())
}

fn contains_unsafe_block(source: &str) -> bool {
    source.contains("unsafe {") || source.contains("unsafe fn") || source.contains("unsafe impl")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l3_rejects_frontend_dependencies() {
        assert!(validate_edge("kor-kir", 3, "kor-parser", 1).is_err());
        assert!(validate_edge("kor-kir", 3, "kor-hir", 2).is_err());
        assert!(validate_edge("kor-kir", 3, "kor-base", 0).is_ok());
        assert!(validate_edge("kor-kir", 3, "kor-kir-capi", 3).is_ok());
    }
}
