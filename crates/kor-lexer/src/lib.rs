#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! UTF-8 `.kr` lexer with lossless trivia and source-safety diagnostics.

use kor_base::{FileId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_syntax::SyntaxKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub kind: SyntaxKind,
    pub span: TextSpan,
    pub text: &'a str,
    pub newline_before: bool,
}

pub fn lex<'a>(source: &'a str, file: FileId, diagnostics: &mut DiagnosticBag) -> Vec<Token<'a>> {
    for (offset, character) in source.char_indices() {
        if is_bidi_control(character) {
            diagnostics.error(
                DiagCode::ForbiddenBidiControlChar,
                file,
                offset_u32(offset),
                offset_u32(offset + character.len_utf8()),
                "bidirectional control character is forbidden",
            );
        }
    }

    let mut tokens = Vec::new();
    let mut position = 0usize;
    let mut newline_since_significant = false;

    while position < source.len() {
        let rest = &source[position..];
        let character = rest.chars().next().unwrap_or('\0');
        let start = position;
        let (length, kind) = if character.is_whitespace() {
            (
                consume_while(rest, char::is_whitespace),
                SyntaxKind::Whitespace,
            )
        } else if rest.starts_with("//") {
            (
                consume_while(rest, |candidate| candidate != '\n' && candidate != '\r'),
                classify_comment(rest),
            )
        } else if rest.starts_with("/*") {
            (
                consume_block_comment(rest, file, start, diagnostics),
                SyntaxKind::BlockComment,
            )
        } else if rest.starts_with("b'") {
            let (length, valid) = consume_byte(rest, file, start, diagnostics);
            (
                length,
                if valid {
                    SyntaxKind::ByteLit
                } else {
                    SyntaxKind::ErrorToken
                },
            )
        } else if is_ident_start(character) {
            let length = consume_while(rest, is_ident_continue);
            (length, classify_word(&rest[..length]))
        } else if character.is_ascii_digit() {
            let scan = scan_number(rest);
            if !scan.valid {
                diagnostics.error(
                    DiagCode::InvalidToken,
                    file,
                    offset_u32(start),
                    offset_u32(start + scan.length),
                    "malformed numeric literal",
                );
            }
            (scan.length, scan.kind)
        } else if character == '"' {
            let (length, valid) = consume_string(rest, file, start, diagnostics);
            (
                length,
                if valid {
                    SyntaxKind::String
                } else {
                    SyntaxKind::ErrorToken
                },
            )
        } else if let Some(length) = operator_length(rest) {
            (
                length,
                SyntaxKind::from_token_text(&rest[..length]).unwrap_or(SyntaxKind::ErrorToken),
            )
        } else {
            diagnostics.error(
                DiagCode::InvalidToken,
                file,
                offset_u32(start),
                offset_u32(start + character.len_utf8()),
                format!("unexpected character `{character}`"),
            );
            (character.len_utf8(), SyntaxKind::ErrorToken)
        };

        let text = &source[start..start + length];
        let newline_before = newline_since_significant;
        if kind.is_trivia() {
            if text.contains(['\n', '\r']) {
                newline_since_significant = true;
            }
        } else {
            newline_since_significant = false;
        }
        tokens.push(Token {
            kind,
            span: TextSpan::new(offset_u32(start), offset_u32(start + length)),
            text,
            newline_before,
        });
        position += length;
    }

    tokens.push(Token {
        kind: SyntaxKind::Eof,
        span: TextSpan::new(offset_u32(position), offset_u32(position)),
        text: "",
        newline_before: newline_since_significant,
    });
    tokens
}

fn offset_u32(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

fn classify_word(text: &str) -> SyntaxKind {
    match SyntaxKind::from_token_text(text) {
        // `destroy`, `pure` and `delta` are contextual: they keep working as
        // ordinary identifiers (e.g. an explicit `move func destroy()` or a
        // parameter named `delta`) and are only treated as keywords by the
        // parser in the matching positions.
        Some(SyntaxKind::Destroy | SyntaxKind::Pure | SyntaxKind::Delta) => SyntaxKind::Ident,
        // `poly`/`thin` are contextual type keywords so they remain ordinary
        // identifiers outside type position.
        Some(SyntaxKind::Poly | SyntaxKind::Thin) => SyntaxKind::Ident,
        Some(kind) => kind,
        None => SyntaxKind::Ident,
    }
}

fn classify_comment(text: &str) -> SyntaxKind {
    if text.starts_with("///") && text.get(3..4).is_none_or(|character| character != "/") {
        SyntaxKind::DocComment
    } else {
        SyntaxKind::LineComment
    }
}

fn is_ident_start(character: char) -> bool {
    character == '_' || unicode_ident::is_xid_start(character)
}

fn is_ident_continue(character: char) -> bool {
    character == '_' || unicode_ident::is_xid_continue(character)
}

fn consume_while(text: &str, mut predicate: impl FnMut(char) -> bool) -> usize {
    let mut length = 0;
    for character in text.chars() {
        if !predicate(character) {
            break;
        }
        length += character.len_utf8();
    }
    length
}

fn consume_block_comment(
    text: &str,
    file: FileId,
    start: usize,
    diagnostics: &mut DiagnosticBag,
) -> usize {
    let mut length = 2;
    let mut depth = 1usize;
    while length < text.len() {
        let rest = &text[length..];
        if rest.starts_with("/*") {
            depth += 1;
            length += 2;
        } else if rest.starts_with("*/") {
            depth -= 1;
            length += 2;
            if depth == 0 {
                return length;
            }
        } else if let Some(character) = rest.chars().next() {
            length += character.len_utf8();
        } else {
            break;
        }
    }
    diagnostics.error(
        DiagCode::UnclosedDelimiter,
        file,
        offset_u32(start),
        offset_u32(start + length),
        "unclosed block comment",
    );
    length
}

fn consume_string(
    text: &str,
    file: FileId,
    start: usize,
    diagnostics: &mut DiagnosticBag,
) -> (usize, bool) {
    let mut position = 1usize;
    let mut valid = true;
    while position < text.len() {
        let Some(character) = char_at(text, position) else {
            break;
        };
        match character {
            '"' => return (position + 1, valid),
            '\\' => {
                let escape_position = position + character.len_utf8();
                let Some(escape) = char_at(text, escape_position) else {
                    position = text.len();
                    break;
                };
                match escape {
                    '"' | '\\' | 'n' | 'r' | 't' => {
                        position = escape_position + escape.len_utf8();
                    }
                    'u' => {
                        let brace_position = escape_position + escape.len_utf8();
                        if char_at(text, brace_position) != Some('{') {
                            valid = false;
                            diagnostics.error(
                                DiagCode::InvalidToken,
                                file,
                                offset_u32(start + position),
                                offset_u32(start + brace_position),
                                "invalid Unicode escape",
                            );
                            position = brace_position;
                        } else {
                            let mut scan = brace_position + 1;
                            let mut closed = false;
                            let mut digits = false;
                            let mut hex_digits = String::new();
                            let mut reported_invalid = false;
                            while scan < text.len() {
                                let Some(digit) = char_at(text, scan) else {
                                    break;
                                };
                                if digit == '}' {
                                    scan += 1;
                                    closed = true;
                                    break;
                                }
                                if digit == '"' {
                                    break;
                                }
                                if digit.is_ascii_hexdigit() {
                                    digits = true;
                                    if hex_digits.len() < 8 {
                                        hex_digits.push(digit);
                                    }
                                    scan += digit.len_utf8();
                                    continue;
                                }
                                if digit == '_' {
                                    scan += digit.len_utf8();
                                    continue;
                                }
                                valid = false;
                                reported_invalid = true;
                                diagnostics.error(
                                    DiagCode::InvalidToken,
                                    file,
                                    offset_u32(start + position),
                                    offset_u32(start + scan + digit.len_utf8()),
                                    "invalid Unicode escape",
                                );
                                scan += digit.len_utf8();
                                break;
                            }
                            if !reported_invalid && (!closed || !digits) {
                                valid = false;
                                diagnostics.error(
                                    DiagCode::InvalidToken,
                                    file,
                                    offset_u32(start + position),
                                    offset_u32(start + scan),
                                    "invalid Unicode escape",
                                );
                            } else if !reported_invalid && closed && digits {
                                let scalar_ok = hex_digits.len() <= 6
                                    && u32::from_str_radix(&hex_digits, 16)
                                        .ok()
                                        .and_then(char::from_u32)
                                        .is_some();
                                if !scalar_ok {
                                    valid = false;
                                    diagnostics.error(
                                        DiagCode::InvalidToken,
                                        file,
                                        offset_u32(start + position),
                                        offset_u32(start + scan),
                                        "invalid Unicode scalar value in escape",
                                    );
                                }
                            }
                            position = scan;
                        }
                    }
                    _ => {
                        valid = false;
                        diagnostics.error(
                            DiagCode::InvalidToken,
                            file,
                            offset_u32(start + position),
                            offset_u32(start + escape_position + escape.len_utf8()),
                            "invalid string escape",
                        );
                        position = escape_position + escape.len_utf8();
                    }
                }
            }
            _ => position += character.len_utf8(),
        }
    }
    diagnostics.error(
        DiagCode::UnclosedDelimiter,
        file,
        offset_u32(start),
        offset_u32(start + position),
        "unclosed string literal",
    );
    (position, false)
}

fn consume_byte(
    text: &str,
    file: FileId,
    start: usize,
    diagnostics: &mut DiagnosticBag,
) -> (usize, bool) {
    let mut position = 2usize;
    let mut valid = true;
    let unit_start = position;
    if let Some(character) = char_at(text, position) {
        match character {
            '\\' => {
                let escape_position = position + 1;
                match char_at(text, escape_position) {
                    Some('n' | 'r' | 't' | '0' | '\'' | '\\') => {
                        position = escape_position + 1;
                    }
                    Some('x') => {
                        let first = escape_position + 1;
                        let first_char = char_at(text, first);
                        let second = first_char
                            .map(|character| first + character.len_utf8())
                            .unwrap_or(first);
                        let second_char = char_at(text, second);
                        let end = second_char
                            .map(|character| second + character.len_utf8())
                            .unwrap_or(second);
                        if first_char.zip(second_char).is_some_and(|(hi, lo)| {
                            hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit()
                        }) {
                            position = end;
                        } else {
                            valid = false;
                            diagnostics.error(
                                DiagCode::InvalidToken,
                                file,
                                offset_u32(start + unit_start),
                                offset_u32(start + end.min(text.len())),
                                "invalid byte literal escape",
                            );
                            position = end.min(text.len());
                        }
                    }
                    Some(other) => {
                        valid = false;
                        diagnostics.error(
                            DiagCode::InvalidToken,
                            file,
                            offset_u32(start + unit_start),
                            offset_u32(start + escape_position + other.len_utf8()),
                            "invalid byte literal escape",
                        );
                        position = escape_position + other.len_utf8();
                    }
                    None => position = text.len(),
                }
            }
            '\'' => {
                valid = false;
                diagnostics.error(
                    DiagCode::InvalidToken,
                    file,
                    offset_u32(start + unit_start),
                    offset_u32(start + position + 1),
                    "byte literal must contain exactly one ASCII byte",
                );
            }
            other if !other.is_ascii() => {
                valid = false;
                diagnostics.error(
                    DiagCode::InvalidToken,
                    file,
                    offset_u32(start + unit_start),
                    offset_u32(start + position + other.len_utf8()),
                    "byte literal must contain exactly one ASCII byte",
                );
                position += other.len_utf8();
            }
            _ => position += 1,
        }
    }
    if char_at(text, position) == Some('\'') {
        return (position + 1, valid);
    }
    let mut scan = position;
    let mut closed = false;
    while let Some(character) = char_at(text, scan) {
        scan += character.len_utf8();
        if character == '\'' {
            closed = true;
            break;
        }
    }
    if closed {
        diagnostics.error(
            DiagCode::InvalidToken,
            file,
            offset_u32(start + unit_start),
            offset_u32(start + scan),
            "byte literal must contain exactly one ASCII byte",
        );
        (scan, false)
    } else {
        diagnostics.error(
            DiagCode::UnclosedDelimiter,
            file,
            offset_u32(start),
            offset_u32(start + scan),
            "unclosed byte literal",
        );
        (scan, false)
    }
}

fn char_at(text: &str, offset: usize) -> Option<char> {
    text.get(offset..).and_then(|rest| rest.chars().next())
}

struct NumberScan {
    length: usize,
    kind: SyntaxKind,
    valid: bool,
}

fn scan_number(text: &str) -> NumberScan {
    if text.starts_with("0x") || text.starts_with("0b") || text.starts_with("0o") {
        let prefix = &text[..2];
        let (body, digits_valid) =
            scan_digits(&text[2..], |character| is_radix_digit(character, prefix));
        let mut length = 2 + body;
        if body == 0 {
            return NumberScan {
                length,
                kind: SyntaxKind::ErrorToken,
                valid: false,
            };
        }
        let suffix_start = length;
        length += consume_while(&text[suffix_start..], |character| {
            character.is_ascii_alphanumeric() || character == '_'
        });
        let suffix = &text[suffix_start..length];
        let valid = digits_valid && (suffix.is_empty() || INT_SUFFIXES.contains(&suffix));
        return NumberScan {
            length,
            kind: if valid {
                SyntaxKind::IntNumber
            } else {
                SyntaxKind::ErrorToken
            },
            valid,
        };
    }

    let (integer_digits, mut valid) = scan_digits(text, |character| character.is_ascii_digit());
    let mut length = integer_digits;
    let mut has_float = false;

    if length < text.len()
        && text.as_bytes()[length] == b'.'
        && text
            .as_bytes()
            .get(length + 1)
            .is_some_and(u8::is_ascii_digit)
    {
        length += 1;
        let (fraction_digits, fraction_valid) =
            scan_digits(&text[length..], |character| character.is_ascii_digit());
        length += fraction_digits;
        valid &= fraction_valid;
        has_float = true;
    }

    if text
        .get(length..length + 1)
        .is_some_and(|character| character == "e" || character == "E")
    {
        let mut exponent_length = length + 1;
        if text
            .get(exponent_length..exponent_length + 1)
            .is_some_and(|character| character == "+" || character == "-")
        {
            exponent_length += 1;
        }
        let (digits, digits_valid) = scan_digits(&text[exponent_length..], |character| {
            character.is_ascii_digit()
        });
        if digits == 0 {
            length = exponent_length;
            return NumberScan {
                length: scan_malformed_number_tail(text, length),
                kind: SyntaxKind::ErrorToken,
                valid: false,
            };
        }
        length = exponent_length + digits;
        valid &= digits_valid;
        has_float = true;
    }

    let suffix_start = length;
    length += consume_while(&text[suffix_start..], |character| {
        character.is_ascii_alphanumeric() || character == '_'
    });
    let suffix = &text[suffix_start..length];
    has_float |= matches!(suffix, "f16" | "bf16" | "f32" | "f64");
    let valid = valid
        && if has_float {
            suffix.is_empty() || matches!(suffix, "f16" | "bf16" | "f32" | "f64")
        } else {
            suffix.is_empty() || INT_SUFFIXES.contains(&suffix)
        };
    let kind = if !valid {
        SyntaxKind::ErrorToken
    } else if has_float {
        SyntaxKind::FloatNumber
    } else {
        SyntaxKind::IntNumber
    };
    NumberScan {
        length,
        kind,
        valid,
    }
}

/// Consumes digits plus `_` separators and reports whether the run is well
/// formed: at least one digit, and every separator sits between two digits
/// (no leading, trailing or doubled `_`). The token text is kept verbatim so
/// the lossless CST invariant still holds for malformed input.
fn scan_digits(text: &str, is_digit: impl Fn(char) -> bool) -> (usize, bool) {
    let mut length = 0usize;
    let mut saw_digit = false;
    let mut separator_pending = false;
    let mut valid = true;
    for character in text.chars() {
        if is_digit(character) {
            saw_digit = true;
            separator_pending = false;
            length += character.len_utf8();
        } else if character == '_' {
            if !saw_digit || separator_pending {
                valid = false;
            }
            separator_pending = true;
            length += 1;
        } else {
            break;
        }
    }
    if separator_pending {
        valid = false;
    }
    (length, valid && saw_digit)
}

fn scan_malformed_number_tail(text: &str, mut length: usize) -> usize {
    length += consume_while(&text[length..], |character| {
        character.is_ascii_alphanumeric() || character == '_' || character == '.'
    });
    length
}

fn is_radix_digit(character: char, prefix: &str) -> bool {
    match prefix {
        "0x" => character.is_ascii_hexdigit(),
        "0b" => matches!(character, '0' | '1'),
        "0o" => ('0'..='7').contains(&character),
        _ => false,
    }
}

const INT_SUFFIXES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
];

fn operator_length(text: &str) -> Option<usize> {
    for length in [3, 2, 1] {
        if let Some(candidate) = text.get(..length)
            && SyntaxKind::from_token_text(candidate).is_some()
        {
            return Some(length);
        }
    }
    None
}

fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible_kinds(source: &str) -> Vec<SyntaxKind> {
        let mut diagnostics = DiagnosticBag::default();
        lex(source, FileId(0), &mut diagnostics)
            .into_iter()
            .filter(|token| token.kind != SyntaxKind::Whitespace)
            .map(|token| token.kind)
            .collect()
    }

    fn significant_kinds(source: &str) -> Vec<SyntaxKind> {
        let mut diagnostics = DiagnosticBag::default();
        lex(source, FileId(0), &mut diagnostics)
            .into_iter()
            .filter(|token| !token.kind.is_trivia())
            .map(|token| token.kind)
            .collect()
    }

    #[test]
    fn distinguishes_doc_line_and_nested_block_comments() {
        assert_eq!(
            visible_kinds("/// doc\n//// line\n/* outer /* inner */ outer */"),
            vec![
                SyntaxKind::DocComment,
                SyntaxKind::LineComment,
                SyntaxKind::BlockComment,
                SyntaxKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_attributes_and_longest_match_operators() {
        assert_eq!(
            significant_kinds("@layout(.native | .gpu) => x +% y .* z?.q"),
            vec![
                SyntaxKind::At,
                SyntaxKind::Ident,
                SyntaxKind::LParen,
                SyntaxKind::Dot,
                SyntaxKind::Ident,
                SyntaxKind::Pipe,
                SyntaxKind::Dot,
                SyntaxKind::Ident,
                SyntaxKind::RParen,
                SyntaxKind::FatArrow,
                SyntaxKind::Ident,
                SyntaxKind::PlusPercent,
                SyntaxKind::Ident,
                SyntaxKind::DotStar,
                SyntaxKind::Ident,
                SyntaxKind::QuestionDot,
                SyntaxKind::Ident,
                SyntaxKind::Eof,
            ]
        );
        assert_eq!(
            significant_kinds("..= .* ?. ?? => :: .."),
            vec![
                SyntaxKind::DotDotEq,
                SyntaxKind::DotStar,
                SyntaxKind::QuestionDot,
                SyntaxKind::QuestionQuestion,
                SyntaxKind::FatArrow,
                SyntaxKind::ColonColon,
                SyntaxKind::DotDot,
                SyntaxKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_byte_literals_and_shift_tokens() {
        assert_eq!(
            significant_kinds("b'a' b'\\n' b'\\x41' ~ << >> &= |= ^= <<= >>="),
            vec![
                SyntaxKind::ByteLit,
                SyntaxKind::ByteLit,
                SyntaxKind::ByteLit,
                SyntaxKind::Tilde,
                SyntaxKind::Shl,
                SyntaxKind::Shr,
                SyntaxKind::AmpEq,
                SyntaxKind::PipeEq,
                SyntaxKind::CaretEq,
                SyntaxKind::ShlEq,
                SyntaxKind::ShrEq,
                SyntaxKind::Eof,
            ]
        );
        assert_eq!(
            significant_kinds("b buf bits"),
            vec![
                SyntaxKind::Ident,
                SyntaxKind::Ident,
                SyntaxKind::Ident,
                SyntaxKind::Eof,
            ]
        );
    }

    #[test]
    fn invalid_byte_literal_reports_an_error() {
        let mut diagnostics = DiagnosticBag::default();
        let tokens = lex("b'AB'", FileId(0), &mut diagnostics);
        assert_eq!(tokens[0].kind, SyntaxKind::ErrorToken);
        assert!(diagnostics.has_errors());
    }

    #[test]
    fn lexes_numeric_forms_without_consuming_field_or_range_dots() {
        assert_eq!(
            significant_kinds("0xFF 0b1010 0o755 99.95 99.95d 10.ms 1e3 2f32 3i64"),
            vec![
                SyntaxKind::IntNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::FloatNumber,
                SyntaxKind::ErrorToken,
                SyntaxKind::IntNumber,
                SyntaxKind::Dot,
                SyntaxKind::Ident,
                SyntaxKind::FloatNumber,
                SyntaxKind::FloatNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_numeric_digit_separators() {
        assert_eq!(
            significant_kinds(
                "1_000_000 0xFFFF_FFFF_FFFF_FFFF 0b1010_0101 0o7_5_5 1_000.5_25 1_0e1_0 0xFF_FFu64"
            ),
            vec![
                SyntaxKind::IntNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::FloatNumber,
                SyntaxKind::FloatNumber,
                SyntaxKind::IntNumber,
                SyntaxKind::Eof,
            ]
        );
    }

    #[test]
    fn digit_separators_keep_the_token_text_verbatim() {
        let source = "1_000_000 0xFFFF_FFFF_FFFF_FFFF 1_000.5_25";
        let mut diagnostics = DiagnosticBag::default();
        let tokens = lex(source, FileId(0), &mut diagnostics);
        let rebuilt: String = tokens.iter().map(|token| token.text).collect();
        assert_eq!(rebuilt, source);
        assert!(tokens.iter().any(|token| token.text == "1_000.5_25"));
    }

    #[test]
    fn rejects_misplaced_digit_separators() {
        for source in [
            "1_", "1__0", "0x_FF", "0xFF_", "0b_1", "0o7_", "1_e5", "1e_3", "1e3_", "1_.5",
        ] {
            let mut diagnostics = DiagnosticBag::default();
            let tokens = lex(source, FileId(0), &mut diagnostics);
            assert_eq!(
                tokens[0].kind,
                SyntaxKind::ErrorToken,
                "expected an error token for {source:?}"
            );
            assert!(
                diagnostics.has_errors(),
                "expected a diagnostic for {source:?}"
            );
        }
    }

    #[test]
    fn invalid_character_emits_error_token_and_e0002() {
        let mut diagnostics = DiagnosticBag::default();
        let tokens = lex("`", FileId(0), &mut diagnostics);
        assert_eq!(tokens[0].kind, SyntaxKind::ErrorToken);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::InvalidToken)
        );
    }

    #[test]
    fn unclosed_string_and_comment_emit_e0102() {
        for source in ["\"unclosed", "/* outer /* inner */"] {
            let mut diagnostics = DiagnosticBag::default();
            let _ = lex(source, FileId(0), &mut diagnostics);
            assert!(
                diagnostics
                    .items()
                    .iter()
                    .any(|diagnostic| diagnostic.code == DiagCode::UnclosedDelimiter)
            );
        }
    }

    #[test]
    fn rejects_bidi_controls_even_in_comments() {
        let mut diagnostics = DiagnosticBag::default();
        let _ = lex("// safe\u{202e}comment\n", FileId(0), &mut diagnostics);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::ForbiddenBidiControlChar)
        );
    }

    #[test]
    fn tracks_newlines_for_asi() {
        let mut diagnostics = DiagnosticBag::default();
        let tokens = lex("1\n+ 2", FileId(0), &mut diagnostics);
        let plus = tokens
            .iter()
            .find(|token| token.kind == SyntaxKind::Plus)
            .unwrap();
        assert!(plus.newline_before);
    }

    #[test]
    fn multibyte_utf8_in_hex_byte_escape_does_not_panic() {
        for source in ["b'\\xé'", "b'\\x4é'", "b'\\x😀'"] {
            let mut diagnostics = DiagnosticBag::default();
            let tokens = lex(source, FileId(0), &mut diagnostics);
            let rebuilt: String = tokens.iter().map(|token| token.text).collect();
            assert_eq!(rebuilt, source);
            assert_eq!(tokens[0].kind, SyntaxKind::ErrorToken);
            assert!(diagnostics.has_errors());
        }
    }

    #[test]
    fn rejects_invalid_unicode_escapes_and_scalar_values() {
        for source in [
            "\"\\u{_}\"",
            "\"\\u{D800}\"",
            "\"\\u{110000}\"",
            "\"\\u{FFFFFFFF}\"",
            "\"\\u{0000041}\"",
        ] {
            let mut diagnostics = DiagnosticBag::default();
            let tokens = lex(source, FileId(0), &mut diagnostics);
            let rebuilt: String = tokens.iter().map(|token| token.text).collect();
            assert_eq!(rebuilt, source);
            assert_eq!(
                tokens[0].kind,
                SyntaxKind::ErrorToken,
                "expected ErrorToken for {source}"
            );
            assert!(diagnostics.has_errors(), "expected error for {source}");
        }
        let mut diagnostics = DiagnosticBag::default();
        let tokens = lex("\"\\u{1_F600}\"", FileId(0), &mut diagnostics);
        assert_eq!(tokens[0].kind, SyntaxKind::String);
        assert!(!diagnostics.has_errors());
    }
}
