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
            SyntaxKind::Meta if self.at_meta_assert(0) => self.meta_assert_decl(),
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
}
