//! Pratt expression parsing, including the struct-literal shield.

use kor_diag::DiagCode;
use kor_syntax::SyntaxKind;

use crate::Parser;

impl Parser<'_> {
    pub(super) fn expression(&mut self, minimum_binding_power: u8, allow_struct_lit: bool) {
        self.consume_trivia();
        let checkpoint = self.builder.checkpoint();
        self.parse_primary(allow_struct_lit);
        loop {
            self.consume_trivia();
            let kind = self.peek();
            let newline_before = self.current().newline_before;
            if newline_before && self.stop_at_newline {
                break;
            }
            if kind == SyntaxKind::LParen && !newline_before {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::CallExpr.into());
                self.parse_arg_list();
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::Dot {
                if self.peek_significant(1) == Some(SyntaxKind::IntNumber) {
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::TupleFieldExpr.into());
                    self.bump();
                    self.expect(SyntaxKind::IntNumber);
                } else {
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::FieldExpr.into());
                    self.bump();
                    self.expect(SyntaxKind::Ident);
                }
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::ColonColon {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::FieldExpr.into());
                self.bump();
                self.expect(SyntaxKind::Ident);
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::DotStar {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PostfixDerefExpr.into());
                self.bump();
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::LBracket && !newline_before {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::IndexExpr.into());
                self.bump();
                let saved = self.stop_at_newline;
                self.stop_at_newline = false;
                self.consume_trivia();
                let index_checkpoint = self.builder.checkpoint();
                if matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
                    let inclusive = self.peek() == SyntaxKind::DotDotEq;
                    self.builder.start_node(SyntaxKind::RangeExpr.into());
                    self.bump();
                    self.consume_trivia();
                    if self.peek() != SyntaxKind::RBracket {
                        self.expression(0, false);
                    }
                    self.builder.finish_node();
                    let _ = inclusive;
                } else {
                    self.expression(46, false);
                    self.consume_trivia();
                    if matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
                        self.builder
                            .start_node_at(index_checkpoint, SyntaxKind::RangeExpr.into());
                        self.bump();
                        self.consume_trivia();
                        if self.peek() != SyntaxKind::RBracket {
                            self.expression(0, false);
                        }
                        self.builder.finish_node();
                    }
                }
                self.stop_at_newline = saved;
                self.expect(SyntaxKind::RBracket);
                self.builder.finish_node();
                continue;
            }
            if matches!(kind, SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
                if 45 < minimum_binding_power || !continues_after_newline(kind, newline_before) {
                    break;
                }
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::RangeExpr.into());
                self.bump();
                self.expression(46, allow_struct_lit);
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::Lt
                && !newline_before
                && self.looks_like_type_arg_list(allow_struct_lit)
            {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeInstExpr.into());
                self.parse_type_arg_list();
                self.builder.finish_node();
                continue;
            }
            let Some((left_binding_power, right_binding_power)) = infix_binding(kind) else {
                break;
            };
            if left_binding_power < minimum_binding_power
                || !continues_after_newline(kind, newline_before)
            {
                break;
            }
            let node = if kind == SyntaxKind::Catch {
                SyntaxKind::CatchExpr
            } else {
                SyntaxKind::BinaryExpr
            };
            self.builder.start_node_at(checkpoint, node.into());
            self.bump();
            self.expression(right_binding_power, allow_struct_lit);
            self.builder.finish_node();
        }
    }

    fn parse_primary(&mut self, allow_struct_lit: bool) {
        self.consume_trivia();
        let checkpoint = self.builder.checkpoint();
        match self.peek() {
            // The struct-literal shield must survive the prefix operators: a
            // condition parses with `allow_struct_lit == false`, so `if !x {}`
            // keeps `{}` as the body instead of reading `x {}` as a literal.
            SyntaxKind::Minus | SyntaxKind::Bang => {
                self.bump();
                self.expression(90, allow_struct_lit);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PrefixExpr.into());
                self.builder.finish_node();
            }
            SyntaxKind::Tilde => {
                self.bump();
                self.expression(80, allow_struct_lit);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PrefixExpr.into());
                self.builder.finish_node();
            }
            SyntaxKind::Try | SyntaxKind::Move | SyntaxKind::Inout | SyntaxKind::In => {
                self.bump();
                self.expression(85, allow_struct_lit);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PrefixExpr.into());
                self.builder.finish_node();
            }
            SyntaxKind::Throw => {
                self.builder.start_node(SyntaxKind::ThrowExpr.into());
                self.bump();
                self.expression(15, allow_struct_lit);
                self.builder.finish_node();
            }
            SyntaxKind::IntNumber
            | SyntaxKind::FloatNumber
            | SyntaxKind::String
            | SyntaxKind::ByteLit
            | SyntaxKind::True
            | SyntaxKind::False
            | SyntaxKind::Null
            | SyntaxKind::Undefined => {
                self.bump();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::Literal.into());
                self.builder.finish_node();
            }
            SyntaxKind::Ident if allow_struct_lit && self.struct_lit_ahead() => {
                self.builder.start_node(SyntaxKind::StructLitExpr.into());
                self.parse_qual_ident();
                self.parse_type_arg_list_opt();
                self.parse_struct_lit_fields();
                self.builder.finish_node();
            }
            SyntaxKind::Ident => {
                self.bump();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::IdentRef.into());
                self.builder.finish_node();
            }
            SyntaxKind::This => {
                self.builder.start_node(SyntaxKind::ThisExpr.into());
                self.bump();
                self.builder.finish_node();
            }
            SyntaxKind::Switch => {
                self.parse_switch();
            }
            SyntaxKind::Raw => {
                self.builder.start_node(SyntaxKind::RawBlockExpr.into());
                self.bump();
                self.parse_block();
                self.builder.finish_node();
            }
            SyntaxKind::Dot => {
                self.builder.start_node(SyntaxKind::DotVariant.into());
                self.bump();
                self.expect(SyntaxKind::Ident);
                self.builder.finish_node();
            }
            SyntaxKind::LParen => {
                self.bump();
                let saved = self.stop_at_newline;
                self.stop_at_newline = false;
                self.consume_trivia();
                self.expression(0, true);
                self.consume_trivia();
                if self.peek() == SyntaxKind::Comma {
                    while self.peek() == SyntaxKind::Comma {
                        self.bump();
                        self.consume_trivia();
                        if self.peek() == SyntaxKind::RParen {
                            break;
                        }
                        self.expression(0, true);
                        self.consume_trivia();
                    }
                    self.stop_at_newline = saved;
                    self.expect(SyntaxKind::RParen);
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::TupleExpr.into());
                    self.builder.finish_node();
                } else {
                    self.stop_at_newline = saved;
                    self.expect(SyntaxKind::RParen);
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::ParenExpr.into());
                    self.builder.finish_node();
                }
            }
            SyntaxKind::LBrace => {
                self.parse_block();
            }
            SyntaxKind::If => {
                self.parse_if();
            }
            SyntaxKind::While => {
                self.parse_while();
            }
            SyntaxKind::Loop => {
                self.parse_loop();
            }
            SyntaxKind::For => {
                self.parse_for();
            }
            SyntaxKind::LBracket => {
                self.parse_array_lit();
            }
            _ => {
                if self.peek() == SyntaxKind::ErrorToken {
                    self.bump();
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::Error.into());
                    self.builder.finish_node();
                } else {
                    self.error_here(DiagCode::MissingExpression, "expected expression");
                    if !matches!(
                        self.peek(),
                        SyntaxKind::Semicolon | SyntaxKind::RBrace | SyntaxKind::Eof
                    ) {
                        self.bump();
                    }
                    self.builder.token(SyntaxKind::Missing.into(), "");
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::Error.into());
                    self.builder.finish_node();
                }
            }
        }
    }

    fn parse_if(&mut self) {
        self.builder.start_node(SyntaxKind::IfExpr.into());
        self.expect(SyntaxKind::If);
        self.consume_trivia();
        // `if meta COND` marks the condition as compile-time only. `meta` is a
        // keyword that cannot start an expression, so claiming it here is
        // unambiguous and leaves every runtime `if` untouched.
        if self.peek() == SyntaxKind::Meta {
            self.bump();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Const {
            self.parse_if_const_binding();
        } else {
            self.expression(0, false);
        }
        self.consume_trivia();
        self.parse_block();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Else {
            self.builder.start_node(SyntaxKind::ElseBranch.into());
            self.bump();
            self.consume_trivia();
            if self.peek() == SyntaxKind::If {
                self.parse_if();
            } else {
                self.parse_block();
            }
            self.builder.finish_node();
        }
        self.builder.finish_node();
    }

    fn parse_while(&mut self) {
        self.builder.start_node(SyntaxKind::WhileExpr.into());
        self.expect(SyntaxKind::While);
        self.expression(0, false);
        self.consume_trivia();
        self.parse_block();
        self.builder.finish_node();
    }

    fn parse_loop(&mut self) {
        self.builder.start_node(SyntaxKind::LoopExpr.into());
        self.expect(SyntaxKind::Loop);
        self.consume_trivia();
        self.parse_block();
        self.builder.finish_node();
    }

    fn parse_for(&mut self) {
        self.builder.start_node(SyntaxKind::ForExpr.into());
        self.expect(SyntaxKind::For);
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::In);
        self.expression(0, false);
        self.consume_trivia();
        self.parse_block();
        self.builder.finish_node();
    }

    pub(super) fn parse_meta_for(&mut self) {
        self.builder.start_node(SyntaxKind::ForExpr.into());
        self.expect(SyntaxKind::Meta);
        self.consume_trivia();
        self.expect(SyntaxKind::For);
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::In);
        self.expression(0, false);
        self.consume_trivia();
        self.parse_block();
        self.builder.finish_node();
    }

    fn parse_array_lit(&mut self) {
        self.builder.start_node(SyntaxKind::ArrayLitExpr.into());
        self.expect(SyntaxKind::LBracket);
        let saved = self.stop_at_newline;
        self.stop_at_newline = false;
        self.consume_trivia();
        if self.peek() == SyntaxKind::RBracket {
            self.bump();
        } else {
            self.expression(0, true);
            self.consume_trivia();
            if self.peek() == SyntaxKind::Semicolon {
                self.bump();
                self.expression(0, true);
            } else {
                while self.peek() == SyntaxKind::Comma {
                    self.bump();
                    self.consume_trivia();
                    if self.peek() == SyntaxKind::RBracket {
                        break;
                    }
                    self.expression(0, true);
                    self.consume_trivia();
                }
            }
            self.expect(SyntaxKind::RBracket);
        }
        self.stop_at_newline = saved;
        self.builder.finish_node();
    }

    fn parse_if_const_binding(&mut self) {
        self.builder.start_node(SyntaxKind::IfConstBinding.into());
        self.expect(SyntaxKind::Const);
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::Eq);
        self.expression(0, false);
        self.builder.finish_node();
    }

    fn parse_switch(&mut self) {
        self.builder.start_node(SyntaxKind::SwitchExpr.into());
        self.expect(SyntaxKind::Switch);
        self.expression(0, false);
        self.consume_trivia();
        self.expect(SyntaxKind::LBrace);
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_switch_arm();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    fn parse_switch_arm(&mut self) {
        self.builder.start_node(SyntaxKind::SwitchArm.into());
        self.parse_pattern();
        self.consume_trivia();
        while self.peek() == SyntaxKind::Comma {
            self.bump();
            self.consume_trivia();
            if self.peek() == SyntaxKind::FatArrow {
                break;
            }
            self.parse_pattern();
            self.consume_trivia();
        }
        self.expect(SyntaxKind::FatArrow);
        let saved = self.stop_at_newline;
        self.stop_at_newline = true;
        self.consume_trivia();
        if self.peek() == SyntaxKind::LBrace {
            self.parse_block();
        } else if self.peek() == SyntaxKind::Return {
            self.builder.start_node(SyntaxKind::Block.into());
            self.builder.start_node(SyntaxKind::ReturnStmt.into());
            self.bump();
            self.expression(0, true);
            self.builder.finish_node();
            self.builder.finish_node();
        } else {
            self.expression(0, true);
        }
        self.stop_at_newline = saved;
        self.consume_trivia();
        if self.peek() == SyntaxKind::Comma {
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_pattern(&mut self) {
        self.consume_trivia();
        let checkpoint = self.builder.checkpoint();
        match self.peek() {
            SyntaxKind::Dot => {
                if self.peek_significant(2) == Some(SyntaxKind::LBrace) {
                    self.builder
                        .start_node(SyntaxKind::VariantFieldsPattern.into());
                    self.builder.start_node(SyntaxKind::DotVariant.into());
                    self.bump();
                    self.expect(SyntaxKind::Ident);
                    self.builder.finish_node();
                    self.parse_variant_pattern_fields();
                    self.builder.finish_node();
                } else {
                    self.builder.start_node(SyntaxKind::VariantPattern.into());
                    self.builder.start_node(SyntaxKind::DotVariant.into());
                    self.bump();
                    self.expect(SyntaxKind::Ident);
                    self.builder.finish_node();
                    self.parse_variant_bindings();
                    self.builder.finish_node();
                }
            }
            SyntaxKind::Ident if self.current().text == "_" => {
                self.builder.start_node(SyntaxKind::WildcardPattern.into());
                self.bump();
                self.builder.finish_node();
            }
            SyntaxKind::Ident => {
                self.parse_qual_ident();
                self.consume_trivia();
                if self.peek() == SyntaxKind::LParen {
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::VariantPattern.into());
                    self.parse_variant_bindings();
                    self.builder.finish_node();
                } else if self.peek() == SyntaxKind::LBrace {
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::VariantFieldsPattern.into());
                    self.parse_variant_pattern_fields();
                    self.builder.finish_node();
                } else {
                    self.builder
                        .start_node_at(checkpoint, SyntaxKind::IdentPattern.into());
                    self.builder.finish_node();
                }
            }
            SyntaxKind::Minus => {
                self.parse_pattern_bound();
                self.finish_range_or_literal(checkpoint);
            }
            SyntaxKind::IntNumber | SyntaxKind::ByteLit => {
                self.parse_pattern_bound();
                self.finish_range_or_literal(checkpoint);
            }
            SyntaxKind::FloatNumber
            | SyntaxKind::String
            | SyntaxKind::True
            | SyntaxKind::False
            | SyntaxKind::Null
            | SyntaxKind::Undefined => {
                self.bump();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::Literal.into());
                self.builder.finish_node();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::LiteralPattern.into());
                self.builder.finish_node();
            }
            _ => {
                self.error_here(DiagCode::MissingExpression, "expected switch pattern");
                self.builder.token(SyntaxKind::Missing.into(), "");
            }
        }
    }

    fn finish_range_or_literal(&mut self, checkpoint: kor_syntax::Checkpoint) {
        self.consume_trivia();
        if matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
            self.builder
                .start_node_at(checkpoint, SyntaxKind::RangePattern.into());
            self.bump();
            self.consume_trivia();
            self.parse_pattern_bound();
            self.builder.finish_node();
        } else {
            self.builder
                .start_node_at(checkpoint, SyntaxKind::LiteralPattern.into());
            self.builder.finish_node();
        }
    }

    fn parse_pattern_bound(&mut self) {
        self.builder.start_node(SyntaxKind::PatternBound.into());
        if self.peek() == SyntaxKind::Minus {
            self.bump();
        }
        if matches!(self.peek(), SyntaxKind::IntNumber | SyntaxKind::ByteLit) {
            self.bump();
        } else {
            self.error_here(DiagCode::MissingExpression, "expected range bound");
            self.builder.token(SyntaxKind::Missing.into(), "");
        }
        self.builder.finish_node();
    }

    fn parse_variant_pattern_fields(&mut self) {
        self.expect(SyntaxKind::LBrace);
        self.builder
            .start_node(SyntaxKind::VariantPatternFields.into());
        self.consume_trivia();
        if self.peek() == SyntaxKind::DotDot {
            self.bump();
        } else if self.peek() != SyntaxKind::RBrace {
            loop {
                if self.peek() == SyntaxKind::DotDot {
                    self.bump();
                    break;
                }
                self.builder
                    .start_node(SyntaxKind::VariantPatternField.into());
                self.expect(SyntaxKind::Ident);
                self.consume_trivia();
                if self.peek() == SyntaxKind::Colon {
                    self.bump();
                    self.consume_trivia();
                    self.expect(SyntaxKind::Ident);
                }
                self.builder.finish_node();
                self.consume_trivia();
                if self.peek() == SyntaxKind::Comma {
                    self.bump();
                    self.consume_trivia();
                    if matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::RBrace) {
                        if self.peek() == SyntaxKind::DotDot {
                            self.bump();
                        }
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.builder.finish_node();
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_variant_bindings(&mut self) {
        if self.peek() != SyntaxKind::LParen {
            return;
        }
        self.bump();
        while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
            let before = self.position;
            self.builder.start_node(SyntaxKind::PatternBinding.into());
            self.expect(SyntaxKind::Ident);
            self.builder.finish_node();
            if self.position == before {
                self.bump();
            }
            self.consume_trivia();
            if self.peek() == SyntaxKind::Comma {
                self.bump();
                self.consume_trivia();
            } else {
                break;
            }
        }
        self.expect(SyntaxKind::RParen);
    }

    fn looks_like_type_arg_list(&self, allow_struct_lit: bool) -> bool {
        let Some(end) = self.scan_type_arg_list(self.position) else {
            return false;
        };
        let mut position = end;
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        match self.tokens.get(position).map(|token| token.kind) {
            Some(SyntaxKind::LParen | SyntaxKind::Dot) => true,
            Some(SyntaxKind::LBrace) => allow_struct_lit,
            _ => false,
        }
    }

    /// Scans a balanced `<...>` run made only of type-ref tokens.
    fn scan_type_arg_list(&self, start: usize) -> Option<usize> {
        if self.tokens.get(start).map(|token| token.kind) != Some(SyntaxKind::Lt) {
            return None;
        }
        let mut position = start + 1;
        let mut depth = 1usize;
        while let Some(token) = self.tokens.get(position) {
            if token.kind.is_trivia() {
                position += 1;
                continue;
            }
            match token.kind {
                SyntaxKind::Lt => depth += 1,
                SyntaxKind::Gt => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(position + 1);
                    }
                }
                SyntaxKind::Shr => {
                    if depth <= 2 {
                        return Some(position + 1);
                    }
                    depth -= 2;
                }
                SyntaxKind::Ident
                | SyntaxKind::Dot
                | SyntaxKind::Comma
                | SyntaxKind::Star
                | SyntaxKind::Question
                | SyntaxKind::LBracket
                | SyntaxKind::RBracket
                | SyntaxKind::IntNumber
                | SyntaxKind::True
                | SyntaxKind::False
                | SyntaxKind::LParen
                | SyntaxKind::RParen => {}
                _ => return None,
            }
            position += 1;
        }
        None
    }

    fn struct_lit_ahead(&self) -> bool {
        let mut position = self.position;
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Ident) {
            return false;
        }
        position += 1;
        loop {
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            if self.tokens.get(position).map(|token| token.kind) == Some(SyntaxKind::Lt) {
                let Some(end) = self.scan_type_arg_list(position) else {
                    return false;
                };
                position = end;
                while self
                    .tokens
                    .get(position)
                    .is_some_and(|token| token.kind.is_trivia())
                {
                    position += 1;
                }
                return self.tokens.get(position).map(|token| token.kind)
                    == Some(SyntaxKind::LBrace);
            }
            if self.tokens.get(position).map(|token| token.kind) == Some(SyntaxKind::LBrace) {
                return true;
            }
            if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Dot) {
                return false;
            }
            position += 1;
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Ident) {
                return false;
            }
            position += 1;
        }
    }

    fn parse_struct_lit_fields(&mut self) {
        self.expect(SyntaxKind::LBrace);
        self.consume_trivia();
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_field_init();
            if self.position == before {
                self.bump();
            }
            self.consume_trivia();
            if self.peek() == SyntaxKind::Comma {
                self.bump();
                self.consume_trivia();
            } else {
                break;
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_field_init(&mut self) {
        self.builder.start_node(SyntaxKind::StructFieldInit.into());
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.bump();
            let saved = self.stop_at_newline;
            self.stop_at_newline = false;
            self.expression(0, true);
            self.stop_at_newline = saved;
        }
        self.builder.finish_node();
    }

    fn parse_arg_list(&mut self) {
        self.builder.start_node(SyntaxKind::ArgList.into());
        self.expect(SyntaxKind::LParen);
        let saved = self.stop_at_newline;
        self.stop_at_newline = false;
        self.consume_trivia();
        if self.peek() != SyntaxKind::RParen {
            while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
                let before = self.position;
                self.parse_arg();
                if self.position == before {
                    self.bump();
                }
                self.consume_trivia();
                if self.peek() == SyntaxKind::Comma {
                    self.bump();
                    self.consume_trivia();
                } else {
                    break;
                }
            }
        }
        self.stop_at_newline = saved;
        self.expect(SyntaxKind::RParen);
        self.builder.finish_node();
    }

    fn parse_arg(&mut self) {
        self.builder.start_node(SyntaxKind::Arg.into());
        self.consume_trivia();
        if self.peek() == SyntaxKind::Ident && self.peek_significant(1) == Some(SyntaxKind::Colon) {
            self.bump();
            self.consume_trivia();
            self.expect(SyntaxKind::Colon);
            self.consume_trivia();
        }
        self.expression(0, true);
        self.builder.finish_node();
    }
}

fn infix_binding(kind: SyntaxKind) -> Option<(u8, u8)> {
    match kind {
        SyntaxKind::Star
        | SyntaxKind::Slash
        | SyntaxKind::Percent
        | SyntaxKind::StarPercent
        | SyntaxKind::StarPipe
        | SyntaxKind::StarQuestion
        | SyntaxKind::SlashQuestion => Some((70, 71)),
        SyntaxKind::Plus
        | SyntaxKind::Minus
        | SyntaxKind::PlusPercent
        | SyntaxKind::MinusPercent
        | SyntaxKind::PlusPipe
        | SyntaxKind::MinusPipe
        | SyntaxKind::PlusQuestion
        | SyntaxKind::MinusQuestion => Some((60, 61)),
        SyntaxKind::EqEq
        | SyntaxKind::BangEq
        | SyntaxKind::Lt
        | SyntaxKind::LtEq
        | SyntaxKind::Gt
        | SyntaxKind::GtEq => Some((50, 51)),
        SyntaxKind::AmpAmp => Some((40, 41)),
        SyntaxKind::PipePipe => Some((30, 31)),
        SyntaxKind::Pipe => Some((52, 53)),
        SyntaxKind::Caret => Some((54, 55)),
        SyntaxKind::Amp => Some((56, 57)),
        SyntaxKind::Shl | SyntaxKind::Shr => Some((58, 59)),
        SyntaxKind::QuestionQuestion => Some((25, 24)),
        SyntaxKind::Catch => Some((22, 23)),
        SyntaxKind::Eq
        | SyntaxKind::PlusEq
        | SyntaxKind::MinusEq
        | SyntaxKind::StarEq
        | SyntaxKind::SlashEq
        | SyntaxKind::AmpEq
        | SyntaxKind::PipeEq
        | SyntaxKind::CaretEq
        | SyntaxKind::ShlEq
        | SyntaxKind::ShrEq => Some((10, 9)),
        _ => None,
    }
}

fn continues_after_newline(kind: SyntaxKind, newline_before: bool) -> bool {
    if !newline_before {
        return true;
    }
    matches!(
        kind,
        SyntaxKind::Dot
            | SyntaxKind::DotStar
            | SyntaxKind::AmpAmp
            | SyntaxKind::PipePipe
            | SyntaxKind::QuestionQuestion
            | SyntaxKind::Plus
            | SyntaxKind::Minus
            | SyntaxKind::Star
            | SyntaxKind::Slash
            | SyntaxKind::Percent
            | SyntaxKind::PlusPercent
            | SyntaxKind::MinusPercent
            | SyntaxKind::StarPercent
            | SyntaxKind::PlusPipe
            | SyntaxKind::MinusPipe
            | SyntaxKind::StarPipe
            | SyntaxKind::PlusQuestion
            | SyntaxKind::MinusQuestion
            | SyntaxKind::StarQuestion
            | SyntaxKind::SlashQuestion
            | SyntaxKind::Amp
            | SyntaxKind::Pipe
            | SyntaxKind::Caret
            | SyntaxKind::Shl
            | SyntaxKind::Shr
            | SyntaxKind::EqEq
            | SyntaxKind::BangEq
            | SyntaxKind::Lt
            | SyntaxKind::LtEq
            | SyntaxKind::Gt
            | SyntaxKind::GtEq
            | SyntaxKind::Catch
    )
}

pub(super) fn can_start_expression(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Ident
            | SyntaxKind::IntNumber
            | SyntaxKind::FloatNumber
            | SyntaxKind::String
            | SyntaxKind::ByteLit
            | SyntaxKind::True
            | SyntaxKind::False
            | SyntaxKind::Null
            | SyntaxKind::Undefined
            | SyntaxKind::Dot
            | SyntaxKind::LParen
            | SyntaxKind::LBrace
            | SyntaxKind::Minus
            | SyntaxKind::Bang
            | SyntaxKind::Tilde
            | SyntaxKind::Try
            | SyntaxKind::Move
            | SyntaxKind::Inout
            | SyntaxKind::In
            | SyntaxKind::Throw
            | SyntaxKind::If
            | SyntaxKind::While
            | SyntaxKind::Loop
            | SyntaxKind::For
            | SyntaxKind::LBracket
            | SyntaxKind::Raw
            | SyntaxKind::This
            | SyntaxKind::Switch
    )
}
