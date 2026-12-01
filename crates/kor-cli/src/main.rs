#![forbid(unsafe_code)]

use std::process::ExitCode;

use kor_base::FileId;
use kor_cli::lower_to_kir;
use kor_codegen_cranelift::compile_jit;
use kor_db::QueryDb;
use kor_diag::{DiagCode, DiagRenderer, Diagnostic, DiagnosticBag, SourceFileView};
use kor_kir::{KbcError, decode_kbc, emit_kbc, emit_text, verify_module};

const USAGE: &str = "usage: kor <check|ir|run|build> ...";

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let Some(command) = arguments.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };

    if matches!(command, "--help" | "-h" | "help") {
        println!("{USAGE}");
        println!("  check <file.kr> [--json]");
        println!("  ir emit <file.kr> [--out <file.kbc>]");
        println!("  ir verify <file.kbc>");
        println!("  run <file.kr>");
        println!("  build <file.kr> --emit-obj <path>");
        return ExitCode::SUCCESS;
    }

    match command {
        "check" => run_check(&arguments[1..]),
        "ir" => run_ir(&arguments[1..]),
        "run" => run_source(&arguments[1..]),
        "build" => run_build(&arguments[1..]),
        _ => {
            eprintln!("kor: `{command}` is not available");
            ExitCode::from(2)
        }
    }
}

fn run_check(arguments: &[String]) -> ExitCode {
    let json = arguments
        .iter()
        .any(|argument| argument == "--json" || argument == "--message-format=json");
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor check [--json] <file.kr>");
        return ExitCode::from(2);
    };
    match frontend(&path, json) {
        Ok(_) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn run_build(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor build <file.kr> --emit-obj <path>");
        return ExitCode::from(2);
    };
    let output = arguments
        .iter()
        .position(|argument| argument == "--emit-obj")
        .and_then(|index| arguments.get(index + 1));
    let Some(output) = output else {
        eprintln!("usage: kor build <file.kr> --emit-obj <path>");
        return ExitCode::from(2);
    };
    let mut frontend = match frontend(&path, false) {
        Ok(frontend) => frontend,
        Err(code) => return code,
    };
    let omega = match frontend.lower() {
        Ok(omega) => omega,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(errors) = verify_module(&omega, u64::MAX) {
        return render_kir_errors(&errors, std::slice::from_ref(&frontend.view));
    }
    let bytes = match kor_codegen_cranelift::emit_object(&omega) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: {error:?}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = std::fs::write(output, &bytes) {
        eprintln!("kor: cannot write {output}: {error}");
        return ExitCode::from(1);
    }
    println!("OK: wrote object ({} bytes)", bytes.len());
    ExitCode::SUCCESS
}

fn run_source(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor run <file.kr>");
        return ExitCode::from(2);
    };
    let mut frontend = match frontend(&path, false) {
        Ok(frontend) => frontend,
        Err(code) => return code,
    };
    let omega = match frontend.lower() {
        Ok(omega) => omega,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(errors) = verify_module(&omega, u64::MAX) {
        return render_kir_errors(&errors, std::slice::from_ref(&frontend.view));
    }
    let jit = match compile_jit(&omega) {
        Ok(jit) => jit,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    let result = match jit.call_i32_0("main") {
        Ok(result) => result,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    println!("result = {result}");
    ExitCode::SUCCESS
}

struct Frontend {
    db: QueryDb,
    file: FileId,
    typed: kor_sema::TypedModule,
    view: SourceFileView,
}

impl Frontend {
    fn lower(&mut self) -> Result<kor_kir::Omega, kor_cli::LowerError> {
        let hir = self
            .db
            .hir(self.file)
            .cloned()
            .ok_or_else(|| kor_cli::LowerError {
                message: "failed to produce HIR".into(),
            })?;
        lower_to_kir(&self.typed, &hir, self.db.interner())
    }
}

fn frontend(path: &str, json: bool) -> Result<Frontend, ExitCode> {
    if !path.ends_with(".kr") {
        eprintln!("kor: source files must use the .kr extension: {path}");
        return Err(ExitCode::from(2));
    }
    let source = match read_source(path) {
        Ok(source) => source,
        Err(()) => return Err(ExitCode::from(2)),
    };
    let _ = source;
    let loaded = match kor_cli::workspace::load(path) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("kor: {message}");
            return Err(ExitCode::from(2));
        }
    };
    let text_for_view = loaded.source.clone();
    let view = SourceFileView::new(FileId(0), path, text_for_view.clone());
    if loaded.diagnostics.has_errors() {
        return Err(render_diagnostics(
            &loaded.diagnostics,
            std::slice::from_ref(&view),
            json,
        ));
    }
    let mut db = QueryDb::new();
    db.set_file_text(FileId(0), path.to_string(), loaded.source);
    let (typed, diagnostics) = db.check_file(FileId(0));
    if diagnostics.has_errors() {
        let code = render_diagnostics(diagnostics, std::slice::from_ref(&view), json);
        return Err(code);
    }
    let typed = typed.clone();
    Ok(Frontend {
        db,
        file: FileId(0),
        typed,
        view,
    })
}

fn read_source(path: &str) -> Result<String, ()> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("kor: cannot read {path}: {error}");
            return Err(());
        }
    };
    match String::from_utf8(bytes) {
        Ok(source) => Ok(source),
        Err(error) => {
            let start = u32::try_from(error.utf8_error().valid_up_to()).unwrap_or(u32::MAX);
            let end = u32::try_from(
                error.utf8_error().valid_up_to() + error.utf8_error().error_len().unwrap_or(1),
            )
            .unwrap_or(u32::MAX);
            let lossy = String::from_utf8_lossy(error.as_bytes()).into_owned();
            let view = SourceFileView::new(FileId(0), path, lossy);
            let mut diagnostics = DiagnosticBag::default();
            diagnostics.error(
                DiagCode::InvalidUtf8Source,
                FileId(0),
                start,
                end,
                "source is not valid UTF-8",
            );
            let _ = render_diagnostics(&diagnostics, std::slice::from_ref(&view), false);
            Err(())
        }
    }
}

fn source_path(arguments: &[String]) -> Option<String> {
    let mut skip_next = false;
    for argument in arguments {
        if skip_next {
            skip_next = false;
            continue;
        }
        if argument == "--out" {
            skip_next = true;
            continue;
        }
        if argument.starts_with("--") {
            continue;
        }
        return Some(argument.clone());
    }
    None
}

fn run_ir(arguments: &[String]) -> ExitCode {
    match arguments.first().map(String::as_str) {
        Some("verify") => run_ir_verify(&arguments[1..]),
        Some("emit") => run_ir_emit(&arguments[1..]),
        _ => {
            eprintln!("usage: kor ir <emit|verify> ...");
            ExitCode::from(2)
        }
    }
}

fn run_ir_emit(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
        eprintln!("usage: kor ir emit <file.kr> [--out <file.kbc>]");
        return ExitCode::from(2);
    };
    let output = arguments
        .iter()
        .position(|argument| argument == "--out")
        .and_then(|index| arguments.get(index + 1))
        .cloned();
    let mut frontend = match frontend(&path, false) {
        Ok(frontend) => frontend,
        Err(code) => return code,
    };
    let omega = match frontend.lower() {
        Ok(omega) => omega,
        Err(error) => {
            eprintln!("kor: {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(errors) = verify_module(&omega, u64::MAX) {
        return render_kir_errors(&errors, std::slice::from_ref(&frontend.view));
    }
    print!("{}", emit_text(&omega));
    if let Some(output) = output {
        let bytes = match emit_kbc(&omega, u64::MAX) {
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("kor: {error:?}");
                return ExitCode::from(1);
            }
        };
        if let Err(error) = std::fs::write(&output, bytes) {
            eprintln!("kor: cannot write {output}: {error}");
            return ExitCode::from(1);
        }
    }
    ExitCode::SUCCESS
}

fn run_ir_verify(arguments: &[String]) -> ExitCode {
    let Some(path) = source_path(arguments) else {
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
            return render_kir_errors(&errors, std::slice::from_ref(&file));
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

fn render_kir_errors(errors: &[kor_kir::KirVerifyError], views: &[SourceFileView]) -> ExitCode {
    let renderer = DiagRenderer::new(views);
    for error in errors {
        let diagnostic = Diagnostic::error(error.code, error.message.clone());
        eprint!("{}", renderer.render_terminal(&diagnostic));
    }
    ExitCode::from(1)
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

fn render_diagnostics(
    diagnostics: &DiagnosticBag,
    views: &[SourceFileView],
    json: bool,
) -> ExitCode {
    let renderer = DiagRenderer::new(views);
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
