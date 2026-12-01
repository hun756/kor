//! Workspace discovery and `kor.ws` policy checks.
//!
//! Discovery only: every module keeps its own source, path, and [`FileId`].
//! Checking happens per module in `kor-db`, and Q5 lowering joins the checked
//! modules into one Omega without merging their sources.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kor_base::FileId;
use kor_db::WorkspacePolicy;
use kor_diag::{DiagCode, DiagnosticBag};
use kor_parser::parse;
use kor_syntax::{AstNode, ast};

mod paths;

#[derive(Debug, Clone)]
pub struct ModuleImport {
    pub path: String,
    pub module_alias: Option<String>,
    pub items: Vec<(String, Option<String>)>,
}

#[derive(Debug)]
pub struct DiscoveredModule {
    pub file: FileId,
    pub name: String,
    pub path: PathBuf,
    pub source: String,
    pub imports: Vec<ModuleImport>,
    pub is_entry: bool,
}

#[derive(Debug)]
pub struct DiscoveredWorkspace {
    pub modules: Vec<DiscoveredModule>,
    pub diagnostics: DiagnosticBag,
    pub multi_module: bool,
}

struct PendingDiagnostic {
    module: String,
    code: DiagCode,
    message: String,
}

pub fn discover(entry: &str) -> Result<DiscoveredWorkspace, String> {
    let entry_path = PathBuf::from(entry);
    let entry_dir = entry_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let (root, policy) = paths::find_workspace(&entry_dir);
    let is_workspace_entry = policy.is_some()
        || entry_path.file_name().and_then(|name| name.to_str()) == Some("main.kr");
    if !is_workspace_entry {
        let source = std::fs::read_to_string(&entry_path)
            .map_err(|error| format!("cannot read {}: {error}", entry_path.display()))?;
        let name = entry_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("main")
            .to_string();
        return Ok(DiscoveredWorkspace {
            modules: vec![DiscoveredModule {
                file: FileId(0),
                name,
                path: entry_path,
                source,
                imports: Vec::new(),
                is_entry: true,
            }],
            diagnostics: DiagnosticBag::default(),
            multi_module: false,
        });
    }

    let mut raw = Vec::new();
    let mut pending = Vec::new();
    let mut loaded = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    load_module(
        &mut raw,
        &mut pending,
        &root,
        &entry_path,
        true,
        &mut loaded,
        &mut visiting,
    )?;
    let mut modules = raw
        .into_iter()
        .enumerate()
        .map(|(index, module)| DiscoveredModule {
            file: FileId(index as u32),
            name: module.name,
            path: module.path,
            source: module.source,
            imports: module.imports,
            is_entry: module.is_entry,
        })
        .collect::<Vec<_>>();
    if let Some(position) = modules.iter().position(|module| module.is_entry) {
        let entry = modules.remove(position);
        modules.push(entry);
    }
    let mut diagnostics = DiagnosticBag::default();
    let ids = modules
        .iter()
        .map(|module| (module.name.clone(), module.file))
        .collect::<BTreeMap<_, _>>();
    for diagnostic in pending {
        let file = ids.get(&diagnostic.module).copied().unwrap_or(FileId(0));
        diagnostics.error(diagnostic.code, file, 0, 1, diagnostic.message);
    }
    if let Some(policy) = &policy {
        check_policy(&modules, policy, &mut diagnostics);
    }
    let multi_module = modules.len() > 1 || modules.iter().any(|module| !module.imports.is_empty());
    diagnostics.sort_deterministic();
    Ok(DiscoveredWorkspace {
        modules,
        diagnostics,
        multi_module,
    })
}

struct RawModule {
    name: String,
    path: PathBuf,
    source: String,
    imports: Vec<ModuleImport>,
    is_entry: bool,
}

#[allow(clippy::too_many_arguments)]
fn load_module(
    modules: &mut Vec<RawModule>,
    pending: &mut Vec<PendingDiagnostic>,
    root: &Path,
    path: &Path,
    is_entry: bool,
    loaded: &mut BTreeSet<PathBuf>,
    visiting: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let canonical = path.to_path_buf();
    if loaded.contains(&canonical) {
        return Ok(());
    }
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut parsed = DiagnosticBag::default();
    let syntax = parse(&source, FileId(0), &mut parsed);
    let Some(source_file) = ast::SourceFile::cast(syntax) else {
        return Ok(());
    };
    let name = paths::module_name(&source_file, path);
    if !visiting.insert(canonical.clone()) {
        pending.push(PendingDiagnostic {
            module: name,
            code: DiagCode::CyclicModuleImport,
            message: "cyclic module import dependency detected".into(),
        });
        return Ok(());
    }
    let imports = import_specs(&source_file);
    for import in &imports {
        let Some(target) = paths::resolve_module(root, &import.path) else {
            pending.push(PendingDiagnostic {
                module: name.clone(),
                code: DiagCode::ModuleNotFound,
                message: format!("module `{}` was not found in the workspace", import.path),
            });
            continue;
        };
        load_module(modules, pending, root, &target, false, loaded, visiting)?;
    }
    modules.push(RawModule {
        name,
        path: canonical.clone(),
        source,
        imports,
        is_entry,
    });
    loaded.insert(canonical.clone());
    visiting.remove(&canonical);
    Ok(())
}

fn import_specs(source_file: &ast::SourceFile) -> Vec<ModuleImport> {
    source_file
        .import_decls()
        .filter_map(|import| {
            let path = import
                .path()?
                .syntax()
                .text()
                .to_string()
                .trim()
                .to_string();
            let module_alias = import.alias().map(|token| token.text().to_string());
            let items = import
                .import_list()
                .map(|list| {
                    list.import_items()
                        .filter_map(|item| {
                            let name = item.name()?.text().to_string();
                            let alias = item.alias().map(|token| token.text().to_string());
                            Some((name, alias))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Some(ModuleImport {
                path,
                module_alias,
                items,
            })
        })
        .collect()
}

fn check_policy(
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
    visited: &mut BTreeSet<String>,
) {
    if !visited.insert(module.name.clone()) {
        return;
    }
    effects.extend(declared_effects(&module.source));
    for import in &module.imports {
        if let Some(target) = by_name.get(&import.path) {
            collect_effects(target, by_name, effects, visited);
        }
    }
}

fn declared_effects(source: &str) -> BTreeSet<String> {
    let mut effects = BTreeSet::new();
    for line in source.lines() {
        let Some(bang) = line.find('!') else {
            continue;
        };
        let rest = &line[bang + 1..];
        let end = rest
            .find('{')
            .or_else(|| rest.find("=>"))
            .unwrap_or(rest.len());
        for token in rest[..end].split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')) {
            if token.chars().next().is_some_and(char::is_uppercase) {
                effects.insert(token.to_string());
            }
        }
    }
    effects
}
