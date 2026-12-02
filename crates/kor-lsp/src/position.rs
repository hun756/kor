//! UTF-16 LSP positions and byte offsets.

use serde_json::{Value, json};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

impl LspPosition {
    pub const fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }

    pub fn to_json(self) -> Value {
        json!({ "line": self.line, "character": self.character })
    }
}

pub fn byte_offset_to_lsp_pos(source: &str, offset: u32) -> LspPosition {
    let mut offset = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(source.len());
    while offset > 0 && !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &source[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let mut column_text = &source[line_start..offset];
    if column_text.ends_with('\r') && source[offset..].starts_with('\n') {
        column_text = &column_text[..column_text.len() - 1];
    }
    let character = column_text.encode_utf16().count();
    LspPosition {
        line: u32::try_from(line).unwrap_or(u32::MAX),
        character: u32::try_from(character).unwrap_or(u32::MAX),
    }
}

pub fn lsp_pos_to_byte_offset(source: &str, pos: LspPosition) -> u32 {
    let mut line_start = 0usize;
    let mut current_line = 0u32;
    while current_line < pos.line {
        let Some(newline) = source[line_start..].find('\n') else {
            return u32::try_from(source.len()).unwrap_or(u32::MAX);
        };
        line_start += newline + 1;
        current_line += 1;
    }
    if line_start > source.len() {
        return u32::try_from(source.len()).unwrap_or(u32::MAX);
    }
    let line_end = source[line_start..]
        .find('\n')
        .map_or(source.len(), |index| line_start + index);
    let content_end = if line_end > line_start && source.as_bytes()[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    let line = &source[line_start..content_end];
    let mut utf16 = 0u32;
    for (byte_index, character) in line.char_indices() {
        let width = character.len_utf16() as u32;
        if utf16.saturating_add(width) > pos.character {
            return u32::try_from(line_start + byte_index).unwrap_or(u32::MAX);
        }
        utf16 += width;
        if utf16 == pos.character {
            return u32::try_from(line_start + byte_index + character.len_utf8())
                .unwrap_or(u32::MAX);
        }
    }
    u32::try_from(content_end).unwrap_or(u32::MAX)
}

pub fn range_to_json(source: &str, start: u32, end: u32) -> Value {
    let start = byte_offset_to_lsp_pos(source, start).to_json();
    let end = byte_offset_to_lsp_pos(source, end).to_json();
    json!({ "start": start, "end": end })
}
