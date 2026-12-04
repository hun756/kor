//! LSP queries over `QueryDb`, the CST, and item trees.

use std::path::{Path, PathBuf};

use kor_base::{FileId, SymId, TextSpan};
use kor_syntax::{AstNode, KorNode, ast};

use crate::state::WorkspaceEngine;

mod completion;
mod formatting;
mod hover;
mod navigation;
mod render;
mod resolve;
mod scope;
mod symbols;
mod target;

pub use completion::completion;
pub use formatting::formatting;
pub use hover::hover;
pub use navigation::definition;
pub use symbols::document_symbols;

#[derive(Clone)]
pub(crate) struct ModuleView {
    pub(crate) id: FileId,
    pub(crate) path: PathBuf,
    pub(crate) source: String,
    pub(crate) items: kor_hir::ItemTree,
    pub(crate) module: String,
}

#[derive(Clone)]
pub(crate) struct ImportSpec {
    pub(crate) path: String,
    pub(crate) alias: Option<String>,
    pub(crate) items: Vec<(String, Option<String>)>,
}

pub(crate) fn modules(engine: &mut WorkspaceEngine) -> Vec<ModuleView> {
    let paths = engine.paths().map(Path::to_path_buf).collect::<Vec<_>>();
    let mut modules = Vec::new();
    for path in paths {
        let Some(id) = engine.file_id(&path) else {
            continue;
        };
        let Some(source) = engine.source(id).map(str::to_string) else {
            continue;
        };
        let items = engine.item_tree(id);
        let module = engine.module_path(id).unwrap_or_default();
        modules.push(ModuleView {
            id,
            path,
            source,
            items,
            module,
        });
    }
    modules
}

pub(crate) fn import_specs(root: &KorNode) -> Vec<ImportSpec> {
    let Some(source_file) = ast::SourceFile::cast(root.clone()) else {
        return Vec::new();
    };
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
            let alias = import.alias().map(|token| token.text().to_string());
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
            Some(ImportSpec { path, alias, items })
        })
        .collect()
}

pub(crate) fn name_of(engine: &WorkspaceEngine, symbol: SymId) -> String {
    engine.interner().resolve(symbol, str::to_string)
}

pub(crate) fn name_span(source: &str, span: TextSpan, name: &str) -> Option<TextSpan> {
    let start = usize::try_from(span.start).ok()?;
    let end = usize::try_from(span.end).ok()?.min(source.len());
    let text = source.get(start..end)?;
    let mut search = 0;
    while let Some(relative) = text[search..].find(name) {
        let index = search + relative;
        let before_ok = index == 0 || !text[..index].chars().next_back().is_some_and(is_ident_char);
        let after = index + name.len();
        let after_ok =
            after >= text.len() || !text[after..].chars().next().is_some_and(is_ident_char);
        if before_ok && after_ok {
            return Some(TextSpan::new(
                span.start + u32::try_from(index).unwrap_or(0),
                span.start + u32::try_from(after).unwrap_or(0),
            ));
        }
        search = after;
    }
    None
}

pub(crate) fn find_decl_span(source: &str, prefix: &str, name: &str) -> Option<TextSpan> {
    let needle = format!("{prefix}{name}");
    let start = source.find(&needle)?;
    let end = source[start..]
        .find(['\n', ';'])
        .map_or(source.len(), |length| start + length);
    Some(TextSpan::new(
        u32::try_from(start).ok()?,
        u32::try_from(end).ok()?,
    ))
}

pub(crate) fn is_ident_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

pub(crate) fn base_type_name(ty: &str) -> Option<String> {
    let base = ty.split(['<', '[', '?', ' ', '(']).next()?.trim();
    (!base.is_empty() && base != "const").then(|| base.to_string())
}
