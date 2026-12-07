//! Struct/tuple/union aggregate projection and optional payload checks.

use super::ctx::NodeCheckCtx;
use super::{KirValId, same_type};
use crate::types::{KirType, KirTypeId};

pub(super) fn field_ptr(
    ctx: &mut NodeCheckCtx<'_>,
    base_ptr: KirValId,
    field_index: u32,
    byte_offset: u32,
) {
    let omega = ctx.omega;
    let Some(base_ty) = omega.value_type(base_ptr) else {
        ctx.fail("unknown FieldPtr base");
        return;
    };
    let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
        ctx.fail("FieldPtr base must be a pointer");
        return;
    };
    let Some(KirType::Struct {
        fields, offsets, ..
    }) = omega.types.get(*pointee)
    else {
        ctx.fail("FieldPtr base must point to a struct");
        return;
    };
    let index = usize::try_from(field_index).unwrap_or(usize::MAX);
    let Some(field_ty) = fields.get(index) else {
        ctx.fail("FieldPtr index is out of bounds");
        return;
    };
    if offsets.get(index) != Some(&byte_offset) {
        ctx.fail("FieldPtr byte offset does not match the layout");
    }
    let expected = KirType::Ptr {
        pointee: *field_ty,
        mutable: *mutable,
    };
    if !ctx.result_matches_kind(|ty| ty == &expected) {
        ctx.fail("FieldPtr result type mismatch");
    }
}

pub(super) fn tag_ptr(ctx: &mut NodeCheckCtx<'_>, base_ptr: KirValId) {
    let omega = ctx.omega;
    let Some(base_ty) = omega.value_type(base_ptr) else {
        ctx.fail("unknown TagPtr base");
        return;
    };
    let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
        ctx.fail("TagPtr base must be a pointer");
        return;
    };
    let Some(KirType::TaggedUnion { tag_ty, .. }) = omega.types.get(*pointee) else {
        ctx.fail("TagPtr base must point to a tagged union");
        return;
    };
    let expected = KirType::Ptr {
        pointee: *tag_ty,
        mutable: *mutable,
    };
    if !ctx.result_matches_kind(|ty| ty == &expected) {
        ctx.fail("TagPtr result type mismatch");
    }
}

pub(super) fn variant_field_ptr(
    ctx: &mut NodeCheckCtx<'_>,
    base_ptr: KirValId,
    variant_index: u32,
    field_index: u32,
    byte_offset: u32,
) {
    let omega = ctx.omega;
    let Some(base_ty) = omega.value_type(base_ptr) else {
        ctx.fail("unknown VariantFieldPtr base");
        return;
    };
    let Some(KirType::Ptr { pointee, mutable }) = omega.types.get(base_ty) else {
        ctx.fail("VariantFieldPtr base must be a pointer");
        return;
    };
    let Some(KirType::TaggedUnion { variants, .. }) = omega.types.get(*pointee) else {
        ctx.fail("VariantFieldPtr base must point to a tagged union");
        return;
    };
    let variant_pos = usize::try_from(variant_index).unwrap_or(usize::MAX);
    let Some(variant) = variants.get(variant_pos) else {
        ctx.fail("VariantFieldPtr variant index is out of bounds");
        return;
    };
    let field_pos = usize::try_from(field_index).unwrap_or(usize::MAX);
    let Some(field_ty) = variant.fields.get(field_pos) else {
        ctx.fail("VariantFieldPtr field index is out of bounds");
        return;
    };
    if variant.field_offsets.get(field_pos) != Some(&byte_offset) {
        ctx.fail("VariantFieldPtr byte offset does not match the layout");
    }
    let expected = KirType::Ptr {
        pointee: *field_ty,
        mutable: *mutable,
    };
    if !ctx.result_matches_kind(|ty| ty == &expected) {
        ctx.fail("VariantFieldPtr result type mismatch");
    }
}

pub(super) fn option_some(ctx: &mut NodeCheckCtx<'_>, val: KirValId, opt_ty: KirTypeId) {
    let omega = ctx.omega;
    let Some(KirType::Option(inner)) = omega.types.get(opt_ty) else {
        ctx.fail("OptionSome type is not an option");
        return;
    };
    let payload_matches = omega
        .value_type(val)
        .is_some_and(|ty| same_type(omega, ty, *inner));
    if !payload_matches || !ctx.result_matches(&[opt_ty]) {
        ctx.fail("OptionSome payload or result type mismatch");
    }
}

pub(super) fn option_none(ctx: &mut NodeCheckCtx<'_>, opt_ty: KirTypeId) {
    let omega = ctx.omega;
    if !matches!(omega.types.get(opt_ty), Some(KirType::Option(_)))
        || !ctx.result_matches(&[opt_ty])
    {
        ctx.fail("OptionNone type or result mismatch");
    }
}

pub(super) fn option_is_some(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let operand = omega.value_type(value).and_then(|ty| omega.types.get(ty));
    let is_option = operand.is_some_and(|ty| matches!(ty, KirType::Option(_)));
    if !is_option || !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool)) {
        ctx.fail(format!(
            "OptionIsSome operand or result type mismatch (operand {operand:?}, results {:?})",
            ctx.results
                .iter()
                .map(|value| omega.value_type(*value).and_then(|ty| omega.types.get(ty)))
                .collect::<Vec<_>>()
        ));
    }
}

pub(super) fn option_unwrap(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let inner = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .and_then(|ty| match ty {
            KirType::Option(inner) => Some(*inner),
            _ => None,
        });
    let Some(inner) = inner else {
        ctx.fail("OptionUnwrap operand is not an option");
        return;
    };
    if !ctx.result_matches(&[inner]) {
        ctx.fail(format!(
            "OptionUnwrap result type mismatch (expected {:?}, got {:?})",
            omega.types.get(inner),
            ctx.results
                .iter()
                .map(|value| omega.value_type(*value).and_then(|ty| omega.types.get(ty)))
                .collect::<Vec<_>>()
        ));
    }
}
