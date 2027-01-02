//! Item and type declaration parsing: modules, imports, attributes, types,
//! enums, functions, parameters, effects, and type references.

use kor_diag::DiagCode;
use kor_syntax::SyntaxKind;

use crate::Parser;

impl Parser<'_> {
    pub(super) fn attributed_item(&mut self) {
        let checkpoint = self.builder.checkpoint();
        let has_bodyless = self.looks_like_intrinsic_attr() || self.looks_like_reject_attr();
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
            | SyntaxKind::Distinct
            | SyntaxKind::Interface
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
                            | SyntaxKind::Distinct
                            | SyntaxKind::Interface
                            | SyntaxKind::Enum
                            | SyntaxKind::Sealed
                    )
                }) =>
            {
                let kind = self.type_decl_kind();
                self.parse_type_contents();
                self.builder.start_node_at(checkpoint, kind.into());
                self.builder.finish_node();
            }
            SyntaxKind::Raw if self.peek_significant(1) == Some(SyntaxKind::Extern) => {
                self.parse_extern_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::ExternFuncDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Meta if self.at_meta_assert(0) => {
                self.parse_meta_assert_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::MetaAssertDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Meta if self.at_meta_type_alias(0) => {
                self.parse_type_alias_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Meta => {
                self.parse_meta_const_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::MetaConstDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Ident if self.at_union_decl(0) => {
                self.parse_union_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::UnionDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Sealed if self.at_sealed_interface(0) => {
                let kind = self.type_decl_kind();
                self.parse_type_contents();
                self.builder.start_node_at(checkpoint, kind.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_static_mut_decl(1) =>
            {
                self.parse_static_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::StaticDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Static if self.at_static_mut_decl(0) => {
                self.parse_static_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::StaticDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1) == Some(SyntaxKind::Type) =>
            {
                self.parse_type_alias_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1) == Some(SyntaxKind::Raw)
                    && self.peek_significant(2) == Some(SyntaxKind::Extern) =>
            {
                self.parse_extern_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::ExternFuncDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_meta_assert(1) =>
            {
                self.parse_meta_assert_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::MetaAssertDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_meta_type_alias(1) =>
            {
                self.parse_type_alias_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1) == Some(SyntaxKind::Meta) =>
            {
                self.parse_meta_const_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::MetaConstDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_union_decl(1) =>
            {
                self.parse_union_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::UnionDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Ident if self.at_realm_decl(0) => {
                self.parse_realm_decl_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_realm_decl(1) =>
            {
                self.parse_realm_decl_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.at_sealed_interface(1) =>
            {
                let kind = self.type_decl_kind();
                self.parse_type_contents();
                self.builder.start_node_at(checkpoint, kind.into());
                self.builder.finish_node();
            }
            SyntaxKind::Unit => {
                self.parse_unit_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::UnitDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Affine => {
                self.parse_affine_unit_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::AffineUnitDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1) == Some(SyntaxKind::Unit) =>
            {
                self.parse_unit_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::UnitDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
                if self.peek_significant(1) == Some(SyntaxKind::Affine) =>
            {
                self.parse_affine_unit_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::AffineUnitDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Type => {
                self.parse_type_alias_contents();
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Func
            | SyntaxKind::Export
            | SyntaxKind::Internal
            | SyntaxKind::Private
            | SyntaxKind::In
            | SyntaxKind::Inout
            | SyntaxKind::Move
            | SyntaxKind::Raw
            | SyntaxKind::Static => {
                self.parse_function_contents(has_bodyless);
                self.builder
                    .start_node_at(checkpoint, SyntaxKind::FuncDecl.into());
                self.builder.finish_node();
            }
            SyntaxKind::Ident if self.current().text == "pure" => {
                self.parse_function_contents(has_bodyless);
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

    pub(super) fn type_alias_decl(&mut self) {
        let checkpoint = self.builder.checkpoint();
        self.parse_attributes();
        self.parse_type_alias_contents();
        self.builder
            .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
        self.builder.finish_node();
    }

    /// RFC-0017 Phase 1: `[export] realm NAME = allow { ... }` and realm
    /// algebra (`&`, `|`, `~`). Reuses `TypeAliasDecl` as its lossless CST
    /// envelope so no generated grammar artifact needs to change.
    pub(super) fn realm_decl(&mut self) {
        let checkpoint = self.builder.checkpoint();
        self.parse_attributes();
        self.parse_realm_decl_contents();
        self.builder
            .start_node_at(checkpoint, SyntaxKind::TypeAliasDecl.into());
        self.builder.finish_node();
    }

    fn parse_realm_decl_contents(&mut self) {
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
        self.expect(SyntaxKind::Ident); // contextual `realm`
        self.consume_trivia();
        self.expect(SyntaxKind::Ident); // realm name
        self.consume_trivia();
        self.expect(SyntaxKind::Eq);
        self.parse_realm_expr();
        self.finish_statement();
    }

    /// True when the `skip`th significant token starts `realm NAME = ...`.
    pub(super) fn at_realm_decl(&self, skip: usize) -> bool {
        self.at_contextual(skip, "realm")
            && self.peek_significant(skip + 1) == Some(SyntaxKind::Ident)
            && self.peek_significant(skip + 2) == Some(SyntaxKind::Eq)
    }

    /// True when the `skip`th significant token starts a `realm NAME` ceiling
    /// ahead of a function declaration (no `=` after the name).
    pub(super) fn at_realm_ceiling(&self, skip: usize) -> bool {
        self.at_contextual(skip, "realm")
            && self.peek_significant(skip + 1) == Some(SyntaxKind::Ident)
            && self.peek_significant(skip + 2) != Some(SyntaxKind::Eq)
    }

    /// RFC-0017 Phase 3: optional `held { realm NAME }` clause on a function
    /// signature, wrapped in a `ConstraintExpr` envelope with direct `held`,
    /// `realm` and realm-name identifier tokens.
    fn at_held_clause(&self) -> bool {
        self.at_contextual(0, "held") && self.peek_significant(1) == Some(SyntaxKind::LBrace)
    }

    fn parse_held_clause_opt(&mut self) {
        self.consume_trivia();
        if !self.at_held_clause() {
            return;
        }
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        self.bump(); // contextual `held`
        self.consume_trivia();
        self.expect(SyntaxKind::LBrace);
        self.consume_trivia();
        if self.at_contextual(0, "realm") {
            self.bump();
            self.consume_trivia();
            self.expect(SyntaxKind::Ident);
        } else {
            self.error_here(
                DiagCode::UnexpectedToken,
                "expected `realm NAME` in held clause",
            );
        }
        self.consume_trivia();
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
        self.consume_trivia();
    }

    /// Optional `realm NAME` ceiling immediately before a `func` header.
    /// Wrapped in a `ConstraintExpr` node so `FuncDecl::name()` (which reads
    /// direct `Ident` tokens) keeps resolving to the function name.
    fn parse_realm_ceiling_opt(&mut self) {
        self.consume_trivia();
        if !self.at_realm_ceiling(0) {
            return;
        }
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        self.bump();
        self.consume_trivia();
        self.expect(SyntaxKind::Ident);
        self.builder.finish_node();
    }

    fn parse_realm_expr(&mut self) {
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        self.parse_realm_intersect();
        loop {
            self.consume_trivia();
            if self.peek() != SyntaxKind::Pipe {
                break;
            }
            self.bump();
            self.parse_realm_intersect();
        }
        self.builder.finish_node();
    }

    fn parse_realm_intersect(&mut self) {
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        self.parse_realm_unary();
        loop {
            self.consume_trivia();
            if self.peek() != SyntaxKind::Amp {
                break;
            }
            self.bump();
            self.parse_realm_unary();
        }
        self.builder.finish_node();
    }

    fn parse_realm_unary(&mut self) {
        self.consume_trivia();
        if self.peek() == SyntaxKind::Tilde {
            self.builder.start_node(SyntaxKind::ConstraintExpr.into());
            self.bump();
            self.parse_realm_unary();
            self.builder.finish_node();
        } else if self.peek() == SyntaxKind::LParen {
            self.builder.start_node(SyntaxKind::ConstraintExpr.into());
            self.bump();
            self.parse_realm_expr();
            self.consume_trivia();
            self.expect(SyntaxKind::RParen);
            self.builder.finish_node();
        } else if self.at_contextual(0, "allow")
            && self.peek_significant(1) == Some(SyntaxKind::LBrace)
        {
            self.builder.start_node(SyntaxKind::ConstraintExpr.into());
            self.bump();
            self.consume_trivia();
            self.parse_realm_set();
            self.builder.finish_node();
        } else if self.peek() == SyntaxKind::LBrace {
            self.builder.start_node(SyntaxKind::ConstraintExpr.into());
            self.parse_realm_set();
            self.builder.finish_node();
        } else {
            self.builder.start_node(SyntaxKind::ConstraintExpr.into());
            self.expect(SyntaxKind::Ident);
            self.builder.finish_node();
        }
    }

    fn parse_realm_set(&mut self) {
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            self.parse_constraint_atom();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Comma {
                self.bump();
            } else if self.peek() != SyntaxKind::RBrace {
                break;
            }
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_type_alias_contents(&mut self) {
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::Meta {
            self.bump();
            self.consume_trivia();
        }
        self.expect(SyntaxKind::Type);
        self.expect(SyntaxKind::Ident);
        self.parse_generic_param_list_opt();
        self.expect(SyntaxKind::Eq);
        self.parse_type_ref();
        self.finish_statement();
    }

    pub(super) fn extern_decl(&mut self) {
        let checkpoint = self.builder.checkpoint();
        self.parse_attributes();
        self.parse_extern_contents();
        self.builder
            .start_node_at(checkpoint, SyntaxKind::ExternFuncDecl.into());
        self.builder.finish_node();
    }

    fn parse_extern_contents(&mut self) {
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        self.consume_trivia();
        self.expect(SyntaxKind::Raw);
        self.expect(SyntaxKind::Extern);
        self.consume_trivia();
        if self.peek() == SyntaxKind::String {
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
        if self.looks_like_effect_clause() {
            self.parse_effect_clause();
        }
        self.finish_statement();
    }

    pub(super) fn type_decl(&mut self) {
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
                SyntaxKind::Struct | SyntaxKind::Distinct => return SyntaxKind::StructDecl,
                SyntaxKind::Interface => return SyntaxKind::InterfaceDecl,
                SyntaxKind::Enum => return SyntaxKind::EnumDecl,
                SyntaxKind::Class | SyntaxKind::Linear | SyntaxKind::Pinned => {
                    return SyntaxKind::ClassDecl;
                }
                // `sealed` only ever prefixes an interface here; anything else
                // keeps falling through to the class default so existing
                // `sealed class` rejections are untouched.
                SyntaxKind::Sealed => {
                    position += 1;
                }
                SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private => {
                    position += 1;
                }
                _ => return SyntaxKind::ClassDecl,
            }
        }
    }

    pub(super) fn meta_const_decl(&mut self) {
        self.builder.start_node(SyntaxKind::MetaConstDecl.into());
        self.parse_meta_const_contents();
        self.builder.finish_node();
    }

    pub(super) fn static_decl(&mut self) {
        self.builder.start_node(SyntaxKind::StaticDecl.into());
        self.parse_attributes();
        self.parse_static_contents();
        self.builder.finish_node();
    }

    /// `static mut NAME: Type = expr` (module-level writable storage). The
    /// `mut` keyword is contextual in KOR-0 (`mut` lexes as an identifier).
    fn parse_static_contents(&mut self) {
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
        self.expect(SyntaxKind::Static);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Ident && self.current().text == "mut" {
            self.bump();
        } else {
            self.error_here(
                DiagCode::UnexpectedToken,
                "expected `mut` in static mut declaration",
            );
            self.builder.token(SyntaxKind::Missing.into(), "");
        }
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.bump();
            self.parse_type_ref();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Eq {
            self.bump();
            self.expression(0, true);
        }
        self.finish_statement();
    }

    /// Returns the `skip`th significant token from the cursor.
    fn significant_token(&self, skip: usize) -> Option<&kor_lexer::Token<'_>> {
        let mut position = self.position;
        let mut remaining = skip;
        while let Some(token) = self.tokens.get(position) {
            if !token.kind.is_trivia() {
                if remaining == 0 {
                    return Some(token);
                }
                remaining -= 1;
            }
            position += 1;
        }
        None
    }

    /// True when the significant token run at `skip` starts a `static mut`
    /// declaration (`static mut NAME`), as opposed to a `static func` one.
    pub(super) fn at_static_mut_decl(&self, skip: usize) -> bool {
        let Some(static_token) = self.significant_token(skip) else {
            return false;
        };
        if static_token.kind != SyntaxKind::Static {
            return false;
        }
        let Some(mut_token) = self.significant_token(skip + 1) else {
            return false;
        };
        if mut_token.kind != SyntaxKind::Ident || mut_token.text != "mut" {
            return false;
        }
        self.significant_token(skip + 2)
            .is_some_and(|name| name.kind == SyntaxKind::Ident)
    }

    fn parse_meta_const_contents(&mut self) {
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
        self.expect(SyntaxKind::Meta);
        self.expect(SyntaxKind::Const);
        self.expect(SyntaxKind::Ident);
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.expect(SyntaxKind::Eq);
        self.expression(0, true);
        self.finish_statement();
    }

    fn parse_unit_contents(&mut self) {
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
        self.expect(SyntaxKind::Unit);
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.bump();
            self.parse_type_ref();
        } else if self.peek() == SyntaxKind::Eq {
            self.bump();
            self.parse_unit_expr();
        }
        self.finish_statement();
    }

    fn parse_affine_unit_contents(&mut self) {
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
        self.expect(SyntaxKind::Affine);
        self.expect(SyntaxKind::Unit);
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Ident && self.current().text == "delta" {
            self.bump_as(SyntaxKind::Delta);
        } else {
            self.expect(SyntaxKind::Delta);
        }
        self.parse_qual_ident();
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.finish_statement();
    }

    fn parse_unit_expr(&mut self) {
        self.builder.start_node(SyntaxKind::UnitExpr.into());
        self.parse_unit_factor();
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::Star | SyntaxKind::Slash) {
                self.bump();
                self.parse_unit_factor();
            } else {
                break;
            }
        }
        self.builder.finish_node();
    }

    fn parse_unit_factor(&mut self) {
        self.builder.start_node(SyntaxKind::UnitFactor.into());
        self.parse_qual_ident();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Caret {
            self.bump();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Minus {
                self.bump();
                self.consume_trivia();
            }
            self.expect(SyntaxKind::IntNumber);
        }
        self.builder.finish_node();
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
        let mut distinct = false;
        if self.peek() == SyntaxKind::Distinct {
            distinct = true;
            self.bump();
            self.consume_trivia();
        }
        while matches!(self.peek(), SyntaxKind::Linear | SyntaxKind::Pinned) {
            self.bump();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Sealed
            && self.peek_significant(1) == Some(SyntaxKind::Interface)
        {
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
        if self.peek() == SyntaxKind::Interface {
            self.bump();
            self.expect(SyntaxKind::Ident);
            self.parse_generic_param_list_opt();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Colon {
                self.bump();
                self.parse_type_bound_list();
            }
            self.parse_interface_block();
            return;
        }
        if self.peek() == SyntaxKind::Struct {
            self.bump();
        } else {
            self.expect(SyntaxKind::Class);
        }
        self.expect(SyntaxKind::Ident);
        self.parse_generic_param_list_opt();
        self.parse_conformance_list_opt();
        self.consume_trivia();
        if distinct && self.peek() == SyntaxKind::LParen {
            self.bump();
            self.parse_type_ref();
            self.expect(SyntaxKind::RParen);
            return;
        }
        self.parse_field_block();
    }

    fn parse_interface_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            if self.peek() == SyntaxKind::Type {
                self.parse_associated_decl();
            } else {
                self.parse_interface_method();
            }
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_associated_decl(&mut self) {
        self.builder.start_node(SyntaxKind::AssociatedDecl.into());
        self.expect(SyntaxKind::Type);
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.bump();
            self.consume_trivia();
            self.builder.start_node(SyntaxKind::Kind.into());
            self.expect(SyntaxKind::Ident);
            self.builder.finish_node();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Eq {
                self.bump();
                self.parse_assoc_value();
            }
        } else if self.peek() == SyntaxKind::Eq {
            self.bump();
            self.parse_assoc_value();
        } else {
            self.error_here(
                DiagCode::UnexpectedToken,
                "expected `:` or `=` in associated type declaration",
            );
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::Semicolon {
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_assoc_value(&mut self) {
        self.consume_trivia();
        if self.peek() == SyntaxKind::LBrace {
            self.parse_constraint_expr();
            return;
        }
        if self.assoc_value_is_error_union() {
            self.builder.start_node(SyntaxKind::ErrorUnion.into());
            self.parse_qual_ident();
            loop {
                self.consume_trivia();
                if self.peek() == SyntaxKind::Pipe {
                    self.bump();
                    self.parse_qual_ident();
                } else {
                    break;
                }
            }
            self.builder.finish_node();
        } else {
            self.parse_type_ref();
        }
    }

    fn assoc_value_is_error_union(&self) -> bool {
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
        loop {
            position += 1;
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            match self.tokens.get(position).map(|token| token.kind) {
                Some(SyntaxKind::Dot) => {
                    position += 1;
                    while self
                        .tokens
                        .get(position)
                        .is_some_and(|token| token.kind.is_trivia())
                    {
                        position += 1;
                    }
                    if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Ident)
                    {
                        return false;
                    }
                }
                Some(SyntaxKind::Pipe) => return true,
                _ => return false,
            }
        }
    }

    fn parse_interface_method(&mut self) {
        self.builder.start_node(SyntaxKind::InterfaceMethod.into());
        self.parse_attributes();
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        self.consume_trivia();
        while matches!(
            self.peek(),
            SyntaxKind::In
                | SyntaxKind::Inout
                | SyntaxKind::Move
                | SyntaxKind::Raw
                | SyntaxKind::Static
        ) || self.at_soft_pure()
        {
            if self.peek() == SyntaxKind::Inout
                && self.peek_significant(1) == Some(SyntaxKind::LParen)
            {
                self.parse_field_proj();
            } else if self.at_soft_pure() {
                self.bump_as(SyntaxKind::Pure);
            } else {
                self.bump();
            }
            self.consume_trivia();
        }
        self.expect(SyntaxKind::Func);
        self.expect(SyntaxKind::Ident);
        self.parse_generic_param_list_opt();
        self.parse_param_list();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.parse_return_type();
        }
        self.consume_trivia();
        if self.looks_like_effect_clause() {
            self.parse_effect_clause();
        }
        self.parse_where_clause_opt();
        self.parse_contract_clauses();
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
            self.finish_statement();
        }
        self.builder.finish_node();
    }

    fn parse_generic_param_list_opt(&mut self) {
        self.consume_trivia();
        if self.peek() != SyntaxKind::Lt {
            return;
        }
        self.builder.start_node(SyntaxKind::GenericParamList.into());
        self.expect(SyntaxKind::Lt);
        while !matches!(self.peek(), SyntaxKind::Gt | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_generic_param();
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
        self.expect(SyntaxKind::Gt);
        self.builder.finish_node();
    }

    fn parse_generic_param(&mut self) {
        self.consume_trivia();
        if self.peek() == SyntaxKind::Meta {
            self.builder
                .start_node(SyntaxKind::ConstGenericParam.into());
            self.expect(SyntaxKind::Meta);
            self.consume_trivia();
            if self.peek() == SyntaxKind::Const {
                self.bump();
            }
            self.expect(SyntaxKind::Ident);
            self.expect(SyntaxKind::Colon);
            self.parse_type_ref();
            self.builder.finish_node();
        } else {
            self.builder.start_node(SyntaxKind::TypeGenericParam.into());
            self.expect(SyntaxKind::Ident);
            self.consume_trivia();
            if self.peek() == SyntaxKind::Colon {
                self.bump();
                self.parse_type_bound_list();
            }
            self.builder.finish_node();
        }
    }

    fn parse_type_bound_list(&mut self) {
        self.builder.start_node(SyntaxKind::TypeBoundList.into());
        self.parse_type_bound();
        loop {
            self.consume_trivia();
            if self.peek() == SyntaxKind::Plus {
                self.bump();
                self.parse_type_bound();
            } else {
                break;
            }
        }
        self.builder.finish_node();
    }

    fn parse_type_bound(&mut self) {
        self.builder.start_node(SyntaxKind::TypeBound.into());
        self.parse_qual_ident();
        self.parse_type_arg_list_opt();
        self.builder.finish_node();
    }

    fn parse_conformance_list_opt(&mut self) {
        self.consume_trivia();
        if self.peek() != SyntaxKind::Colon {
            return;
        }
        self.builder.start_node(SyntaxKind::ConformanceList.into());
        self.expect(SyntaxKind::Colon);
        self.parse_type_bound_list();
        self.builder.finish_node();
    }

    pub(super) fn parse_type_arg_list_opt(&mut self) {
        self.consume_trivia();
        if self.peek() != SyntaxKind::Lt {
            return;
        }
        self.parse_type_arg_list();
    }

    pub(super) fn parse_type_arg_list(&mut self) {
        self.builder.start_node(SyntaxKind::TypeArgList.into());
        self.expect(SyntaxKind::Lt);
        self.consume_trivia();
        if self.peek() != SyntaxKind::Gt {
            loop {
                let before = self.position;
                self.parse_generic_arg();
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
        self.split_shift_close();
        self.expect(SyntaxKind::Gt);
        self.builder.finish_node();
    }

    fn parse_generic_arg(&mut self) {
        self.consume_trivia();
        match self.peek() {
            SyntaxKind::IntNumber | SyntaxKind::True | SyntaxKind::False => {
                let literal = self.builder.checkpoint();
                self.bump();
                self.builder
                    .start_node_at(literal, SyntaxKind::Literal.into());
                self.builder.finish_node();
            }
            SyntaxKind::LBrace => self.parse_constraint_expr(),
            SyntaxKind::Ident if self.peek_significant(1) == Some(SyntaxKind::Eq) => {
                self.builder.start_node(SyntaxKind::AssocEqArg.into());
                self.bump();
                self.expect(SyntaxKind::Eq);
                self.parse_assoc_value();
                self.builder.finish_node();
            }
            SyntaxKind::Ident if self.peek_significant(1) == Some(SyntaxKind::Colon) => {
                self.builder.start_node(SyntaxKind::AssocBoundArg.into());
                self.bump();
                self.expect(SyntaxKind::Colon);
                self.parse_type_bound_list();
                self.builder.finish_node();
            }
            _ => self.parse_type_ref(),
        }
    }

    fn parse_enum_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            if self.peek() == SyntaxKind::Common {
                self.parse_enum_common();
            } else {
                self.parse_enum_variant();
            }
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn parse_enum_common(&mut self) {
        self.builder.start_node(SyntaxKind::EnumCommon.into());
        self.expect(SyntaxKind::Common);
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            self.parse_field_decl();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    fn parse_enum_fields(&mut self) {
        self.builder
            .start_node(SyntaxKind::EnumVariantFields.into());
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            self.parse_field_decl();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    fn parse_enum_variant(&mut self) {
        self.builder.start_node(SyntaxKind::EnumVariant.into());
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::LParen {
            self.builder.start_node(SyntaxKind::VariantPayload.into());
            self.bump();
            while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
                let before = self.position;
                self.parse_type_ref();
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
            self.builder.finish_node();
            self.consume_trivia();
        } else if self.peek() == SyntaxKind::LBrace {
            self.parse_enum_fields();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Comma {
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_field_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            if self.peek() == SyntaxKind::Ident
                && self.current().text == "destroy"
                && self.peek_significant(1) == Some(SyntaxKind::LBrace)
            {
                self.parse_destroy_decl();
            } else if self.body_item_is_func() {
                self.function_decl();
            } else {
                self.parse_field_decl();
            }
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    fn body_item_is_func(&self) -> bool {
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
                return false;
            };
            match token.kind {
                SyntaxKind::At => return true,
                SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private => {
                    position += 1;
                }
                SyntaxKind::In
                | SyntaxKind::Inout
                | SyntaxKind::Move
                | SyntaxKind::Raw
                | SyntaxKind::Static => {
                    position += 1;
                    if token.kind == SyntaxKind::Inout {
                        let mut lookahead = position;
                        while self
                            .tokens
                            .get(lookahead)
                            .is_some_and(|token| token.kind.is_trivia())
                        {
                            lookahead += 1;
                        }
                        if self.tokens.get(lookahead).map(|token| token.kind)
                            == Some(SyntaxKind::LParen)
                        {
                            let mut depth = 0usize;
                            while let Some(token) = self.tokens.get(lookahead) {
                                match token.kind {
                                    SyntaxKind::LParen => depth += 1,
                                    SyntaxKind::RParen => {
                                        depth -= 1;
                                        if depth == 0 {
                                            lookahead += 1;
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                                lookahead += 1;
                            }
                            position = lookahead;
                        }
                    }
                }
                SyntaxKind::Ident if token.text == "pure" => {
                    position += 1;
                }
                SyntaxKind::Func => return true,
                _ => return false,
            }
        }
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
        self.expect_member_name("field");
        self.expect(SyntaxKind::Colon);
        self.parse_type_ref();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Forward {
            self.parse_forward_clause();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Eq {
            self.bump();
            self.expression(0, true);
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Comma {
            self.bump();
        } else {
            self.finish_statement();
        }
        self.builder.finish_node();
    }

    fn parse_forward_clause(&mut self) {
        self.builder.start_node(SyntaxKind::ForwardClause.into());
        self.expect(SyntaxKind::Forward);
        let start_type = self.next_significant().is_some_and(|position| {
            let token = &self.tokens[position];
            token.kind == SyntaxKind::Ident && !token.newline_before
        });
        if start_type {
            self.parse_type_ref();
            loop {
                self.consume_trivia();
                if self.peek() != SyntaxKind::Comma {
                    break;
                }
                self.bump();
                self.consume_trivia();
                if self.peek() != SyntaxKind::Ident {
                    break;
                }
                self.parse_type_ref();
            }
        }
        self.builder.finish_node();
    }

    fn parse_destroy_decl(&mut self) {
        self.builder.start_node(SyntaxKind::DestroyDecl.into());
        self.bump_as(SyntaxKind::Destroy);
        self.consume_trivia();
        self.parse_block();
        self.builder.finish_node();
    }

    fn at_soft_pure(&self) -> bool {
        self.peek() == SyntaxKind::Ident && self.current().text == "pure"
    }

    /// True at `-> (` (lexed as `Minus`, `Gt`, `LParen`) for a DPS destination.
    fn at_dps_dest(&self) -> bool {
        self.peek() == SyntaxKind::Minus
            && self.peek_significant(1) == Some(SyntaxKind::Gt)
            && self.peek_significant(2) == Some(SyntaxKind::LParen)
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
        self.consume_trivia();
        if self.peek() == SyntaxKind::Ident {
            let retired = match self.current().text {
                "profile" => {
                    Some("@profile removed; modules are portable by default — use uses/forbids")
                }
                "arith" => Some("@arith removed; use explicit +%, -%, *%, +|, -|, *|, +?, -?, *?"),
                _ => None,
            };
            if let Some(message) = retired {
                self.error_here(DiagCode::UnexpectedToken, message);
            }
        }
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
        self.consume_trivia();
        if self.peek() != SyntaxKind::RParen {
            self.parse_comma_separated(SyntaxKind::RParen, true);
        }
        self.expect(SyntaxKind::RParen);
        self.builder.finish_node();
    }

    pub(super) fn module_decl(&mut self) {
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

    pub(super) fn import_decl(&mut self) {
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
        self.consume_trivia();
        if self.peek() != SyntaxKind::RBrace {
            self.parse_comma_separated(SyntaxKind::RBrace, false);
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    pub(super) fn import_item(&mut self) {
        self.builder.start_node(SyntaxKind::ImportItem.into());
        self.expect(SyntaxKind::Ident);
        self.consume_trivia();
        if self.peek() == SyntaxKind::As {
            self.bump();
            self.expect(SyntaxKind::Ident);
        }
        self.builder.finish_node();
    }

    pub(super) fn function_decl(&mut self) {
        self.builder.start_node(SyntaxKind::FuncDecl.into());
        let has_bodyless = self.looks_like_intrinsic_attr() || self.looks_like_reject_attr();
        self.parse_attributes();
        self.parse_function_contents(has_bodyless);
        self.builder.finish_node();
    }

    fn parse_function_contents(&mut self, has_bodyless: bool) {
        self.parse_realm_ceiling_opt();
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private
        ) {
            self.builder.start_node(SyntaxKind::Visibility.into());
            self.bump();
            self.builder.finish_node();
        }
        self.parse_realm_ceiling_opt();
        self.consume_trivia();
        while matches!(
            self.peek(),
            SyntaxKind::In
                | SyntaxKind::Inout
                | SyntaxKind::Move
                | SyntaxKind::Raw
                | SyntaxKind::Static
        ) || self.at_soft_pure()
        {
            if self.peek() == SyntaxKind::Inout
                && self.peek_significant(1) == Some(SyntaxKind::LParen)
            {
                self.parse_field_proj();
            } else if self.at_soft_pure() {
                self.bump_as(SyntaxKind::Pure);
            } else {
                self.bump();
            }
            self.consume_trivia();
        }
        self.expect(SyntaxKind::Func);
        self.consume_trivia();
        if self.peek() == SyntaxKind::LParen {
            // RFC-0016 operator declaration: `func (in a: L) op (in b: R): Out`.
            self.parse_param_list();
            self.consume_trivia();
            if !matches!(
                self.peek(),
                SyntaxKind::Plus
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
                    | SyntaxKind::EqEq
            ) {
                self.error_here(DiagCode::MalformedAttribute, "expected an operator");
            } else {
                self.bump();
            }
            self.consume_trivia();
            self.parse_param_list();
            self.consume_trivia();
            if self.at_dps_dest() {
                // RFC-0016 Phase 1.5: `-> (dst: Out)` destination-passing clause.
                // `->` is `Minus` + `Gt` in the existing token set; the parenthesized
                // destination uses the ordinary `ParamList` CST node, so no grammar
                // or generated-file change is needed and all tokens stay lossless.
                self.bump();
                self.consume_trivia();
                self.bump();
                self.consume_trivia();
                self.parse_param_list();
            } else if self.peek() == SyntaxKind::Colon {
                self.parse_return_type();
            }
            self.consume_trivia();
            self.parse_held_clause_opt();
            if self.looks_like_effect_clause() {
                self.parse_effect_clause();
            }
            self.parse_held_clause_opt();
            self.parse_where_clause_opt();
            self.parse_contract_clauses();
            self.consume_trivia();
            if self.peek() == SyntaxKind::LBrace {
                self.parse_block();
            } else if self.peek() == SyntaxKind::FatArrow {
                self.builder.start_node(SyntaxKind::ArrowBody.into());
                self.expect(SyntaxKind::FatArrow);
                self.expression(0, true);
                self.finish_statement();
                self.builder.finish_node();
            } else if has_bodyless {
                if self.peek() == SyntaxKind::Semicolon {
                    self.bump();
                } else {
                    self.finish_statement();
                }
            } else {
                self.expect(SyntaxKind::LBrace);
            }
            return;
        }
        self.expect(SyntaxKind::Ident);
        self.parse_generic_param_list_opt();
        self.parse_param_list();
        self.consume_trivia();
        if self.peek() == SyntaxKind::Colon {
            self.parse_return_type();
        }
        self.consume_trivia();
        self.parse_held_clause_opt();
        if self.looks_like_effect_clause() {
            self.parse_effect_clause();
        }
        self.parse_held_clause_opt();
        self.parse_where_clause_opt();
        self.parse_contract_clauses();
        self.consume_trivia();
        if self.peek() == SyntaxKind::LBrace {
            self.parse_block();
        } else if self.peek() == SyntaxKind::FatArrow {
            self.builder.start_node(SyntaxKind::ArrowBody.into());
            self.expect(SyntaxKind::FatArrow);
            self.expression(0, true);
            self.finish_statement();
            self.builder.finish_node();
        } else if has_bodyless {
            // A bodyless declaration is only legal behind `@intrinsic`; the
            // header still has to end at a semicolon or a line break.
            if self.peek() == SyntaxKind::Semicolon {
                self.bump();
            } else {
                self.finish_statement();
            }
        } else {
            self.expect(SyntaxKind::LBrace);
        }
    }

    /// True when the attribute run ahead of the cursor contains
    /// `@intrinsic(...)`. Nothing is consumed: the caller still parses the
    /// attributes normally, and the flag only licenses a bodyless function.
    fn looks_like_intrinsic_attr(&self) -> bool {
        let mut position = self.position;
        loop {
            position = self.skip_trivia_from(position);
            if self.kind_at(position) != Some(SyntaxKind::At) {
                return false;
            }
            position = self.skip_trivia_from(position + 1);
            if self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind == SyntaxKind::Ident && token.text == "intrinsic")
            {
                return true;
            }
            position += 1;
            position = self.skip_trivia_from(position);
            if self.kind_at(position) != Some(SyntaxKind::LParen) {
                continue;
            }
            let mut depth = 0usize;
            while let Some(token) = self.tokens.get(position) {
                match token.kind {
                    SyntaxKind::LParen => depth += 1,
                    SyntaxKind::RParen => depth = depth.saturating_sub(1),
                    _ => {}
                }
                position += 1;
                if depth == 0 {
                    break;
                }
            }
        }
    }

    /// True when the attribute run ahead of the cursor contains `@reject(...)`.
    fn looks_like_reject_attr(&self) -> bool {
        let mut position = self.position;
        loop {
            position = self.skip_trivia_from(position);
            if self.kind_at(position) != Some(SyntaxKind::At) {
                return false;
            }
            position = self.skip_trivia_from(position + 1);
            if self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind == SyntaxKind::Ident && token.text == "reject")
            {
                return true;
            }
            position += 1;
            position = self.skip_trivia_from(position);
            if self.kind_at(position) != Some(SyntaxKind::LParen) {
                continue;
            }
            let mut depth = 0usize;
            while let Some(token) = self.tokens.get(position) {
                match token.kind {
                    SyntaxKind::LParen => depth += 1,
                    SyntaxKind::RParen => depth = depth.saturating_sub(1),
                    _ => {}
                }
                position += 1;
                if depth == 0 {
                    break;
                }
            }
        }
    }

    fn skip_trivia_from(&self, mut position: usize) -> usize {
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        position
    }

    /// `where EXPR` — newline-terminated, matching the RFC-0012 header rule.
    fn parse_where_clause_opt(&mut self) {
        self.consume_trivia();
        if !self.at_contextual(0, "where") {
            return;
        }
        self.builder.start_node(SyntaxKind::WhereClause.into());
        self.bump_as(SyntaxKind::Where);
        self.consume_trivia();
        let saved = self.stop_at_newline;
        self.stop_at_newline = true;
        self.expression(0, false);
        self.stop_at_newline = saved;
        self.builder.finish_node();
    }

    /// `requires EXPR` / `ensures EXPR`, repeated to the end of the header.
    fn parse_contract_clauses(&mut self) {
        loop {
            self.consume_trivia();
            let keyword = if self.at_contextual(0, "requires") {
                SyntaxKind::Requires
            } else if self.at_contextual(0, "ensures") {
                SyntaxKind::Ensures
            } else {
                return;
            };
            self.builder.start_node(SyntaxKind::ContractClause.into());
            self.bump_as(keyword);
            self.consume_trivia();
            let saved = self.stop_at_newline;
            self.stop_at_newline = true;
            self.expression(0, false);
            self.stop_at_newline = saved;
            self.builder.finish_node();
        }
    }

    /// True when the `skip`th significant token starts a `union NAME` item.
    /// `union` is only a keyword here, so a `mask.union(other)` call or a
    /// field named `union` keeps parsing as an ordinary identifier.
    pub(super) fn at_union_decl(&self, skip: usize) -> bool {
        self.at_contextual(skip, "union")
            && self.peek_significant(skip + 1) == Some(SyntaxKind::Ident)
    }

    /// True when the `skip`th significant token starts `meta assert(...)`.
    pub(super) fn at_meta_assert(&self, skip: usize) -> bool {
        self.peek_significant(skip) == Some(SyntaxKind::Meta)
            && self.at_contextual(skip + 1, "assert")
            && self.peek_significant(skip + 2) == Some(SyntaxKind::LParen)
    }

    /// True when the `skip`th significant token starts a `meta TYPE NAME` alias.
    pub(super) fn at_meta_type_alias(&self, skip: usize) -> bool {
        self.peek_significant(skip) == Some(SyntaxKind::Meta)
            && self.peek_significant(skip + 1) == Some(SyntaxKind::Type)
    }

    /// True when the `skip`th significant token starts `sealed interface NAME`.
    pub(super) fn at_sealed_interface(&self, skip: usize) -> bool {
        self.peek_significant(skip) == Some(SyntaxKind::Sealed)
            && self.peek_significant(skip + 1) == Some(SyntaxKind::Interface)
    }

    pub(super) fn union_decl(&mut self) {
        self.builder.start_node(SyntaxKind::UnionDecl.into());
        self.parse_attributes();
        self.parse_union_contents();
        self.builder.finish_node();
    }

    /// Union bodies hold fields only; methods belong in an `extend` block.
    fn parse_union_block(&mut self) {
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            self.parse_field_decl();
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
    }

    pub(super) fn parse_union_contents(&mut self) {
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
        self.bump_as(SyntaxKind::Union);
        self.expect(SyntaxKind::Ident);
        self.parse_generic_param_list_opt();
        self.parse_conformance_list_opt();
        self.parse_union_block();
    }

    pub(super) fn meta_assert_decl(&mut self) {
        self.builder.start_node(SyntaxKind::MetaAssertDecl.into());
        self.parse_attributes();
        self.parse_meta_assert_contents();
        self.builder.finish_node();
    }

    pub(super) fn parse_meta_assert_contents(&mut self) {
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
        self.expect(SyntaxKind::Meta);
        self.consume_trivia();
        self.bump_as(SyntaxKind::Assert);
        self.expect(SyntaxKind::LParen);
        self.consume_trivia();
        let saved = self.stop_at_newline;
        self.stop_at_newline = false;
        self.expression(0, false);
        self.stop_at_newline = saved;
        self.expect(SyntaxKind::RParen);
        self.finish_statement();
    }

    fn parse_field_proj(&mut self) {
        self.builder.start_node(SyntaxKind::FieldProj.into());
        self.expect(SyntaxKind::Inout);
        self.expect(SyntaxKind::LParen);
        while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
            let before = self.position;
            self.expect(SyntaxKind::Ident);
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

    fn parse_param_list(&mut self) {
        self.builder.start_node(SyntaxKind::ParamList.into());
        self.expect(SyntaxKind::LParen);
        self.consume_trivia();
        while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
            let before = self.position;
            self.parse_param();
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
        self.builder.finish_node();
    }

    fn parse_param(&mut self) {
        self.builder.start_node(SyntaxKind::Param.into());
        self.consume_trivia();
        if matches!(
            self.peek(),
            SyntaxKind::In | SyntaxKind::Inout | SyntaxKind::Move
        ) && self.peek_significant(1) != Some(SyntaxKind::Colon)
        {
            self.bump();
            self.consume_trivia();
        }
        if self.peek_significant(1) == Some(SyntaxKind::Colon) {
            self.expect_member_name("parameter");
            self.expect(SyntaxKind::Colon);
        }
        self.parse_type_ref();
        self.builder.finish_node();
    }

    fn parse_return_type(&mut self) {
        self.builder.start_node(SyntaxKind::ReturnType.into());
        self.expect(SyntaxKind::Colon);
        // RFC-0017 Phase 3: `yield inout T` declared return of a lease-giving
        // function. Keep `yield` as a contextual identifier so the CST text is
        // lossless and `ReturnType::ty()` still resolves the underlying `T`.
        self.consume_trivia();
        if self.at_contextual(0, "yield") && self.peek_significant(1) == Some(SyntaxKind::Inout) {
            self.bump();
            self.consume_trivia();
            self.expect(SyntaxKind::Inout);
        }
        self.parse_type_ref();
        self.builder.finish_node();
    }

    fn parse_effect_clause(&mut self) {
        self.builder.start_node(SyntaxKind::EffectClause.into());
        if self.peek() == SyntaxKind::Bang {
            if self.bang_effect_is_legacy() {
                self.error_here(
                    DiagCode::UnexpectedToken,
                    "use 'uses { ... }' for effects and '|'-separated error unions after '!'",
                );
            }
            self.bump();
            self.parse_effect_atom();
            loop {
                self.consume_trivia();
                if matches!(
                    self.peek(),
                    SyntaxKind::Plus | SyntaxKind::Minus | SyntaxKind::Pipe
                ) {
                    self.bump();
                    self.parse_effect_atom();
                } else {
                    break;
                }
            }
        }
        self.consume_trivia();
        if self.peek() == SyntaxKind::Uses {
            self.bump();
            self.parse_constraint_expr();
            self.consume_trivia();
        }
        if self.peek() == SyntaxKind::Forbids {
            self.bump();
            self.parse_constraint_expr();
            self.consume_trivia();
        }
        self.builder.finish_node();
    }

    fn parse_constraint_expr(&mut self) {
        self.consume_trivia();
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        if self.peek() == SyntaxKind::LBrace {
            self.bump();
            loop {
                self.consume_trivia();
                if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                    break;
                }
                let before = self.position;
                self.parse_constraint_atom();
                self.consume_trivia();
                if self.peek() == SyntaxKind::Comma {
                    self.bump();
                } else if self.peek() != SyntaxKind::RBrace {
                    break;
                }
                if self.position == before {
                    self.bump();
                }
            }
            self.expect(SyntaxKind::RBrace);
        } else {
            self.parse_constraint_atom();
        }
        self.builder.finish_node();
    }

    fn bang_effect_is_legacy(&self) -> bool {
        let mut position = self.position;
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Bang) {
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
        let Some(atom) = self.tokens.get(position) else {
            return false;
        };
        if atom.kind != SyntaxKind::Ident {
            return false;
        }
        let legacy_name = matches!(
            atom.text,
            "Alloc"
                | "Fs"
                | "Io"
                | "Net"
                | "Env"
                | "Clock"
                | "Rand"
                | "Thread"
                | "Fiber"
                | "MainThread"
        );
        // Skip the first (possibly dotted) atom and see which separator follows.
        position += 1;
        loop {
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            if self.tokens.get(position).map(|token| token.kind) != Some(SyntaxKind::Dot) {
                break;
            }
            position += 1;
            while self
                .tokens
                .get(position)
                .is_some_and(|token| token.kind.is_trivia())
            {
                position += 1;
            }
            if self.tokens.get(position).map(|token| token.kind) == Some(SyntaxKind::Ident) {
                position += 1;
            } else {
                break;
            }
        }
        while self
            .tokens
            .get(position)
            .is_some_and(|token| token.kind.is_trivia())
        {
            position += 1;
        }
        legacy_name
            || matches!(
                self.tokens.get(position).map(|token| token.kind),
                Some(SyntaxKind::Plus | SyntaxKind::Minus)
            )
    }

    fn parse_constraint_atom(&mut self) {
        self.consume_trivia();
        self.builder.start_node(SyntaxKind::ConstraintAtom.into());
        self.parse_qual_ident();
        self.consume_trivia();
        if self.peek() == SyntaxKind::ColonColon {
            self.bump();
            self.consume_trivia();
            self.expect(SyntaxKind::Ident);
        }
        self.builder.finish_node();
    }

    fn parse_effect_atom(&mut self) {
        self.builder.start_node(SyntaxKind::EffectAtom.into());
        self.parse_qual_ident();
        self.builder.finish_node();
    }

    /// A signature `!` is an effect clause only when it is followed by an
    /// effect name; otherwise `!` starts an expression and must not be eaten.
    /// Modern `uses` / `forbids` trailers always introduce an effect clause.
    fn looks_like_effect_clause(&self) -> bool {
        self.peek() == SyntaxKind::Uses
            || self.peek() == SyntaxKind::Forbids
            || (self.peek() == SyntaxKind::Bang
                && self.peek_significant(1) == Some(SyntaxKind::Ident))
    }

    pub(super) fn parse_type_ref(&mut self) {
        self.builder.start_node(SyntaxKind::TypeRef.into());
        self.consume_trivia();
        if self.peek() == SyntaxKind::LParen {
            self.builder.start_node(SyntaxKind::TupleType.into());
            self.expect(SyntaxKind::LParen);
            while !matches!(self.peek(), SyntaxKind::RParen | SyntaxKind::Eof) {
                let before = self.position;
                self.parse_type_ref();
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
            self.builder.finish_node();
        } else if self.peek() == SyntaxKind::Ident
            && self.current().text == "dyn"
            && self.peek_significant(1) == Some(SyntaxKind::Ident)
        {
            // RFC-0017 §2.3: contextual `dyn Iface.{m1, m2} [! Err] [realm R]`
            // inside the existing PolyTypeRef envelope (lossless CST).
            self.builder.start_node(SyntaxKind::PolyTypeRef.into());
            self.bump_as(SyntaxKind::Poly);
            self.consume_trivia();
            self.parse_qual_ident();
            self.parse_type_arg_list_opt();
            self.parse_projected_slice_opt();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Bang {
                self.bump();
                self.consume_trivia();
                self.parse_type_ref();
                self.consume_trivia();
            }
            if self.peek() == SyntaxKind::Ident && self.current().text == "realm" {
                self.bump();
                self.consume_trivia();
                self.expect(SyntaxKind::Ident);
            }
            self.builder.finish_node();
            self.builder.finish_node();
            return;
        } else if self.peek() == SyntaxKind::Ident
            && matches!(self.current().text, "poly" | "thin")
            && self.peek_significant(1) == Some(SyntaxKind::Lt)
        {
            if self.current().text == "poly" {
                self.builder.start_node(SyntaxKind::PolyTypeRef.into());
                self.bump_as(SyntaxKind::Poly);
                self.expect(SyntaxKind::Lt);
                self.parse_type_bound_list();
                self.consume_trivia();
                if self.peek() == SyntaxKind::Forbids {
                    self.bump();
                    self.parse_constraint_expr();
                    self.consume_trivia();
                }
                if self.peek() == SyntaxKind::Comma {
                    self.bump();
                    self.consume_trivia();
                }
                if self.peek() == SyntaxKind::Inline {
                    self.bump();
                    self.expect(SyntaxKind::Colon);
                    self.expect(SyntaxKind::IntNumber);
                    self.consume_trivia();
                }
                self.split_shift_close();
                self.expect(SyntaxKind::Gt);
                self.builder.finish_node();
            } else {
                self.builder.start_node(SyntaxKind::ThinTypeRef.into());
                self.bump_as(SyntaxKind::Thin);
                self.expect(SyntaxKind::Lt);
                self.parse_type_ref();
                self.split_shift_close();
                self.expect(SyntaxKind::Gt);
                self.builder.finish_node();
            }
            self.builder.finish_node();
            return;
        } else {
            self.parse_qual_ident();
            self.parse_type_arg_list_opt();
        }
        self.parse_projected_slice_opt();
        loop {
            self.consume_trivia();
            match self.peek() {
                SyntaxKind::Star => {
                    self.builder.start_node(SyntaxKind::PtrSuffix.into());
                    self.bump();
                    self.builder.finish_node();
                }
                SyntaxKind::StarQuestion => {
                    self.builder.start_node(SyntaxKind::PtrSuffix.into());
                    self.bump();
                    self.builder.finish_node();
                    self.builder.start_node(SyntaxKind::OptSuffix.into());
                    self.builder.finish_node();
                }
                SyntaxKind::Question => {
                    self.builder.start_node(SyntaxKind::OptSuffix.into());
                    self.bump();
                    self.builder.finish_node();
                }
                SyntaxKind::Ident
                    if self.current().text == "ro"
                        && self.peek_significant(1) == Some(SyntaxKind::LBracket)
                        && self.peek_significant(2) == Some(SyntaxKind::Star) =>
                {
                    self.builder.start_node(SyntaxKind::PtrSuffix.into());
                    self.bump();
                    self.consume_trivia();
                    self.parse_ptr_bracket_suffix();
                    self.builder.finish_node();
                }
                SyntaxKind::Ident
                    if self.current().text == "ro"
                        && self.peek_significant(1) == Some(SyntaxKind::LBracket) =>
                {
                    self.error_here(
                        DiagCode::UnexpectedToken,
                        "read-only slice suffix `ro[]` is retired; write `T[]`",
                    );
                    self.builder.start_node(SyntaxKind::SliceSuffix.into());
                    self.bump();
                    self.expect(SyntaxKind::LBracket);
                    self.expect(SyntaxKind::RBracket);
                    self.builder.finish_node();
                }
                SyntaxKind::Ident
                    if self.current().text == "mut"
                        && self.peek_significant(1) == Some(SyntaxKind::LBracket) =>
                {
                    self.error_here(
                        DiagCode::UnexpectedToken,
                        "mutable slice suffix `mut[]` is retired; use `inout` parameters",
                    );
                    self.builder.start_node(SyntaxKind::SliceSuffix.into());
                    self.bump();
                    self.expect(SyntaxKind::LBracket);
                    self.expect(SyntaxKind::RBracket);
                    self.builder.finish_node();
                }
                SyntaxKind::Ident
                    if self.current().text == "ro"
                        && self.peek_significant(1) == Some(SyntaxKind::Star) =>
                {
                    self.builder.start_node(SyntaxKind::PtrSuffix.into());
                    self.bump();
                    self.expect(SyntaxKind::Star);
                    self.builder.finish_node();
                }
                SyntaxKind::LBracket => {
                    if self.peek_significant(1) == Some(SyntaxKind::Star) {
                        self.builder.start_node(SyntaxKind::PtrSuffix.into());
                        self.parse_ptr_bracket_suffix();
                        self.builder.finish_node();
                    } else if self.peek_significant(1) == Some(SyntaxKind::RBracket) {
                        self.builder.start_node(SyntaxKind::SliceSuffix.into());
                        self.bump();
                        self.bump();
                        self.builder.finish_node();
                    } else if self
                        .peek_significant(1)
                        .is_some_and(crate::expr::can_start_expression)
                    {
                        self.builder.start_node(SyntaxKind::ArraySuffix.into());
                        self.bump();
                        let saved = self.stop_at_newline;
                        self.stop_at_newline = false;
                        self.expression(0, false);
                        self.stop_at_newline = saved;
                        self.expect(SyntaxKind::RBracket);
                        self.builder.finish_node();
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        if self.looks_like_range_refinement() {
            self.parse_range_refinement();
        }
        self.builder.finish_node();
    }

    /// RFC-0017 Phase 2: optional `Interface.{m1, m2, ...}` capability slice on
    /// a type reference. Reuses `ConstraintExpr` / `ConstraintAtom` CST nodes
    /// so the generated grammar stays untouched.
    fn parse_projected_slice_opt(&mut self) {
        self.consume_trivia();
        if self.peek() != SyntaxKind::Dot || self.peek_significant(1) != Some(SyntaxKind::LBrace) {
            return;
        }
        self.builder.start_node(SyntaxKind::ConstraintExpr.into());
        self.expect(SyntaxKind::Dot);
        self.expect(SyntaxKind::LBrace);
        loop {
            self.consume_trivia();
            if matches!(self.peek(), SyntaxKind::RBrace | SyntaxKind::Eof) {
                break;
            }
            let before = self.position;
            self.parse_constraint_atom();
            self.consume_trivia();
            if self.peek() == SyntaxKind::Comma {
                self.bump();
            } else if self.peek() != SyntaxKind::RBrace {
                break;
            }
            if self.position == before {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBrace);
        self.builder.finish_node();
    }

    /// True when an `in` at the cursor opens a refinement range rather than
    /// belonging to anything else, i.e. a `..`/`..=` operator follows on the
    /// same logical line before the type ends.
    fn looks_like_range_refinement(&self) -> bool {
        if self.peek() != SyntaxKind::In {
            return false;
        }
        let mut position = self.position + 1;
        while let Some(token) = self.tokens.get(position) {
            if token.newline_before {
                return false;
            }
            match token.kind {
                SyntaxKind::DotDot | SyntaxKind::DotDotEq => return true,
                SyntaxKind::RParen
                | SyntaxKind::RBrace
                | SyntaxKind::RBracket
                | SyntaxKind::LBrace
                | SyntaxKind::Comma
                | SyntaxKind::Colon
                | SyntaxKind::Semicolon
                | SyntaxKind::Eof => return false,
                _ => {}
            }
            position += 1;
        }
        false
    }

    /// `T in lo..hi`, `T in lo..=hi`, and the half-open `T in ..=hi` forms.
    fn parse_range_refinement(&mut self) {
        self.builder.start_node(SyntaxKind::RangeRefinement.into());
        self.bump();
        self.consume_trivia();
        if self.current().newline_before {
            self.builder.finish_node();
            return;
        }
        if !matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
            self.parse_refinement_bound();
            self.consume_trivia();
        }
        if matches!(self.peek(), SyntaxKind::DotDot | SyntaxKind::DotDotEq) {
            self.bump();
        } else {
            self.expect(SyntaxKind::DotDotEq);
            self.builder.finish_node();
            return;
        }
        self.consume_trivia();
        if self.current().newline_before {
            self.builder.finish_node();
            return;
        }
        if !matches!(
            self.peek(),
            SyntaxKind::RParen
                | SyntaxKind::RBrace
                | SyntaxKind::RBracket
                | SyntaxKind::Comma
                | SyntaxKind::Semicolon
                | SyntaxKind::Eof
        ) {
            self.parse_refinement_bound();
        }
        self.builder.finish_node();
    }

    /// Bounds stop just below the range operator's binding power (45) so the
    /// `..`/`..=` stays with the refinement node instead of folding into a
    /// `RangeExpr`, and a newline may not cut a bound short the way it does a
    /// contract clause.
    fn parse_refinement_bound(&mut self) {
        let saved = self.stop_at_newline;
        self.stop_at_newline = false;
        self.expression(46, false);
        self.stop_at_newline = saved;
    }

    /// Parses the `[*]` half of a multi-element pointer suffix. `T[*:0]` is
    /// retired and rejected with E0101 while still consuming losslessly.
    fn parse_ptr_bracket_suffix(&mut self) {
        self.expect(SyntaxKind::LBracket);
        self.consume_trivia();
        if self.peek() == SyntaxKind::Star {
            self.bump();
        }
        self.consume_trivia();
        if self.peek() != SyntaxKind::RBracket {
            self.error_here(
                DiagCode::UnexpectedToken,
                "zero-terminated pointer suffix `T[*:0]` is retired; use `distinct struct CStr(u8 ro[*])`",
            );
            while !matches!(self.peek(), SyntaxKind::RBracket | SyntaxKind::Eof) {
                self.bump();
            }
        }
        self.expect(SyntaxKind::RBracket);
    }
}
