//! Constant, integer/float arithmetic, bitwise, shift, comparison and cast checks.

use super::ctx::NodeCheckCtx;
use super::{KirValId, is_float, is_integer, same_type};
use crate::types::{KirType, KirTypeId};

pub(super) fn const_int(ctx: &mut NodeCheckCtx<'_>, ty: KirTypeId) {
    let omega = ctx.omega;
    if !is_integer(omega, ty) || !ctx.result_matches(&[ty]) {
        ctx.fail("ConstInt requires an integer result type");
    }
}

pub(super) fn const_bool(ctx: &mut NodeCheckCtx<'_>) {
    if !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool)) {
        ctx.fail("ConstBool requires a bool result");
    }
}

pub(super) fn const_float(ctx: &mut NodeCheckCtx<'_>, ty: KirTypeId) {
    let omega = ctx.omega;
    if !is_float(omega, ty) || !ctx.result_matches(&[ty]) {
        ctx.fail("ConstFloat requires a float result type");
    }
}

pub(super) fn int_binary(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown arithmetic operand");
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        ctx.fail("unknown arithmetic operand");
        return;
    };
    if !is_integer(omega, lhs_ty)
        || !same_type(omega, lhs_ty, rhs_ty)
        || !ctx.result_matches(&[lhs_ty])
    {
        ctx.fail("arithmetic operands must be matching integer types");
    }
}

pub(super) fn bitwise_binary(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown bitwise operand");
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        ctx.fail("unknown bitwise operand");
        return;
    };
    let ty_ok = is_integer(omega, lhs_ty) || matches!(omega.types.get(lhs_ty), Some(KirType::Bool));
    if !ty_ok || !same_type(omega, lhs_ty, rhs_ty) || !ctx.result_matches(&[lhs_ty]) {
        ctx.fail("bitwise operands must be matching integer or bool types");
    }
}

pub(super) fn bit_not(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let Some(ty) = omega.value_type(value) else {
        ctx.fail("unknown bitwise operand");
        return;
    };
    if !is_integer(omega, ty) || !ctx.result_matches(&[ty]) {
        ctx.fail("BitNot requires an integer operand and the same result type");
    }
}

pub(super) fn shift(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown shift operand");
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        ctx.fail("unknown shift operand");
        return;
    };
    let rhs_ok =
        same_type(omega, lhs_ty, rhs_ty) || matches!(omega.types.get(rhs_ty), Some(KirType::U32));
    if !is_integer(omega, lhs_ty)
        || !is_integer(omega, rhs_ty)
        || !rhs_ok
        || !ctx.result_matches(&[lhs_ty])
    {
        ctx.fail("Shift types must be integer with matching or U32 amount");
    }
}

pub(super) fn compare(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown comparison operand");
        return;
    };
    let Some(rhs_ty) = omega.value_type(rhs) else {
        ctx.fail("unknown comparison operand");
        return;
    };
    if !same_type(omega, lhs_ty, rhs_ty)
        || !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool))
    {
        ctx.fail("comparison operands or result mismatch");
    }
}

pub(super) fn int_cast(ctx: &mut NodeCheckCtx<'_>, val: KirValId, dst_ty: KirTypeId) {
    let omega = ctx.omega;
    let Some(src_ty) = omega.value_type(val).and_then(|ty| omega.types.get(ty)) else {
        ctx.fail("unknown IntCast operand");
        return;
    };
    let Some(dst) = omega.types.get(dst_ty) else {
        ctx.fail("unknown IntCast destination type");
        return;
    };
    let castable = |ty: &KirType| is_integer_kir_type(ty) || matches!(ty, KirType::Ptr { .. });
    if !castable(src_ty) || !castable(dst) {
        ctx.fail("IntCast requires integer or pointer source and destination types");
    }
    if !ctx.result_matches_kind(|ty| omega.types.get(dst_ty) == Some(ty)) {
        ctx.fail("IntCast result type mismatch");
    }
}

pub(super) fn checked_arith(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown checked arithmetic operand");
        return;
    };
    let rhs_matches = omega
        .value_type(rhs)
        .is_some_and(|ty| same_type(omega, ty, lhs_ty));
    if ctx.results.len() != 1 {
        ctx.fail("checked arithmetic requires exactly one Option<T> result");
        return;
    }
    let Some(KirType::Option(inner)) = ctx
        .results
        .first()
        .and_then(|result| omega.value_type(*result))
        .and_then(|ty| omega.types.get(ty))
    else {
        ctx.fail("checked arithmetic result is not an option");
        return;
    };
    if !is_integer(omega, lhs_ty) || !rhs_matches || !same_type(omega, *inner, lhs_ty) {
        ctx.fail("checked arithmetic requires equal integer operands and Option<T> result");
    }
}

pub(super) fn float_arith(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown float operand");
        return;
    };
    let rhs_matches = omega
        .value_type(rhs)
        .is_some_and(|ty| same_type(omega, ty, lhs_ty));
    if !is_float(omega, lhs_ty) || !rhs_matches || !ctx.result_matches(&[lhs_ty]) {
        ctx.fail("float arithmetic requires matching f32/f64 operands");
    }
}

pub(super) fn float_neg(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let Some(ty) = omega.value_type(value) else {
        ctx.fail("unknown float operand");
        return;
    };
    if !is_float(omega, ty) || !ctx.result_matches(&[ty]) {
        ctx.fail("float negation requires an f32/f64 value");
    }
}

pub(super) fn float_compare(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId) {
    let omega = ctx.omega;
    let Some(lhs_ty) = omega.value_type(lhs) else {
        ctx.fail("unknown float comparison operand");
        return;
    };
    let rhs_matches = omega
        .value_type(rhs)
        .is_some_and(|ty| same_type(omega, ty, lhs_ty));
    if !is_float(omega, lhs_ty)
        || !rhs_matches
        || !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool))
    {
        ctx.fail("float comparison requires matching operands and bool result");
    }
}

pub(super) fn float_to_i32_sat(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let is_float_input = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::F32 | KirType::F64));
    if !is_float_input || !ctx.result_matches_kind(|ty| matches!(ty, KirType::I32)) {
        ctx.fail("FloatToI32Sat requires a float input and i32 result");
    }
}

fn is_integer_kir_type(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::I8
            | KirType::I16
            | KirType::I32
            | KirType::I64
            | KirType::I128
            | KirType::U8
            | KirType::U16
            | KirType::U32
            | KirType::U64
            | KirType::U128
            | KirType::Isize
            | KirType::Usize
    )
}
