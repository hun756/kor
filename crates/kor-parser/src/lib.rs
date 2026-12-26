#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Error-recovering Pratt parser for the KOR-0 `.kr` grammar.
//!
//! The parser is split by grammar area: [`decl`] handles items and types,
//! [`stmt`] handles statements and blocks, [`expr`] holds the Pratt
//! expression parser, and [`core`] drives the source-file item loop.

mod core;
mod decl;
mod expr;
mod stmt;

#[cfg(test)]
mod tests;

use kor_base::{FileId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_lexer::{Token, lex};
use kor_syntax::{GreenNodeBuilder, KorNode, SyntaxKind};

pub fn parse(source: &str, file: FileId, diagnostics: &mut DiagnosticBag) -> KorNode {
    let tokens = lex(source, file, diagnostics);
    let mut parser = Parser {
        tokens,
        position: 0,
        builder: GreenNodeBuilder::new(),
        diagnostics,
        file,
        stop_at_newline: false,
    };
    parser.source_file();
    let green = parser.builder.finish();
    kor_syntax::SyntaxNode::new_root(green)
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    position: usize,
    builder: GreenNodeBuilder<'static>,
    diagnostics: &'a mut DiagnosticBag,
    file: FileId,
    stop_at_newline: bool,
}

impl Parser<'_> {
    fn current(&self) -> &Token<'_> {
        &self.tokens[self.position]
    }

    fn peek(&self) -> SyntaxKind {
        self.current().kind
    }

    fn bump(&mut self) {
        let token = &self.tokens[self.position];
        let kind = token.kind;
        let text = token.text;
        if kind != SyntaxKind::Eof {
            self.builder.token(kind.into(), text);
            self.position += 1;
        }
    }

    /// Emits the current token under a contextual keyword kind while keeping
    /// its source text intact (lossless CST).
    fn bump_as(&mut self, kind: SyntaxKind) {
        let token = &self.tokens[self.position];
        if token.kind != SyntaxKind::Eof {
            let text = token.text;
            self.builder.token(kind.into(), text);
            self.position += 1;
        }
    }

    fn consume_trivia(&mut self) {
        while self.peek().is_trivia() {
            self.bump();
        }
    }

    fn peek_significant(&self, skip: usize) -> Option<SyntaxKind> {
        let mut position = self.position;
        for _ in 0..skip {
            position += 1;
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
        }
        self.tokens.get(position).map(|token| token.kind)
    }

    /// Text of the `skip`th significant token when it is a plain identifier.
    /// Contextual keywords (`union`, `where`, `requires`, `ensures`, `assert`)
    /// are withheld from the lexer keyword table, so they only ever reach the
    /// parser as `Ident` and must be discriminated by text.
    fn significant_ident(&self, skip: usize) -> Option<&str> {
        let mut position = self.position;
        let mut remaining = skip;
        while let Some(token) = self.tokens.get(position) {
            if !token.kind.is_trivia() {
                if remaining == 0 {
                    return if token.kind == SyntaxKind::Ident {
                        Some(token.text)
                    } else {
                        None
                    };
                }
                remaining -= 1;
            }
            position += 1;
        }
        None
    }

    /// True when the `skip`th significant token is the contextual keyword
    /// `word`, i.e. an `Ident` whose text is exactly `word`.
    fn at_contextual(&self, skip: usize, word: &str) -> bool {
        self.significant_ident(skip) == Some(word)
    }

    fn error_here(&mut self, code: DiagCode, message: impl Into<String>) {
        let token = self.current();
        self.diagnostics
            .error(code, self.file, token.span.start, token.span.end, message);
    }

    fn expect(&mut self, kind: SyntaxKind) {
        self.consume_trivia();
        if self.peek() == kind {
            self.bump();
        } else {
            self.error_here(DiagCode::UnexpectedToken, format!("expected `{kind:?}`"));
            self.builder.token(SyntaxKind::Missing.into(), "");
        }
    }

    /// Consumes an identifier used as a field or parameter name, rejecting
    /// the reserved contract keywords from RFC-0002 with a clear diagnostic.
    fn expect_member_name(&mut self, role: &str) {
        const RESERVED_NAMES: &[&str] = &[
            "raw", "move", "in", "inout", "pure", "uses", "forbids", "with", "try",
        ];
        self.consume_trivia();
        if RESERVED_NAMES.contains(&self.current().text) {
            let name = self.current().text;
            self.error_here(
                DiagCode::UnexpectedToken,
                format!("`{name}` is reserved and cannot be used as a {role} name"),
            );
            self.bump();
        } else {
            self.expect(SyntaxKind::Ident);
        }
    }

    fn split_shift_close(&mut self) {
        self.consume_trivia();
        if self.peek() != SyntaxKind::Shr {
            return;
        }
        let token = self.tokens[self.position];
        let text = token.text;
        self.tokens[self.position] = Token {
            kind: SyntaxKind::Gt,
            span: TextSpan::new(token.span.start, token.span.start + 1),
            text: &text[..1],
            newline_before: token.newline_before,
        };
        self.tokens.insert(
            self.position + 1,
            Token {
                kind: SyntaxKind::Gt,
                span: TextSpan::new(token.span.start + 1, token.span.end),
                text: &text[1..],
                newline_before: false,
            },
        );
    }

    fn parse_comma_separated(&mut self, terminator: SyntaxKind, expressions: bool) {
        while !matches!(self.peek(), kind if kind == terminator || kind == SyntaxKind::Eof) {
            let before = self.position;
            if expressions {
                self.expression(0, true);
            } else {
                self.import_item();
            }
            if self.position == before {
                self.bump();
            }
            self.consume_trivia();
            if self.peek() == SyntaxKind::Comma {
                self.bump();
            } else {
                break;
            }
        }
    }

    /// Position of the next non-trivia token at or after the cursor.
    fn next_significant(&self) -> Option<usize> {
        let mut position = self.position;
        while let Some(token) = self.tokens.get(position) {
            if !token.kind.is_trivia() {
                return Some(position);
            }
            position += 1;
        }
        None
    }

    fn significant_index(&self, skip: usize) -> Option<usize> {
        let mut position = self.position;
        let mut remaining = skip;
        while let Some(token) = self.tokens.get(position) {
            if !token.kind.is_trivia() {
                if remaining == 0 {
                    return Some(position);
                }
                remaining -= 1;
            }
            position += 1;
        }
        None
    }

    fn next_significant_after(&self, position: usize) -> usize {
        let mut position = position + 1;
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        position
    }

    fn kind_at(&self, position: usize) -> Option<SyntaxKind> {
        self.tokens.get(position).map(|token| token.kind)
    }

    fn parse_qual_ident(&mut self) {
        self.builder.start_node(SyntaxKind::QualIdent.into());
        self.expect(SyntaxKind::Ident);
        // The trivia is only claimed when the path really continues. Taking it
        // first would fold a following comment into QualIdent, and the node's CST
        // text is what later name lookup reads as the identifier.
        while let Some(dot) = self.next_significant() {
            if self.kind_at(dot) != Some(SyntaxKind::Dot) {
                break;
            }
            let mut tail = dot + 1;
            while self
                .tokens
                .get(tail)
                .is_some_and(|token| token.kind.is_trivia())
            {
                tail += 1;
            }
            if self.kind_at(tail) != Some(SyntaxKind::Ident) {
                break;
            }
            while self.position < dot {
                self.bump();
            }
            self.bump();
            self.consume_trivia();
            self.bump();
        }
        self.builder.finish_node();
    }

    fn finish_statement(&mut self) {
        self.consume_trivia();
        if self.peek() == SyntaxKind::Semicolon {
            self.bump();
            return;
        }
        if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof)
            || self.current().newline_before
        {
            return;
        }
        self.error_here(
            DiagCode::UnexpectedToken,
            "statement requires a semicolon or line break",
        );
    }
}
