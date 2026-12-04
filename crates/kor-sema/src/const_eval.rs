//! Compile-time evaluation for `meta const` declarations and const generics.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{FileId, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{BinaryOp, HirExprId, HirExprKind, HirModule, UnaryOp};

use crate::ty::ConstVal;

/// Evaluation environment: resolved meta consts plus const generic indices.
pub(crate) struct ConstEnv<'a> {
    pub meta: &'a BTreeMap<SymId, ConstVal>,
    pub consts: &'a BTreeMap<SymId, u32>,
}

/// Evaluates a constant expression; runtime values produce E0260.
pub(crate) fn eval_const_expr(
    hir: &HirModule,
    expr: HirExprId,
    env: &ConstEnv<'_>,
) -> Result<ConstVal, DiagCode> {
    let node = hir.exprs.get(expr).ok_or(DiagCode::NonConstantMetaExpr)?;
    match &node.kind {
        HirExprKind::IntLit(value) => Ok(ConstVal::Int(*value)),
        HirExprKind::BoolLit(value) => Ok(ConstVal::Bool(*value)),
        HirExprKind::LocalRef(name) => {
            if let Some(value) = env.meta.get(name) {
                return Ok(value.clone());
            }
            if let Some(index) = env.consts.get(name) {
                return Ok(ConstVal::Param(*index));
            }
            Err(DiagCode::NonConstantMetaExpr)
        }
        HirExprKind::Unary { op, operand } => {
            let value = eval_const_expr(hir, *operand, env)?;
            match (op, value) {
                (UnaryOp::Neg, ConstVal::Int(value)) => value
                    .checked_neg()
                    .map(ConstVal::Int)
                    .ok_or(DiagCode::MetaConstEvalError),
                (UnaryOp::Not, ConstVal::Bool(value)) => Ok(ConstVal::Bool(!value)),
                (UnaryOp::Not, ConstVal::Int(value)) => Ok(ConstVal::Int(!value)),
                (UnaryOp::BitNot, ConstVal::Int(value)) => Ok(ConstVal::Int(!value)),
                _ => Err(DiagCode::NonConstantMetaExpr),
            }
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            let lhs = eval_const_expr(hir, *lhs, env)?;
            let rhs = eval_const_expr(hir, *rhs, env)?;
            eval_binary(*op, lhs, rhs)
        }
        _ => Err(DiagCode::NonConstantMetaExpr),
    }
}

fn eval_binary(op: BinaryOp, lhs: ConstVal, rhs: ConstVal) -> Result<ConstVal, DiagCode> {
    use ConstVal::{Bool, Int};
    match (lhs, rhs) {
        (Int(a), Int(b)) => {
            let value = match op {
                BinaryOp::Add => a.checked_add(b),
                BinaryOp::Sub => a.checked_sub(b),
                BinaryOp::Mul => a.checked_mul(b),
                BinaryOp::Div => a.checked_div(b),
                BinaryOp::Rem => a.checked_rem(b),
                BinaryOp::Eq => return Ok(Bool(a == b)),
                BinaryOp::Ne => return Ok(Bool(a != b)),
                BinaryOp::Lt => return Ok(Bool(a < b)),
                BinaryOp::Le => return Ok(Bool(a <= b)),
                BinaryOp::Gt => return Ok(Bool(a > b)),
                BinaryOp::Ge => return Ok(Bool(a >= b)),
                BinaryOp::BitAnd => Some(a & b),
                BinaryOp::BitOr => Some(a | b),
                BinaryOp::BitXor => Some(a ^ b),
                BinaryOp::Shl | BinaryOp::Shr => {
                    let amount = u32::try_from(b)
                        .ok()
                        .filter(|amount| *amount < 64)
                        .ok_or(DiagCode::UncheckedShiftAmount)?;
                    if op == BinaryOp::Shl {
                        a.checked_shl(amount)
                    } else {
                        a.checked_shr(amount)
                    }
                }
                _ => return Err(DiagCode::NonConstantMetaExpr),
            };
            value.map(ConstVal::Int).ok_or(DiagCode::MetaConstEvalError)
        }
        (Bool(a), Bool(b)) => match op {
            BinaryOp::And => Ok(Bool(a && b)),
            BinaryOp::Or => Ok(Bool(a || b)),
            BinaryOp::Eq => Ok(Bool(a == b)),
            BinaryOp::Ne => Ok(Bool(a != b)),
            _ => Err(DiagCode::NonConstantMetaExpr),
        },
        _ => Err(DiagCode::NonConstantMetaExpr),
    }
}

/// The state threaded through one dependency-ordered meta-const pass.
struct MetaEvalCtx<'a> {
    decls: &'a BTreeMap<SymId, kor_hir::HirMetaConstDecl>,
    hir: &'a HirModule,
    values: &'a mut BTreeMap<SymId, ConstVal>,
    visiting: &'a mut BTreeSet<SymId>,
    interner: &'a kor_base::Interner,
    file: FileId,
    diagnostics: &'a mut DiagnosticBag,
}

/// Evaluates the module-level `meta const` declarations in dependency order.
///
/// Imported values are visible; cycles report E0180, non-constant
/// expressions E0260 and arithmetic failures E0261.
pub(crate) fn collect_meta_consts(
    hir: &HirModule,
    imported: &BTreeMap<SymId, ConstVal>,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    interner: &kor_base::Interner,
) -> BTreeMap<SymId, ConstVal> {
    let mut decls = BTreeMap::new();
    for (_, decl) in hir.meta_consts.iter() {
        decls.insert(decl.name, decl.clone());
    }
    let mut values = imported.clone();
    let mut visiting = BTreeSet::new();
    let names = decls.keys().copied().collect::<Vec<_>>();
    let mut ctx = MetaEvalCtx {
        decls: &decls,
        hir,
        values: &mut values,
        visiting: &mut visiting,
        interner,
        file,
        diagnostics,
    };
    for name in names {
        resolve_meta(&mut ctx, name);
    }
    values
}

fn resolve_meta(ctx: &mut MetaEvalCtx<'_>, name: SymId) -> Option<ConstVal> {
    if let Some(value) = ctx.values.get(&name) {
        return Some(value.clone());
    }
    let decl = ctx.decls.get(&name)?;
    if !ctx.visiting.insert(name) {
        ctx.diagnostics.error(
            DiagCode::CyclicDefinition,
            ctx.file,
            decl.span.start,
            decl.span.end,
            format!(
                "cyclic meta const `{}`",
                ctx.interner.resolve(name, str::to_string)
            ),
        );
        ctx.values.insert(name, ConstVal::Int(0));
        return None;
    }
    let mut referenced = BTreeSet::new();
    collect_refs(ctx.hir, decl.value, &mut referenced);
    for symbol in referenced {
        if ctx.decls.contains_key(&symbol) {
            resolve_meta(ctx, symbol);
        }
    }
    ctx.visiting.remove(&name);
    let env = ConstEnv {
        meta: ctx.values,
        consts: &BTreeMap::new(),
    };
    match eval_const_expr(ctx.hir, decl.value, &env) {
        Ok(ConstVal::Param(_)) => {
            ctx.diagnostics.error(
                DiagCode::NonConstantMetaExpr,
                ctx.file,
                decl.span.start,
                decl.span.end,
                format!(
                    "meta const `{}` depends on a generic parameter",
                    ctx.interner.resolve(name, str::to_string)
                ),
            );
            ctx.values.insert(name, ConstVal::Int(0));
            None
        }
        Ok(value) => {
            ctx.values.insert(name, value.clone());
            Some(value)
        }
        Err(code) => {
            ctx.diagnostics.error(
                code,
                ctx.file,
                decl.span.start,
                decl.span.end,
                format!(
                    "cannot evaluate meta const `{}`",
                    ctx.interner.resolve(name, str::to_string)
                ),
            );
            ctx.values.insert(name, ConstVal::Int(0));
            None
        }
    }
}

fn collect_refs(hir: &HirModule, expr: HirExprId, out: &mut BTreeSet<SymId>) {
    let Some(node) = hir.exprs.get(expr) else {
        return;
    };
    match &node.kind {
        HirExprKind::LocalRef(name) => {
            out.insert(*name);
        }
        HirExprKind::Unary { operand, .. } => collect_refs(hir, *operand, out),
        HirExprKind::Binary { lhs, rhs, .. } => {
            collect_refs(hir, *lhs, out);
            collect_refs(hir, *rhs, out);
        }
        _ => {}
    }
}
