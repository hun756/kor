//! Workspace loading, in-memory overlays, and diagnostic snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kor_base::FileId;
use kor_db::{QueryDb, WorkspacePolicy};
use kor_diag::Diagnostic;
use kor_hir::{HirModule, ItemTree};
use kor_sema::TypedModule;
use kor_syntax::KorNode;

#[derive(Debug)]
pub struct WorkspaceEngine {
    db: QueryDb,
    root: PathBuf,
    files: BTreeMap<PathBuf, FileId>,
    paths: BTreeMap<FileId, PathBuf>,
    open_docs: BTreeMap<PathBuf, String>,
    loaded: bool,
    entry: Option<FileId>,
}

impl Default for WorkspaceEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceEngine {
    pub fn new() -> Self {
        Self {
            db: QueryDb::new(),
            root: PathBuf::new(),
            files: BTreeMap::new(),
            paths: BTreeMap::new(),
            open_docs: BTreeMap::new(),
            loaded: false,
            entry: None,
        }
    }

    pub fn open_document(&mut self, path: PathBuf, text: String) {
        let path = normalize(path);
        if !self.loaded {
            self.load(&path);
        }
        if !self.files.contains_key(&path) {
            self.add_file(&path, &text);
        }
        if let Some(id) = self.files.get(&path).copied() {
            self.db.update_file(id, text.clone());
            if self.entry.is_none() {
                self.entry = Some(id);
            }
        }
        self.open_docs.insert(path, text);
    }

    pub fn change_document(&mut self, path: &Path, text: String) {
        let path = normalize(path.to_path_buf());
        if let Some(id) = self.files.get(&path).copied() {
            self.db.update_file(id, text.clone());
        }
        self.open_docs.insert(path, text);
    }

    pub fn close_document(&mut self, path: &Path) {
        self.open_docs.remove(&normalize(path.to_path_buf()));
    }

    pub fn file_id(&self, path: &Path) -> Option<FileId> {
        self.files.get(&normalize(path.to_path_buf())).copied()
    }

    pub fn path(&self, id: FileId) -> Option<&Path> {
        self.paths.get(&id).map(PathBuf::as_path)
    }

    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.files.keys().map(PathBuf::as_path)
    }

    pub fn source(&self, id: FileId) -> Option<&str> {
        self.db.file_text(id)
    }

    pub fn source_for(&self, path: &Path) -> Option<&str> {
        self.file_id(path).and_then(|id| self.source(id))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn root_node(&mut self, id: FileId) -> KorNode {
        self.db.parse_cst(id).clone()
    }

    pub fn item_tree(&mut self, id: FileId) -> ItemTree {
        self.db.item_tree(id).clone()
    }

    pub fn hir(&mut self, id: FileId) -> Option<HirModule> {
        self.db.hir(id).cloned()
    }

    pub fn typed(&mut self, id: FileId) -> TypedModule {
        if let Some(entry) = self.entry {
            let _ = self.db.check_workspace(entry);
        }
        self.db.check_file(id).0.clone()
    }

    pub fn interner(&self) -> &kor_base::Interner {
        self.db.interner()
    }

    pub fn module_path(&mut self, id: FileId) -> Option<String> {
        let symbols = self.db.kri_interface(id).module_path.clone()?;
        Some(
            symbols
                .iter()
                .map(|symbol| self.interner().resolve(*symbol, str::to_string))
                .collect::<Vec<_>>()
                .join("."),
        )
    }

    pub fn module_paths(&mut self) -> BTreeMap<String, FileId> {
        let ids = self.paths.keys().copied().collect::<Vec<_>>();
        let mut modules = BTreeMap::new();
        for id in ids {
            if let Some(path) = self.module_path(id)
                && !path.is_empty()
            {
                modules.insert(path, id);
            }
        }
        modules
    }

    pub fn diagnostics(&mut self) -> Vec<(PathBuf, Vec<Diagnostic>)> {
        let Some(entry) = self.entry else {
            return Vec::new();
        };
        let result = self.db.check_workspace(entry);
        let mut grouped = BTreeMap::<FileId, Vec<Diagnostic>>::new();
        for id in self.paths.keys() {
            grouped.insert(*id, Vec::new());
        }
        for diagnostic in result.diagnostics.items() {
            let file = diagnostic
                .labels
                .first()
                .map(|label| label.span.file)
                .or_else(|| result.order.first().copied())
                .unwrap_or(entry);
            grouped.entry(file).or_default().push(diagnostic.clone());
        }
        grouped
            .into_iter()
            .filter_map(|(id, diagnostics)| {
                self.paths.get(&id).cloned().map(|path| (path, diagnostics))
            })
            .collect()
    }

    pub fn q4_runs(&self, path: &Path) -> u32 {
        self.file_id(path)
            .map(|id| self.db.file_q4_runs(id))
            .unwrap_or(0)
    }

    fn load(&mut self, entry: &Path) {
        let root = workspace_root(entry);
        self.root = root.clone();
        let mut candidates = BTreeSet::new();
        let mut files = Vec::new();
        collect_kr_files(&root, &mut files);
        candidates.extend(files);
        candidates.insert(entry.to_path_buf());
        let ordered = candidates.into_iter().collect::<Vec<_>>();
        for path in ordered {
            let source = self
                .open_docs
                .get(&path)
                .cloned()
                .or_else(|| std::fs::read_to_string(&path).ok());
            let Some(source) = source else {
                continue;
            };
            self.add_file(&path, &source);
        }
        if let Ok(policy_source) = std::fs::read_to_string(root.join("kor.ws"))
            && let Ok(policy) = WorkspacePolicy::parse(&policy_source)
        {
            self.db.set_workspace_policy(Some(policy));
        }
        self.entry = self
            .files
            .get(entry)
            .copied()
            .or_else(|| self.files.values().next().copied());
        self.loaded = true;
    }

    fn add_file(&mut self, path: &Path, source: &str) {
        let id = FileId(
            self.files
                .values()
                .map(|id| id.0)
                .max()
                .map_or(0, |max| max.saturating_add(1)),
        );
        self.files.insert(path.to_path_buf(), id);
        self.paths.insert(id, path.to_path_buf());
        self.db
            .set_file_text(id, path.display().to_string(), source.to_string());
    }
}

fn normalize(path: PathBuf) -> PathBuf {
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let text = path.to_string_lossy();
    if cfg!(windows)
        && let Some(stripped) = text.strip_prefix("\\\\?\\")
    {
        return PathBuf::from(stripped);
    }
    path
}

fn workspace_root(entry: &Path) -> PathBuf {
    let mut directory = entry
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    loop {
        if directory.join("kor.ws").is_file() {
            return directory;
        }
        if !directory.pop() {
            break;
        }
    }
    entry
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn collect_kr_files(directory: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "kr") {
            out.push(path);
        }
    }
}
