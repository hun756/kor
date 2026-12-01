#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Error-recovering Pratt parser for the KOR-0 `.kr` grammar.

use kor_base::FileId;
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

    fn source_file(&mut self) {
        self.builder.start_node(SyntaxKind::SourceFile.into());
        while self.peek() != SyntaxKind::Eof {
            let before = self.position;
            self.source_item();
            if self.position == before {
                self.bump();
            }
        }
        self.consume_trivia();
        self.builder.finish_node();
    }

    fn source_item(&mut self) {
        self.consume_trivia();
        if self.peek() == SyntaxKind::Eof {
            return;
        }
        match self.peek() {
            SyntaxKind::At => self.attributed_item(),
            SyntaxKind::Module => self.module_decl(),
            SyntaxKind::Import => self.import_decl(),
            SyntaxKind::Struct
            | SyntaxKind::Class
            | SyntaxKind::Linear
            | SyntaxKind::Pinned
            | SyntaxKind::Enum => {
                self.type_decl();
            }
            SyntaxKind::Func
            | SyntaxKind::Inout
            | SyntaxKind::Move
            | SyntaxKind::Raw
            | SyntaxKind::Static => self.function_decl(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private => {
                if self.peek_significant(1).is_some_and(|kind| {
                    matches!(
                        kind,
                        SyntaxKind::Struct
                            | SyntaxKind::Class
                            | SyntaxKind::Linear
                            | SyntaxKind::Pinned
                            | SyntaxKind::Enum
                    )
                }) {
                    self.type_decl();
                } else {
                    self.function_decl();
                }
            }
            SyntaxKind::Let => self.let_or_const(SyntaxKind::LetStmt),
            SyntaxKind::Const => self.let_or_const(SyntaxKind::ConstStmt),
            _ => self.expression_statement(),
        }
    }

    fn attributed_item(&mut self) {
        let checkpoint = self.builder.checkpoint();
        self.parse_attributes();
        self.consume_trivia();
        match self.peek() {
            SyntaxKind::Module => {
                self.parse_module_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::ModuleDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Struct
            | SyntaxKind::Class
            | SyntaxKind::Linear
            | SyntaxKind::Pinned
            | SyntaxKind::Enum => {
                let kind = self.type_decl_kind();
                self.parse_type_contents();
                self.builder.start_node_at(checkpoint, kind.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1).is_some_and(|kind| {
                    matches!(
                        kind,
                        SyntaxKind::Struct
                            | SyntaxKind::Class
                            | SyntaxKind::Linear
                            | SyntaxKind::Pinned
                            | SyntaxKind::Enum
                    )
                }) =>
            {
                let kind = self.type_decl_kind();
                self.parse_type_contents();
                self.builder.start_node_at(checkpoint, kind.into());
                self.builder.finish_node();
            }
            SyntaxKind::Func
            | SyntaxKind::Export
            | SyntaxKind::Internal
            | SyntaxKind::Private
            | SyntaxKind::Inout
            | SyntaxKind::Move
            | SyntaxKind::Raw
            | SyntaxKind::Static => {
                self.parse_function_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::FuncDecl.into());
                self.builder.finish_node();
            }
            _ => {
                self.error_here(DiagCode::MalformedAttribute, "expected an attributed item");
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::Error.into());
                self.builder.finish_node();
            }
        }
    }

    fn type_decl(&mut self) {
        self.builder.start_node(self.type_decl_kind().into());
        self.parse_attributes();
        self.consume_trivia();
        self.parse_type_contents();
        self.builder.finish_node();
    }

    fn type_decl_kind(&self) -> SyntaxKind {
        let mut position = self.position;
        loop {
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            let Some(token) = self.tokens.get(position) else {
                return SyntaxKind::ClassDecl;
            };
            match token.kind {
                SyntaxKind::Struct => return SyntaxKind::StructDecl,
                SyntaxKind::Enum => return SyntaxKind::EnumDecl,
                SyntaxKind::Class | SyntaxKind::Linear | SyntaxKind::Pinned => {
                    return SyntaxKind::ClassDecl;
                }
                SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private => {
                    position += 1;
                }
                _ => return SyntaxKind::ClassDecl,
            }
        }
    }

    fn parse_type_contents(&mut self) {
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
            self.consume_trivia();
        }
        while matches!(self.peek(), SyntaxKind::Linear | SyntaxKind::Pinned) {
            self.bump();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Enum {
            self.bump();
            self.expect(SyntaxKind::Ident);
            self.consume_trivia();
            if self.peek() == SyntaxKind::Colon {
                self.bump();
                self.parse_type_ref();
            }
            self.parse_enum_block();
            return;
        }
        if self.peek() == SyntaxKind::Struct {
            self.bump();
        } else {
            self.expect(SyntaxKind::Class);
        }
        self.expect(SyntaxKind::Ident);
        self.parse_field_block();
    }

    fn parse_enum_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_enum_variant();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_enum_variant(&mut self) {
        self.builder.start_node(SyntaxKind::EnumVariant.into());
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Comma {
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_field_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_field_decl();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_field_decl(&mut self) {
        self.builder.start_node(SyntaxKind::FieldDecl.into());
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Eq {
            self.bump();
            self.expression(0, true);
        }
        self.finish_statement();
        self.builder.finish_node();
    }

    fn parse_attributes(&mut self) {
        while self.peek() == SyntaxKind::At {
            self.parse_attr();
            self.consume_trivia();
        }
    }

    fn parse_attr(&mut self) {
        self.builder.start_node(SyntaxKind::Attr.into());
        self.expect(SyntaxKind::At);
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::LParen {
            self.parse_attr_args();
        }
        self.builder.finish_node();
    }

    fn parse_attr_args(&mut self) {
        self.builder.start_node(SyntaxKind::AttrArgs.into());
        self.expect(SyntaxKind::LParen);
        if self.peek() != SyntaxKind::RParen {
            self.parse_comma_separated(SyntaxKind::RParen, true);
        }
        self.expect(SyntaxKind::RParen);
        self.builder.finish_node();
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

    fn module_decl(&mut self) {
        self.builder.start_node(SyntaxKind::ModuleDecl.into());
        self.parse_attributes();
        self.parse_module_contents();
        self.builder.finish_node();
    }

    fn parse_module_contents(&mut self) {
        self.expect(SyntaxKind::Module);
        self.parse_qual_ident();
        self.finish_statement();
    }

    fn import_decl(&mut self) {
        self.builder.start_node(SyntaxKind::ImportDecl.into());
        self.expect(SyntaxKind::Import);
        self.parse_qual_ident();
        self.consume_trivia();
        if self.peek() == SyntaxKind::As {
            self.bump();
            self.expect(SyntaxKind::Ident);
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::LBrace {
            self.parse_import_list();
        }
        self.finish_statement();
        self.builder.finish_node();
    }

    fn parse_import_list(&mut self) {
        self.builder.start_node(SyntaxKind::ImportList.into());
        self.expect(SyntaxKind::LBrace);
        if self.peek() != SyntaxKind::RBrace {
            self.parse_comma_separated(SyntaxKind::RBrace, false);
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    fn import_item(&mut self) {
        self.builder.start_node(SyntaxKind::ImportItem.into());
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::As {
            self.bump();
            self.expect(SyntaxKind::Ident);
        }
        self.builder.finish_node();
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

    fn function_decl(&mut self) {
        self.builder.start_node(SyntaxKind::FuncDecl.into());
        self.parse_attributes();
        self.parse_function_contents();
        self.builder.finish_node();
    }

    fn parse_function_contents(&mut self) {
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        while matches!(
            self.peek(),
            SyntaxKind::Inout | SyntaxKind::Move | SyntaxKind::Raw | SyntaxKind::Static
        ) {
            self.bump();
        }
        self.expect(SyntaxKind::Func);
        self.expect(SyntaxKind::Ident);
        self.parse_param_list();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.parse_return_type();
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::Bang {
            self.parse_effect_clause();
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::LBrace {
            self.parse_block();
        } else if self.peek() == SyntaxKind::FatArrow {
            self.builder.start_node(SyntaxKind::ArrowBody.into());
            self.expect(SyntaxKind::FatArrow);
            self.expression(0, true);
            self.finish_statement();
            self.builder.finish_node();
        } else {
            self.expect(SyntaxKind::LBrace);
        }
    }

    fn parse_param_list(&mut self) {
        self.builder.start_node(SyntaxKind::ParamList.into());
        self.expect(SyntaxKind::LParen);
        while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_param();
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
        self.expect(SyntaxKind::RParen);
        self.builder.finish_node();
    }

    fn parse_param(&mut self) {
        self.builder.start_node(SyntaxKind::Param.into());
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::In | SyntaxKind::Inout | SyntaxKind::Move | SyntaxKind::Out
        ) {
            self.bump();
        }
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.builder.finish_node();
    }

    fn parse_return_type(&mut self) {
        self.builder.start_node(SyntaxKind::ReturnType.into());
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.builder.finish_node();
    }

    fn parse_effect_clause(&mut self) {
        self.builder.start_node(SyntaxKind::EffectClause.into());
        self.expect(SyntaxKind::Bang);
        self.parse_effect_atom();
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::Plus | SyntaxKind::Minus) {
                self.bump();
                self.parse_effect_atom();
            } else {
                break;
            }
        }
        self.builder.finish_node();
    }

    fn parse_effect_atom(&mut self) {
        self.builder.start_node(SyntaxKind::EffectAtom.into());
        self.parse_qual_ident();
        self.builder.finish_node();
    }

    fn parse_type_ref(&mut self) {
        self.builder.start_node(SyntaxKind::TypeRef.into());
        self.parse_qual_ident();
        loop {
            self.consume_trivia();
            if matches!(
                self.peek(),
                SyntaxKind::Star
                    | SyntaxKind::Question
                    | SyntaxKind::LBracket
                    | SyntaxKind::RBracket
            ) {
                self.bump();
            } else {
                break;
            }
        }
        self.builder.finish_node();
    }

    fn let_or_const(&mut self, node: SyntaxKind) {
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
        if !self.current().newline_before && can_start_expression(self.peek()) {
            self.expression(0, true);
        }
        self.finish_statement();
        self.builder.finish_node();
    }

    fn expression_statement(&mut self) {
        self.builder.start_node(SyntaxKind::ExprStmt.into());
        self.expression(0, true);
        self.finish_statement();
        self.builder.finish_node();
    }

    fn parse_block(&mut self) {
        self.builder.start_node(SyntaxKind::Block.into());
        self.expect(SyntaxKind::LBrace);
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.block_statement();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    fn block_statement(&mut self) {
        self.consume_trivia();
        match self.peek() {
            SyntaxKind::Let => self.let_or_const(SyntaxKind::LetStmt),
            SyntaxKind::Const => self.let_or_const(SyntaxKind::ConstStmt),
            SyntaxKind::Return => self.return_statement(),
            SyntaxKind::Guard => self.guard_statement(),
            SyntaxKind::Defer | SyntaxKind::Errdefer | SyntaxKind::Okdefer => {
                self.defer_statement()
            }
            SyntaxKind::RBrace | SyntaxKind::Eof => {}
            _ => self.expression_statement(),
        }
    }

    fn guard_statement(&mut self) {
        self.builder.start_node(SyntaxKind::GuardStmt.into());
        self.expect(SyntaxKind::Guard);
        self.expression(0, false);
        self.expect(SyntaxKind::Else);
        self.consume_trivia();
        self.parse_block();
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

    fn expression(&mut self, minimum_binding_power: u8, allow_struct_lit: bool) {
        self.consume_trivia();
        let checkpoint = self.builder.checkpoint();
        self.parse_primary(allow_struct_lit);
        loop {
            self.consume_trivia();
            let kind = self.peek();
            let newline_before = self.current().newline_before;
            if kind == SyntaxKind::LParen && !newline_before {
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::CallExpr.into());
                self.parse_arg_list();
                self.builder.finish_node();
                continue;
            }
            if kind == SyntaxKind::Dot {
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
            SyntaxKind::Minus | SyntaxKind::Bang => {
                self.bump();
                self.expression(90, true);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PrefixExpr.into());
                self.builder.finish_node();
            }
            SyntaxKind::Try | SyntaxKind::Move | SyntaxKind::Inout => {
                self.bump();
                self.expression(85, true);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::PrefixExpr.into());
                self.builder.finish_node();
            }
            SyntaxKind::Throw => {
                self.builder.start_node(SyntaxKind::ThrowExpr.into());
                self.bump();
                self.expression(15, true);
                self.builder.finish_node();
            }
            SyntaxKind::IntNumber
            | SyntaxKind::FloatNumber
            | SyntaxKind::DecNumber
            | SyntaxKind::String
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
                self.parse_struct_lit_fields();
                self.builder.finish_node();
            }
            SyntaxKind::Ident => {
                self.bump();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::IdentRef.into());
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
                self.expression(0, true);
                self.expect(SyntaxKind::RParen);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::ParenExpr.into());
                self.builder.finish_node();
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
        self.expression(0, false);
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
        while !matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_field_init();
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
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_field_init(&mut self) {
        self.builder.start_node(SyntaxKind::FieldInit.into());
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::Colon);
        self.expression(0, true);
        self.builder.finish_node();
    }

    fn parse_arg_list(&mut self) {
        self.builder.start_node(SyntaxKind::ArgList.into());
        self.expect(SyntaxKind::LParen);
        if self.peek() != SyntaxKind::RParen {
            self.parse_comma_separated(SyntaxKind::RParen, true);
        }
        self.expect(SyntaxKind::RParen);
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
        SyntaxKind::Pipe => Some((28, 29)),
        SyntaxKind::QuestionQuestion => Some((25, 24)),
        SyntaxKind::Catch => Some((22, 23)),
        SyntaxKind::Eq
        | SyntaxKind::PlusEq
        | SyntaxKind::MinusEq
        | SyntaxKind::StarEq
        | SyntaxKind::SlashEq => Some((10, 9)),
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
            | SyntaxKind::PlusPercent
            | SyntaxKind::PlusPipe
            | SyntaxKind::PlusQuestion
            | SyntaxKind::EqEq
            | SyntaxKind::BangEq
            | SyntaxKind::Catch
    )
}

fn can_start_expression(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Ident
            | SyntaxKind::IntNumber
            | SyntaxKind::FloatNumber
            | SyntaxKind::DecNumber
            | SyntaxKind::String
            | SyntaxKind::True
            | SyntaxKind::False
            | SyntaxKind::Null
            | SyntaxKind::Undefined
            | SyntaxKind::Dot
            | SyntaxKind::LParen
            | SyntaxKind::LBrace
            | SyntaxKind::Minus
            | SyntaxKind::Bang
            | SyntaxKind::Try
            | SyntaxKind::Move
            | SyntaxKind::Inout
            | SyntaxKind::Throw
            | SyntaxKind::If
            | SyntaxKind::While
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kor_base::TextSpan;
    use kor_syntax::{AstNode, ast};

    #[test]
    fn parses_module_import_attributes_and_func_losslessly() {
        let source = "@profile(.native | .gpu)\nmodule math.core\nimport core.mem { MemLayout }\nexport func compute(a: i32, b: i32): i32 ! Alloc - Blocking {\n  const wrapped = a +% b\n  return wrapped\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        let source_file = ast::SourceFile::cast(root).unwrap();
        assert!(source_file.module_decl().is_some());
        assert_eq!(source_file.import_decls().count(), 1);
        assert_eq!(source_file.items().count(), 1);
        assert!(source_file.items().next().unwrap().func_decl().is_some());
    }

    #[test]
    fn binary_tree_respects_precedence_and_associativity() {
        let source = "let x = 1 + 2 * 3 - 4;";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors());
        let source_file = ast::SourceFile::cast(root).unwrap();
        let statement = source_file.items().next().unwrap().let_stmt().unwrap();
        let expression = statement.value().unwrap();
        let subtraction = expression.binary_expr().unwrap();
        assert_eq!(subtraction.op().unwrap().kind(), SyntaxKind::Minus);
        let addition = subtraction.left().unwrap().binary_expr().unwrap();
        assert_eq!(addition.op().unwrap().kind(), SyntaxKind::Plus);
        let multiplication = addition.right().unwrap().binary_expr().unwrap();
        assert_eq!(multiplication.op().unwrap().kind(), SyntaxKind::Star);
    }

    #[test]
    fn asi_never_emits_missing_tokens() {
        let source = "let x = 1\nlet y = 2\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors());
        assert_eq!(root.to_string(), source);
        assert!(
            root.descendants_with_tokens()
                .all(|element| element.kind() != SyntaxKind::Missing)
        );
    }

    #[test]
    fn same_line_statement_boundary_emits_e0101() {
        let mut diagnostics = DiagnosticBag::default();
        let _ = parse("let x = 1 let y = 2", FileId(0), &mut diagnostics);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
        );
    }

    #[test]
    fn field_without_identifier_emits_missing_and_e0101() {
        let source = "let x = obj.\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert_eq!(root.to_string(), source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::UnexpectedToken)
        );
        assert!(
            root.descendants_with_tokens()
                .any(|element| element.kind() == SyntaxKind::Missing)
        );
    }

    #[test]
    fn postfix_call_on_a_new_line_does_not_attach() {
        let source = "let x = f\n(1)\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors());
        assert_eq!(root.to_string(), source);
        assert!(
            root.descendants()
                .all(|node| node.kind() != SyntaxKind::CallExpr)
        );
    }

    #[test]
    fn recovers_from_missing_expression_without_losing_text() {
        let source = "let x = ;\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(diagnostics.has_errors());
        assert_eq!(root.to_string(), source);
        assert!(
            diagnostics
                .items()
                .iter()
                .any(|diagnostic| diagnostic.code == DiagCode::MissingExpression)
        );
    }

    #[test]
    fn missing_token_has_a_useful_span() {
        let mut diagnostics = DiagnosticBag::default();
        let _ = parse("let = 1;", FileId(0), &mut diagnostics);
        assert!(diagnostics.items().iter().any(|diagnostic| {
            diagnostic.code == DiagCode::UnexpectedToken
                && diagnostic.labels[0].span.span == TextSpan::new(4, 5)
        }));
    }

    #[test]
    fn else_branch_is_optional_and_wrapped() {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse("if a { 1 }\n", FileId(0), &mut diagnostics);
        let if_expr = ast::IfExpr::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::IfExpr)
                .unwrap(),
        )
        .unwrap();
        assert!(if_expr.else_branch().is_none());

        let mut diagnostics = DiagnosticBag::default();
        let root = parse("if a { 1 } else { 2 }\n", FileId(0), &mut diagnostics);
        let if_expr = ast::IfExpr::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::IfExpr)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            if_expr.then_branch().unwrap().syntax().text().to_string(),
            "{ 1 }"
        );
        let else_branch = if_expr.else_branch().unwrap();
        assert_eq!(else_branch.syntax().text().to_string(), "else { 2 }");
    }

    #[test]
    fn arrow_body_is_a_distinct_node() {
        let mut diagnostics = DiagnosticBag::default();
        let root = parse("func f() { return 1 }\n", FileId(0), &mut diagnostics);
        let function = ast::FuncDecl::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::FuncDecl)
                .unwrap(),
        )
        .unwrap();
        assert!(function.body().is_some());
        assert!(function.arrow_body().is_none());

        let mut diagnostics = DiagnosticBag::default();
        let root = parse("func f() => 1\n", FileId(0), &mut diagnostics);
        let function = ast::FuncDecl::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::FuncDecl)
                .unwrap(),
        )
        .unwrap();
        assert!(function.body().is_none());
        assert!(function.arrow_body().is_some());
    }

    #[test]
    fn while_expression_is_lossless() {
        let source =
            "func f(n: i32): i32 {\n  let x = n\n  while x > 0 {\n    x -= 1\n  }\n  return x\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        let while_expr = ast::WhileExpr::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::WhileExpr)
                .unwrap(),
        )
        .unwrap();
        assert!(while_expr.cond().is_some());
        assert!(while_expr.body().is_some());
    }

    #[test]
    fn parses_struct_and_linear_class_declarations_losslessly() {
        let source = "struct Point {\n  export x: i32\n  export y: i32\n}\n\nlinear class Tx {\n  id: i32\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::StructDecl)
        );
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::ClassDecl)
        );
    }

    #[test]
    fn condition_does_not_swallow_a_struct_literal_as_struct_lit() {
        let source = "func f(ready: bool): i32 {\n  if ready { return Point { x: 1, y: 2 } }\n  return 0\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        let if_expr = ast::IfExpr::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::IfExpr)
                .unwrap(),
        )
        .unwrap();
        assert!(if_expr.cond().unwrap().ident_ref().is_some());
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::StructLitExpr)
        );
    }

    #[test]
    fn struct_literal_is_parsed_in_value_position() {
        let source = "func f(): i32 {\n  let p = Point { x: 1, y: 2 }\n  return p.x\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::StructLitExpr)
        );
    }

    #[test]
    fn effect_clause_has_two_atoms() {
        let source = "@profile(.native | .gpu)\nmodule m\nexport func f(): i32 ! Alloc - Blocking { return 1 }\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        let function = ast::FuncDecl::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::FuncDecl)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(function.effect_clause().unwrap().effect_atoms().count(), 2);
    }

    #[test]
    fn parses_enum_declarations_with_backing_and_variants_losslessly() {
        let source = "export enum MathErr: u8 {\n  DivZero,\n  Negative\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        let enum_decl = ast::EnumDecl::cast(
            root.descendants()
                .find(|node| node.kind() == SyntaxKind::EnumDecl)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(enum_decl.name().unwrap().text(), "MathErr");
        assert_eq!(
            enum_decl
                .backing()
                .unwrap()
                .syntax()
                .text()
                .to_string()
                .trim(),
            "u8"
        );
        let variants: Vec<_> = enum_decl
            .enum_variants()
            .map(|variant| variant.name().unwrap().text().to_string())
            .collect();
        assert_eq!(variants, ["DivZero", "Negative"]);
    }

    #[test]
    fn guard_and_defer_statements_are_lossless() {
        let source = "func f(v: i32): i32 ! StepErr {\n  defer { v = v + 1 }\n  errdefer { v = 0 }\n  okdefer { v = 2 }\n  guard v != 0 else { throw StepErr.Boom }\n  return v\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        assert_eq!(
            root.descendants()
                .filter(|node| node.kind() == SyntaxKind::GuardStmt)
                .count(),
            1
        );
        assert_eq!(
            root.descendants()
                .filter(|node| node.kind() == SyntaxKind::DeferStmt)
                .count(),
            3
        );
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::ThrowExpr)
        );
    }

    #[test]
    fn throw_and_catch_bind_correctly() {
        let source = "func f(): i32 {\n  const q = try safeDiv(1, 2)\n  const a = safeDiv(1, 2) catch -1\n  const b = safeDiv(1, 0) catch { return -1 }\n  const c = safeDiv(1, 0) catch throw OtherErr.Wrap\n  return q + a + b + c\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        assert_eq!(
            root.descendants()
                .filter(|node| node.kind() == SyntaxKind::CatchExpr)
                .count(),
            3
        );
        assert_eq!(
            root.descendants()
                .filter(|node| node.kind() == SyntaxKind::ThrowExpr)
                .count(),
            1
        );
    }

    #[test]
    fn catch_on_a_new_line_continues_the_expression() {
        let source = "func f(): i32 {\n  const v = safeDiv(1, 0)\n    catch 0\n  return v\n}\n";
        let mut diagnostics = DiagnosticBag::default();
        let root = parse(source, FileId(0), &mut diagnostics);
        assert!(!diagnostics.has_errors(), "{:?}", diagnostics.items());
        assert_eq!(root.to_string(), source);
        assert!(
            root.descendants()
                .any(|node| node.kind() == SyntaxKind::CatchExpr)
        );
    }
}
