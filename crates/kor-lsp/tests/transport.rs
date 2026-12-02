#![allow(clippy::unwrap_used)]

use std::io::Cursor;

use kor_lsp::transport::{read_message, write_message};
use serde_json::json;

#[test]
fn reads_content_length_frames_case_insensitively() {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
    let frame = format!(
        "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut reader = Cursor::new(frame.into_bytes());
    let message = read_message(&mut reader).unwrap().unwrap();
    assert_eq!(message["method"], "initialize");
    assert!(read_message(&mut reader).unwrap().is_none());
}

#[test]
fn writes_content_length_frames() {
    let mut output = Vec::new();
    write_message(&mut output, &json!({"jsonrpc":"2.0","id":1,"result":null})).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(text.starts_with("Content-Length: "));
    assert!(text.contains("\r\n\r\n"));
    assert!(text.ends_with("}"));
}

#[test]
fn rejects_missing_content_length() {
    let mut reader = Cursor::new(b"Content-Type: x\r\n\r\n{}".to_vec());
    assert!(read_message(&mut reader).is_err());
}
