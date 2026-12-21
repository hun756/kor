//! Block and statement lowering: bindings, meta consts, control transfers,
//! guards and defer rows.

use kor_base::TextSpan;
use kor_syntax::{AstNode, SyntaxKind, ast};

use crate::hir::{DeferKind, HirBlock, HirStmt, HirStmtId, HirStmtKind};

use super::{HirLowerer, span_of};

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
            HirStmtKind::Binding {
                is_mut: true,
                name: self.name_of(binding.name()),
                ty: binding.ty().as_ref().map(|ty| self.type_ref(Some(ty))),
                init: self.expr_or_missing(binding.value(), span),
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
            HirStmtKind::Expr {
                expr: self.expr_or_missing(expr_stmt.expr(), span),
            }
        };
        Some(self.module.stmts.alloc(HirStmt { span, kind }))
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
