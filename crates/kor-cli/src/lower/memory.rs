//! Stack slots and linear memory-state helpers.

use kor_kir::{KirOp, KirType, KirTypeId, KirValId};
use kor_sema::Ty;

use super::types::{build_error, kir_field_type, kir_type};
use super::{LocalSlot, LowerError, Lowerer};

pub(super) fn alloc_slot(lowerer: &mut Lowerer<'_>, ty: &Ty) -> Result<LocalSlot, LowerError> {
    let elem_ty = kir_type(lowerer, ty)?;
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
    })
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
    ty: Ty,
) -> Result<KirValId, LowerError> {
    let ty_id = kir_type(lowerer, &ty)?;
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
    ty: &Ty,
) -> Result<(), LowerError> {
    let Ty::Aggregate(type_id) = ty else {
        return Err(LowerError::new("aggregate copy requires an aggregate type"));
    };
    let Some(info) = lowerer.typed.types.get(*type_id).cloned() else {
        return Err(LowerError::new("aggregate copy has no type layout"));
    };
    for (index, (_, field_ty)) in info.fields.iter().enumerate() {
        let offset = info.layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_type(lowerer, field_ty)?;
        let ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let dest_field = lowerer
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: dest,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![ptr_ty],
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
                vec![ptr_ty],
            )
            .map_err(build_error)?
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("source field address produced no pointer"))?;
        if matches!(field_ty, Ty::Aggregate(_)) {
            copy_aggregate(lowerer, dest_field, src_field, field_ty)?;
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
