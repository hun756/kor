#![allow(clippy::unwrap_used)]

use kor_lsp::position::{LspPosition, byte_offset_to_lsp_pos, lsp_pos_to_byte_offset};

#[test]
fn ascii_round_trips() {
    let source = "abc\ndef";
    assert_eq!(
        byte_offset_to_lsp_pos(source, 5),
        LspPosition {
            line: 1,
            character: 1
        }
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 1,
                character: 2
            }
        ),
        6
    );
}

#[test]
fn turkish_characters_use_utf16_units() {
    let source = "ğüşiöçİ";
    let offset = "ğ".len() as u32;
    assert_eq!(
        byte_offset_to_lsp_pos(source, offset),
        LspPosition {
            line: 0,
            character: 1
        }
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 0,
                character: 2
            }
        ),
        "ğü".len() as u32
    );
}

#[test]
fn emoji_surrogate_pairs_count_as_two_units() {
    let source = "a🚀b";
    assert_eq!(
        byte_offset_to_lsp_pos(source, 1),
        LspPosition {
            line: 0,
            character: 1
        }
    );
    assert_eq!(
        byte_offset_to_lsp_pos(source, 5),
        LspPosition {
            line: 0,
            character: 3
        }
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 0,
                character: 2
            }
        ),
        1
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 0,
                character: 3
            }
        ),
        5
    );
}

#[test]
fn out_of_bounds_positions_clamp_without_panicking() {
    let source = "a\nb";
    assert_eq!(
        byte_offset_to_lsp_pos(source, 999),
        LspPosition {
            line: 1,
            character: 1
        }
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 99,
                character: 99
            }
        ),
        3
    );
    assert_eq!(
        lsp_pos_to_byte_offset(
            source,
            LspPosition {
                line: 0,
                character: 99
            }
        ),
        1
    );
}
