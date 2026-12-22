//! Pattern switch lowering and destructuring.

use super::{lower_expr, mono_kir};
use crate::lower::control::{begin_branch, capture_slots, emit_gamma_typed, restore_branch};
use crate::lower::memory::{alloc_slot, load, state_value, store_slot, void};
use crate::lower::mono::MonoTy;
use crate::lower::types::{
    build_error, kir_field_from_mono, kir_scalar_from_mono, monoty_is_aggregate_like,
    tagged_enum_info,
};
use crate::lower::{LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{HirExprId, HirPattern, HirSwitchArm};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

pub(super) fn lower_switch(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
    expr_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let value_ty = mono_kir(lowerer, expr_ty)?;
    lower_switch_chain(lowerer, scrutinee, arms, value_ty, false)
}

pub(crate) fn lower_switch_return(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
) -> Result<KirValId, LowerError> {
    let value_ty = lowerer.function_result_ty;
    lower_switch_chain(lowerer, scrutinee, arms, value_ty, true)
}

fn lower_switch_chain(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
    value_ty: KirTypeId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    if arms.is_empty() {
        return void(lowerer);
    }
    let scrutinee_value = lower_expr(lowerer, scrutinee)?;
    let scrutinee_ty = lowerer.expr_ty(scrutinee);
    lower_switch_from(
        lowerer,
        scrutinee_value,
        &scrutinee_ty,
        arms,
        0,
        value_ty,
        as_return,
    )
}

fn lower_switch_from(
    lowerer: &mut Lowerer<'_>,
    scrutinee_value: KirValId,
    scrutinee_ty: &MonoTy,
    arms: &[HirSwitchArm],
    index: usize,
    value_ty: KirTypeId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    let arm = arms
        .get(index)
        .ok_or_else(|| LowerError::new("switch arm index is out of bounds"))?;
    let single = if arm.patterns.len() == 1 {
        arm.patterns.first()
    } else {
        None
    };
    if index + 1 == arms.len() {
        if let Some(HirPattern::Variant {
            variant, bindings, ..
        }) = single
            && !bindings.is_empty()
            && let Some(info) = tagged_enum_info(lowerer.arena, scrutinee_ty).cloned()
            && let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
        {
            bind_variant_fields(lowerer, scrutinee_value, &info, variant_index, bindings)?;
        }
        return lower_arm_value(lowerer, arm.body, value_ty, as_return);
    }
    if matches!(single, Some(HirPattern::Wildcard(_))) {
        return lower_arm_value(lowerer, arm.body, value_ty, as_return);
    }
    let condition = arm_condition(lowerer, scrutinee_value, scrutinee_ty, &arm.patterns)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    if let Some(HirPattern::Variant {
        variant, bindings, ..
    }) = single
        && !bindings.is_empty()
        && let Some(info) = tagged_enum_info(lowerer.arena, scrutinee_ty).cloned()
        && let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
    {
        bind_variant_fields(lowerer, scrutinee_value, &info, variant_index, bindings)?;
    }
    let then_value = lower_arm_value(lowerer, arm.body, value_ty, as_return)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = lower_switch_from(
        lowerer,
        scrutinee_value,
        scrutinee_ty,
        arms,
        index + 1,
        value_ty,
        as_return,
    )?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn tagged_condition(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    info: &crate::lower::mono::GlobalEnumInfo,
    variant_index: usize,
) -> Result<KirValId, LowerError> {
    let mutable = match lowerer
        .builder
        .value_type(base)
        .and_then(|id| lowerer.builder.type_at(id))
    {
        Some(KirType::Ptr { mutable, .. }) => *mutable,
        _ => true,
    };
    let tag_ty = kir_scalar_from_mono(&mut lowerer.builder, &info.backing_ty)?;
    let tag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_ty,
        mutable,
    });
    let tag_ptr = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: base }, vec![tag_ptr_ty])
        .map_err(build_error)?[0];
    let tag = load(lowerer, tag_ptr, info.backing_ty.clone())?;
    let pattern = lowerer
        .builder
        .emit_const_int(tag_ty, variant_index as i128)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    Ok(lowerer
        .builder
        .emit_op(KirOp::CmpEq(tag, pattern), vec![bool_ty])
        .map_err(build_error)?[0])
}

fn bind_variant_fields(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    info: &crate::lower::mono::GlobalEnumInfo,
    variant_index: usize,
    bindings: &[Option<SymId>],
) -> Result<(), LowerError> {
    let Some((_, fields)) = info.variants.get(variant_index) else {
        return Err(LowerError::new("unknown enum variant"));
    };
    let offsets = info
        .variant_offsets
        .get(variant_index)
        .cloned()
        .unwrap_or_default();
    for (field_index, binding) in bindings.iter().enumerate() {
        let Some(name) = binding else {
            continue;
        };
        let Some(field_ty) = fields.get(field_index) else {
            return Err(LowerError::new("variant payload arity mismatch"));
        };
        let Some(offset) = offsets.get(field_index).copied() else {
            return Err(LowerError::new("variant field offset is missing"));
        };
        let field_ty = field_ty.clone();
        let field_elem =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &field_ty)?;
        let mutable = match lowerer
            .builder
            .value_type(base)
            .and_then(|id| lowerer.builder.type_at(id))
        {
            Some(KirType::Ptr { mutable, .. }) => *mutable,
            _ => false,
        };
        let ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable,
        });
        let pointer = lowerer
            .builder
            .emit_op(
                KirOp::VariantFieldPtr {
                    base_ptr: base,
                    variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                    field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        let slot = if monoty_is_aggregate_like(lowerer.arena, &field_ty) {
            crate::lower::LocalSlot {
                ptr: pointer,
                ty: field_ty,
                ptr_ty,
                aggregate: true,
                mutable,
                option: None,
                slice: None,
            }
        } else {
            let value = load(lowerer, pointer, field_ty.clone())?;
            let slot = alloc_slot(lowerer, &field_ty)?;
            store_slot(lowerer, &slot, value)?;
            slot
        };
        lowerer.env.insert(*name, slot);
    }
    Ok(())
}

fn lower_arm_value(
    lowerer: &mut Lowerer<'_>,
    body: HirExprId,
    value_ty: KirTypeId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    if as_return {
        return lower_arm_return(lowerer, body);
    }
    // A block-bodied arm owns its defer scope: the hooks it registers have to
    // run while its bindings are still bound, not after the arm closed.
    let value = if let Some(block) = arm_block_body(lowerer, body) {
        let (value, _) = lowerer.lower_block_scoped(&block)?;
        value
    } else {
        lower_expr(lowerer, body)?
    };
    if value_ty == lowerer.void_ty {
        return void(lowerer);
    }
    Ok(value)
}

fn arm_block_body(lowerer: &Lowerer<'_>, body: HirExprId) -> Option<kor_hir::HirBlock> {
    match lowerer.hir.exprs.get(body).map(|node| &node.kind) {
        Some(kor_hir::HirExprKind::Block(block) | kor_hir::HirExprKind::RawBlock(block)) => {
            Some(block.clone())
        }
        _ => None,
    }
}

fn lower_arm_return(lowerer: &mut Lowerer<'_>, body: HirExprId) -> Result<KirValId, LowerError> {
    if lowerer.expr_ty(body) == MonoTy::Never {
        crate::lower::flow::lower_throw_expr(lowerer, body)
    } else {
        let value = lower_expr(lowerer, body)?;
        crate::lower::flow::finish_return_value(lowerer, value)
    }
}

fn arm_condition(
    lowerer: &mut Lowerer<'_>,
    scrutinee_value: KirValId,
    scrutinee_ty: &MonoTy,
    patterns: &[HirPattern],
) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let mut accumulator: Option<KirValId> = None;
    for pattern in patterns {
        let condition = match pattern {
            HirPattern::Wildcard(_) => {
                lowerer.builder.emit_const_bool(true).map_err(build_error)?
            }
            HirPattern::IntLit(value, _) => {
                let ty_id = kir_scalar_from_mono(&mut lowerer.builder, scrutinee_ty)?;
                let constant = lowerer
                    .builder
                    .emit_const_int(ty_id, *value)
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::ByteLit(value, _) => {
                let ty_id = lowerer.builder.ty_u8();
                let constant = lowerer
                    .builder
                    .emit_const_int(ty_id, i128::from(*value))
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::BoolLit(value, _) => {
                let constant = lowerer
                    .builder
                    .emit_const_bool(*value)
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::StrLit(text, _) => str_eq_lit(lowerer, scrutinee_value, text.as_bytes())?,
            HirPattern::Range {
                start,
                end,
                inclusive,
                is_byte,
                ..
            } => {
                let ty_id = if *is_byte {
                    lowerer.builder.ty_u8()
                } else {
                    kir_scalar_from_mono(&mut lowerer.builder, scrutinee_ty)?
                };
                let start_const = lowerer
                    .builder
                    .emit_const_int(ty_id, *start)
                    .map_err(build_error)?;
                let end_const = lowerer
                    .builder
                    .emit_const_int(ty_id, *end)
                    .map_err(build_error)?;
                let ge = lowerer
                    .builder
                    .emit_op(KirOp::CmpSge(scrutinee_value, start_const), vec![bool_ty])
                    .map_err(build_error)?[0];
                let bound = if *inclusive {
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpSle(scrutinee_value, end_const), vec![bool_ty])
                        .map_err(build_error)?[0]
                } else {
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpSlt(scrutinee_value, end_const), vec![bool_ty])
                        .map_err(build_error)?[0]
                };
                lowerer
                    .builder
                    .emit_op(KirOp::BitAnd(ge, bound), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::Variant { variant, .. } | HirPattern::Ident(variant, _) => {
                let MonoTy::Enum(id) = scrutinee_ty else {
                    return Err(LowerError::new(
                        "tagged union switch requires variant patterns",
                    ));
                };
                let info = lowerer
                    .arena
                    .enum_info(*id)
                    .cloned()
                    .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
                let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
                else {
                    return Err(LowerError::new("unknown enum variant in switch pattern"));
                };
                if info.is_tagged_union {
                    tagged_condition(lowerer, scrutinee_value, &info, variant_index)?
                } else {
                    let ty_id = kir_scalar_from_mono(&mut lowerer.builder, &info.backing_ty)?;
                    let constant = lowerer
                        .builder
                        .emit_const_int(ty_id, variant_index as i128)
                        .map_err(build_error)?;
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                        .map_err(build_error)?[0]
                }
            }
        };
        accumulator = Some(match accumulator {
            None => condition,
            Some(previous) => lowerer
                .builder
                .emit_op(KirOp::BitOr(previous, condition), vec![bool_ty])
                .map_err(build_error)?[0],
        });
    }
    match accumulator {
        Some(value) => Ok(value),
        None => lowerer.builder.emit_const_bool(true).map_err(build_error),
    }
}

fn str_eq_lit(
    lowerer: &mut Lowerer<'_>,
    slice_value: KirValId,
    lit: &[u8],
) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let length = lowerer
        .builder
        .emit_op(KirOp::SliceLen(slice_value), vec![usize_ty])
        .map_err(build_error)?[0];
    let expected = lowerer
        .builder
        .emit_const_int(usize_ty, lit.len() as i128)
        .map_err(build_error)?;
    let len_ok = lowerer
        .builder
        .emit_op(KirOp::CmpEq(length, expected), vec![bool_ty])
        .map_err(build_error)?[0];
    if lit.is_empty() {
        return Ok(len_ok);
    }
    let elem_ty = lowerer.builder.ty_u8();
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_ty,
        mutable: false,
    });
    let base = lowerer
        .builder
        .emit_op(KirOp::SlicePtr(slice_value), vec![ptr_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let mut acc = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    for (index, byte) in lit.iter().enumerate() {
        let index_value = lowerer
            .builder
            .emit_const_int(usize_ty, index as i128)
            .map_err(build_error)?;
        let pointer = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: base,
                    index: index_value,
                    elem_stride: 1,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        let loaded = load(lowerer, pointer, MonoTy::U8)?;
        let expected_byte = lowerer
            .builder
            .emit_const_int(elem_ty, i128::from(*byte))
            .map_err(build_error)?;
        let equal = lowerer
            .builder
            .emit_op(KirOp::CmpEq(loaded, expected_byte), vec![bool_ty])
            .map_err(build_error)?[0];
        acc = lowerer
            .builder
            .emit_op(KirOp::BitAnd(acc, equal), vec![bool_ty])
            .map_err(build_error)?[0];
    }
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![acc, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let miss = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![miss, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        len_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
        bool_ty,
    )
}
