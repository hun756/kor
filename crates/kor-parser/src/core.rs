//! Source-file driver: the top-level item loop and item dispatch.

use kor_syntax::SyntaxKind;

use crate::Parser;

impl Parser<'_> {
    pub(super) fn source_file(&mut self) {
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
            | SyntaxKind::Distinct
            | SyntaxKind::Interface
            | SyntaxKind::Enum => {
                self.type_decl();
            }
            SyntaxKind::Type => self.type_alias_decl(),
            SyntaxKind::Sealed if self.at_sealed_interface(0) => self.type_decl(),
            SyntaxKind::Ident if self.at_union_decl(0) => self.union_decl(),
            SyntaxKind::Ident if self.at_realm_decl(0) => self.realm_decl(),
            SyntaxKind::Ident if self.at_realm_ceiling(0) => self.function_decl(),
            SyntaxKind::Raw if self.peek_significant(1) == Some(SyntaxKind::Extern) => {
                self.extern_decl();
            }
            SyntaxKind::Static if self.at_static_mut_decl(0) => self.static_decl(),
            SyntaxKind::Func
            | SyntaxKind::In
            | SyntaxKind::Inout
            | SyntaxKind::Move
            | SyntaxKind::Raw
            | SyntaxKind::Static => self.function_decl(),
            SyntaxKind::Ident
                if self.current().text == "pure"
                    && self.peek_significant(1) == Some(SyntaxKind::Func) =>
            {
                self.function_decl();
            }
            SyntaxKind::Unit | SyntaxKind::Affine => self.attributed_item(),
            SyntaxKind::Export | SyntaxKind::Internal | SyntaxKind::Private => {
                if self.peek_significant(1) == Some(SyntaxKind::Raw)
                    && self.peek_significant(2) == Some(SyntaxKind::Extern)
                {
                    self.extern_decl();
                } else if self.at_static_mut_decl(1) {
                    self.static_decl();
                } else if self.peek_significant(1) == Some(SyntaxKind::Type) {
                    self.type_alias_decl();
                } else if self.at_realm_decl(1) {
                    self.attributed_item();
                } else if self.at_realm_ceiling(1) {
                    self.function_decl();
                } else if self.at_union_decl(1)
                    || self.at_sealed_interface(1)
                    || self.peek_significant(1).is_some_and(|kind| {
                        matches!(
                            kind,
                            SyntaxKind::Struct
                                | SyntaxKind::Class
                                | SyntaxKind::Linear
                                | SyntaxKind::Pinned
                                | SyntaxKind::Interface
                                | SyntaxKind::Enum
                                | SyntaxKind::Unit
                                | SyntaxKind::Affine
                                | SyntaxKind::Meta
                                | SyntaxKind::Distinct
                        )
                    })
                {
                    self.attributed_item();
                } else {
                    self.function_decl();
                }
            }
            SyntaxKind::Let => self.let_or_const(SyntaxKind::LetStmt),
            SyntaxKind::Const => self.let_or_const(SyntaxKind::ConstStmt),
            SyntaxKind::Meta if self.at_meta_assert(0) => self.meta_assert_decl(),
            SyntaxKind::Meta if self.at_meta_type_alias(0) => self.type_alias_decl(),
            SyntaxKind::Meta => self.meta_const_decl(),
            _ => self.expression_statement(),
        }
    }
}
