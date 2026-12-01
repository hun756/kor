#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Incremental QueryDb for Q1..Q4 with deterministic early-cut barriers.

use std::collections::BTreeMap;

use kor_base::{ContentHash, FileId, Interner};
use kor_diag::DiagnosticBag;
use kor_hir::{HirModule, ItemTree, KriInterface, kri_from_item_tree, lower_cst_to_hir};
use kor_parser::parse;
use kor_sema::{TypedModule, check_module};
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
        }
    }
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
        types: Vec::new(),
        enums: Vec::new(),
        functions: Vec::new(),
        hash: ContentHash::of_bytes(b""),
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
}
