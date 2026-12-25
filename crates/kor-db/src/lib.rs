#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Incremental QueryDb for Q1..Q4 with deterministic early-cut barriers.

pub mod workspace;

pub use workspace::{LayerPolicy, WorkspacePolicy};

use std::collections::BTreeMap;

use kor_base::{ContentHash, FileId, Interner};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{HirModule, ItemTree, KriInterface, kri_from_item_tree, lower_cst_to_hir};
use kor_parser::parse;
use kor_sema::{
    ImportedKind, ImportedModule, ImportedModuleEnv, ImportedSelector, TypedModule, check_module,
    check_module_with_imports,
};
use kor_syntax::{AstNode, KorNode, ast};

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct QueryStats {
    pub q1_runs: u32,
    pub q2_runs: u32,
    pub q3_runs: u32,
    pub q4_runs: u32,
}

#[derive(Debug)]
struct FileEntry {
    path: String,
    text: String,
    parse: Option<KorNode>,
    parse_diagnostics: DiagnosticBag,
    item_tree: Option<ItemTree>,
    item_dirty: bool,
    hir: Option<HirModule>,
    kri: Option<KriInterface>,
    typed: Option<TypedModule>,
    diagnostics: Option<DiagnosticBag>,
    workspace_key: Option<BTreeMap<String, ContentHash>>,
    import_key: Option<ContentHash>,
}

impl FileEntry {
    fn new(path: String, text: String) -> Self {
        Self {
            path,
            text,
            parse: None,
            parse_diagnostics: DiagnosticBag::default(),
            item_tree: None,
            item_dirty: true,
            hir: None,
            kri: None,
            typed: None,
            diagnostics: None,
            workspace_key: None,
            import_key: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct WorkspaceCheckResult {
    pub diagnostics: DiagnosticBag,
    pub order: Vec<FileId>,
}

#[derive(Debug, Clone)]
struct ImportDetail {
    path: String,
    module_alias: Option<String>,
    items: Vec<(String, Option<String>)>,
}

#[derive(Debug)]
pub struct QueryDb {
    interner: Interner,
    revision: u64,
    files: BTreeMap<FileId, FileEntry>,
    stats: QueryStats,
    fallback_parse: KorNode,
    fallback_item: ItemTree,
    fallback_kri: KriInterface,
    fallback_typed: TypedModule,
    fallback_diagnostics: DiagnosticBag,
    policy: Option<WorkspacePolicy>,
    file_q4_runs: BTreeMap<FileId, u32>,
}

impl QueryDb {
    pub fn new() -> Self {
        let interner = Interner::default();
        let fallback_item = empty_item_tree();
        let fallback_kri = kri_from_item_tree(&fallback_item, &interner);
        let mut diagnostics = DiagnosticBag::default();
        let fallback_parse = parse("", FileId(0), &mut diagnostics);
        Self {
            interner,
            revision: 0,
            files: BTreeMap::new(),
            stats: QueryStats::default(),
            fallback_parse,
            fallback_item,
            fallback_kri,
            fallback_typed: TypedModule::default(),
            fallback_diagnostics: DiagnosticBag::default(),
            policy: None,
            file_q4_runs: BTreeMap::new(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn stats(&self) -> QueryStats {
        self.stats
    }

    pub fn interner(&self) -> &Interner {
        &self.interner
    }

    pub fn file_text(&self, file: FileId) -> Option<&str> {
        self.files.get(&file).map(|entry| entry.text.as_str())
    }

    pub fn file_path(&self, file: FileId) -> Option<&str> {
        self.files.get(&file).map(|entry| entry.path.as_str())
    }

    pub fn hir(&mut self, file: FileId) -> Option<&HirModule> {
        let _ = self.item_tree(file);
        self.files.get(&file).and_then(|entry| entry.hir.as_ref())
    }

    pub fn set_file_text(&mut self, file: FileId, path: String, text: String) {
        self.revision = self.revision.saturating_add(1);
        let entry = self
            .files
            .entry(file)
            .or_insert_with(|| FileEntry::new(path.clone(), text.clone()));
        entry.path = path;
        entry.text = text;
        entry.parse = None;
        entry.parse_diagnostics = DiagnosticBag::default();
        entry.item_dirty = true;
        entry.hir = None;
        entry.typed = None;
        entry.diagnostics = None;
        entry.workspace_key = None;
        entry.import_key = None;
    }

    pub fn register_file(&mut self, file: FileId, path: String, text: String) {
        self.set_file_text(file, path, text);
    }

    pub fn update_file(&mut self, file: FileId, text: String) {
        let path = self
            .files
            .get(&file)
            .map(|entry| entry.path.clone())
            .unwrap_or_else(|| format!("file-{}", file.0));
        self.set_file_text(file, path, text);
    }

    pub fn set_workspace_policy(&mut self, policy: Option<WorkspacePolicy>) {
        self.policy = policy;
    }

    pub fn file_q4_runs(&self, file: FileId) -> u32 {
        self.file_q4_runs.get(&file).copied().unwrap_or(0)
    }

    pub fn check_workspace(&mut self, entry: FileId) -> WorkspaceCheckResult {
        let files = self.files.keys().copied().collect::<Vec<_>>();
        let mut module_paths = BTreeMap::<String, FileId>::new();
        for file in &files {
            let path = self
                .kri_interface(*file)
                .module_path
                .clone()
                .map(|symbols| {
                    symbols
                        .iter()
                        .map(|symbol| self.interner.resolve(*symbol, str::to_string))
                        .collect::<Vec<_>>()
                        .join(".")
                })
                .unwrap_or_default();
            if !path.is_empty() {
                module_paths.insert(path, *file);
            }
        }
        let mut imports = BTreeMap::<FileId, Vec<String>>::new();
        let mut details = BTreeMap::<FileId, Vec<ImportDetail>>::new();
        let mut diagnostics = DiagnosticBag::default();
        for file in &files {
            let source = self.file_text(*file).unwrap_or("").to_string();
            let mut parsed = DiagnosticBag::default();
            let root = parse(&source, *file, &mut parsed);
            let Some(source_file) = ast::SourceFile::cast(root) else {
                continue;
            };
            let mut targets = Vec::new();
            let mut file_details = Vec::new();
            for import in source_file.import_decls() {
                let Some(path) = import.path() else {
                    continue;
                };
                let path = path.syntax().text().to_string().trim().to_string();
                let module_alias = import.alias().map(|token| token.text().to_string());
                let Some(&target) = module_paths.get(&path) else {
                    diagnostics.error(
                        DiagCode::ModuleNotFound,
                        *file,
                        0,
                        1,
                        format!("module `{path}` was not found in the workspace"),
                    );
                    continue;
                };
                let mut items = Vec::new();
                if let Some(list) = import.import_list() {
                    let kri = self.kri_interface(target).clone();
                    let item_tree = self.item_tree(target).clone();
                    for item in list.import_items() {
                        let Some(name) = item.name() else {
                            continue;
                        };
                        let name_text = name.text().to_string();
                        let alias = item.alias().map(|token| token.text().to_string());
                        items.push((name_text.clone(), alias));
                        let symbol = self.interner.intern(&name_text);
                        let exported = kri
                            .exported_functions
                            .iter()
                            .any(|function| function.name == symbol)
                            || kri.exported_types.iter().any(|ty| ty.name == symbol)
                            || kri.exported_enums.iter().any(|item| item.name == symbol)
                            || kri.exported_units.iter().any(|unit| unit.name == symbol);
                        if !exported {
                            let declared = item_tree
                                .functions
                                .iter()
                                .any(|function| function.name == symbol)
                                || item_tree.types.iter().any(|ty| ty.name == symbol)
                                || item_tree.enums.iter().any(|item| item.name == symbol)
                                || item_tree.units.iter().any(|unit| unit.name == symbol);
                            let code = if declared {
                                DiagCode::SymbolNotExported
                            } else {
                                DiagCode::UndefinedSymbol
                            };
                            diagnostics.error(
                                code,
                                *file,
                                0,
                                1,
                                format!("`{name_text}` is not exported by module `{path}`"),
                            );
                        }
                    }
                }
                file_details.push(ImportDetail {
                    path: path.clone(),
                    module_alias,
                    items,
                });
                targets.push(path);
            }
            imports.insert(*file, targets);
            details.insert(*file, file_details);
        }

        let mut order = Vec::new();
        let mut visiting = BTreeMap::<FileId, u8>::new();
        let mut cyclic = Vec::new();
        self.dfs_imports(
            entry,
            &imports,
            &module_paths,
            &mut visiting,
            &mut order,
            &mut cyclic,
        );
        for file in cyclic {
            diagnostics.error(
                DiagCode::CyclicModuleImport,
                file,
                0,
                1,
                "cyclic module import dependency detected",
            );
        }
        if self.policy.is_some() {
            self.check_policy(&module_paths, &imports, &mut diagnostics);
        }

        for file in &order {
            let path = self.module_path_of(*file);
            let mut deps = BTreeMap::new();
            for target in imports.get(file).into_iter().flatten() {
                if let Some(target_file) = module_paths.get(target) {
                    let kri = self.kri_interface(*target_file);
                    deps.insert(target.clone(), kri.kri_hash);
                }
            }
            let same_key = self
                .files
                .get(file)
                .and_then(|entry| entry.workspace_key.as_ref())
                .is_some_and(|key| key == &deps);
            if !same_key && let Some(entry) = self.files.get_mut(file) {
                entry.typed = None;
                entry.diagnostics = None;
                entry.workspace_key = Some(deps);
            }
            let had_typed = self
                .files
                .get(file)
                .is_some_and(|entry| entry.typed.is_some());
            let env = self.import_env(details.get(file), &module_paths);
            let diagnosed = {
                let (_, file_diagnostics) = self.check_file_with_imports(*file, &env);
                file_diagnostics.items().to_vec()
            };
            for diagnostic in diagnosed {
                diagnostics.push(diagnostic);
            }
            if !had_typed {
                *self.file_q4_runs.entry(*file).or_insert(0) += 1;
            }
            let _ = path;
        }
        diagnostics.sort_deterministic();
        WorkspaceCheckResult { diagnostics, order }
    }

    fn import_env(
        &self,
        details: Option<&Vec<ImportDetail>>,
        module_paths: &BTreeMap<String, FileId>,
    ) -> ImportedModuleEnv {
        let mut env = ImportedModuleEnv::default();
        for detail in details.into_iter().flatten() {
            let Some(&target_file) = module_paths.get(&detail.path) else {
                continue;
            };
            let Some(entry) = self.files.get(&target_file) else {
                continue;
            };
            let (Some(typed), Some(item_tree)) = (entry.typed.clone(), entry.item_tree.clone())
            else {
                continue;
            };
            let mut selectors = Vec::new();
            for (name, alias) in &detail.items {
                let symbol = self.interner.intern(name);
                let Some(kind) = import_kind(&item_tree, symbol) else {
                    continue;
                };
                if !import_exported(&item_tree, symbol, kind) {
                    continue;
                }
                let alias = self.interner.intern(alias.as_deref().unwrap_or(name));
                selectors.push(ImportedSelector {
                    kind,
                    name: symbol,
                    alias,
                });
            }
            let module_alias = detail
                .module_alias
                .as_deref()
                .map(|alias| self.interner.intern(alias));
            env.modules.push(ImportedModule {
                path: detail.path.clone(),
                typed,
                item_tree,
                selectors,
                module_alias,
            });
        }
        env
    }

    fn module_path_of(&self, file: FileId) -> String {
        self.files
            .get(&file)
            .and_then(|entry| entry.kri.as_ref())
            .and_then(|kri| kri.module_path.as_ref())
            .map(|symbols| {
                symbols
                    .iter()
                    .map(|symbol| self.interner.resolve(*symbol, str::to_string))
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .unwrap_or_default()
    }

    fn dfs_imports(
        &self,
        file: FileId,
        imports: &BTreeMap<FileId, Vec<String>>,
        module_paths: &BTreeMap<String, FileId>,
        visiting: &mut BTreeMap<FileId, u8>,
        order: &mut Vec<FileId>,
        cyclic: &mut Vec<FileId>,
    ) {
        match visiting.get(&file).copied().unwrap_or(0) {
            1 => {
                cyclic.push(file);
                return;
            }
            2 => return,
            _ => {}
        }
        visiting.insert(file, 1);
        for target in imports.get(&file).into_iter().flatten() {
            if let Some(target_file) = module_paths.get(target).copied() {
                self.dfs_imports(target_file, imports, module_paths, visiting, order, cyclic);
            }
        }
        visiting.insert(file, 2);
        if !order.contains(&file) {
            order.push(file);
        }
    }

    fn check_policy(
        &mut self,
        module_paths: &BTreeMap<String, FileId>,
        imports: &BTreeMap<FileId, Vec<String>>,
        diagnostics: &mut DiagnosticBag,
    ) {
        let Some(policy) = self.policy.clone() else {
            return;
        };
        for (path, file) in module_paths {
            for target in imports.get(file).into_iter().flatten() {
                if !policy.edge_allowed(path, target) {
                    diagnostics.error(
                        DiagCode::ArchitecturalLayerViolation,
                        *file,
                        0,
                        1,
                        format!("layer of `{path}` may not import `{target}`"),
                    );
                }
            }
            let mut effects = Vec::new();
            if let Some(tree) = self
                .files
                .get(file)
                .and_then(|entry| entry.item_tree.as_ref())
            {
                for function in &tree.functions {
                    for effect in &function.effects.allowed {
                        effects.push(self.interner.resolve(*effect, str::to_string));
                    }
                }
            }
            for effect in effects {
                if policy.banned_effect(path, &effect) {
                    diagnostics.error(
                        DiagCode::SupplyChainCapabilityBreach,
                        *file,
                        0,
                        1,
                        format!("`{path}` exceeds ceiling `-{effect}`"),
                    );
                }
            }
        }
    }

    pub fn parse_cst(&mut self, file: FileId) -> &KorNode {
        self.ensure_file(file);
        if self
            .files
            .get(&file)
            .is_some_and(|entry| entry.parse.is_none())
        {
            self.stats.q1_runs = self.stats.q1_runs.saturating_add(1);
            let mut diagnostics = DiagnosticBag::default();
            let root = {
                let entry = self.files.get(&file);
                entry
                    .map(|entry| parse(&entry.text, file, &mut diagnostics))
                    .unwrap_or_else(|| parse("", file, &mut diagnostics))
            };
            if let Some(entry) = self.files.get_mut(&file) {
                entry.parse = Some(root);
                entry.parse_diagnostics = diagnostics;
            }
        }
        self.files
            .get(&file)
            .and_then(|entry| entry.parse.as_ref())
            .unwrap_or(&self.fallback_parse)
    }

    pub fn item_tree(&mut self, file: FileId) -> &ItemTree {
        self.ensure_file(file);
        self.parse_cst(file);
        if self
            .files
            .get(&file)
            .is_some_and(|entry| entry.item_dirty || entry.item_tree.is_none())
        {
            self.recompute_item_tree(file);
        }
        self.files
            .get(&file)
            .and_then(|entry| entry.item_tree.as_ref())
            .unwrap_or(&self.fallback_item)
    }

    pub fn kri_interface(&mut self, file: FileId) -> &KriInterface {
        let _ = self.item_tree(file);
        if self
            .files
            .get(&file)
            .is_some_and(|entry| entry.kri.is_none())
        {
            let interface = {
                let entry = self.files.get(&file);
                entry
                    .and_then(|entry| entry.item_tree.as_ref())
                    .map(|item| kri_from_item_tree(item, &self.interner))
            };
            if let Some(interface) = interface
                && let Some(entry) = self.files.get_mut(&file)
            {
                entry.kri = Some(interface);
                self.stats.q3_runs = self.stats.q3_runs.saturating_add(1);
            }
        }
        self.files
            .get(&file)
            .and_then(|entry| entry.kri.as_ref())
            .unwrap_or(&self.fallback_kri)
    }

    pub fn check_file(&mut self, file: FileId) -> (&TypedModule, &DiagnosticBag) {
        let _ = self.item_tree(file);
        let _ = self.kri_interface(file);
        if self
            .files
            .get(&file)
            .is_some_and(|entry| entry.typed.is_none())
        {
            let (typed, mut diagnostics) = {
                let entry = self.files.get(&file);
                let Some(entry) = entry else {
                    return (&self.fallback_typed, &self.fallback_diagnostics);
                };
                let Some(hir) = entry.hir.as_ref() else {
                    return (&self.fallback_typed, &self.fallback_diagnostics);
                };
                let Some(item) = entry.item_tree.as_ref() else {
                    return (&self.fallback_typed, &self.fallback_diagnostics);
                };
                let (typed, diagnostics) = check_module(hir, item, file, &self.interner);
                (typed, diagnostics)
            };
            if let Some(entry) = self.files.get(&file) {
                for diagnostic in entry.parse_diagnostics.items() {
                    diagnostics.push(diagnostic.clone());
                }
            }
            diagnostics.sort_deterministic();
            if let Some(entry) = self.files.get_mut(&file) {
                entry.typed = Some(typed);
                entry.diagnostics = Some(diagnostics);
                self.stats.q4_runs = self.stats.q4_runs.saturating_add(1);
            }
        }
        let entry = self.files.get(&file);
        match entry {
            Some(entry) => (
                entry.typed.as_ref().unwrap_or(&self.fallback_typed),
                entry
                    .diagnostics
                    .as_ref()
                    .unwrap_or(&self.fallback_diagnostics),
            ),
            None => (&self.fallback_typed, &self.fallback_diagnostics),
        }
    }

    /// Q4 for a module that imports symbols from already checked modules.
    pub fn check_file_with_imports(
        &mut self,
        file: FileId,
        imports: &ImportedModuleEnv,
    ) -> (&TypedModule, &DiagnosticBag) {
        if imports.is_empty() {
            return self.check_file(file);
        }
        let _ = self.item_tree(file);
        let _ = self.kri_interface(file);
        let key = imports_fingerprint(imports);
        let stale = self
            .files
            .get(&file)
            .is_some_and(|entry| entry.typed.is_none() || entry.import_key != Some(key));
        if stale {
            let (hir, item) = match self.files.get(&file) {
                Some(entry) => match (entry.hir.clone(), entry.item_tree.clone()) {
                    (Some(hir), Some(item)) => (hir, item),
                    _ => return (&self.fallback_typed, &self.fallback_diagnostics),
                },
                None => return (&self.fallback_typed, &self.fallback_diagnostics),
            };
            let (typed, mut diagnostics) =
                check_module_with_imports(&hir, &item, file, &self.interner, imports);
            if let Some(entry) = self.files.get(&file) {
                for diagnostic in entry.parse_diagnostics.items() {
                    diagnostics.push(diagnostic.clone());
                }
            }
            diagnostics.sort_deterministic();
            if let Some(entry) = self.files.get_mut(&file) {
                entry.typed = Some(typed);
                entry.diagnostics = Some(diagnostics);
                entry.import_key = Some(key);
                self.stats.q4_runs = self.stats.q4_runs.saturating_add(1);
            }
        }
        let entry = self.files.get(&file);
        match entry {
            Some(entry) => (
                entry.typed.as_ref().unwrap_or(&self.fallback_typed),
                entry
                    .diagnostics
                    .as_ref()
                    .unwrap_or(&self.fallback_diagnostics),
            ),
            None => (&self.fallback_typed, &self.fallback_diagnostics),
        }
    }

    fn ensure_file(&mut self, file: FileId) {
        self.files
            .entry(file)
            .or_insert_with(|| FileEntry::new(format!("file-{}", file.0), String::new()));
    }

    fn recompute_item_tree(&mut self, file: FileId) {
        let old_hash = self
            .files
            .get(&file)
            .and_then(|entry| entry.item_tree.as_ref())
            .map(|item| item.hash);
        let root = self.files.get(&file).and_then(|entry| entry.parse.clone());
        let Some(root) = root else {
            return;
        };
        let Some(source_file) = ast::SourceFile::cast(root) else {
            return;
        };
        let (item, _, hir) = lower_cst_to_hir(file, &source_file, &self.interner);
        let same_item_hash = old_hash.is_some_and(|hash| hash == item.hash);
        if let Some(entry) = self.files.get_mut(&file) {
            if !same_item_hash {
                entry.kri = None;
                entry.typed = None;
                entry.diagnostics = None;
            }
            entry.item_tree = Some(item);
            entry.item_dirty = false;
            entry.hir = Some(hir);
        }
        self.stats.q2_runs = self.stats.q2_runs.saturating_add(1);
    }
}

impl Default for QueryDb {
    fn default() -> Self {
        Self::new()
    }
}

fn empty_item_tree() -> ItemTree {
    ItemTree {
        module_path: None,
        profiles: kor_hir::ProfileSet::default(),
        imports: Vec::new(),
        realms: Vec::new(),
        types: Vec::new(),
        interfaces: Vec::new(),
        enums: Vec::new(),
        meta_consts: Vec::new(),
        units: Vec::new(),
        functions: Vec::new(),
        extern_funcs: Vec::new(),
        type_aliases: Vec::new(),
        hash: ContentHash::of_bytes(b""),
    }
}

fn imports_fingerprint(imports: &ImportedModuleEnv) -> ContentHash {
    let mut text = String::new();
    for module in &imports.modules {
        text.push_str(&module.path);
        text.push('|');
        text.push_str(&format!("{:?}", module.item_tree.hash));
        if let Some(alias) = module.module_alias {
            text.push_str(&format!("|a:{alias:?}"));
        }
        for selector in &module.selectors {
            text.push_str(&format!(
                "|{:?}:{:?}:{:?}",
                selector.kind, selector.name, selector.alias
            ));
        }
        text.push(';');
    }
    ContentHash::of_bytes(text.as_bytes())
}

fn import_kind(item: &ItemTree, name: kor_base::SymId) -> Option<ImportedKind> {
    if item.extern_funcs.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Extern);
    }
    if item
        .functions
        .iter()
        .any(|function| function.name == name && function.owner_type.is_none())
    {
        return Some(ImportedKind::Function);
    }
    if item.interfaces.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Interface);
    }
    if item.meta_consts.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::MetaConst);
    }
    if item.types.iter().any(|ty| ty.name == name) {
        return Some(ImportedKind::Type);
    }
    if item.type_aliases.iter().any(|alias| alias.name == name) {
        return Some(ImportedKind::TypeAlias);
    }
    if item.enums.iter().any(|decl| decl.name == name) {
        return Some(ImportedKind::Enum);
    }
    if item.units.iter().any(|unit| unit.name == name) {
        return Some(ImportedKind::Unit);
    }
    None
}

fn import_exported(item: &ItemTree, name: kor_base::SymId, kind: ImportedKind) -> bool {
    use kor_hir::Visibility;
    match kind {
        ImportedKind::Function => item.functions.iter().any(|function| {
            function.name == name
                && function.owner_type.is_none()
                && function.visibility == Visibility::Export
        }),
        ImportedKind::Extern => item
            .extern_funcs
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Type => item
            .types
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Interface => item
            .interfaces
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::MetaConst => item
            .meta_consts
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Enum => item
            .enums
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::Unit => item
            .units
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
        ImportedKind::TypeAlias => item
            .type_aliases
            .iter()
            .any(|decl| decl.name == name && decl.visibility == Visibility::Export),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "module demo\nexport func main(): i32 {\n  return 1\n}\nprivate func helper(x: i32): i32 {\n  return x\n}\n";

    fn db_with(source: &str) -> QueryDb {
        let mut db = QueryDb::new();
        db.set_file_text(FileId(0), "test.kr".into(), source.into());
        db
    }

    #[test]
    fn barrier1_body_edit_preserves_item_tree_hash() {
        let mut db = db_with(SOURCE);
        let item_hash = db.item_tree(FileId(0)).hash;
        let _ = db.kri_interface(FileId(0));
        let q3_runs = db.stats().q3_runs;

        db.set_file_text(
            FileId(0),
            "test.kr".into(),
            SOURCE.replace("return 1", "return 2"),
        );
        assert_eq!(db.item_tree(FileId(0)).hash, item_hash);
        assert_eq!(db.stats().q3_runs, q3_runs);
    }

    #[test]
    fn barrier2_private_sig_edit_preserves_kri_hash() {
        let mut db = db_with(SOURCE);
        let item_hash = db.item_tree(FileId(0)).hash;
        let kri_hash = db.kri_interface(FileId(0)).kri_hash;

        db.set_file_text(
            FileId(0),
            "test.kr".into(),
            SOURCE.replace("helper(x: i32)", "helper(x: i64)"),
        );
        assert_ne!(db.item_tree(FileId(0)).hash, item_hash);
        assert_eq!(db.kri_interface(FileId(0)).kri_hash, kri_hash);
    }

    #[test]
    fn export_sig_edit_invalidates_kri_hash() {
        let mut db = db_with(SOURCE);
        let kri_hash = db.kri_interface(FileId(0)).kri_hash;

        db.set_file_text(
            FileId(0),
            "test.kr".into(),
            SOURCE.replace("main(): i32", "main(): i64"),
        );
        assert_ne!(db.kri_interface(FileId(0)).kri_hash, kri_hash);
    }

    #[test]
    fn q1_to_q4_run_once_per_unchanged_file() {
        let mut db = db_with(SOURCE);
        let _ = db.parse_cst(FileId(0));
        let _ = db.item_tree(FileId(0));
        let _ = db.kri_interface(FileId(0));
        let (_, diagnostics) = db.check_file(FileId(0));
        assert!(!diagnostics.has_errors());
        let stats = db.stats();
        assert_eq!(stats.q1_runs, 1);
        assert_eq!(stats.q2_runs, 1);
        assert_eq!(stats.q3_runs, 1);
        assert_eq!(stats.q4_runs, 1);
    }

    const MATH_SOURCE: &str = "module math.lib\nprivate func helper(x: i32): i32 {\n  return x + 1\n}\nexport func scale(x: i32): i32 {\n  return helper(x) * 2\n}\n";
    const APP_SOURCE: &str = "module app.main\nimport math.lib { scale }\nexport func main(): i32 {\n  return scale(2)\n}\n";

    fn workspace_db() -> QueryDb {
        let mut db = QueryDb::new();
        db.register_file(FileId(0), "math.kr".into(), MATH_SOURCE.into());
        db.register_file(FileId(1), "main.kr".into(), APP_SOURCE.into());
        db
    }

    #[test]
    fn cross_module_barrier2_skips_dependent_recheck() {
        let mut db = workspace_db();
        let result = db.check_workspace(FileId(1));
        assert!(result.order.contains(&FileId(1)));
        let app_runs = db.file_q4_runs(FileId(1));
        assert_eq!(app_runs, 1);

        db.update_file(
            FileId(0),
            MATH_SOURCE.replace("return x + 1", "return x + 2"),
        );
        let _ = db.check_workspace(FileId(1));
        assert_eq!(db.file_q4_runs(FileId(1)), app_runs);
    }

    #[test]
    fn cross_module_export_change_invalidates_dependent() {
        let mut db = workspace_db();
        let _ = db.check_workspace(FileId(1));
        let app_runs = db.file_q4_runs(FileId(1));

        db.update_file(
            FileId(0),
            MATH_SOURCE.replace("scale(x: i32): i32", "scale(x: i32, y: i32): i32"),
        );
        let _ = db.check_workspace(FileId(1));
        assert!(db.file_q4_runs(FileId(1)) > app_runs);
    }

    #[test]
    fn workspace_policy_enforces_layers_and_ceilings() {
        let mut db = QueryDb::new();
        db.register_file(
            FileId(0),
            "core/leaf.kr".into(),
            "module core.leaf\nexport func alloc(): i32 ! Alloc {\n  return 1\n}\n".into(),
        );
        db.register_file(
            FileId(1),
            "main.kr".into(),
            "module app.main\nimport core.leaf { alloc }\nexport func main(): i32 {\n  return alloc()\n}\n".into(),
        );
        db.set_workspace_policy(Some(
            WorkspacePolicy::parse(
                "workspace \"policy\" {\n  layer core {\n    modules = [\"core.*\"]\n    allow = []\n    ceilings = [\"-Alloc\"]\n  }\n  layer app {\n    modules = [\"app.*\"]\n    allow = []\n  }\n}\n",
            )
            .unwrap(),
        ));
        let result = db.check_workspace(FileId(1));
        let codes = result
            .diagnostics
            .items()
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>();
        assert!(codes.contains(&DiagCode::ArchitecturalLayerViolation));
        assert!(codes.contains(&DiagCode::SupplyChainCapabilityBreach));
    }
}
