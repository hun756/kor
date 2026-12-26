//! Block and statement lowering: bindings, meta consts, control transfers,
//! guards and defer rows.

use kor_base::TextSpan;
use kor_syntax::{AstNode, KorNode, SyntaxKind, ast};

use crate::hir::{
    DeferKind, HirBlock, HirStmt, HirStmtId, HirStmtKind, HoldBinding, HoldBindingMode,
};

use super::{HirLowerer, span_of};

fn direct_tokens(node: &KorNode) -> Vec<kor_syntax::KorToken> {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| !token.kind().is_trivia())
        .collect()
}

impl HirLowerer<'_> {
    pub(super) fn lower_block(&mut self, block: &ast::Block) -> HirBlock {
        let span = span_of(block.syntax());
        let stmts = block
            .stmts()
            .filter_map(|stmt| self.lower_stmt(&stmt))
            .collect();
        HirBlock { span, stmts }
    }

    fn lower_stmt(&mut self, stmt: &ast::Stmt) -> Option<HirStmtId> {
        if let Some(assert) = stmt.meta_assert_decl() {
            let lowered = self.lower_meta_assert_decl(&assert);
            self.module.meta_asserts.push(lowered);
            return None;
        }
        let span = span_of(stmt.syntax());
        let kind = if let Some(binding) = stmt.let_stmt() {
            if is_contextual_keyword(binding.syntax(), "hold") {
                self.lower_hold(binding.syntax(), span)
            } else {
                HirStmtKind::Binding {
                    is_mut: true,
                    name: self.name_of(binding.name()),
                    ty: binding.ty().as_ref().map(|ty| self.type_ref(Some(ty))),
                    init: self.expr_or_missing(binding.value(), span),
                }
            }
        } else if let Some(binding) = stmt.const_stmt() {
            HirStmtKind::Binding {
                is_mut: false,
                name: self.name_of(binding.name()),
                ty: binding.ty().as_ref().map(|ty| self.type_ref(Some(ty))),
                init: self.expr_or_missing(binding.value(), span),
            }
        } else if let Some(meta) = stmt.meta_const_decl() {
            HirStmtKind::MetaConst {
                name: self.name_of(meta.name()),
                ty: self.type_ref(meta.ty().as_ref()),
                value: self.expr_or_missing(meta.value(), span),
            }
        } else if let Some(return_stmt) = stmt.return_stmt() {
            HirStmtKind::Return {
                value: return_stmt
                    .value()
                    .map(|expression| self.lower_expr(&expression)),
            }
        } else if let Some(guard) = stmt.guard_stmt() {
            self.lower_guard(&guard, span)
        } else if stmt.break_stmt().is_some() {
            HirStmtKind::Break { span }
        } else if stmt.continue_stmt().is_some() {
            HirStmtKind::Continue { span }
        } else if let Some(defer) = stmt.defer_stmt() {
            let defer_kind = match defer.kind().map(|token| token.kind()) {
                Some(SyntaxKind::Errdefer) => DeferKind::Errdefer,
                _ => DeferKind::Defer,
            };
            HirStmtKind::Defer {
                kind: defer_kind,
                body: self.expr_or_missing(defer.body(), span),
                span,
            }
        } else {
            let expr_stmt = stmt.expr_stmt()?;
            if is_contextual_keyword(expr_stmt.syntax(), "release") {
                let tokens = direct_tokens(expr_stmt.syntax());
                let names = tokens
                    .iter()
                    .skip(1)
                    .filter(|token| token.kind() == SyntaxKind::Ident)
                    .map(|token| self.interner.intern(token.text()))
                    .collect();
                HirStmtKind::Release { names, span }
            } else {
                HirStmtKind::Expr {
                    expr: self.expr_or_missing(expr_stmt.expr(), span),
                }
            }
        };
        Some(self.module.stmts.alloc(HirStmt { span, kind }))
    }

    /// Lowers `hold (in|inout|move)? name = expr` and tuple-pattern variants
    /// from the direct tokens of the `LetStmt` envelope.
    fn lower_hold(&mut self, node: &KorNode, span: TextSpan) -> HirStmtKind {
        let tokens = direct_tokens(node);
        let mut bindings = Vec::new();
        let mut mode = HoldBindingMode::In;
        let mut value = None;
        for (index, token) in tokens.iter().enumerate() {
            if index == 0 {
                continue; // contextual `hold`
            }
            match token.kind() {
                SyntaxKind::In => mode = HoldBindingMode::In,
                SyntaxKind::Inout => mode = HoldBindingMode::Inout,
                SyntaxKind::Move => mode = HoldBindingMode::Move,
                SyntaxKind::Ident => {
                    bindings.push(HoldBinding {
                        name: self.interner.intern(token.text()),
                        mode,
                        span: span_of_token(token),
                    });
                    mode = HoldBindingMode::In;
                }
                SyntaxKind::Eq => {
                    value = node.children().find_map(ast::Expr::cast);
                    break;
                }
                _ => {}
            }
        }
        HirStmtKind::Hold {
            bindings,
            value: self.expr_or_missing(value, span),
            span,
        }
    }

    /// A `guard` statement is either a compile-time const binding or a plain
    /// condition; both carry an optional `else` block.
    fn lower_guard(&mut self, guard: &ast::GuardStmt, span: TextSpan) -> HirStmtKind {
        if let Some(binding) = guard.if_const_binding() {
            return HirStmtKind::GuardConst {
                name: self.name_of(binding.name()),
                value: self.expr_or_missing(binding.value(), span),
                else_block: self.block_or_empty(guard.else_block(), span),
                span,
            };
        }
        HirStmtKind::Guard {
            cond: self.expr_or_missing(guard.cond(), span),
            else_block: self.block_or_empty(guard.else_block(), span),
            span,
        }
    }
}

fn is_contextual_keyword(node: &KorNode, word: &str) -> bool {
    direct_tokens(node)
        .first()
        .is_some_and(|token| token.kind() == SyntaxKind::Ident && token.text() == word)
}

fn span_of_token(token: &kor_syntax::KorToken) -> TextSpan {
    let range = token.text_range();
    TextSpan::new(u32::from(range.start()), u32::from(range.end()))
}
