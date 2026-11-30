#![forbid(unsafe_code)]

use std::process::ExitCode;

use kor_base::FileId;
use kor_diag::{DiagCode, DiagRenderer, Diagnostic, DiagnosticBag, SourceFileView};
use kor_kir::{KbcError, decode_kbc, verify_module};
use kor_parser::parse;

const USAGE: &str = "usage: kor <check|build|dev|test|verify|fuzz|bench|doc|fmt|fix|ir|lsp> ...";

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let Some(command) = arguments.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };

    if matches!(command, "--help" | "-h" | "help") {
        println!("{USAGE}");
        println!("  check [--json|--message-format=json] <file.kr>  lex and parse one source file");
        println!("  ir verify <file.kbc>  decode and verify a KBC2 module");
        return ExitCode::SUCCESS;
    }

    if command == "ir" {
        return run_ir(&arguments[1..]);
    }

    if command != "check" {
        eprintln!("kor: `{command}` is reserved for a later KOR milestone");
        return ExitCode::from(2);
    }

    let json = arguments
        .iter()
        .any(|argument| argument == "--json" || argument == "--message-format=json");
    let Some(path) = arguments
        .iter()
        .skip(1)
        .find(|argument| !argument.starts_with("--"))
        .cloned()
    else {
        eprintln!("usage: kor check [--json|--message-format=json] <file.kr>");
        return ExitCode::from(2);
    };

    if !path.ends_with(".kr") {
        eprintln!("kor: source files must use the .kr extension: {path}");
        return ExitCode::from(2);
    }

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };

    let source = match String::from_utf8(bytes) {
        Ok(source) => source,
        Err(error) => {
            let utf8_error = error.utf8_error();
            let start = u32::try_from(utf8_error.valid_up_to()).unwrap_or(u32::MAX);
            let end = u32::try_from(utf8_error.valid_up_to() + utf8_error.error_len().unwrap_or(1))
                .unwrap_or(u32::MAX);
            let lossy = String::from_utf8_lossy(error.as_bytes());
            let file = SourceFileView::new(FileId(0), &path, lossy.as_ref());
            let mut diagnostics = DiagnosticBag::default();
            diagnostics.error(
                DiagCode::InvalidUtf8Source,
                FileId(0),
                start,
                end,
                "source is not valid UTF-8",
            );
            diagnostics.sort_deterministic();
            return render_diagnostics(&diagnostics, &file, json);
        }
    };

    let file = SourceFileView::new(FileId(0), &path, source.clone());
    let mut diagnostics = DiagnosticBag::default();
    let _root = parse(&source, FileId(0), &mut diagnostics);
    diagnostics.sort_deterministic();
    render_diagnostics(&diagnostics, &file, json)
}

fn run_ir(arguments: &[String]) -> ExitCode {
    if arguments.first().map(String::as_str) != Some("verify") {
        eprintln!("usage: kor ir verify <file.kbc>");
        return ExitCode::from(2);
    }
    let Some(path) = arguments
        .iter()
        .skip(1)
        .find(|argument| !argument.starts_with("--"))
        .cloned()
    else {
        eprintln!("usage: kor ir verify <file.kbc>");
        return ExitCode::from(2);
    };
    if !path.ends_with(".kbc") {
        eprintln!("kor: IR modules must use the .kbc extension: {path}");
        return ExitCode::from(2);
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };
    let decoded = match decode_kbc(&bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            render_kbc_error(&error, &path);
            return ExitCode::from(1);
        }
    };
    let summary = match verify_module(&decoded.omega, decoded.allowed_cap_mask) {
        Ok(summary) => summary,
        Err(errors) => {
            let file = SourceFileView::new(FileId(0), &path, "");
            let renderer = DiagRenderer::new(std::slice::from_ref(&file));
            for error in errors {
                let diagnostic = Diagnostic::error(error.code, error.message);
                eprint!("{}", renderer.render_terminal(&diagnostic));
            }
            return ExitCode::from(1);
        }
    };
    let hash = summary.content_hash.to_string();
    let prefix = hash.get(..12).unwrap_or(hash.as_str());
    println!(
        "OK: KBC2 verified ({} lambdas, blake3:{})",
        summary.lambda_count, prefix
    );
    ExitCode::SUCCESS
}

fn render_kbc_error(error: &KbcError, path: &str) {
    let (code, message) = match error {
        KbcError::MalformedHeader(message) => (DiagCode::KbcMalformedHeader, message.clone()),
        KbcError::ChecksumMismatch => (
            DiagCode::KbcChecksumOrCapMismatch,
            "KBC2 checksum mismatch".into(),
        ),
        KbcError::Verify(errors) => (
            errors
                .first()
                .map(|error| error.code)
                .unwrap_or(DiagCode::KirPortTypeMismatch),
            format!("{} verification error(s)", errors.len()),
        ),
    };
    let file = SourceFileView::new(FileId(0), path, "");
    let renderer = DiagRenderer::new(std::slice::from_ref(&file));
    eprint!(
        "{}",
        renderer.render_terminal(&Diagnostic::error(code, message))
    );
}

fn render_diagnostics(diagnostics: &DiagnosticBag, file: &SourceFileView, json: bool) -> ExitCode {
    let renderer = DiagRenderer::new(std::slice::from_ref(file));
    if json {
        for diagnostic in diagnostics.items() {
            match renderer.render_json_line(diagnostic) {
                Ok(line) => println!("{line}"),
                Err(error) => {
                    eprintln!("kor: failed to render JSON diagnostic: {error}");
                    return ExitCode::from(2);
                }
            }
        }
    } else {
        for diagnostic in diagnostics.items() {
            print!("{}", renderer.render_terminal(diagnostic));
        }
    }

    if diagnostics.has_errors() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
