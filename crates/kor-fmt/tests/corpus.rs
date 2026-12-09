#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use kor_base::FileId;
use kor_diag::DiagnosticBag;
use kor_fmt::{FormatOptions, format_source};
use kor_syntax::SyntaxKind;

fn positive_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/positive")
}

fn collect_kr_files(directory: &Path, out: &mut Vec<PathBuf>) {
    let mut entries = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_kr_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "kr") {
            out.push(path);
        }
    }
}

fn comments(source: &str) -> Vec<String> {
    let mut diagnostics = DiagnosticBag::default();
    let root = kor_parser::parse(source, FileId(0), &mut diagnostics);
    root.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            matches!(
                token.kind(),
                SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment
            )
        })
        .map(|token| token.text().to_string())
        .collect()
}

fn kor1_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../kor1")
}

fn check_file(path: &Path) {
    let source = std::fs::read_to_string(path).unwrap();
    let once = format_source(&source, &FormatOptions::default())
        .unwrap_or_else(|error| panic!("{}: {error:?}", path.display()));
    let twice = format_source(&once, &FormatOptions::default())
        .unwrap_or_else(|error| panic!("{} second pass: {error:?}", path.display()));
    assert_eq!(once, twice, "{} is not idempotent", path.display());

    let mut diagnostics = DiagnosticBag::default();
    let _ = kor_parser::parse(&once, FileId(0), &mut diagnostics);
    assert!(
        diagnostics.items().is_empty(),
        "{} formatted output has parse errors: {:?}",
        path.display(),
        diagnostics.items()
    );
    assert_eq!(
        comments(&source),
        comments(&once),
        "{} lost or reordered comments",
        path.display()
    );
}

#[test]
fn every_positive_conformance_file_is_idempotent_parsable_and_comment_preserving() {
    let mut files = Vec::new();
    collect_kr_files(&positive_dir(), &mut files);
    assert!(!files.is_empty());
    for path in files {
        check_file(&path);
    }
}

#[test]
fn kor1_workspace_files_are_idempotent_parsable_and_comment_preserving() {
    let mut files = Vec::new();
    collect_kr_files(&kor1_dir(), &mut files);
    assert!(!files.is_empty());
    for path in files {
        // kor1 graduated to v0.2 (owned class, view struct, f-strings); the
        // Stage-0 formatter only covers files its own parser still accepts.
        let source = std::fs::read_to_string(&path).unwrap();
        let mut diagnostics = DiagnosticBag::default();
        let _ = kor_parser::parse(&source, FileId(0), &mut diagnostics);
        if !diagnostics.items().is_empty() {
            continue;
        }
        check_file(&path);
    }
}
