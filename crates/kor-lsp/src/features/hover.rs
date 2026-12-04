//! `textDocument/hover`: the resolved declaration plus its doc comment.

use std::path::Path;

use serde_json::{Value, json};

use crate::features::modules;
use crate::features::resolve::resolve_target;
use crate::position::{LspPosition, lsp_pos_to_byte_offset, range_to_json};
use crate::state::WorkspaceEngine;

pub fn hover(engine: &mut WorkspaceEngine, path: &Path, position: LspPosition) -> Option<Value> {
    let id = engine.file_id(path)?;
    let source = engine.source(id)?.to_string();
    let offset = lsp_pos_to_byte_offset(&source, position);
    let target = resolve_target(engine, id, &source, offset)?;
    let module = modules(engine)
        .into_iter()
        .find(|module| module.id == target.module_id)?;
    let mut value = format!("```kor\n{}\n```", target.kind.code(&target.name));
    if let Some(doc) = doc_for(&module.source, target.span.start) {
        value.push_str("\n\n");
        value.push_str(&doc);
    }
    Some(json!({
        "contents": { "kind": "markdown", "value": value },
        "range": range_to_json(&module.source, target.selection.start, target.selection.end)
    }))
}

fn doc_for(source: &str, start: u32) -> Option<String> {
    let start = usize::try_from(start).ok()?.min(source.len());
    let before = source.get(..start)?;
    let mut lines = before.lines().rev().map(str::trim).peekable();
    while lines.peek().is_some_and(|line| line.is_empty()) {
        lines.next();
    }
    let mut docs = Vec::new();
    for line in lines {
        if let Some(text) = line.strip_prefix("///") {
            docs.push(text.trim().to_string());
        } else {
            break;
        }
    }
    if docs.is_empty() {
        None
    } else {
        docs.reverse();
        Some(docs.join("\n"))
    }
}
