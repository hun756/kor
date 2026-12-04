//! `textDocument/definition`: jump to the resolved target's selection range.

use std::path::Path;

use serde_json::{Value, json};

use crate::features::resolve::resolve_target;
use crate::position::{LspPosition, lsp_pos_to_byte_offset, range_to_json};
use crate::state::WorkspaceEngine;
use crate::uri::path_to_file_uri;

pub fn definition(
    engine: &mut WorkspaceEngine,
    path: &Path,
    position: LspPosition,
) -> Option<Value> {
    let id = engine.file_id(path)?;
    let source = engine.source(id)?.to_string();
    let offset = lsp_pos_to_byte_offset(&source, position);
    let target = resolve_target(engine, id, &source, offset)?;
    let target_source = engine.source(target.module_id).unwrap_or("");
    Some(json!({
        "uri": path_to_file_uri(&target.path),
        "range": range_to_json(target_source, target.selection.start, target.selection.end)
    }))
}
