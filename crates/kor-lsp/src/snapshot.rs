//! Sprint 54: deterministic `kor.lsp.v1` fact package emitted by
//! `kor1 lsp-snapshot <entry.kr>`. The Rust LSP never re-derives types,
//! effects or layouts; it translates these facts to standard LSP replies.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct LayoutField {
    pub name: String,
    pub ty: String,
    pub offset: u32,
    pub doc: String,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub size: u32,
    pub align: u32,
    pub fields: Vec<LayoutField>,
}

#[derive(Debug, Clone)]
pub struct SnapshotSymbol {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub name_line: u32,
    pub name_col: u32,
    pub name_end_line: u32,
    pub name_end_col: u32,
    pub inlay_line: u32,
    pub inlay_col: u32,
    pub name: String,
    pub kind: String,
    pub visibility: String,
    pub doc: String,
    pub signature: String,
    pub layout: Option<Layout>,
    pub pure: bool,
    pub uses: Vec<String>,
    pub forbids: Vec<String>,
    pub inferred_effects: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SnapshotRelated {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SnapshotDiagnostic {
    pub code: String,
    pub message: String,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub related: Vec<SnapshotRelated>,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    pub symbols: Vec<SnapshotSymbol>,
    pub diagnostics: Vec<SnapshotDiagnostic>,
}

fn value_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn value_u32(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_layout(value: &Value) -> Option<Layout> {
    if value.is_null() {
        return None;
    }
    let size = value_u32(value, "size")?;
    let align = value_u32(value, "align")?;
    let fields = value
        .get("fields")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|field| {
                    Some(LayoutField {
                        name: value_str(field, "name")?,
                        ty: value_str(field, "type")?,
                        offset: value_u32(field, "offset")?,
                        doc: value_str(field, "doc").unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Layout {
        size,
        align,
        fields,
    })
}

fn parse_symbol(value: &Value) -> Option<SnapshotSymbol> {
    Some(SnapshotSymbol {
        file: value_str(value, "file")?,
        line: value_u32(value, "line")?,
        col: value_u32(value, "col")?,
        end_line: value_u32(value, "end_line")?,
        end_col: value_u32(value, "end_col")?,
        name_line: value_u32(value, "name_line")?,
        name_col: value_u32(value, "name_col")?,
        name_end_line: value_u32(value, "name_end_line")?,
        name_end_col: value_u32(value, "name_end_col")?,
        inlay_line: value_u32(value, "inlay_line")?,
        inlay_col: value_u32(value, "inlay_col")?,
        name: value_str(value, "name")?,
        kind: value_str(value, "kind")?,
        visibility: value_str(value, "visibility")?,
        doc: value_str(value, "doc").unwrap_or_default(),
        signature: value_str(value, "signature").unwrap_or_default(),
        layout: value.get("layout").and_then(parse_layout),
        pure: value.get("pure").and_then(Value::as_bool).unwrap_or(false),
        uses: string_array(value, "uses"),
        forbids: string_array(value, "forbids"),
        inferred_effects: string_array(value, "inferred_effects"),
        error: value
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn parse_related(value: &Value) -> Option<SnapshotRelated> {
    Some(SnapshotRelated {
        file: value_str(value, "file")?,
        line: value_u32(value, "line")?,
        col: value_u32(value, "col")?,
        message: value_str(value, "message")?,
    })
}

fn parse_diagnostic(value: &Value) -> Option<SnapshotDiagnostic> {
    let related = value
        .get("related")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_related).collect())
        .unwrap_or_default();
    Some(SnapshotDiagnostic {
        code: value_str(value, "code")?,
        message: value_str(value, "message")?,
        file: value_str(value, "file")?,
        line: value_u32(value, "line")?,
        col: value_u32(value, "col")?,
        related,
    })
}

impl Snapshot {
    pub fn load(worker: &Path, entry: &Path) -> Option<Self> {
        let output = Command::new(worker)
            .arg("lsp-snapshot")
            .arg(entry)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .env("KOR1_NO_CACHE", "1")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let document: Value = serde_json::from_slice(&output.stdout).ok()?;
        if document.get("schema").and_then(Value::as_str) != Some("kor.lsp.v1") {
            return None;
        }
        let symbols = document
            .get("symbols")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_symbol).collect())
            .unwrap_or_default();
        let diagnostics = document
            .get("diagnostics")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_diagnostic).collect())
            .unwrap_or_default();
        Some(Self {
            root: workspace_root(entry),
            symbols,
            diagnostics,
        })
    }

    pub fn resolve_file(&self, file: &str) -> PathBuf {
        let path = Path::new(file);
        if path.is_absolute() {
            return normalize_path(path);
        }
        let native = file.replace('/', std::path::MAIN_SEPARATOR_STR);
        normalize_path(&self.root.join(native))
    }

    pub fn symbols_for_file(&self, path: &Path) -> Vec<&SnapshotSymbol> {
        self.symbols
            .iter()
            .filter(|symbol| paths_match(&self.resolve_file(&symbol.file), path))
            .collect()
    }

    pub fn diagnostics(&self) -> Vec<(PathBuf, &SnapshotDiagnostic)> {
        self.diagnostics
            .iter()
            .map(|diagnostic| (self.resolve_file(&diagnostic.file), diagnostic))
            .collect()
    }

    pub fn symbol_at(
        &self,
        path: &Path,
        source: Option<&str>,
        position: crate::position::LspPosition,
    ) -> Option<&SnapshotSymbol> {
        self.symbols_for_file(path).into_iter().find(|symbol| {
            if let Some(source) = source {
                let start = snapshot_byte_offset(source, symbol.name_line, symbol.name_col)
                    .map(|offset| crate::position::byte_offset_to_lsp_pos(source, offset));
                let end = snapshot_byte_offset(source, symbol.name_end_line, symbol.name_end_col)
                    .map(|offset| crate::position::byte_offset_to_lsp_pos(source, offset));
                if let (Some(start), Some(end)) = (start, end) {
                    let after_start = position.line > start.line
                        || (position.line == start.line && position.character >= start.character);
                    let before_end = position.line < end.line
                        || (position.line == end.line && position.character <= end.character);
                    return after_start && before_end;
                }
            }
            position.line == symbol.name_line.saturating_sub(1)
                && position.character >= symbol.name_col.saturating_sub(1)
                && position.character <= symbol.name_end_col.saturating_sub(1)
        })
    }
}

/// Byte offset of a 1-based line and 1-based byte column in `source`.
pub fn snapshot_byte_offset(source: &str, line1: u32, byte_col1: u32) -> Option<u32> {
    if line1 == 0 {
        return None;
    }
    let mut line = 1u32;
    let mut line_start = 0usize;
    for (index, byte) in source.bytes().enumerate() {
        if line == line1 {
            break;
        }
        if byte == b'\n' {
            line += 1;
            line_start = index + 1;
        }
    }
    if line != line1 {
        return None;
    }
    let column = usize::try_from(byte_col1.saturating_sub(1)).ok()?;
    let offset = line_start.saturating_add(column).min(source.len());
    u32::try_from(offset).ok()
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().to_string();
    if let Some(stripped) = text.strip_prefix("\\\\?\\") {
        return PathBuf::from(stripped);
    }
    resolved
}

pub fn paths_match(a: &Path, b: &Path) -> bool {
    let left = normalize_path(a);
    let right = normalize_path(b);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

fn workspace_root(entry: &Path) -> PathBuf {
    let entry_abs = if entry.is_absolute() {
        entry.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(entry))
            .unwrap_or_else(|_| entry.to_path_buf())
    };
    let parent = entry_abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut directory = parent.clone();
    loop {
        if directory.join("kor.ws").is_file() || directory.join("kor.pkg").is_file() {
            return normalize_path(&directory);
        }
        if !directory.pop() {
            break;
        }
    }
    normalize_path(&parent)
}
