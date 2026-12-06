//! Stack slots and linear memory-state helpers.

use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use super::mono::MonoTy;
use super::types::{
    build_error, kir_field_from_mono, kir_type_from_mono, monoty_is_aggregate_like,
    tagged_enum_info,
};
use super::{LocalSlot, LowerError, Lowerer, OptionSlot, SliceSlot};

pub(super) fn alloc_slot(lowerer: &mut Lowerer<'_>, ty: &MonoTy) -> Result<LocalSlot, LowerError> {
    if let MonoTy::Option(inner) = ty {
        let val_kir = super::types::kir_field_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            inner,
        )?;
        let bool_ty = lowerer.builder.ty_bool();
        let flag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: bool_ty,
            mutable: true,
        });
        let val_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: val_kir,
            mutable: true,
        });
        let flag_ptr = alloc_kir_slot(lowerer, bool_ty, flag_ptr_ty)?;
        let val_ptr = alloc_kir_slot(lowerer, val_kir, val_ptr_ty)?;
        return Ok(LocalSlot {
            ptr: flag_ptr,
            ty: ty.clone(),
            ptr_ty: flag_ptr_ty,
            aggregate: false,
            mutable: true,
            option: Some(OptionSlot {
                flag_ptr,
                val_ptr,
                val_kir,
                inner_ty: (**inner).clone(),
            }),
            slice: None,
        });
    }
    if let MonoTy::Slice { elem, mutable } = ty {
        let elem_kir = super::types::kir_field_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            elem,
        )?;
        let ptr_value_kir = lowerer.builder.ty(KirType::Ptr {
            pointee: elem_kir,
            mutable: *mutable,
        });
        let ptr_slot_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: ptr_value_kir,
            mutable: true,
        });
        let len_kir = lowerer.builder.ty(KirType::Usize);
        let len_slot_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: len_kir,
            mutable: true,
        });
        let ptr_slot = alloc_kir_slot(lowerer, ptr_value_kir, ptr_slot_ty)?;
        let len_slot = alloc_kir_slot(lowerer, len_kir, len_slot_ty)?;
        let slice_kir = lowerer.builder.ty(KirType::Slice {
            elem: elem_kir,
            mutable: *mutable,
        });
        return Ok(LocalSlot {
            ptr: ptr_slot,
            ty: ty.clone(),
            ptr_ty: ptr_slot_ty,
            aggregate: false,
            mutable: true,
            option: None,
            slice: Some(SliceSlot {
                ptr_slot,
                len_slot,
                ptr_value_kir,
                slice_kir,
                len_ty: len_kir,
            }),
        });
    }
    let elem_ty =
        super::types::kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_ty,
        mutable: true,
    });
    let results = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty }, vec![ptr_ty])
        .map_err(build_error)?;
    let ptr = results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("stack slot produced no pointer"))?;
    Ok(LocalSlot {
        ptr,
        ty: ty.clone(),
        ptr_ty,
        aggregate: false,
        mutable: true,
        option: None,
        slice: None,
    })
}

/// Binds an aggregate local to the value its initializer produced.
///
/// A fresh aggregate value already owns an exclusive pointer, so the binding can
/// alias it. A value read out of a read-only place (an `in` parameter, or a
/// projection reached through one) may not be aliased under an exclusive slot:
/// the loop machinery sizes a carried binding's Theta parameter from the slot's
/// declared pointer type, and the Theta would then be handed the read-only
/// pointer it just promised not to be. Those bindings get a private copy.
pub(super) fn bind_aggregate_slot(
    lowerer: &mut Lowerer<'_>,
    ty: MonoTy,
    value: KirValId,
) -> Result<LocalSlot, LowerError> {
    let borrowed = lowerer.builder.value_type(value).is_some_and(|ty_id| {
        lowerer
            .builder
            .type_at(ty_id)
            .is_some_and(|ty| matches!(ty, KirType::Ptr { mutable: false, .. }))
    });
    if borrowed {
        let mut slot = alloc_slot(lowerer, &ty)?;
        copy_aggregate(lowerer, slot.ptr, value, &ty, true, false)?;
        slot.aggregate = true;
        return Ok(slot);
    }
    let pointee = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &ty)?;
    let ptr_ty = if matches!(ty, MonoTy::Array { .. }) {
        lowerer.builder.ty(KirType::Ptr {
            pointee,
            mutable: true,
        })
    } else {
        pointee
    };
    Ok(LocalSlot {
        ptr: value,
        ptr_ty,
        ty,
        aggregate: true,
        mutable: true,
        option: None,
        slice: None,
    })
}

fn kir_value_kir(lowerer: &mut Lowerer<'_>, ty: &MonoTy) -> Result<KirTypeId, LowerError> {
    kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, ty)
}

pub(super) fn store_slot(
    lowerer: &mut Lowerer<'_>,
    slot: &LocalSlot,
    value: KirValId,
) -> Result<(), LowerError> {
    if let Some(option) = &slot.option {
        return store_option(lowerer, option, value);
    }
    if let Some(slice) = &slot.slice {
        let ptr = lowerer
            .builder
            .emit_op(KirOp::SlicePtr(value), vec![slice.ptr_value_kir])
            .map_err(build_error)?[0];
        store(lowerer, slice.ptr_slot, ptr)?;
        let len = lowerer
            .builder
            .emit_op(KirOp::SliceLen(value), vec![slice.len_ty])
            .map_err(build_error)?[0];
        store(lowerer, slice.len_slot, len)?;
        return Ok(());
    }
    if super::types::monoty_is_aggregate_like(lowerer.arena, &slot.ty)
        || matches!(slot.ty, MonoTy::Array { .. })
    {
        return copy_aggregate(lowerer, slot.ptr, value, &slot.ty, true, true);
    }
    store(lowerer, slot.ptr, value)
}

pub(super) fn load_slot(
    lowerer: &mut Lowerer<'_>,
    slot: &LocalSlot,
) -> Result<KirValId, LowerError> {
    if let Some(option) = &slot.option {
        return load_option(lowerer, option, &slot.ty);
    }
    if let Some(slice) = &slot.slice {
        let ptr = load_kir_ptr(lowerer, slice.ptr_slot, slice.ptr_value_kir)?;
        let len = load_kir_ptr(lowerer, slice.len_slot, slice.len_ty)?;
        return Ok(lowerer
            .builder
            .emit_op(
                KirOp::SliceMake {
                    ptr,
                    len,
                    slice_ty: slice.slice_kir,
                },
                vec![slice.slice_kir],
            )
            .map_err(build_error)?[0]);
    }
    load(lowerer, slot.ptr, slot.ty.clone())
}

pub(super) fn load_kir_ptr(
    lowerer: &mut Lowerer<'_>,
    ptr: KirValId,
    ty: KirTypeId,
) -> Result<KirValId, LowerError> {
    let results = lowerer
        .builder
        .emit_op(
            KirOp::MemLoad {
                mem: state_value(lowerer)?,
                ptr,
            },
            vec![ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("memory load produced no value"))
}

fn store_option(
    lowerer: &mut Lowerer<'_>,
    option: &OptionSlot,
    value: KirValId,
) -> Result<(), LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let flag = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(value), vec![bool_ty])
        .map_err(build_error)?[0];
    store(lowerer, option.flag_ptr, flag)?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(value), vec![option.val_kir])
        .map_err(build_error)?[0];
    store(lowerer, option.val_ptr, payload)
}

fn load_option(
    lowerer: &mut Lowerer<'_>,
    option: &OptionSlot,
    opt_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let flag = load(lowerer, option.flag_ptr, MonoTy::Bool)?;
    let payload = load(lowerer, option.val_ptr, option.inner_ty.clone())?;
    let opt_kir = kir_value_kir(lowerer, opt_ty)?;
    let then_param = lowerer.builder.alloc_value(option.val_kir);
    let then_region = lowerer
        .builder
        .begin_region(vec![then_param])
        .map_err(build_error)?;
    let some = lowerer
        .builder
        .emit_op(
            KirOp::OptionSome {
                val: then_param,
                opt_ty: opt_kir,
            },
            vec![opt_kir],
        )
        .map_err(build_error)?[0];
    lowerer
        .builder
        .finish_region(then_region, vec![some])
        .map_err(build_error)?;
    let else_param = lowerer.builder.alloc_value(option.val_kir);
    let else_region = lowerer
        .builder
        .begin_region(vec![else_param])
        .map_err(build_error)?;
    let none_value = lowerer
        .builder
        .emit_op(KirOp::OptionNone { opt_ty: opt_kir }, vec![opt_kir])
        .map_err(build_error)?[0];
    lowerer
        .builder
        .finish_region(else_region, vec![none_value])
        .map_err(build_error)?;
    let gamma = lowerer
        .builder
        .emit_gamma(
            flag,
            vec![payload],
            vec![then_region, else_region],
            vec![opt_kir],
        )
        .map_err(build_error)?;
    gamma
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("option pack produced no value"))
}

pub(super) fn store(
    lowerer: &mut Lowerer<'_>,
    ptr: KirValId,
    value: KirValId,
) -> Result<(), LowerError> {
    let results = lowerer
        .builder
        .emit_op(
            KirOp::MemStore {
                mem: state_value(lowerer)?,
                ptr,
                value,
            },
            vec![lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.first().copied();
    Ok(())
}

pub(super) fn load(
    lowerer: &mut Lowerer<'_>,
    ptr: KirValId,
    ty: MonoTy,
) -> Result<KirValId, LowerError> {
    if super::types::monoty_is_aggregate(&ty) {
        let inline_ty = super::types::kir_inline_aggregate_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            &ty,
        )?;
        let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: inline_ty,
            mutable: true,
        });
        let dest = lowerer
            .builder
            .emit_op(KirOp::StackSlot { elem_ty: inline_ty }, vec![dest_ptr_ty])
            .map_err(build_error)?[0];
        let src_mutable = lowerer
            .builder
            .value_type(ptr)
            .and_then(|ty| lowerer.builder.type_at(ty))
            .and_then(|ty| match ty {
                KirType::Ptr { mutable, .. } => Some(*mutable),
                _ => None,
            })
            .unwrap_or(true);
        copy_aggregate(lowerer, dest, ptr, &ty, true, src_mutable)?;
        return Ok(dest);
    }
    let ty_id = kir_value_kir(lowerer, &ty)?;
    let results = lowerer
        .builder
        .emit_op(
            KirOp::MemLoad {
                mem: state_value(lowerer)?,
                ptr,
            },
            vec![ty_id, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("memory load produced no value"))
}

/// Raw KIR-typed load for slots whose element type is only known as a
/// `KirTypeId` (error payloads recorded by the nested-throw exit slot).
pub(super) fn load_kir(
    lowerer: &mut Lowerer<'_>,
    ptr: KirValId,
    ty: KirTypeId,
) -> Result<KirValId, LowerError> {
    let results = lowerer
        .builder
        .emit_op(
            KirOp::MemLoad {
                mem: state_value(lowerer)?,
                ptr,
            },
            vec![ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("memory load produced no value"))
}

pub(super) fn alloc_kir_slot(
    lowerer: &mut Lowerer<'_>,
    elem_ty: KirTypeId,
    ptr_ty: KirTypeId,
) -> Result<KirValId, LowerError> {
    let results = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty }, vec![ptr_ty])
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("stack slot produced no pointer"))
}

pub(super) fn ptr_is_mutable(lowerer: &Lowerer<'_>, ptr: KirValId, fallback: bool) -> bool {
    lowerer
        .builder
        .value_type(ptr)
        .and_then(|ty| lowerer.builder.type_at(ty))
        .and_then(|ty| match ty {
            KirType::Ptr { mutable, .. } => Some(*mutable),
            _ => None,
        })
        .unwrap_or(fallback)
}

pub(super) fn copy_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: KirValId,
    src: KirValId,
    ty: &MonoTy,
    dest_mutable: bool,
    src_mutable: bool,
) -> Result<(), LowerError> {
    let dest_mutable = ptr_is_mutable(lowerer, dest, dest_mutable);
    let src_mutable = ptr_is_mutable(lowerer, src, src_mutable);
    let arena = lowerer.arena;
    if matches!(ty, MonoTy::Array { .. }) {
        return copy_array(lowerer, dest, src, ty, dest_mutable, src_mutable);
    }
    if let Some(info) = tagged_enum_info(arena, ty).cloned() {
        return copy_tagged_union(lowerer, dest, src, &info, dest_mutable, src_mutable);
    }
    let Some(fields) = arena.concrete_fields(ty) else {
        return Err(LowerError::new(format!(
            "aggregate copy requires an aggregate type: {ty:?} in `{}`",
            lowerer.current_function
        )));
    };
    let layout = arena.layout_of(ty)?;
    for (index, (_, field_ty)) in fields.iter().enumerate() {
        let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_from_mono(&mut lowerer.builder, arena, lowerer.mono, field_ty)?;
        let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: dest_mutable,
        });
        let src_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: src_mutable,
        });
        let dest_field = lowerer
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: dest,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![dest_ptr_ty],
            )
            .map_err(build_error)?
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("dest field address produced no pointer"))?;
        let src_field = lowerer
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: src,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![src_ptr_ty],
            )
            .map_err(build_error)?
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("source field address produced no pointer"))?;
        if matches!(field_ty, MonoTy::Array { .. }) {
            copy_array(
                lowerer,
                dest_field,
                src_field,
                field_ty,
                dest_mutable,
                src_mutable,
            )?;
        } else if monoty_is_aggregate_like(arena, field_ty) {
            copy_aggregate(
                lowerer,
                dest_field,
                src_field,
                field_ty,
                dest_mutable,
                src_mutable,
            )?;
        } else {
            let value = load(lowerer, src_field, field_ty.clone())?;
            store(lowerer, dest_field, value)?;
        }
    }
    Ok(())
}

fn copy_array(
    lowerer: &mut Lowerer<'_>,
    dest: KirValId,
    src: KirValId,
    ty: &MonoTy,
    dest_mutable: bool,
    src_mutable: bool,
) -> Result<(), LowerError> {
    let MonoTy::Array { elem, len } = ty else {
        return Err(LowerError::new("array copy requires an array type"));
    };
    let elem = (**elem).clone();
    let count = match len {
        super::mono::MonoArrayLen::Concrete(value) => *value,
        super::mono::MonoArrayLen::Param(_) => 0,
    };
    let elem_kir = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem)?;
    let (stride, _) = super::types::mono_size_align(lowerer.arena, &elem);
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: dest_mutable,
    });
    let src_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: src_mutable,
    });
    for index in 0..count {
        let index_value = lowerer
            .builder
            .emit_const_int(usize_ty, i128::from(index))
            .map_err(build_error)?;
        let dest_elem = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: dest,
                    index: index_value,
                    elem_stride: stride,
                },
                vec![dest_ptr_ty],
            )
            .map_err(build_error)?[0];
        let src_elem = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: src,
                    index: index_value,
                    elem_stride: stride,
                },
                vec![src_ptr_ty],
            )
            .map_err(build_error)?[0];
        if matches!(elem, MonoTy::Array { .. }) {
            copy_array(
                lowerer,
                dest_elem,
                src_elem,
                &elem,
                dest_mutable,
                src_mutable,
            )?;
        } else if monoty_is_aggregate_like(lowerer.arena, &elem) {
            copy_aggregate(
                lowerer,
                dest_elem,
                src_elem,
                &elem,
                dest_mutable,
                src_mutable,
            )?;
        } else {
            let value = load(lowerer, src_elem, elem.clone())?;
            store(lowerer, dest_elem, value)?;
        }
    }
    Ok(())
}

/// Copies the tag and every variant payload unconditionally. Inactive payload
/// bytes are copied as well; a tag-driven Gamma copy is the intended refinement
/// for wide unions or payloads that overlap distinct representations.
fn copy_tagged_union(
    lowerer: &mut Lowerer<'_>,
    dest: KirValId,
    src: KirValId,
    info: &super::mono::GlobalEnumInfo,
    dest_mutable: bool,
    src_mutable: bool,
) -> Result<(), LowerError> {
    let tag_elem = kir_type_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &info.backing_ty,
    )?;
    let dest_tag_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_elem,
        mutable: dest_mutable,
    });
    let src_tag_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_elem,
        mutable: src_mutable,
    });
    let dest_tag = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: dest }, vec![dest_tag_ty])
        .map_err(build_error)?[0];
    let src_tag = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: src }, vec![src_tag_ty])
        .map_err(build_error)?[0];
    let tag = load(lowerer, src_tag, info.backing_ty.clone())?;
    store(lowerer, dest_tag, tag)?;
    for (variant_index, (_, fields)) in info.variants.iter().enumerate() {
        let Some(offsets) = info.variant_offsets.get(variant_index) else {
            continue;
        };
        for (field_index, field_ty) in fields.iter().enumerate() {
            let Some(offset) = offsets.get(field_index).copied() else {
                continue;
            };
            let field_elem =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, field_ty)?;
            let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: field_elem,
                mutable: dest_mutable,
            });
            let src_ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: field_elem,
                mutable: src_mutable,
            });
            let dest_field = lowerer
                .builder
                .emit_op(
                    KirOp::VariantFieldPtr {
                        base_ptr: dest,
                        variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                        field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                        byte_offset: offset,
                    },
                    vec![dest_ptr_ty],
                )
                .map_err(build_error)?[0];
            let src_field = lowerer
                .builder
                .emit_op(
                    KirOp::VariantFieldPtr {
                        base_ptr: src,
                        variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                        field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                        byte_offset: offset,
                    },
                    vec![src_ptr_ty],
                )
                .map_err(build_error)?[0];
            if monoty_is_aggregate_like(lowerer.arena, field_ty) {
                copy_aggregate(
                    lowerer,
                    dest_field,
                    src_field,
                    field_ty,
                    dest_mutable,
                    src_mutable,
                )?;
            } else {
                let value = load(lowerer, src_field, field_ty.clone())?;
                store(lowerer, dest_field, value)?;
            }
        }
    }
    Ok(())
}

pub(super) fn state_value(lowerer: &Lowerer<'_>) -> Result<KirValId, LowerError> {
    lowerer
        .state
        .ok_or_else(|| LowerError::new("memory state is not initialized"))
}

pub(super) fn void(lowerer: &mut Lowerer<'_>) -> Result<KirValId, LowerError> {
    if let Some(value) = lowerer.void_value {
        Ok(value)
    } else {
        let value = lowerer.builder.alloc_value(lowerer.void_ty);
        lowerer.void_value = Some(value);
        Ok(value)
    }
}
