//! JSON-RPC request dispatch for the KOR language server.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::features;
use crate::position::{LspPosition, byte_offset_to_lsp_pos, range_to_json};
use crate::snapshot::{
    Snapshot, SnapshotDiagnostic, SnapshotSymbol, normalize_path, paths_match, snapshot_byte_offset,
};
use crate::state::WorkspaceEngine;
use crate::transport::{read_message, write_message};
use crate::uri::{file_uri_to_path, path_to_file_uri};

pub fn run_server<R: BufRead, W: Write>(reader: R, writer: W) -> io::Result<()> {
    run_server_with_worker(reader, writer, None)
}

pub fn run_server_with_worker<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    worker: Option<PathBuf>,
) -> io::Result<()> {
    let mut engine = WorkspaceEngine::new();
    let mut snapshot: Option<Snapshot> = None;
    let mut shutdown = false;
    while let Some(message) = read_message(&mut reader)? {
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => respond(
                &mut writer,
                id,
                json!({
                    "capabilities": {
                        "textDocumentSync": { "openClose": true, "change": 1, "save": true },
                        "hoverProvider": true,
                        "definitionProvider": true,
                        "documentSymbolProvider": true,
                        "inlayHintProvider": true,
                        "completionProvider": { "triggerCharacters": ["."] },
                        "documentFormattingProvider": true
                    },
                    "serverInfo": { "name": "kor-lsp", "version": env!("CARGO_PKG_VERSION") }
                }),
            )?,
            "initialized" => {}
            "shutdown" => {
                shutdown = true;
                respond(&mut writer, id, Value::Null)?;
            }
            "exit" => {
                return if shutdown {
                    Ok(())
                } else {
                    Err(io::Error::other("client exited without shutdown"))
                };
            }
            "textDocument/didOpen" => {
                let Some((path, text)) = open_params(&params) else {
                    continue;
                };
                engine.open_document(path.clone(), text);
                snapshot = refresh_snapshot(worker.as_deref(), &path);
                publish(&mut engine, &mut writer, snapshot.as_ref(), Some(&path))?;
            }
            "textDocument/didChange" => {
                let Some(path) = uri_param(&params) else {
                    continue;
                };
                let text = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .and_then(|changes| changes.first())
                    .and_then(|change| change.get("text"))
                    .and_then(Value::as_str);
                let Some(text) = text else {
                    continue;
                };
                engine.change_document(&path, text.to_string());
                snapshot = refresh_snapshot(worker.as_deref(), &path);
                publish(&mut engine, &mut writer, snapshot.as_ref(), Some(&path))?;
            }
            "textDocument/didSave" => {
                let path = uri_param(&params);
                if let Some(path) = &path {
                    snapshot = refresh_snapshot(worker.as_deref(), path);
                }
                publish(&mut engine, &mut writer, snapshot.as_ref(), path.as_deref())?;
            }
            "textDocument/didClose" => {
                if let Some(path) = uri_param(&params) {
                    engine.close_document(&path);
                    write_message(
                        &mut writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "textDocument/publishDiagnostics",
                            "params": { "uri": path_to_file_uri(&path), "diagnostics": [] }
                        }),
                    )?;
                }
            }
            "textDocument/hover" => {
                let result = if let Some((path, position)) = document_position(&params) {
                    let source = source_for_path(&engine, &path);
                    snapshot_hover(snapshot.as_ref(), &path, source.as_deref(), position)
                        .or_else(|| features::hover(&mut engine, &path, position))
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                respond(&mut writer, id, result)?;
            }
            "textDocument/inlayHint" => {
                let result = document_uri(&params)
                    .map(|path| {
                        let source = source_for_path(&engine, &path);
                        snapshot_inlay_hints(snapshot.as_ref(), &path, source.as_deref())
                    })
                    .unwrap_or_else(|| json!([]));
                respond(&mut writer, id, result)?;
            }
            "textDocument/definition" => {
                let result = document_position(&params)
                    .and_then(|(path, position)| features::definition(&mut engine, &path, position))
                    .unwrap_or(Value::Null);
                respond(&mut writer, id, result)?;
            }
            "textDocument/documentSymbol" => {
                let result = document_uri(&params)
                    .map(|path| features::document_symbols(&mut engine, &path))
                    .unwrap_or_else(|| json!([]));
                respond(&mut writer, id, result)?;
            }
            "textDocument/completion" => {
                let result = document_position(&params)
                    .map(|(path, position)| features::completion(&mut engine, &path, position))
                    .unwrap_or_else(|| json!({ "isIncomplete": false, "items": [] }));
                respond(&mut writer, id, result)?;
            }
            "textDocument/formatting" => {
                let result = document_uri(&params)
                    .map(|path| features::formatting(&mut engine, &path))
                    .unwrap_or_else(|| json!([]));
                respond(&mut writer, id, result)?;
            }
            _ => {
                if let Some(id) = id {
                    respond_error(&mut writer, id, -32601, "method not found")?;
                }
            }
        }
    }
    Ok(())
}

fn refresh_snapshot(worker: Option<&Path>, path: &Path) -> Option<Snapshot> {
    Snapshot::load(worker?, path)
}

fn source_for_path(engine: &WorkspaceEngine, path: &Path) -> Option<String> {
    engine
        .source_for(path)
        .map(str::to_string)
        .or_else(|| std::fs::read_to_string(path).ok())
}

fn respond<W: Write>(writer: &mut W, id: Option<Value>, result: Value) -> io::Result<()> {
    let Some(id) = id else {
        return Ok(());
    };
    write_message(
        writer,
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    )
}

fn respond_error<W: Write>(writer: &mut W, id: Value, code: i64, message: &str) -> io::Result<()> {
    write_message(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    )
}

fn publish<W: Write>(
    engine: &mut WorkspaceEngine,
    writer: &mut W,
    snapshot: Option<&Snapshot>,
    opened: Option<&Path>,
) -> io::Result<()> {
    if let Some(snapshot) = snapshot {
        return publish_snapshot(engine, writer, snapshot, opened);
    }
    for (path, diagnostics) in engine.diagnostics() {
        let uri = path_to_file_uri(&path);
        let items = diagnostics
            .iter()
            .map(|diagnostic| {
                let (start, end) = diagnostic
                    .labels
                    .first()
                    .map(|label| (label.span.span.start, label.span.span.end))
                    .unwrap_or((0, 1));
                let source = engine.source_for(&path).unwrap_or("");
                json!({
                    "range": crate::position::range_to_json(source, start, end),
                    "severity": match diagnostic.severity {
                        kor_diag::Severity::Error => 1,
                        kor_diag::Severity::Warning => 2,
                        kor_diag::Severity::Info => 3,
                    },
                    "code": diagnostic.code.as_str(),
                    "source": "kor",
                    "message": diagnostic.message
                })
            })
            .collect::<Vec<_>>();
        write_message(
            writer,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": { "uri": uri, "diagnostics": items }
            }),
        )?;
    }
    Ok(())
}

fn publish_snapshot<W: Write>(
    engine: &WorkspaceEngine,
    writer: &mut W,
    snapshot: &Snapshot,
    opened: Option<&Path>,
) -> io::Result<()> {
    let mut grouped: BTreeMap<PathBuf, Vec<Value>> = BTreeMap::new();
    for (path, diagnostic) in snapshot.diagnostics() {
        let item = snapshot_diagnostic_json(engine, snapshot, diagnostic);
        grouped.entry(path).or_default().push(item);
    }
    if let Some(opened) = opened {
        let present = grouped.keys().any(|existing| paths_match(existing, opened));
        if !present {
            grouped.insert(normalize_path(opened), Vec::new());
        }
    }
    for (path, diagnostics) in grouped {
        write_message(
            writer,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": { "uri": path_to_file_uri(&path), "diagnostics": diagnostics }
            }),
        )?;
    }
    Ok(())
}

fn snapshot_diagnostic_json(
    engine: &WorkspaceEngine,
    snapshot: &Snapshot,
    diagnostic: &SnapshotDiagnostic,
) -> Value {
    let path = snapshot.resolve_file(&diagnostic.file);
    let source = source_for_path(engine, &path);
    let range = snapshot_diag_range(source.as_deref(), diagnostic.line, diagnostic.col);
    let mut object = Map::new();
    object.insert("range".to_string(), range);
    object.insert("severity".to_string(), json!(1));
    object.insert("code".to_string(), json!(diagnostic.code));
    object.insert("source".to_string(), json!("kor"));
    object.insert("message".to_string(), json!(diagnostic.message));
    if !diagnostic.related.is_empty() {
        let related_items = diagnostic
            .related
            .iter()
            .map(|related| {
                let related_path = snapshot.resolve_file(&related.file);
                let related_source = source_for_path(engine, &related_path);
                let range =
                    snapshot_diag_range(related_source.as_deref(), related.line, related.col);
                json!({
                    "location": {
                        "uri": path_to_file_uri(&related_path),
                        "range": range
                    },
                    "message": related.message
                })
            })
            .collect::<Vec<_>>();
        object.insert(
            "relatedInformation".to_string(),
            Value::Array(related_items),
        );
    }
    Value::Object(object)
}

fn snapshot_diag_range(source: Option<&str>, line1: u32, byte_col1: u32) -> Value {
    if let Some(source) = source
        && let Some(offset) = snapshot_byte_offset(source, line1, byte_col1)
    {
        let offset_usize = usize::try_from(offset).unwrap_or(usize::MAX);
        let end = if let Some(character) = source
            .get(offset_usize..)
            .and_then(|rest| rest.chars().next())
        {
            offset.saturating_add(u32::try_from(character.len_utf8()).unwrap_or(1))
        } else {
            offset
        };
        let limit = u32::try_from(source.len()).unwrap_or(u32::MAX);
        return range_to_json(source, offset, end.min(limit));
    }
    let line = line1.saturating_sub(1);
    let character = byte_col1.saturating_sub(1);
    json!({
        "start": { "line": line, "character": character },
        "end": { "line": line, "character": character.saturating_add(1) }
    })
}

fn snapshot_lsp_position(source: Option<&str>, line1: u32, byte_col1: u32) -> LspPosition {
    if let Some(source) = source
        && let Some(offset) = snapshot_byte_offset(source, line1, byte_col1)
    {
        return byte_offset_to_lsp_pos(source, offset);
    }
    LspPosition::new(line1.saturating_sub(1), byte_col1.saturating_sub(1))
}

fn fallback_symbol_range(symbol: &SnapshotSymbol) -> Value {
    json!({
        "start": {
            "line": symbol.name_line.saturating_sub(1),
            "character": symbol.name_col.saturating_sub(1)
        },
        "end": {
            "line": symbol.name_end_line.saturating_sub(1),
            "character": symbol.name_end_col.saturating_sub(1)
        }
    })
}

fn snapshot_hover(
    snapshot: Option<&Snapshot>,
    path: &Path,
    source: Option<&str>,
    position: LspPosition,
) -> Option<Value> {
    let snapshot = snapshot?;
    let symbol = snapshot.symbol_at(path, source, position)?;
    let value = format_symbol_hover(symbol);
    let range = if let Some(source) = source {
        if let (Some(start), Some(end)) = (
            snapshot_byte_offset(source, symbol.name_line, symbol.name_col),
            snapshot_byte_offset(source, symbol.name_end_line, symbol.name_end_col),
        ) {
            range_to_json(source, start, end)
        } else {
            fallback_symbol_range(symbol)
        }
    } else {
        fallback_symbol_range(symbol)
    };
    Some(json!({
        "contents": { "kind": "markdown", "value": value },
        "range": range
    }))
}

fn join_effects(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn format_symbol_hover(symbol: &SnapshotSymbol) -> String {
    let mut text = String::new();
    if symbol.kind == "function" {
        text.push_str(&format!("```kor\nfunc {}\n```", symbol.signature));
    } else {
        text.push_str(&format!("```kor\n{} {}\n```", symbol.kind, symbol.name));
    }
    if !symbol.doc.is_empty() {
        text.push_str("\n\n");
        text.push_str(&symbol.doc);
    }
    if let Some(layout) = &symbol.layout {
        text.push_str(&format!(
            "\n\nLayout: size {}, align {}",
            layout.size, layout.align
        ));
        if !layout.fields.is_empty() {
            text.push_str("\n| Field | Type | Offset |\n| --- | --- | --- |");
            for field in &layout.fields {
                text.push_str(&format!(
                    "\n| {} | {} | {} |",
                    field.name, field.ty, field.offset
                ));
            }
        }
    }
    if symbol.kind == "function" {
        text.push_str(&format!("\n\npure: {}", symbol.pure));
        text.push_str(&format!("\nuses: {}", join_effects(&symbol.uses)));
        text.push_str(&format!("\nforbids: {}", join_effects(&symbol.forbids)));
        text.push_str(&format!(
            "\ninferred effects: {}",
            join_effects(&symbol.inferred_effects)
        ));
        match &symbol.error {
            Some(error) => text.push_str(&format!("\nerror: {error}")),
            None => text.push_str("\nerror: none"),
        }
    }
    text
}

fn snapshot_inlay_hints(snapshot: Option<&Snapshot>, path: &Path, source: Option<&str>) -> Value {
    let Some(snapshot) = snapshot else {
        return json!([]);
    };
    let mut hints = Vec::new();
    for symbol in snapshot.symbols_for_file(path) {
        if symbol.kind != "function" || symbol.visibility != "private" {
            continue;
        }
        if !symbol.uses.is_empty() || symbol.inferred_effects.is_empty() {
            continue;
        }
        let position = snapshot_lsp_position(source, symbol.inlay_line, symbol.inlay_col);
        let label = format!("[uses {}]", symbol.inferred_effects.join(", "));
        hints.push(json!({
            "position": position.to_json(),
            "label": label,
            "paddingLeft": true
        }));
    }
    Value::Array(hints)
}

fn document_position(params: &Value) -> Option<(PathBuf, LspPosition)> {
    let path = document_uri(params)?;
    let position = params.get("position")?;
    let line = u32::try_from(position.get("line")?.as_u64()?).ok()?;
    let character = u32::try_from(position.get("character")?.as_u64()?).ok()?;
    Some((path, LspPosition::new(line, character)))
}

fn document_uri(params: &Value) -> Option<PathBuf> {
    let uri = params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .and_then(Value::as_str)?;
    file_uri_to_path(uri)
}

fn uri_param(params: &Value) -> Option<PathBuf> {
    let uri = params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .and_then(Value::as_str)?;
    file_uri_to_path(uri)
}

fn open_params(params: &Value) -> Option<(PathBuf, String)> {
    let path = document_uri(params)?;
    let text = params
        .get("textDocument")
        .and_then(|document| document.get("text"))
        .and_then(Value::as_str)?;
    Some((path, text.to_string()))
}
