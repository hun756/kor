//! JSON-RPC request dispatch for the KOR language server.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::features;
use crate::position::LspPosition;
use crate::state::WorkspaceEngine;
use crate::transport::{read_message, write_message};
use crate::uri::{file_uri_to_path, path_to_file_uri};

pub fn run_server<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> io::Result<()> {
    let mut engine = WorkspaceEngine::new();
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
                engine.open_document(path, text);
                publish(&mut engine, &mut writer)?;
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
                publish(&mut engine, &mut writer)?;
            }
            "textDocument/didSave" => {
                publish(&mut engine, &mut writer)?;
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
                let result = document_position(&params)
                    .and_then(|(path, position)| features::hover(&mut engine, &path, position))
                    .unwrap_or(Value::Null);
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

fn publish<W: Write>(engine: &mut WorkspaceEngine, writer: &mut W) -> io::Result<()> {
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
