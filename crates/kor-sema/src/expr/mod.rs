//! Expression, aggregate literal, field access, and assignment checking.
//!
//! The dispatcher below delegates one [`HirExprKind`] group per submodule:
//! `binary` for unary/binary operators, `units` for dimensional operands,
//! `aggregate` for literals and aggregate values, `access` for places, fields
//! and indexing, and `flow` for blocks, branches and effect flow.

mod access;
mod aggregate;
mod binary;
mod flow;
mod units;

use std::collections::BTreeMap;

use kor_base::SymId;
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind};

use crate::Checker;
use crate::call::CallSite;
use crate::ownership::LocalInfo;
use crate::ty::Ty;

/// Lifts a finished expression type to the expected one where the language
/// allows it: `T` becomes `T?` under an optional expectation, and a writable
/// slice becomes a read-only one under an immutable slice expectation.
fn coerce_expected(ty: Ty, expected: &Option<Ty>) -> Ty {
    if matches!(ty, Ty::Error | Ty::Never) {
        return ty;
    }
    if let Some(Ty::Option(expected_inner)) = expected {
        return if **expected_inner == ty {
            Ty::Option(expected_inner.clone())
        } else {
            ty
        };
    }
    if let Some(expected_slice) = expected
        && let (
            Ty::Slice {
                elem: actual_elem,
                mutable: true,
            },
            Ty::Slice {
                elem: expected_elem,
                mutable: false,
            },
        ) = (&ty, expected_slice)
        && actual_elem == expected_elem
    {
        return expected_slice.clone();
    }
    if let Some(expected_ptr) = expected
        && let (
            Ty::Ptr {
                inner: actual_inner,
                mutable: true,
                many: actual_many,
            },
            Ty::Ptr {
                inner: expected_inner,
                mutable: false,
                many: expected_many,
            },
        ) = (&ty, expected_ptr)
        && actual_inner == expected_inner
        && actual_many == expected_many
    {
        return expected_ptr.clone();
    }
    ty
}

impl Checker<'_> {
    pub(crate) fn check_expr(
        &mut self,
        expr_id: HirExprId,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let hir = self.hir;
        let Some(expr) = hir.exprs.get(expr_id) else {
            return Ty::Error;
        };
        let expected_ctx = expected.clone();
        let span = expr.span;
        if matches!(
            expr.kind,
            HirExprKind::StructLit { .. } | HirExprKind::ArrayLit(_)
        ) {
            self.check_held_escape(expr_id, span);
        }
        let ty = match &expr.kind {
            HirExprKind::IntLit(_) => aggregate::check_int_lit(&expected_ctx),
            HirExprKind::ByteLit(_) => Ty::U8,
            HirExprKind::BoolLit(_) => Ty::Bool,
            HirExprKind::FloatLit(_) => aggregate::check_float_lit(&expected_ctx),
            HirExprKind::StringLit { .. } => Ty::Slice {
                elem: Box::new(Ty::U8),
                mutable: false,
            },
            HirExprKind::Null => self.check_null(&expected_ctx, span),
            HirExprKind::DotVariant(name) => {
                self.check_dot_variant(*name, &expected_ctx, expr_id, span)
            }
            HirExprKind::Tuple(elems) => self.check_tuple_lit(elems, &expected_ctx, span, locals),
            HirExprKind::TupleField { base, index } => {
                self.check_tuple_field(*base, *index, span, locals)
            }
            HirExprKind::LocalRef(name) => self.check_local_ref(*name, expr_id, span, locals),
            HirExprKind::Unary { op, operand } => self.check_unary(*op, *operand, span, locals),
            HirExprKind::Binary { op, lhs, rhs } => {
                self.check_binary(*op, *lhs, *rhs, span, locals)
            }
            HirExprKind::Call {
                callee,
                type_args,
                args,
                arg_names,
            } => self.check_call(
                *callee,
                &CallSite::new(expr_id, span, args, arg_names, type_args),
                locals,
            ),
            HirExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
                arg_names,
            } => self.check_method_call(
                *receiver,
                *method,
                &CallSite::new(expr_id, span, args, arg_names, type_args),
                locals,
            ),
            HirExprKind::This => self.check_this(span, locals),
            HirExprKind::Switch { scrutinee, arms } => {
                self.check_switch(*scrutinee, arms, span, expected_ctx.clone(), locals)
            }
            HirExprKind::Move(inner) => self.check_move_expr(*inner, span, locals),
            HirExprKind::Inout(inner) => self.check_expr(*inner, None, locals),
            HirExprKind::Try(inner) => self.check_try(*inner, span, locals),
            HirExprKind::Throw(value) => self.check_throw(*value, span, locals),
            HirExprKind::Catch {
                expr: inner,
                fallback,
            } => self.check_catch(*inner, *fallback, expected, span, locals),
            HirExprKind::StructLit {
                type_name,
                type_args,
                fields,
            } => self.check_struct_lit(*type_name, type_args, fields, expr_id, span, locals),
            HirExprKind::FieldAccess { base, field } => {
                self.check_field_access(*base, *field, span, locals)
            }
            HirExprKind::FieldLens { base, field } => {
                self.check_field_lens(*base, *field, span, locals)
            }
            HirExprKind::Deref(base) => self.check_deref(*base, span, locals),
            HirExprKind::IfMeta { .. } => {
                self.error(
                    DiagCode::NonConstantMetaExpr,
                    span,
                    "`if meta` is only allowed in compile-time contexts",
                );
                Ty::Error
            }
            HirExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.check_if(
                *cond,
                &flow::Branches {
                    then_block,
                    else_branch,
                },
                expected,
                span,
                locals,
            ),
            HirExprKind::While { cond, body } => self.check_while(*cond, body, span, locals),
            HirExprKind::Loop { body } => self.check_loop(body, locals),
            HirExprKind::ArrayLit(elems) => {
                self.check_array_lit(elems, &expected_ctx, span, locals)
            }
            HirExprKind::ArrayRepeat { value, count } => {
                self.check_array_repeat(*value, *count, &expected_ctx, span, locals)
            }
            HirExprKind::Index { base, index } => self.check_index(*base, *index, span, locals),
            HirExprKind::SubSlice {
                base,
                start,
                end,
                inclusive: _,
            } => self.check_subslice(*base, *start, *end, span, locals),
            HirExprKind::Range { .. } => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "range expressions are only allowed as `for` iterables",
                );
                Ty::Error
            }
            HirExprKind::For {
                binding,
                iterable,
                body,
                ..
            } => self.check_for(*binding, *iterable, body, span, locals),
            HirExprKind::MetaFor {
                binding,
                iterable,
                body,
                ..
            } => self.check_meta_for(*binding, *iterable, body, span, locals),
            HirExprKind::IfConst {
                name,
                value,
                then_block,
                else_branch,
            } => self.check_if_const(
                *name,
                *value,
                &flow::Branches {
                    then_block,
                    else_branch,
                },
                &expected_ctx,
                span,
                locals,
            ),
            HirExprKind::Coalesce { lhs, rhs } => self.check_coalesce(*lhs, *rhs, span, locals),
            HirExprKind::RawBlock(block) => self.check_raw_block(block, expected, locals),
            HirExprKind::Block(block) => self.check_block(block, expected, locals),
            HirExprKind::TypeInst { base, type_args: _ } => self.check_expr(*base, None, locals),
            HirExprKind::Missing => Ty::Error,
        };
        let ty = coerce_expected(ty, &expected_ctx);
        if let Some(slot) = self.typed_exprs.get_mut(expr_id.into_usize()) {
            *slot = ty.clone();
        }
        let provenance = self.derive_provenance(expr_id, &ty, locals);
        if let Some(slot) = self.expr_provenance.get_mut(expr_id.into_usize()) {
            *slot = provenance;
        }
        ty
    }
}
