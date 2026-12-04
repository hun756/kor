//! `textDocument/formatting`: a single whole-document edit from `kor-fmt`.

use std::path::Path;

use serde_json::{Value, json};

use crate::position::range_to_json;
use crate::state::WorkspaceEngine;

pub fn formatting(engine: &mut WorkspaceEngine, path: &Path) -> Value {
    let Some(id) = engine.file_id(path) else {
        return json!([]);
    };
    let source = engine.source(id).unwrap_or("").to_string();
    let Ok(formatted) = kor_fmt::format_source(&source, &kor_fmt::FormatOptions::default()) else {
        return json!([]);
    };
    if formatted == source {
        return json!([]);
    }
    json!([{
        "range": range_to_json(&source, 0, u32::try_from(source.len()).unwrap_or(u32::MAX)),
        "newText": formatted
    }])
}
