//! Lexical scope lookup: finding the local binding or parameter an offset sees.

use kor_base::{FileId, TextSpan};
use kor_hir::{HirBlock, HirExprKind, HirModule, HirStmt, HirStmtKind, TypeRefSummary};
use kor_sema::{Ty, TypedModule};

use crate::features::render::{format_ty, format_type_ref, unit_dims_for_name};
use crate::features::{ModuleView, name_of};
use crate::state::WorkspaceEngine;

#[derive(Clone)]
pub(crate) enum LocalTy {
    Summary(TypeRefSummary),
    Semantic(Ty),
}

#[derive(Clone)]
pub(crate) struct LocalHit {
    pub(crate) ty: LocalTy,
    pub(crate) span: TextSpan,
}

pub(crate) fn find_local(
    engine: &mut WorkspaceEngine,
    id: FileId,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let hir = engine.hir(id)?;
    let typed = engine.typed(id);
    let function = hir
        .functions
        .iter()
        .find(|(_, function)| function.span.start <= offset && offset <= function.span.end)?;
    let function = function.1;
    for param in &function.params {
        if name_of(engine, param.name) == name {
            return Some(LocalHit {
                ty: LocalTy::Summary(param.ty.clone()),
                span: function.span,
            });
        }
    }
    find_local_in_block(engine, &hir, &typed, &function.body, offset, name)
}

fn find_local_in_block(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    block: &HirBlock,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    for statement in &block.stmts {
        let statement = &hir.stmts[*statement];
        if statement.span.start > offset {
            continue;
        }
        match &statement.kind {
            HirStmtKind::Binding {
                name: symbol,
                ty,
                init,
                ..
            } if name_of(engine, *symbol) == name => {
                let ty = ty
                    .clone()
                    .map(LocalTy::Summary)
                    .unwrap_or_else(|| LocalTy::Semantic(typed.expr_ty(*init).clone()));
                return Some(LocalHit {
                    ty,
                    span: statement.span,
                });
            }
            HirStmtKind::GuardConst {
                name: symbol,
                value,
                ..
            } if name_of(engine, *symbol) == name => {
                return Some(LocalHit {
                    ty: LocalTy::Semantic(typed.expr_ty(*value).clone()),
                    span: statement.span,
                });
            }
            HirStmtKind::Hold {
                bindings, value, ..
            } => {
                if let Some(binding) = bindings
                    .iter()
                    .find(|binding| name_of(engine, binding.name) == name)
                {
                    return Some(LocalHit {
                        ty: LocalTy::Semantic(typed.expr_ty(*value).clone()),
                        span: binding.span,
                    });
                }
            }
            _ => {}
        }
        if statement.span.start <= offset
            && offset <= statement.span.end
            && let Some(found) =
                find_local_in_statement(engine, hir, typed, statement, offset, name)
        {
            return Some(found);
        }
    }
    None
}

fn find_local_in_statement(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    statement: &HirStmt,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let mut exprs = Vec::new();
    match &statement.kind {
        HirStmtKind::Binding { init, .. } => exprs.push(*init),
        HirStmtKind::Hold { value, .. } => exprs.push(*value),
        HirStmtKind::Release { .. } => {}
        HirStmtKind::MetaConst { value, .. } => exprs.push(*value),
        HirStmtKind::Return { value } => exprs.extend(*value),
        HirStmtKind::Defer { body, .. } => exprs.push(*body),
        HirStmtKind::Expr { expr } => exprs.push(*expr),
        HirStmtKind::Guard {
            cond, else_block, ..
        } => {
            exprs.push(*cond);
            if let Some(found) = find_local_in_block(engine, hir, typed, else_block, offset, name) {
                return Some(found);
            }
        }
        HirStmtKind::GuardConst {
            value, else_block, ..
        } => {
            exprs.push(*value);
            if let Some(found) = find_local_in_block(engine, hir, typed, else_block, offset, name) {
                return Some(found);
            }
        }
        HirStmtKind::Break { .. } | HirStmtKind::Continue { .. } => {}
    }
    for expr in exprs {
        if let Some(found) = find_local_in_expr(engine, hir, typed, expr, offset, name) {
            return Some(found);
        }
    }
    None
}

fn find_local_in_expr(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    expr: kor_hir::HirExprId,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let expression = &hir.exprs[expr];
    if expression.span.start > offset || offset > expression.span.end {
        return None;
    }
    match &expression.kind {
        HirExprKind::If {
            then_block,
            else_branch,
            ..
        }
        | HirExprKind::IfConst {
            then_block,
            else_branch,
            ..
        } => {
            if let Some(found) = find_local_in_block(engine, hir, typed, then_block, offset, name) {
                return Some(found);
            }
            if let Some(kor_hir::HirElse::Block(block)) = else_branch
                && let Some(found) = find_local_in_block(engine, hir, typed, block, offset, name)
            {
                return Some(found);
            }
        }
        HirExprKind::While { body, .. }
        | HirExprKind::Loop { body }
        | HirExprKind::For { body, .. }
        | HirExprKind::MetaFor { body, .. }
        | HirExprKind::RawBlock(body)
        | HirExprKind::Block(body) => {
            if let Some(found) = find_local_in_block(engine, hir, typed, body, offset, name) {
                return Some(found);
            }
        }
        HirExprKind::Switch { arms, .. } => {
            for arm in arms {
                if let Some(found) = find_local_in_expr(engine, hir, typed, arm.body, offset, name)
                {
                    return Some(found);
                }
            }
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            for child in [*lhs, *rhs] {
                if let Some(found) = find_local_in_expr(engine, hir, typed, child, offset, name) {
                    return Some(found);
                }
            }
        }
        HirExprKind::Unary { operand, .. }
        | HirExprKind::Deref(operand)
        | HirExprKind::Move(operand)
        | HirExprKind::Inout(operand)
        | HirExprKind::Try(operand)
        | HirExprKind::Throw(operand) => {
            return find_local_in_expr(engine, hir, typed, *operand, offset, name);
        }
        _ => {}
    }
    None
}

pub(crate) fn local_ty_string(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    typed: &TypedModule,
    ty: &LocalTy,
) -> String {
    match ty {
        LocalTy::Summary(summary) => {
            let base = format_type_ref(engine, summary);
            if let Some(dims) = unit_dims_for_name(engine, &module.items, &summary.name) {
                format!("{base} ({dims})")
            } else {
                base
            }
        }
        LocalTy::Semantic(ty) => format_ty(engine, module, typed, ty),
    }
}
