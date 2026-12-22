//! v0.2.4 form checks: sealed interfaces, `@intrinsic` attributes, range
//! refinements, `meta assert` and `where` constraints.

use std::collections::BTreeMap;

use kor_base::TextSpan;
use kor_diag::DiagCode;

use crate::Checker;
use crate::const_eval::{ConstEnv, eval_const_expr};
use crate::ty::{ConstVal, FunctionInfo, GenericArgVal, GenericParamInfo, RefinementBounds, Ty};

/// Names accepted by `@intrinsic(...)`.
///
/// Stage-0 knows the builtin calls dispatched in `call.rs` (`sizeOf`,
/// `alignOf`, `ptr*`), the legacy core intrinsics of `kor1/core/intrinsics.kr`
/// and the atomic/thread/string names required by the v0.2.4 target blueprint
/// (WP1). A name outside this set is `E0622`.
const KNOWN_INTRINSICS: &[&str] = &[
    // Builtin calls handled by `check_intrinsic_call` / the Q5 lowerer.
    "sizeOf",
    "alignOf",
    "ptrNull",
    "ptrIsNull",
    "ptrCast",
    "ptrAdd",
    "ptrSlice",
    "ptrRead",
    "ptrWrite",
    // Legacy core intrinsics.
    "memCopy",
    "memMove",
    "memSet",
    "trap",
    "wasmMemoryGrow",
    "wasmMemorySize",
    // v0.2.4 atomic / thread / string intrinsic names.
    "atomic.fence",
    "atomic.compiler_fence",
    "cpu.spin_hint",
    "atomic.load",
    "atomic.store",
    "atomic.swap",
    "atomic.cas_strong",
    "atomic.cas_weak",
    "atomic.fetch_add",
    "atomic.fetch_sub",
    "atomic.fetch_and",
    "atomic.fetch_or",
    "atomic.fetch_xor",
    "atomic.fetch_nand",
    "atomic.fetch_min",
    "atomic.fetch_max",
    "atomic.ptr_load",
    "atomic.ptr_store",
    "atomic.ptr_swap",
    "atomic.ptr_cas_strong",
    "atomic.ptr_cas_weak",
    "thread.spawn",
    "str.from_utf8_unchecked",
];

/// Constant range bounds of a type reference, following a refined alias when
/// the reference itself carries none. Bounds that cannot be evaluated in this
/// scope are dropped rather than guessed.
pub(crate) fn bounds_of_ref(
    hir: &kor_hir::HirModule,
    ty: &kor_hir::TypeRefSummary,
    meta: &BTreeMap<kor_base::SymId, ConstVal>,
    consts: &BTreeMap<kor_base::SymId, u32>,
    interner: &kor_base::Interner,
    target: crate::const_eval::TargetDesc,
    alias_refinements: &BTreeMap<kor_base::SymId, kor_hir::TypeRefinementSummary>,
) -> Option<RefinementBounds> {
    let refinement = ty
        .refinement
        .as_ref()
        .or_else(|| alias_refinements.get(&interner.intern(ty.name.trim())))?;
    let env = ConstEnv {
        meta,
        consts,
        interner,
        target,
    };
    let bound = |expr: Option<kor_hir::HirExprId>| {
        expr.and_then(|expr| match eval_const_expr(hir, expr, &env) {
            Ok(ConstVal::Int(value)) => Some(value),
            _ => None,
        })
    };
    let bounds = RefinementBounds {
        lo: bound(refinement.lo),
        hi: bound(refinement.hi),
        inclusive: refinement.inclusive,
    };
    (!bounds.is_empty()).then_some(bounds)
}

/// Reduces a `where` condition to its portable form: meta constants are
/// inlined and const-generic parameters become indices. Returns `None` for
/// anything outside the subset (symbols, calls, field access, ...).
pub(crate) fn portable_where(
    hir: &kor_hir::HirModule,
    cond: kor_hir::HirExprId,
    generic_params: &[GenericParamInfo],
    meta: &BTreeMap<kor_base::SymId, ConstVal>,
) -> Option<kor_hir::WhereExpr> {
    let params = generic_params
        .iter()
        .enumerate()
        .filter_map(|(index, param)| match param {
            GenericParamInfo::MetaConst { name, .. } => {
                u32::try_from(index).ok().map(|index| (*name, index))
            }
            GenericParamInfo::Type { .. } => None,
        })
        .collect::<BTreeMap<_, _>>();
    portable_where_expr(hir, cond, &params, meta)
}

fn portable_where_expr(
    hir: &kor_hir::HirModule,
    expr: kor_hir::HirExprId,
    params: &BTreeMap<kor_base::SymId, u32>,
    meta: &BTreeMap<kor_base::SymId, ConstVal>,
) -> Option<kor_hir::WhereExpr> {
    use kor_hir::{BinaryOp, HirExprKind, UnaryOp, WhereBinaryOp, WhereExpr, WhereUnaryOp};
    let node = hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::IntLit(value) => Some(WhereExpr::Int(*value)),
        HirExprKind::BoolLit(value) => Some(WhereExpr::Bool(*value)),
        HirExprKind::LocalRef(name) => match params.get(name) {
            Some(index) => Some(WhereExpr::Param(*index)),
            None => match meta.get(name) {
                Some(ConstVal::Int(value)) => Some(WhereExpr::Int(*value)),
                Some(ConstVal::Bool(value)) => Some(WhereExpr::Bool(*value)),
                _ => None,
            },
        },
        HirExprKind::Unary { op, operand } => {
            let op = match op {
                UnaryOp::Neg => WhereUnaryOp::Neg,
                UnaryOp::Not => WhereUnaryOp::Not,
                UnaryOp::BitNot => WhereUnaryOp::BitNot,
            };
            Some(WhereExpr::Unary {
                op,
                operand: Box::new(portable_where_expr(hir, *operand, params, meta)?),
            })
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            let op = match op {
                BinaryOp::Add => WhereBinaryOp::Add,
                BinaryOp::Sub => WhereBinaryOp::Sub,
                BinaryOp::Mul => WhereBinaryOp::Mul,
                BinaryOp::Div => WhereBinaryOp::Div,
                BinaryOp::Rem => WhereBinaryOp::Rem,
                BinaryOp::Eq => WhereBinaryOp::Eq,
                BinaryOp::Ne => WhereBinaryOp::Ne,
                BinaryOp::Lt => WhereBinaryOp::Lt,
                BinaryOp::Le => WhereBinaryOp::Le,
                BinaryOp::Gt => WhereBinaryOp::Gt,
                BinaryOp::Ge => WhereBinaryOp::Ge,
                BinaryOp::BitAnd => WhereBinaryOp::BitAnd,
                BinaryOp::BitOr => WhereBinaryOp::BitOr,
                BinaryOp::BitXor => WhereBinaryOp::BitXor,
                BinaryOp::Shl => WhereBinaryOp::Shl,
                BinaryOp::Shr => WhereBinaryOp::Shr,
                BinaryOp::And => WhereBinaryOp::And,
                BinaryOp::Or => WhereBinaryOp::Or,
                _ => return None,
            };
            Some(WhereExpr::Binary {
                op,
                lhs: Box::new(portable_where_expr(hir, *lhs, params, meta)?),
                rhs: Box::new(portable_where_expr(hir, *rhs, params, meta)?),
            })
        }
        _ => None,
    }
}

impl Checker<'_> {
    /// Validates `@intrinsic` attributes and rejects bodyless functions that
    /// lack one. Emits `E0622`.
    pub(crate) fn check_intrinsic_attrs(&mut self) {
        let attrs = self.hir.intrinsic_attrs.clone();
        let mut pending = Vec::new();
        for attr in attrs {
            if !attr.present {
                pending.push((
                    attr.span,
                    "bodyless function requires an @intrinsic attribute".to_string(),
                ));
                continue;
            }
            if !attr.target_is_func {
                pending.push((
                    attr.span,
                    "@intrinsic is only valid on functions and methods".to_string(),
                ));
                continue;
            }
            match attr.name {
                None => pending.push((
                    attr.span,
                    "@intrinsic requires exactly one non-empty string literal".to_string(),
                )),
                Some(name) => {
                    let name = self.resolve(name);
                    if !KNOWN_INTRINSICS.contains(&name.as_str()) {
                        pending.push((attr.span, format!("unknown intrinsic `{name}`")));
                    }
                }
            }
        }
        for (span, message) in pending {
            self.error(DiagCode::InvalidIntrinsic, span, message);
        }
    }

    /// Checks constant range-refinement bounds. Emits `E0265` for inverted
    /// bounds, non-integer bounds and bounds outside the base type's range.
    pub(crate) fn check_refinements(&mut self) {
        let refinements = self.hir.refinements.clone();
        let mut pending = Vec::new();
        {
            let env = ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
                interner: self.interner,
                target: self.target,
            };
            let hir = self.hir;
            for refinement in refinements {
                let base_name = self.interner.resolve(refinement.base, str::to_string);
                let base = crate::layout::primitive_type(&base_name);
                let bound = |expr: Option<kor_hir::HirExprId>| match expr {
                    None => Ok(None),
                    Some(expr) => match eval_const_expr(hir, expr, &env) {
                        Ok(ConstVal::Int(value)) => Ok(Some(value)),
                        Ok(_) => Err("refinement bound must be an integer"),
                        // Only constant/literal bounds can be checked here.
                        Err(_) => Ok(None),
                    },
                };
                let lo = bound(refinement.lo);
                let hi = bound(refinement.hi);
                for outcome in [lo, hi] {
                    if let Err(message) = outcome {
                        pending.push((
                            refinement.span,
                            DiagCode::RefinementRangeViolation,
                            message.to_string(),
                        ));
                    }
                }
                let lo = lo.unwrap_or(None);
                let hi = hi.unwrap_or(None);
                if let (Some(lo), Some(hi)) = (lo, hi) {
                    if lo > hi {
                        pending.push((
                            refinement.span,
                            DiagCode::RefinementRangeViolation,
                            format!("inverted refinement range `{lo}..{hi}`"),
                        ));
                    } else if !refinement.inclusive && lo == hi {
                        pending.push((
                            refinement.span,
                            DiagCode::RefinementRangeViolation,
                            format!("empty refinement range `{lo}..{hi}`"),
                        ));
                    }
                }
                if let Some((min, max)) = base.and_then(|ty| ty.int_range()) {
                    // An exclusive upper bound may be one past the maximum.
                    let hi_limit = if refinement.inclusive { max } else { max + 1 };
                    if let Some(lo) = lo {
                        if lo < min {
                            pending.push((
                                refinement.span,
                                DiagCode::RefinementRangeViolation,
                                format!(
                                    "refinement lower bound {lo} is below `{base_name}` minimum {min}"
                                ),
                            ));
                        } else if lo > max {
                            pending.push((
                                refinement.span,
                                DiagCode::RefinementRangeViolation,
                                format!(
                                    "refinement lower bound {lo} is above `{base_name}` maximum {max}"
                                ),
                            ));
                        }
                    }
                    if let Some(hi) = hi {
                        if hi < min {
                            pending.push((
                                refinement.span,
                                DiagCode::RefinementRangeViolation,
                                format!(
                                    "refinement upper bound {hi} is below `{base_name}` minimum {min}"
                                ),
                            ));
                        } else if hi > hi_limit {
                            pending.push((
                                refinement.span,
                                DiagCode::RefinementRangeViolation,
                                format!(
                                    "refinement upper bound {hi} is above `{base_name}` maximum {max}"
                                ),
                            ));
                        }
                    }
                }
            }
        }
        for (span, code, message) in pending {
            self.error(code, span, message);
        }
    }

    /// Enforces the sealed-interface rule for `union` conformances, which do
    /// not flow through the item-tree type list. Emits `E0281`.
    pub(crate) fn check_union_conformances(&mut self) {
        let unions = self
            .hir
            .unions
            .iter()
            .map(|(_, decl)| (decl.name, decl.conforms_to.clone(), decl.span))
            .collect::<Vec<_>>();
        let mut pending = Vec::new();
        for (name, conforms, span) in unions {
            for bound in conforms.iter().flatten() {
                if let Some(interface) = self.interfaces.get(bound)
                    && interface.is_sealed
                    && interface.is_external
                {
                    pending.push((name, *bound, span));
                }
            }
        }
        for (name, bound, span) in pending {
            self.error(
                DiagCode::SealedInterfaceViolation,
                span,
                format!(
                    "type `{}` cannot conform to sealed interface `{}` outside its defining module",
                    self.resolve(name),
                    self.resolve(bound)
                ),
            );
        }
    }

    /// Constant range bounds of a type reference, following a refined alias
    /// (`nanos: SubsecNanos`) when the reference itself carries none.
    ///
    /// Bounds that are not decidable in the current scope (generic parameters,
    /// unresolved meta consts) are dropped rather than guessed.
    pub(crate) fn refinement_of(&self, ty: &kor_hir::TypeRefSummary) -> Option<RefinementBounds> {
        bounds_of_ref(
            self.hir,
            ty,
            &self.meta_values,
            &self.const_params,
            self.interner,
            self.target,
            &self.alias_refinements,
        )
    }

    /// Reports `E0265` when a constant expression provably violates `bounds`.
    ///
    /// Non-constant values are skipped: only provable violations report.
    pub(crate) fn check_refined_bounds(
        &mut self,
        bounds: Option<&RefinementBounds>,
        ty_name: &str,
        value: kor_hir::HirExprId,
        span: TextSpan,
    ) {
        let Some(bounds) = bounds else {
            return;
        };
        let value = {
            let env = ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
                interner: self.interner,
                target: self.target,
            };
            match eval_const_expr(self.hir, value, &env) {
                Ok(ConstVal::Int(value)) => value,
                _ => return,
            }
        };
        if bounds.violates(value) {
            self.error(
                DiagCode::RefinementRangeViolation,
                span,
                format!("value {value} is outside refinement range `{ty_name}`"),
            );
        }
    }

    /// Rejects a constant value outside an annotated `T in lo..=hi` range.
    pub(crate) fn check_refined_value(
        &mut self,
        ty: &kor_hir::TypeRefSummary,
        value: kor_hir::HirExprId,
        span: TextSpan,
    ) {
        let bounds = self.refinement_of(ty);
        self.check_refined_bounds(bounds.as_ref(), &ty.name, value, span);
    }

    /// Checks a refined struct field or call argument where only the resolved
    /// [`Ty`] is available, not the original type reference.
    pub(crate) fn check_refined_use(
        &mut self,
        bounds: Option<&RefinementBounds>,
        ty: &Ty,
        value: kor_hir::HirExprId,
        span: TextSpan,
    ) {
        self.check_refined_bounds(bounds, ty.name(), value, span);
    }

    /// Rejects `meta const` integer values that do not fit their declared
    /// primitive type: the evaluator computes in `i128`, the declaration is
    /// the only place that narrows it back.
    pub(crate) fn check_meta_const_ranges(&mut self) {
        let decls = self
            .hir
            .meta_consts
            .iter()
            .map(|(_, decl)| (decl.ty.clone(), decl.value, decl.span))
            .collect::<Vec<_>>();
        let mut pending = Vec::new();
        for (ty, value, span) in decls {
            let Some(base) = crate::layout::primitive_type(ty.name.trim()) else {
                continue;
            };
            let Some((min, max)) = base.int_range() else {
                continue;
            };
            let value = {
                let env = ConstEnv {
                    meta: &self.meta_values,
                    consts: &self.const_params,
                    interner: self.interner,
                    target: self.target,
                };
                match eval_const_expr(self.hir, value, &env) {
                    Ok(ConstVal::Int(value)) => value,
                    _ => continue,
                }
            };
            if value < min || value > max {
                pending.push((
                    span,
                    format!("value {value} does not fit `{}`", ty.name.trim()),
                ));
            }
        }
        for (span, message) in pending {
            self.error(DiagCode::MetaConstEvalError, span, message);
        }
    }

    /// Checks refined values on module-level `meta const` declarations.
    pub(crate) fn check_refinement_values(&mut self) {
        let decls = self
            .hir
            .meta_consts
            .iter()
            .map(|(_, decl)| (decl.ty.clone(), decl.value, decl.span))
            .collect::<Vec<_>>();
        for (ty, value, span) in decls {
            self.check_refined_value(&ty, value, span);
        }
    }

    /// Evaluates `meta assert(cond)` with the existing const evaluator.
    pub(crate) fn check_meta_asserts(&mut self) {
        let asserts = self.hir.meta_asserts.clone();
        let mut pending = Vec::new();
        {
            let env = ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
                interner: self.interner,
                target: self.target,
            };
            let hir = self.hir;
            for assertion in asserts {
                match eval_const_expr(hir, assertion.cond, &env) {
                    Ok(ConstVal::Bool(true)) => {}
                    Ok(ConstVal::Bool(false)) => pending.push((
                        assertion.span,
                        DiagCode::MetaConstEvalError,
                        "meta assertion failed".to_string(),
                    )),
                    Ok(_) => pending.push((
                        assertion.span,
                        DiagCode::MetaConstEvalError,
                        "meta assertion condition is not a boolean".to_string(),
                    )),
                    // Unresolved generic or local bindings cannot be decided
                    // in module scope; defer instead of misreporting E0260.
                    Err(_) => {}
                }
            }
        }
        for (span, code, message) in pending {
            self.error(code, span, message);
        }
    }

    /// Checks `where` clauses that are constant at declaration time. Clauses
    /// depending on generic parameters are deferred to instantiation.
    pub(crate) fn check_where_decls(&mut self) {
        let clauses = self.hir.where_clauses.clone();
        let mut pending = Vec::new();
        {
            let env = ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
                interner: self.interner,
                target: self.target,
            };
            let hir = self.hir;
            for clause in clauses {
                match eval_const_expr(hir, clause.cond, &env) {
                    Ok(ConstVal::Bool(true)) => {}
                    Ok(ConstVal::Bool(false)) => pending.push((
                        clause.span,
                        DiagCode::UnsatisfiedWhereConstraint,
                        "where constraint is false".to_string(),
                    )),
                    Ok(_) => pending.push((
                        clause.span,
                        DiagCode::UnsatisfiedWhereConstraint,
                        "where constraint is not a boolean".to_string(),
                    )),
                    Err(_) => {}
                }
            }
        }
        for (span, code, message) in pending {
            self.error(code, span, message);
        }
    }

    /// Re-evaluates `where` clauses with the concrete arguments of a call.
    /// Emits `E0623` when a clause is provably false.
    pub(crate) fn check_where_conds(
        &mut self,
        info: &FunctionInfo,
        concrete: &[GenericArgVal],
        span: TextSpan,
    ) {
        if info.where_conds.is_empty() && info.portable_where.is_empty() {
            return;
        }
        let mut meta = BTreeMap::new();
        for (param, arg) in info.generic_params.iter().zip(concrete) {
            if let (
                GenericParamInfo::MetaConst { name, .. },
                GenericArgVal::Const(ConstVal::Int(value)),
            ) = (param, arg)
            {
                meta.insert(*name, ConstVal::Int(*value));
            }
        }
        let consts = BTreeMap::new();
        let env = ConstEnv {
            meta: &meta,
            consts: &consts,
            interner: self.interner,
            target: self.target,
        };
        let hir = self.hir;
        let mut failures = Vec::new();
        for cond in &info.where_conds {
            match eval_const_expr(hir, *cond, &env) {
                Ok(ConstVal::Bool(true)) => {}
                Ok(ConstVal::Bool(false)) => failures.push("where constraint is false".to_string()),
                Ok(_) => failures.push("where constraint is not a boolean".to_string()),
                // Unresolved type parameters cannot be decided here.
                Err(_) => {}
            }
        }
        // Imported functions carry no local HIR expression, only the portable
        // form produced by their defining module.
        if info.where_conds.is_empty() {
            for cond in &info.portable_where {
                match crate::const_eval::eval_where(cond, concrete) {
                    Some(ConstVal::Bool(true)) => {}
                    Some(ConstVal::Bool(false)) => {
                        failures.push("where constraint is false".to_string());
                    }
                    Some(_) => failures.push("where constraint is not a boolean".to_string()),
                    None => {}
                }
            }
        }
        for message in failures {
            self.error(DiagCode::UnsatisfiedWhereConstraint, span, message);
        }
    }
}
