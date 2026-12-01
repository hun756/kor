//! Workspace loading, `kor.ws` policy checks, and deterministic module flattening.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kor_base::FileId;
use kor_db::WorkspacePolicy;
use kor_diag::{DiagCode, DiagnosticBag};
use kor_parser::parse;
use kor_syntax::{AstNode, ast};

#[derive(Debug, Clone)]
struct ImportSpec {
    path: String,
    module_alias: Option<String>,
    items: Vec<(String, Option<String>)>,
}

#[derive(Debug)]
struct ModuleFile {
    name: String,
    source: String,
    is_entry: bool,
    imports: Vec<ImportSpec>,
    functions: Vec<(String, bool)>,
    types: Vec<(String, bool)>,
    enums: Vec<(String, bool)>,
    effects: BTreeSet<String>,
}

#[derive(Debug)]
pub struct LoadedWorkspace {
    pub source: String,
    pub diagnostics: DiagnosticBag,
    pub multi_module: bool,
}

pub fn load(entry: &str) -> Result<LoadedWorkspace, String> {
    let entry_path = PathBuf::from(entry);
    let entry_dir = entry_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let (root, policy) = find_workspace(&entry_dir);
    let is_workspace_entry = policy.is_some()
        || entry_path.file_name().and_then(|name| name.to_str()) == Some("main.kr");
    if !is_workspace_entry {
        let source = std::fs::read_to_string(&entry_path)
            .map_err(|error| format!("cannot read {}: {error}", entry_path.display()))?;
        return Ok(LoadedWorkspace {
            source,
            diagnostics: DiagnosticBag::default(),
            multi_module: false,
        });
    }
    let mut modules = Vec::new();
    let mut diagnostics = DiagnosticBag::default();
    let mut loaded = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    load_module(
        &mut modules,
        &mut diagnostics,
        &root,
        &entry_path,
        true,
        &mut loaded,
        &mut visiting,
    )?;
    if modules.len() == 1 && modules[0].imports.is_empty() {
        return Ok(LoadedWorkspace {
            source: modules.remove(0).source,
            diagnostics,
            multi_module: false,
        });
    }
    modules.sort_by_key(|module| std::cmp::Reverse(module.is_entry));
    check_policy(&modules, policy.as_ref(), &mut diagnostics);

    let mut renames = BTreeMap::<String, BTreeMap<String, String>>::new();
    for module in &modules {
        renames.insert(module.name.clone(), module_renames(module));
    }
    let module_names = modules
        .iter()
        .map(|module| (module.name.clone(), module.name.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut combined = String::new();
    for module in &modules {
        let mut text = module.source.clone();
        if let Some(map) = renames.get(&module.name) {
            for (old, new) in map {
                text = replace_ident(&text, old, new);
            }
        }
        for import in &module.imports {
            let target_name = module_names.get(&import.path).cloned().unwrap_or_default();
            let target_map = renames.get(&target_name).cloned().unwrap_or_default();
            if let Some(alias) = &import.module_alias {
                let prefix = target_name.replace('.', "_");
                text = text.replace(&format!("{alias}."), &format!("{prefix}__"));
            }
            for (name, alias) in &import.items {
                let target = target_map
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| name.clone());
                text = replace_ident(&text, name, &target);
                if let Some(alias) = alias {
                    text = replace_ident(&text, alias, &target);
                }
            }
        }
        text = strip_imports(&text);
        if !module.is_entry {
            text = strip_module_and_profile(&text);
        }
        combined.push_str(text.trim_end());
        combined.push('\n');
    }
    Ok(LoadedWorkspace {
        source: combined,
        diagnostics,
        multi_module: true,
    })
}

fn find_workspace(start: &Path) -> (PathBuf, Option<WorkspacePolicy>) {
    let mut current = start.to_path_buf();
    loop {
        let candidate = current.join("kor.ws");
        if let Ok(source) = std::fs::read_to_string(&candidate) {
            return (current, WorkspacePolicy::parse(&source).ok());
        }
        if current.join(".git").exists() {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    (start.to_path_buf(), None)
}

#[allow(clippy::too_many_arguments)]
fn load_module(
    modules: &mut Vec<ModuleFile>,
    diagnostics: &mut DiagnosticBag,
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
    if !visiting.insert(canonical.clone()) {
        diagnostics.error(
            DiagCode::CyclicModuleImport,
            FileId(0),
            0,
            1,
            "cyclic module import dependency detected",
        );
        return Ok(());
    }
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut parsed = DiagnosticBag::default();
    let syntax = parse(&source, FileId(0), &mut parsed);
    let Some(source_file) = ast::SourceFile::cast(syntax) else {
        visiting.remove(&canonical);
        return Ok(());
    };
    let name = module_name(&source_file, path);
    let imports = import_specs(&source_file);
    let (functions, types, enums) = declarations(&source_file);
    let effects = declared_effects(&source);
    let module = ModuleFile {
        name,
        source,
        is_entry,
        imports: imports.clone(),
        functions,
        types,
        enums,
        effects,
    };
    for import in &imports {
        let Some(target) = resolve_module(root, &import.path) else {
            diagnostics.error(
                DiagCode::ModuleNotFound,
                FileId(0),
                0,
                1,
                format!("module `{}` was not found in the workspace", import.path),
            );
            continue;
        };
        if !loaded.contains(&target) {
            let before = modules.len();
            load_module(modules, diagnostics, root, &target, false, loaded, visiting)?;
            if modules.len() > before {
                check_import_visibility(&modules[before..], import, diagnostics);
            }
        }
    }
    modules.push(module);
    loaded.insert(canonical.clone());
    visiting.remove(&canonical);
    Ok(())
}

fn check_import_visibility(
    targets: &[ModuleFile],
    import: &ImportSpec,
    diagnostics: &mut DiagnosticBag,
) {
    let Some(target) = targets.iter().find(|module| module.name == import.path) else {
        return;
    };
    for (name, _) in &import.items {
        let exported = target
            .functions
            .iter()
            .any(|(entry, public)| entry == name && *public)
            || target
                .types
                .iter()
                .any(|(entry, public)| entry == name && *public)
            || target
                .enums
                .iter()
                .any(|(entry, public)| entry == name && *public);
        if exported {
            continue;
        }
        let declared = target.functions.iter().any(|(entry, _)| entry == name)
            || target.types.iter().any(|(entry, _)| entry == name)
            || target.enums.iter().any(|(entry, _)| entry == name);
        let code = if declared {
            DiagCode::SymbolNotExported
        } else {
            DiagCode::UndefinedSymbol
        };
        diagnostics.error(
            code,
            FileId(0),
            0,
            1,
            format!("`{name}` is not exported by module `{}`", import.path),
        );
    }
}

type Declarations = Vec<(String, bool)>;

fn declarations(source_file: &ast::SourceFile) -> (Declarations, Declarations, Declarations) {
    let mut functions = Vec::new();
    let mut types = Vec::new();
    let mut enums = Vec::new();
    for item in source_file.items() {
        if let Some(function) = item.func_decl() {
            if let Some(name) = function.name() {
                let exported = function.visibility().is_some_and(|visibility| {
                    visibility.syntax().text().to_string().contains("export")
                });
                functions.push((name.text().to_string(), exported));
            }
        } else if let Some(decl) = item.struct_decl() {
            if let Some(name) = decl.name() {
                let exported = decl.visibility().is_some_and(|visibility| {
                    visibility.syntax().text().to_string().contains("export")
                });
                types.push((name.text().to_string(), exported));
            }
        } else if let Some(decl) = item.class_decl() {
            if let Some(name) = decl.name() {
                let exported = decl.visibility().is_some_and(|visibility| {
                    visibility.syntax().text().to_string().contains("export")
                });
                types.push((name.text().to_string(), exported));
            }
        } else if let Some(decl) = item.enum_decl()
            && let Some(name) = decl.name()
        {
            let exported = decl.visibility().is_some_and(|visibility| {
                visibility.syntax().text().to_string().contains("export")
            });
            enums.push((name.text().to_string(), exported));
        }
    }
    (functions, types, enums)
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

fn module_renames(module: &ModuleFile) -> BTreeMap<String, String> {
    let prefix = module.name.replace('.', "_");
    let mut names = BTreeMap::new();
    for (name, _) in &module.functions {
        let new_name = if module.is_entry && name == "main" {
            "main".to_string()
        } else {
            format!("{prefix}__{name}")
        };
        names.insert(name.clone(), new_name);
    }
    for (name, _) in &module.types {
        names.insert(name.clone(), format!("{prefix}__{name}"));
    }
    for (name, _) in &module.enums {
        names.insert(name.clone(), format!("{prefix}__{name}"));
    }
    names
}

fn import_specs(source_file: &ast::SourceFile) -> Vec<ImportSpec> {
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
            Some(ImportSpec {
                path,
                module_alias,
                items,
            })
        })
        .collect()
}

fn resolve_module(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = path.replace('.', "/");
    [
        root.join(format!("{relative}.kr")),
        root.join("src").join(format!("{relative}.kr")),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

fn module_name(source_file: &ast::SourceFile, path: &Path) -> String {
    if let Some(decl) = source_file.module_decl()
        && let Some(path) = decl.path()
    {
        return path.syntax().text().to_string().trim().to_string();
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("module")
        .to_string()
}

fn strip_imports(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("import "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_module_and_profile(source: &str) -> String {
    source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("module ") && !trimmed.starts_with("@profile(")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn replace_ident(source: &str, old: &str, new: &str) -> String {
    if old.is_empty() || old == new {
        return source.to_string();
    }
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut index = 0;
    while index < bytes.len() {
        if source[index..].starts_with(old) {
            let before_ok = index == 0 || !is_ident_byte(bytes[index - 1]);
            let after = index + old.len();
            let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
            if before_ok && after_ok {
                output.push_str(new);
                index = after;
                continue;
            }
        }
        let ch = source[index..].chars().next().unwrap_or('\0');
        output.push(ch);
        index += ch.len_utf8();
    }
    output
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn check_policy(
    modules: &[ModuleFile],
    policy: Option<&WorkspacePolicy>,
    diagnostics: &mut DiagnosticBag,
) {
    let Some(policy) = policy else {
        return;
    };
    let by_name = modules
        .iter()
        .map(|module| (module.name.clone(), module))
        .collect::<BTreeMap<_, _>>();
    for module in modules {
        for import in &module.imports {
            if !policy.edge_allowed(&module.name, &import.path) {
                diagnostics.error(
                    DiagCode::ArchitecturalLayerViolation,
                    FileId(0),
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
                    FileId(0),
                    0,
                    1,
                    format!("`{}` exceeds ceiling `-{effect}`", module.name),
                );
            }
        }
    }
}

fn collect_effects(
    module: &ModuleFile,
    by_name: &BTreeMap<String, &ModuleFile>,
    effects: &mut BTreeSet<String>,
    visited: &mut BTreeSet<String>,
) {
    if !visited.insert(module.name.clone()) {
        return;
    }
    effects.extend(module.effects.iter().cloned());
    for import in &module.imports {
        if let Some(target) = by_name.get(&import.path) {
            collect_effects(target, by_name, effects, visited);
        }
    }
}
