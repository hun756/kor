#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Structured diagnostics, source views, and deterministic renderers.

pub mod codes_generated;
pub use codes_generated::DiagCode;

use std::fmt::{self, Write as _};

use kor_base::{FileId, FileSpan, LineIndex, TextSpan};
use serde::Serialize;

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelStyle {
    Primary,
    Secondary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Label {
    pub span: FileSpan,
    pub style: LabelStyle,
    pub message: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    /// The edit has passed shadow QueryDB validation and can be applied automatically.
    MachineApplicable,
    /// The edit is a suggestion that requires human review.
    MaybeIncorrect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TextEdit {
    pub span: FileSpan,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FixIt {
    pub message: String,
    pub applicability: Applicability,
    pub edits: Vec<TextEdit>,
}

/// A single compiler, LSP, or verifier diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: DiagCode,
    pub severity: Severity,
    pub message: String,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub helps: Vec<String>,
    pub fixits: Vec<FixIt>,
}

impl Diagnostic {
    pub fn error(code: DiagCode, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            fixits: Vec::new(),
        }
    }

    pub fn warning(code: DiagCode, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Warning,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            fixits: Vec::new(),
        }
    }

    pub fn with_primary(mut self, span: FileSpan, message: impl Into<String>) -> Self {
        self.labels.push(Label {
            span,
            style: LabelStyle::Primary,
            message: message.into(),
        });
        self
    }

    pub fn with_secondary(mut self, span: FileSpan, message: impl Into<String>) -> Self {
        self.labels.push(Label {
            span,
            style: LabelStyle::Secondary,
            message: message.into(),
        });
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.helps.push(help.into());
        self
    }

    pub fn with_fixit(mut self, fixit: FixIt) -> Self {
        self.fixits.push(fixit);
        self
    }
}

/// A source file plus its line index and display path.
#[derive(Debug, Clone)]
pub struct SourceFileView {
    pub id: FileId,
    pub path: String,
    pub text: String,
    line_index: LineIndex,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct LineCol {
    /// One-based line number.
    pub line: u32,
    /// One-based UTF-8 character column.
    pub col: u32,
}

impl SourceFileView {
    pub fn new(id: FileId, path: impl Into<String>, text: impl Into<String>) -> Self {
        let text = text.into();
        let line_index = LineIndex::new(&text);
        Self {
            id,
            path: path.into(),
            text,
            line_index,
        }
    }

    pub fn line_col(&self, offset: u32) -> LineCol {
        let clamped = offset.min(u32::try_from(self.text.len()).unwrap_or(u32::MAX));
        let (line, _) = self.line_index.line_col(clamped);
        let byte_end = clamped as usize;
        let column = self.text[..byte_end]
            .chars()
            .rev()
            .take_while(|character| !matches!(character, '\n' | '\r'))
            .count()
            .saturating_add(1);
        LineCol {
            line: line.saturating_add(1),
            col: u32::try_from(column).unwrap_or(u32::MAX),
        }
    }

    pub fn line_text(&self, one_based_line: u32) -> &str {
        self.text
            .lines()
            .nth(one_based_line.saturating_sub(1) as usize)
            .unwrap_or("")
    }
}

/// Diagnostic collector with deterministic output ordering.
#[derive(Debug, Default)]
pub struct DiagnosticBag {
    items: Vec<Diagnostic>,
}

impl DiagnosticBag {
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.items.push(diagnostic);
    }

    pub fn error(
        &mut self,
        code: DiagCode,
        file: FileId,
        start: u32,
        end: u32,
        message: impl Into<String>,
    ) {
        let message = message.into();
        self.push(Diagnostic::error(code, message.clone()).with_primary(
            FileSpan {
                file,
                span: TextSpan::new(start, end),
            },
            message,
        ));
    }

    pub fn has_errors(&self) -> bool {
        self.items
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
    }

    pub fn items(&self) -> &[Diagnostic] {
        &self.items
    }

    pub fn sort_deterministic(&mut self) {
        self.items.sort_by_key(|diagnostic| {
            let first = diagnostic
                .labels
                .first()
                .map(|label| (label.span.file.0, label.span.span.start));
            (first, diagnostic.code.as_str())
        });
    }
}

/// Terminal and JSON-Lines renderer.
#[derive(Debug)]
pub struct DiagRenderer<'a> {
    files: &'a [SourceFileView],
}

impl<'a> DiagRenderer<'a> {
    pub const fn new(files: &'a [SourceFileView]) -> Self {
        Self { files }
    }

    fn find_file(&self, id: FileId) -> Option<&'a SourceFileView> {
        self.files.iter().find(|file| file.id == id)
    }

    pub fn render_terminal(&self, diagnostic: &Diagnostic) -> String {
        let mut output = String::new();
        let _ = writeln!(
            output,
            "{}[{}]: {}",
            diagnostic.severity.as_str(),
            diagnostic.code.as_str(),
            diagnostic.message
        );

        for label in &diagnostic.labels {
            if let Some(file) = self.find_file(label.span.file) {
                let line_col = file.line_col(label.span.span.start);
                let _ = writeln!(
                    output,
                    "  --> {}:{}:{}",
                    file.path, line_col.line, line_col.col
                );
                let line_text = file.line_text(line_col.line);
                let line_number = line_col.line.to_string();
                let padding = " ".repeat(line_number.len());
                let _ = writeln!(output, "{padding} |");
                let _ = writeln!(output, "{line_number} | {line_text}");

                let caret_offset = line_col.col.saturating_sub(1) as usize;
                let width = underline_width(label.span.span);
                let marker = match label.style {
                    LabelStyle::Primary => '^',
                    LabelStyle::Secondary => '-',
                };
                let arrows = std::iter::repeat_n(marker, width).collect::<String>();
                let spaces = " ".repeat(caret_offset);
                if label.message.is_empty() {
                    let _ = writeln!(output, "{padding} | {spaces}{arrows}");
                } else {
                    let _ = writeln!(output, "{padding} | {spaces}{arrows} {}", label.message);
                }
            }
        }

        for note in &diagnostic.notes {
            let _ = writeln!(output, "   = note: {note}");
        }
        for help in &diagnostic.helps {
            let _ = writeln!(output, "   = help: {help}");
        }
        output
    }

    pub fn render_json_line(&self, diagnostic: &Diagnostic) -> Result<String, serde_json::Error> {
        serde_json::to_string(diagnostic)
    }
}

fn underline_width(span: TextSpan) -> usize {
    usize::try_from(span.len()).unwrap_or(1).max(1)
}

impl fmt::Display for DiagCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kor_base::TextSpan;

    #[test]
    fn diagnostic_builders_attach_labels_notes_helps_and_fixits() {
        let span = FileSpan {
            file: FileId(0),
            span: TextSpan::new(4, 5),
        };
        let diagnostic = Diagnostic::error(DiagCode::UnexpectedToken, "unexpected token")
            .with_primary(span, "here")
            .with_secondary(span, "related")
            .with_note("note")
            .with_help("help")
            .with_fixit(FixIt {
                message: "replace".into(),
                applicability: Applicability::MachineApplicable,
                edits: vec![TextEdit {
                    span,
                    replacement: "x".into(),
                }],
            });
        assert_eq!(diagnostic.labels.len(), 2);
        assert_eq!(diagnostic.labels[0].style, LabelStyle::Primary);
        assert_eq!(diagnostic.notes, vec!["note"]);
        assert_eq!(diagnostic.helps, vec!["help"]);
        assert_eq!(diagnostic.fixits.len(), 1);
    }

    #[test]
    fn source_file_view_reports_one_based_character_columns() {
        let file = SourceFileView::new(FileId(0), "test.kor", "a\r\nλx\n");
        assert_eq!(file.line_col(0), LineCol { line: 1, col: 1 });
        assert_eq!(file.line_col(3), LineCol { line: 2, col: 1 });
        assert_eq!(file.line_col(5), LineCol { line: 2, col: 2 });
        assert_eq!(file.line_text(2), "λx");
    }

    #[test]
    fn diagnostic_bag_sorts_deterministically() {
        let mut bag = DiagnosticBag::default();
        bag.push(
            Diagnostic::error(DiagCode::UnexpectedToken, "later").with_primary(
                FileSpan {
                    file: FileId(0),
                    span: TextSpan::new(10, 11),
                },
                "later",
            ),
        );
        bag.push(
            Diagnostic::error(DiagCode::MissingExpression, "earlier").with_primary(
                FileSpan {
                    file: FileId(0),
                    span: TextSpan::new(2, 3),
                },
                "earlier",
            ),
        );
        bag.sort_deterministic();
        assert_eq!(bag.items()[0].code, DiagCode::MissingExpression);
        assert_eq!(bag.items()[1].code, DiagCode::UnexpectedToken);
    }

    #[test]
    fn renderer_emits_json_lines() {
        let file = SourceFileView::new(FileId(0), "test.kor", "let x = @;");
        let diagnostic = Diagnostic::error(DiagCode::UnexpectedToken, "unexpected token")
            .with_primary(
                FileSpan {
                    file: FileId(0),
                    span: TextSpan::new(8, 9),
                },
                "here",
            );
        let renderer = DiagRenderer::new(std::slice::from_ref(&file));
        let line = renderer.render_json_line(&diagnostic).unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["code"], "E0101");
        assert_eq!(value["severity"], "error");
        assert_eq!(value["labels"][0]["span"]["span"]["start"], 8);
    }

    #[test]
    fn registry_lookup_is_total() {
        for code in DiagCode::all() {
            assert_eq!(DiagCode::try_from_code(code.as_str()), Some(*code));
        }
        assert_eq!(DiagCode::try_from_code("E9999"), None);
        assert_eq!(DiagCode::ForbiddenBidiControlChar.as_str(), "E0003");
        assert_eq!(
            DiagCode::ForbiddenBidiControlChar.severity(),
            Severity::Error
        );
        assert_eq!(Severity::Info.as_str(), "info");
    }
}
