//! v0.2.4 form checks: sealed interfaces, `@intrinsic` attributes, range
//! refinements, `meta assert` and `where` constraints.

use std::collections::BTreeMap;

use kor_base::TextSpan;
use kor_diag::DiagCode;

use crate::Checker;
use crate::const_eval::{ConstEnv, eval_const_expr};
use crate::ty::{ConstVal, FunctionInfo, GenericArgVal, GenericParamInfo};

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

    /// Evaluates `meta assert(cond)` with the existing const evaluator.
    pub(crate) fn check_meta_asserts(&mut self) {
        let asserts = self.hir.meta_asserts.clone();
        let mut pending = Vec::new();
        {
            let env = ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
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
        if info.where_conds.is_empty() {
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
        for message in failures {
            self.error(DiagCode::UnsatisfiedWhereConstraint, span, message);
        }
    }
}
