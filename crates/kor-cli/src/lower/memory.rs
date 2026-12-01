//! Stack slots and linear memory-state helpers.

use kor_kir::{KirOp, KirType, KirValId};
use kor_sema::Ty;

use super::types::{build_error, kir_type};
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
    lowerer.linear_ops = lowerer.linear_ops.saturating_add(1);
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
