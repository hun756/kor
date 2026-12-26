//! Statement and block parsing, including guard and defer forms.

use kor_diag::DiagCode;
use kor_syntax::SyntaxKind;

use crate::Parser;

impl Parser<'_> {
    pub(super) fn let_or_const(&mut self, node: SyntaxKind) {
        self.builder.start_node(node.into());
        self.bump();
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.bump();
            self.parse_type_ref();
        }
        self.expect(SyntaxKind::Eq);
        self.expression(0, true);
        self.finish_statement();
        self.builder.finish_node();
    }

    fn return_statement(&mut self) {
        self.builder.start_node(SyntaxKind::ReturnStmt.into());
        self.expect(SyntaxKind::Return);
        self.consume_trivia();
        if !self.current().newline_before && crate::expr::can_start_expression(self.peek()) {
            self.expression(0, true);
        }
        self.finish_statement();
        self.builder.finish_node();
    }

    pub(super) fn expression_statement(&mut self) {
        self.builder.start_node(SyntaxKind::ExprStmt.into());
        self.expression(0, true);
        self.finish_statement();
        self.builder.finish_node();
    }

    fn meta_for_statement(&mut self) {
        self.builder.start_node(SyntaxKind::ExprStmt.into());
        self.parse_meta_for();
        self.finish_statement();
        self.builder.finish_node();
    }

    pub(super) fn parse_block(&mut self) {
        self.builder.start_node(SyntaxKind::Block.into());
        let saved = self.stop_at_newline;
        self.stop_at_newline = false;
        self.expect(SyntaxKind::LBrace);
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.block_statement();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.stop_at_newline = saved;
        self.builder.finish_node();
    }

    fn block_statement(&mut self) {
        self.consume_trivia();
        match self.peek() {
            SyntaxKind::Let => self.let_or_const(SyntaxKind::LetStmt),
            SyntaxKind::Const => self.let_or_const(SyntaxKind::ConstStmt),
            SyntaxKind::Ident if self.at_hold_statement(0) => self.hold_statement(),
            SyntaxKind::Ident if self.at_release_statement(0) => self.release_statement(),
            SyntaxKind::Meta if self.at_meta_assert(0) => self.meta_assert_decl(),
            SyntaxKind::Meta if self.peek_significant(1) == Some(SyntaxKind::For) => {
                self.meta_for_statement()
            }
            SyntaxKind::Meta => self.meta_const_decl(),
            SyntaxKind::Return => self.return_statement(),
            SyntaxKind::Guard => self.guard_statement(),
            SyntaxKind::Defer | SyntaxKind::Errdefer => self.defer_statement(),
            SyntaxKind::Okdefer => {
                self.error_here(
                    DiagCode::UnexpectedToken,
                    "okdefer removed; use defer or errdefer",
                );
                self.builder.start_node(SyntaxKind::Error.into());
                self.bump();
                self.consume_trivia();
                if matches!(self.peek(), SyntaxKind::LBrace) {
                    self.parse_block();
                } else if crate::expr::can_start_expression(self.peek()) {
                    self.expression(0, true);
                }
                self.finish_statement();
                self.builder.finish_node();
            }
            SyntaxKind::Break => self.boundary_statement(SyntaxKind::BreakStmt),
            SyntaxKind::Continue => self.boundary_statement(SyntaxKind::ContinueStmt),
            SyntaxKind::RBrace | SyntaxKind::Eof => {}
            _ => self.expression_statement(),
        }
    }

    fn guard_statement(&mut self) {
        self.builder.start_node(SyntaxKind::GuardStmt.into());
        self.expect(SyntaxKind::Guard);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Const {
            self.builder.start_node(SyntaxKind::IfConstBinding.into());
            self.expect(SyntaxKind::Const);
            self.expect(SyntaxKind::Ident);
            self.expect(SyntaxKind::Eq);
            self.expression(0, false);
            self.builder.finish_node();
        } else {
            self.expression(0, false);
        }
        self.expect(SyntaxKind::Else);
        self.consume_trivia();
        self.parse_block();
        self.finish_statement();
        self.builder.finish_node();
    }

    fn boundary_statement(&mut self, node: SyntaxKind) {
        self.builder.start_node(node.into());
        self.bump();
        self.finish_statement();
        self.builder.finish_node();
    }

    fn defer_statement(&mut self) {
        self.builder.start_node(SyntaxKind::DeferStmt.into());
        self.bump();
        self.expression(0, true);
        self.finish_statement();
        self.builder.finish_node();
    }

    /// RFC-0017 Phase 3 `hold pat = expr` statements. The `LetStmt` CST
    /// envelope keeps all pattern tokens (`in`/`inout`/`move`, tuple parens)
    /// losslessly as direct children; HIR lowering discriminates by the first
    /// identifier token (`hold`).
    fn at_hold_statement(&self, skip: usize) -> bool {
        if !self.at_contextual(skip, "hold") {
            return false;
        }
        let Some(mut position) = self.significant_index(skip) else {
            return false;
        };
        position = self.next_significant_after(position);
        let mut pattern_tokens = 0usize;
        while let Some(token) = self.tokens.get(position) {
            match token.kind {
                SyntaxKind::Eq => return pattern_tokens > 0,
                SyntaxKind::Semicolon | SyntaxKind::RBrace | SyntaxKind::Eof => return false,
                SyntaxKind::Ident
                | SyntaxKind::In
                | SyntaxKind::Inout
                | SyntaxKind::Move
                | SyntaxKind::LParen
                | SyntaxKind::RParen
                | SyntaxKind::Comma => {
                    if token.newline_before && pattern_tokens > 0 {
                        return false;
                    }
                    pattern_tokens += 1;
                    position = self.next_significant_after(position);
                }
                _ => return false,
            }
        }
        false
    }

    fn hold_statement(&mut self) {
        self.builder.start_node(SyntaxKind::LetStmt.into());
        self.bump(); // contextual `hold`
        loop {
            self.consume_trivia();
            if matches!(
                self.peek(),
                SyntaxKind::Eq | SyntaxKind::Semicolon | SyntaxKind::RBrace | SyntaxKind::Eof
            ) {
                break;
            }
            self.bump();
        }
        self.expect(SyntaxKind::Eq);
        self.consume_trivia();
        self.expression(0, true);
        self.finish_statement();
        self.builder.finish_node();
    }

    /// RFC-0017 Phase 3 `release ident` / `release (a, b)` statements, carried
    /// by an `ExprStmt` envelope whose direct identifier tokens are read by HIR
    /// lowering.
    fn at_release_statement(&self, skip: usize) -> bool {
        self.at_contextual(skip, "release")
            && matches!(
                self.peek_significant(skip + 1),
                Some(SyntaxKind::Ident | SyntaxKind::LParen)
            )
    }

    fn release_statement(&mut self) {
        self.builder.start_node(SyntaxKind::ExprStmt.into());
        self.bump(); // contextual `release`
        self.consume_trivia();
        if self.peek() == SyntaxKind::LParen {
            self.bump();
            loop {
                self.consume_trivia();
                if matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
                    break;
                }
                let before = self.position;
                self.expect(SyntaxKind::Ident);
                self.consume_trivia();
                if self.peek() == SyntaxKind::Comma {
                    self.bump();
                } else if self.peek() != SyntaxKind::RParen {
                    break;
                }
                if self.position == before {
                    self.bump();
                }
            }
            self.expect(SyntaxKind::RParen);
        } else {
            self.expect(SyntaxKind::Ident);
        }
        self.finish_statement();
        self.builder.finish_node();
    }
}
