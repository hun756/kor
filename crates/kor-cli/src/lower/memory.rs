//! Stack slots and linear memory-state helpers.

use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use super::mono::MonoTy;
use super::types::{build_error, kir_field_from_mono, kir_type_from_mono, monoty_is_aggregate};
use super::{LocalSlot, LowerError, Lowerer, OptionSlot, SliceSlot};

pub(super) fn alloc_slot(lowerer: &mut Lowerer<'_>, ty: &MonoTy) -> Result<LocalSlot, LowerError> {
    if let MonoTy::Option(inner) = ty {
        let val_kir = kir_value_kir(lowerer, inner)?;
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
        let elem_kir = kir_value_kir(lowerer, elem)?;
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
    let elem_ty = kir_value_kir(lowerer, ty)?;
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

pub(super) fn copy_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: KirValId,
    src: KirValId,
    ty: &MonoTy,
    dest_mutable: bool,
    src_mutable: bool,
) -> Result<(), LowerError> {
    let arena = lowerer.arena;
    let Some(fields) = arena.concrete_fields(ty) else {
        return Err(LowerError::new("aggregate copy requires an aggregate type"));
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
        if monoty_is_aggregate(field_ty) {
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
