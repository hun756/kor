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

    fn parse_qual_ident(&mut self) {
        self.builder.start_node(SyntaxKind::QualIdent.into());
        self.expect(SyntaxKind::Ident);
        loop {
            self.consume_trivia();
            if self.peek() == SyntaxKind::Dot && self.peek_significant(1) == Some(SyntaxKind::Ident)
            {
                self.bump();
                self.bump();
            } else {
                break;
            }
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
