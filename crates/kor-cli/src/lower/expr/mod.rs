//! Expression lowering: entry dispatch and option-lifting glue.

pub(super) use self::aggregate::lower_struct_into_sret;
use self::aggregate::{
    lower_catch_value, lower_deref, lower_dot_variant, lower_field_access_expr, lower_local_ref,
    lower_struct_lit, lower_tuple_field, lower_tuple_lit,
};
pub(super) use self::binary::is_dps_operator_expr;
use self::binary::{lower_binary, lower_unary, try_lower_scalar_lift};
pub(super) use self::calls::resolve_value_method_plan;
use self::calls::{call_returns_optional, lower_call, lower_method_call, method_returns_optional};
use self::literal::{
    lower_bool_lit, lower_byte_lit, lower_float_lit, lower_int_lit, lower_string_lit,
};
pub(super) use self::option::{
    alloc_option_agg_slot, bind_if_const_payload, lower_option_agg_into, option_agg_inner,
};
use self::option::{lower_coalesce, lower_if_const};
use self::slices::{
    lower_array_lit, lower_array_repeat, lower_index, lower_repeat_count, lower_subslice,
};
use self::switch::lower_switch;
pub(super) use self::switch::lower_switch_return;
use super::control::{lower_for, lower_if, lower_loop, lower_while};
use super::memory::void;
use super::mono::MonoTy;
use super::types::{build_error, kir_type_from_mono};
use super::{LowerError, Lowerer};
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirTypeId, KirValId};

mod aggregate;
mod binary;
mod calls;
mod intrinsics;
mod literal;
mod option;
mod slices;
mod switch;

pub(super) fn lower_expr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("HIR expression is missing"));
    };
    // Only the outermost expression consumes a destination hint.
    let dest = lowerer.dps_dest.take();
    let ty = lowerer.expr_ty(expr);
    if !lowerer.suppress_option_lift
        && let MonoTy::Option(inner) = &ty
    {
        match &node.kind {
            HirExprKind::Call { callee, args, .. } if !call_returns_optional(lowerer, *callee) => {
                let value = lower_call(lowerer, expr, *callee, args)?;
                return wrap_optional_value(lowerer, value, inner);
            }
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } if !method_returns_optional(lowerer, *receiver, *method) => {
                let value = lower_method_call(lowerer, expr, *receiver, *method, args)?;
                return wrap_optional_value(lowerer, value, inner);
            }
            _ => {}
        }
    }
    if !lowerer.suppress_option_lift
        && let MonoTy::Option(inner) = &ty
        && let Some(value) = try_lower_scalar_lift(lowerer, &node, inner)?
    {
        return Ok(value);
    }
    match node.kind {
        HirExprKind::IntLit(value) => lower_int_lit(lowerer, value, &ty),
        HirExprKind::ByteLit(value) => lower_byte_lit(lowerer, value),
        HirExprKind::BoolLit(value) => lower_bool_lit(lowerer, value),
        HirExprKind::FloatLit(value) => lower_float_lit(lowerer, value, &ty),
        HirExprKind::LocalRef(name) => lower_local_ref(lowerer, name, expr, &ty),
        HirExprKind::Unary { op, operand } => lower_unary(lowerer, op, operand, &ty),
        HirExprKind::Binary { op, lhs, rhs } => lower_binary(lowerer, op, lhs, rhs, expr, dest),
        HirExprKind::Call { callee, args, .. } => lower_call(lowerer, expr, callee, &args),
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => lower_method_call(lowerer, expr, receiver, method, &args),
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            let slot = lowerer
                .env
                .get(&this_symbol)
                .cloned()
                .ok_or_else(|| LowerError::new("`this` is not bound outside a method"))?;
            Ok(slot.ptr)
        }
        HirExprKind::Switch { scrutinee, arms } => lower_switch(lowerer, scrutinee, &arms, &ty),
        HirExprKind::Coalesce { lhs, rhs } => lower_coalesce(lowerer, lhs, rhs, &ty),
        HirExprKind::IfConst {
            name,
            value,
            then_block,
            else_branch,
        } => lower_if_const(lowerer, name, value, &then_block, else_branch.as_ref(), &ty),
        HirExprKind::Loop { body } => {
            lower_loop(lowerer, &body)?;
            void(lowerer)
        }
        HirExprKind::For {
            binding,
            iterable,
            body,
            ..
        } => {
            lower_for(lowerer, binding, iterable, &body)?;
            void(lowerer)
        }
        HirExprKind::Range { .. } => Err(LowerError::new(
            "range expression is only valid in a `for` header",
        )),
        HirExprKind::ArrayLit(elems) => lower_array_lit(lowerer, &elems, expr),
        HirExprKind::ArrayRepeat { value, count } => {
            let count = lower_repeat_count(lowerer, count)?;
            lower_array_repeat(lowerer, value, count, expr)
        }
        HirExprKind::Index { base, index } => lower_index(lowerer, base, index),
        HirExprKind::SubSlice {
            base,
            start,
            end,
            inclusive,
        } => lower_subslice(lowerer, base, start, end, inclusive),
        HirExprKind::Null => {
            let opt_ty = mono_kir(lowerer, &ty)?;
            let results = lowerer
                .builder
                .emit_op(KirOp::OptionNone { opt_ty }, vec![opt_ty])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("null produced no option value"))
        }
        HirExprKind::TypeInst { base, .. } => lower_expr(lowerer, base),
        HirExprKind::Move(inner) => lower_expr(lowerer, inner),
        HirExprKind::Inout(inner) => lower_expr(lowerer, inner),
        HirExprKind::DotVariant(_) => lower_dot_variant(lowerer, expr),
        HirExprKind::Tuple(elems) => lower_tuple_lit(lowerer, expr, &elems),
        HirExprKind::TupleField { base, index } => lower_tuple_field(lowerer, base, index),
        HirExprKind::StructLit {
            type_name, fields, ..
        } => lower_struct_lit(lowerer, expr, type_name, &fields),
        HirExprKind::FieldAccess { base, field } => lower_field_access_expr(lowerer, base, field),
        HirExprKind::Deref(base) => lower_deref(lowerer, base, &ty),
        HirExprKind::If {
            cond,
            then_block,
            else_branch,
        } => lower_if(lowerer, expr, cond, &then_block, else_branch.as_ref()),
        HirExprKind::IfMeta { .. } => Err(LowerError::new("`if meta` is compile-time only")),
        HirExprKind::MetaFor { .. } => Err(LowerError::new("`meta for` is compile-time only")),
        HirExprKind::While { cond, body } => {
            lower_while(lowerer, cond, &body)?;
            void(lowerer)
        }
        HirExprKind::RawBlock(block) | HirExprKind::Block(block) => {
            let (value, _) = lowerer.lower_block(&block)?;
            Ok(value)
        }
        HirExprKind::Catch { expr, fallback } => lower_catch_value(lowerer, expr, fallback),
        HirExprKind::Try(_) | HirExprKind::Throw(_) => Err(LowerError::new(format!(
            "try/throw must be lowered in flow position (in `{}`)",
            lowerer.current_function
        ))),
        HirExprKind::StringLit { text, bytes } => lower_string_lit(lowerer, text, &bytes),
        HirExprKind::FieldLens { .. } => void(lowerer),
        HirExprKind::Missing => void(lowerer),
    }
}

pub(super) fn mono_kir(lowerer: &mut Lowerer<'_>, ty: &MonoTy) -> Result<KirTypeId, LowerError> {
    kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, ty)
}

pub(super) fn wrap_optional_value(
    lowerer: &mut Lowerer<'_>,
    value: KirValId,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let opt_ty = mono_kir(lowerer, &MonoTy::Option(Box::new(inner.clone())))?;
    Ok(lowerer
        .builder
        .emit_op(KirOp::OptionSome { val: value, opt_ty }, vec![opt_ty])
        .map_err(build_error)?[0])
}
