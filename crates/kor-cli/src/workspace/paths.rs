//! Filesystem and module-name helpers for workspace discovery.

use std::path::{Path, PathBuf};

use kor_db::WorkspacePolicy;
use kor_syntax::{AstNode, ast};

pub(super) fn find_workspace(start: &Path) -> (PathBuf, Option<WorkspacePolicy>) {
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

pub(super) fn resolve_module(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = path.replace('.', "/");
    [
        root.join(format!("{relative}.kr")),
        root.join("src").join(format!("{relative}.kr")),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

pub(super) fn module_name(source_file: &ast::SourceFile, path: &Path) -> String {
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
