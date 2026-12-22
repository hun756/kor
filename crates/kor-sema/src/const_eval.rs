//! Compile-time evaluation for `meta const` declarations and const generics.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    BinaryOp, HirBlock, HirElse, HirExprId, HirExprKind, HirModule, HirStmtKind, UnaryOp,
};

use crate::ty::ConstVal;

/// Architecture exposed as `Target.arch` during meta evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetArch {
    X86_64,
    Aarch64,
    Wasm32,
}

impl TargetArch {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Wasm32 => "wasm32",
        }
    }
}

/// Byte order exposed as `Target.endian` during meta evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetEndian {
    Little,
    Big,
}

impl TargetEndian {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Little => "little",
            Self::Big => "big",
        }
    }
}

/// Canonical compile target descriptor.
///
/// `KOR_TARGET` keeps its OS/PAL meaning (`windows`/`linux`/`wasm32`);
/// `KOR_TARGET_ARCH` and `KOR_TARGET_ENDIAN` are additive overrides consumed
/// here. When they are absent the descriptor falls back to the host (or to
/// wasm32 when the PAL target says so), so existing invocations are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TargetDesc {
    pub(crate) arch: TargetArch,
    pub(crate) endian: TargetEndian,
}

impl TargetDesc {
    pub(crate) fn host() -> Self {
        let arch = if cfg!(target_arch = "aarch64") {
            TargetArch::Aarch64
        } else if cfg!(target_arch = "wasm32") {
            TargetArch::Wasm32
        } else {
            TargetArch::X86_64
        };
        let endian = if cfg!(target_endian = "big") {
            TargetEndian::Big
        } else {
            TargetEndian::Little
        };
        Self { arch, endian }
    }

    /// Reads the descriptor from the environment at check time.
    pub(crate) fn from_env() -> Self {
        let pal = std::env::var("KOR_TARGET").ok();
        let arch = std::env::var("KOR_TARGET_ARCH").ok();
        let endian = std::env::var("KOR_TARGET_ENDIAN").ok();
        Self::from_names(arch.as_deref(), endian.as_deref(), pal.as_deref())
    }

    /// Resolves a descriptor from optional arch/endian/PAL names.
    ///
    /// Unknown arch names fall back to the host; an explicit endian always
    /// wins over the architecture default (little for every known arch).
    pub(crate) fn from_names(arch: Option<&str>, endian: Option<&str>, pal: Option<&str>) -> Self {
        let host = Self::host();
        let arch = match arch.map(str::trim) {
            Some("aarch64") | Some("arm64") => TargetArch::Aarch64,
            Some("wasm32") => TargetArch::Wasm32,
            Some("x86_64") | Some("x86-64") | Some("amd64") => TargetArch::X86_64,
            _ => match pal.map(str::trim) {
                Some("wasm32") => TargetArch::Wasm32,
                _ => host.arch,
            },
        };
        let endian = match endian.map(str::trim) {
            Some("big") | Some("be") => TargetEndian::Big,
            Some("little") | Some("le") => TargetEndian::Little,
            _ => match arch {
                TargetArch::X86_64 | TargetArch::Aarch64 | TargetArch::Wasm32 => {
                    TargetEndian::Little
                }
            },
        };
        Self { arch, endian }
    }
}

/// Evaluation environment: resolved meta consts, const generic indices,
/// the string interner and the active target descriptor.
pub(crate) struct ConstEnv<'a> {
    pub meta: &'a BTreeMap<SymId, ConstVal>,
    pub consts: &'a BTreeMap<SymId, u32>,
    pub interner: &'a Interner,
    pub target: TargetDesc,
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
        // Enum-like tags (`.x86_64`, `.little`, `.Relaxed`, ...) are opaque
        // compile-time symbols; only equality is meaningful on them.
        HirExprKind::DotVariant(name) => Ok(ConstVal::Symbol(*name)),
        HirExprKind::FieldAccess { base, field } => eval_target_field(hir, *base, *field, env),
        HirExprKind::IfMeta {
            cond,
            then_block,
            else_branch,
        } => match eval_const_expr(hir, *cond, env)? {
            ConstVal::Bool(true) => eval_block_value(hir, then_block, env),
            ConstVal::Bool(false) => match else_branch {
                Some(HirElse::Block(block)) => eval_block_value(hir, block, env),
                Some(HirElse::If(expr)) => eval_const_expr(hir, *expr, env),
                None => Err(DiagCode::NonConstantMetaExpr),
            },
            _ => Err(DiagCode::MetaConstEvalError),
        },
        _ => Err(DiagCode::NonConstantMetaExpr),
    }
}

/// Resolves `Target.arch` / `Target.endian` to the configured descriptor.
fn eval_target_field(
    hir: &HirModule,
    base: HirExprId,
    field: SymId,
    env: &ConstEnv<'_>,
) -> Result<ConstVal, DiagCode> {
    let Some(base) = hir.exprs.get(base) else {
        return Err(DiagCode::NonConstantMetaExpr);
    };
    let HirExprKind::LocalRef(target) = &base.kind else {
        return Err(DiagCode::NonConstantMetaExpr);
    };
    if env.interner.resolve(*target, str::to_string) != "Target" {
        return Err(DiagCode::NonConstantMetaExpr);
    }
    let value = match env.interner.resolve(field, str::to_string).as_str() {
        "arch" => env.target.arch.name(),
        "endian" => env.target.endian.name(),
        _ => return Err(DiagCode::NonConstantMetaExpr),
    };
    Ok(ConstVal::Symbol(env.interner.intern(value)))
}

/// The value of a meta branch block: a single trailing expression.
fn eval_block_value(
    hir: &HirModule,
    block: &HirBlock,
    env: &ConstEnv<'_>,
) -> Result<ConstVal, DiagCode> {
    let mut stmts = block.stmts.iter();
    let Some(last) = stmts.next_back() else {
        return Err(DiagCode::NonConstantMetaExpr);
    };
    if stmts.next().is_some() {
        return Err(DiagCode::NonConstantMetaExpr);
    }
    let Some(stmt) = hir.stmts.get(*last) else {
        return Err(DiagCode::NonConstantMetaExpr);
    };
    match &stmt.kind {
        HirStmtKind::Expr { expr } => eval_const_expr(hir, *expr, env),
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
                    // `ConstVal::Int` is an `i128`, so a shift is well-defined
                    // up to 127 bits even though every narrower integer type
                    // is range-checked separately at its use site.
                    let amount = u32::try_from(b)
                        .ok()
                        .filter(|amount| *amount < 128)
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
        (ConstVal::Symbol(a), ConstVal::Symbol(b)) => match op {
            BinaryOp::Eq => Ok(Bool(a == b)),
            BinaryOp::Ne => Ok(Bool(a != b)),
            _ => Err(DiagCode::NonConstantMetaExpr),
        },
        _ => Err(DiagCode::NonConstantMetaExpr),
    }
}

/// Evaluates a portable `where` condition against concrete generic arguments.
///
/// Returns `None` when a parameter is still symbolic (an unresolved generic),
/// which callers treat as "cannot decide" rather than a failure.
pub(crate) fn eval_where(
    expr: &kor_hir::WhereExpr,
    args: &[crate::ty::GenericArgVal],
) -> Option<ConstVal> {
    use kor_hir::{WhereBinaryOp, WhereExpr, WhereUnaryOp};
    match expr {
        WhereExpr::Int(value) => Some(ConstVal::Int(*value)),
        WhereExpr::Bool(value) => Some(ConstVal::Bool(*value)),
        WhereExpr::Param(index) => match args.get(*index as usize) {
            Some(crate::ty::GenericArgVal::Const(ConstVal::Int(value))) => {
                Some(ConstVal::Int(*value))
            }
            _ => None,
        },
        WhereExpr::Unary { op, operand } => {
            let value = eval_where(operand, args)?;
            match (op, value) {
                (WhereUnaryOp::Neg, ConstVal::Int(value)) => value.checked_neg().map(ConstVal::Int),
                (WhereUnaryOp::Not, ConstVal::Bool(value)) => Some(ConstVal::Bool(!value)),
                (WhereUnaryOp::Not | WhereUnaryOp::BitNot, ConstVal::Int(value)) => {
                    Some(ConstVal::Int(!value))
                }
                _ => None,
            }
        }
        WhereExpr::Binary { op, lhs, rhs } => {
            let lhs = eval_where(lhs, args)?;
            let rhs = eval_where(rhs, args)?;
            let op = match op {
                WhereBinaryOp::Add => BinaryOp::Add,
                WhereBinaryOp::Sub => BinaryOp::Sub,
                WhereBinaryOp::Mul => BinaryOp::Mul,
                WhereBinaryOp::Div => BinaryOp::Div,
                WhereBinaryOp::Rem => BinaryOp::Rem,
                WhereBinaryOp::Eq => BinaryOp::Eq,
                WhereBinaryOp::Ne => BinaryOp::Ne,
                WhereBinaryOp::Lt => BinaryOp::Lt,
                WhereBinaryOp::Le => BinaryOp::Le,
                WhereBinaryOp::Gt => BinaryOp::Gt,
                WhereBinaryOp::Ge => BinaryOp::Ge,
                WhereBinaryOp::BitAnd => BinaryOp::BitAnd,
                WhereBinaryOp::BitOr => BinaryOp::BitOr,
                WhereBinaryOp::BitXor => BinaryOp::BitXor,
                WhereBinaryOp::Shl => BinaryOp::Shl,
                WhereBinaryOp::Shr => BinaryOp::Shr,
                WhereBinaryOp::And => BinaryOp::And,
                WhereBinaryOp::Or => BinaryOp::Or,
            };
            eval_binary(op, lhs, rhs).ok()
        }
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
        interner: ctx.interner,
        target: TargetDesc::from_env(),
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
        HirExprKind::IfMeta {
            cond,
            then_block,
            else_branch,
        } => {
            collect_refs(hir, *cond, out);
            collect_block_refs(hir, then_block, out);
            match else_branch {
                Some(HirElse::Block(block)) => collect_block_refs(hir, block, out),
                Some(HirElse::If(expr)) => collect_refs(hir, *expr, out),
                None => {}
            }
        }
        _ => {}
    }
}

fn collect_block_refs(hir: &HirModule, block: &HirBlock, out: &mut BTreeSet<SymId>) {
    for stmt in &block.stmts {
        let Some(stmt) = hir.stmts.get(*stmt) else {
            continue;
        };
        if let HirStmtKind::Expr { expr } = stmt.kind {
            collect_refs(hir, expr, out);
        }
    }
}
