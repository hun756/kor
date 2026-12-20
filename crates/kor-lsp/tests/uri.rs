#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use kor_lsp::uri::{file_uri_to_path, path_to_file_uri};

#[cfg(windows)]
#[test]
fn windows_file_uri_round_trips() {
    let path = PathBuf::from("C:/work dir/ğ ş%3A/main.kr");
    let uri = path_to_file_uri(&path);
    assert!(uri.starts_with("file:///C:/"));
    assert!(uri.contains("%20"));
    assert_eq!(file_uri_to_path(&uri).unwrap(), path);
}

#[cfg(not(windows))]
#[test]
fn posix_non_ascii_file_uri_round_trips() {
    let path = PathBuf::from("/tmp/work dir/\u{15f} \u{11f}%3A/main.kr");
    let uri = path_to_file_uri(&path);
    assert!(uri.contains("%20"));
    assert!(uri.contains("%25"));
    assert_eq!(file_uri_to_path(&uri).unwrap(), path);
}

#[test]
fn posix_file_uri_round_trips() {
    let path = PathBuf::from("/tmp/kor main.kr");
    let uri = path_to_file_uri(&path);
    assert_eq!(uri, "file:///tmp/kor%20main.kr");
    assert_eq!(file_uri_to_path(&uri).unwrap(), path);
}

#[test]
fn rejects_non_file_uris() {
    assert!(file_uri_to_path("https://example.com/x.kr").is_none());
}
