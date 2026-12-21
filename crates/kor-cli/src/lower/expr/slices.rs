//! Array, slice, subslice and indexed place lowering.

use super::{lower_expr, mono_kir};
use crate::lower::memory::{alloc_kir_slot, load, state_value, store};
use crate::lower::mono::{MonoArg, MonoTy};
use crate::lower::types::{build_error, kir_field_from_mono, mono_size_align};
use crate::lower::{LowerError, Lowerer};
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirType, KirValId};

fn elem_stride_of(lowerer: &Lowerer<'_>, ty: &MonoTy) -> u32 {
    match ty {
        MonoTy::Bool | MonoTy::I8 | MonoTy::U8 => 1,
        MonoTy::I16 | MonoTy::U16 => 2,
        MonoTy::I32 | MonoTy::U32 | MonoTy::F32 => 4,
        MonoTy::Option(inner) => elem_stride_of(lowerer, inner).saturating_add(1),
        _ => mono_size_align(lowerer.arena, ty).0,
    }
}

pub(super) fn lower_array_lit(
    lowerer: &mut Lowerer<'_>,
    elems: &[HirExprId],
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let array_ty = lowerer.expr_ty(expr);
    let (elem_ty, _len) = match array_ty {
        MonoTy::Array { elem, len } => (*elem, len),
        _ => return Err(LowerError::new("array literal has no array type")),
    };
    let array_kir = mono_kir(lowerer, &lowerer.expr_ty(expr))?;
    let slot_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: array_kir,
        mutable: true,
    });
    let base = alloc_kir_slot(lowerer, array_kir, slot_ty)?;
    let mut lowered = Vec::with_capacity(elems.len());
    for element in elems {
        lowered.push(lower_expr(lowerer, *element)?);
    }
    write_array_elements(lowerer, base, &elem_ty, lowered.into_iter())?;
    Ok(base)
}

pub(super) fn lower_array_repeat(
    lowerer: &mut Lowerer<'_>,
    value: HirExprId,
    count: u64,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let array_ty = lowerer.expr_ty(expr);
    let elem_ty = match array_ty {
        MonoTy::Array { elem, .. } => *elem,
        _ => return Err(LowerError::new("array repeat has no array type")),
    };
    let array_kir = mono_kir(lowerer, &lowerer.expr_ty(expr))?;
    let slot_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: array_kir,
        mutable: true,
    });
    let base = alloc_kir_slot(lowerer, array_kir, slot_ty)?;
    let repeated = lower_expr(lowerer, value)?;
    let values = std::iter::repeat_n(repeated, count as usize).collect::<Vec<_>>();
    write_array_elements(lowerer, base, &elem_ty, values.into_iter())?;
    Ok(base)
}

fn write_array_elements(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    elem_ty: &MonoTy,
    values: impl Iterator<Item = KirValId>,
) -> Result<(), LowerError> {
    let elem_kir = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: true,
    });
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let stride = elem_stride_of(lowerer, elem_ty);
    for (index, value) in values.enumerate() {
        let index_value = lowerer
            .builder
            .emit_const_int(usize_ty, index as i128)
            .map_err(build_error)?;
        let ptr = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: base,
                    index: index_value,
                    elem_stride: stride,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        store(lowerer, ptr, value)?;
    }
    Ok(())
}

pub(super) fn lower_subslice(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    start: Option<HirExprId>,
    end: Option<HirExprId>,
    inclusive: bool,
) -> Result<KirValId, LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let (base_ptr, base_mutable, len_value, elem_ty) = match base_ty {
        MonoTy::Array { elem, len } => {
            let value = lower_expr(lowerer, base)?;
            let base_mutable = match lowerer
                .builder
                .value_type(value)
                .and_then(|ty| lowerer.builder.type_at(ty))
            {
                Some(KirType::Ptr { mutable, .. }) => *mutable,
                _ => true,
            };
            let len_value = lowerer
                .builder
                .emit_const_int(usize_ty, i128::from(mono_len_value(&len)))
                .map_err(build_error)?;
            (value, base_mutable, len_value, *elem)
        }
        MonoTy::Slice { elem, mutable } => {
            let value = lower_expr(lowerer, base)?;
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: elem_kir,
                mutable,
            });
            let base_ptr = lowerer
                .builder
                .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                .map_err(build_error)?[0];
            let len_value = lowerer
                .builder
                .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                .map_err(build_error)?[0];
            (base_ptr, mutable, len_value, *elem)
        }
        _ => return Err(LowerError::new("subslice base is not an array or slice")),
    };
    let start_value = match start {
        Some(start) => lower_expr(lowerer, start)?,
        None => lowerer
            .builder
            .emit_const_int(usize_ty, 0)
            .map_err(build_error)?,
    };
    let end_value = match end {
        Some(end) => lower_expr(lowerer, end)?,
        None => len_value,
    };
    let state = state_value(lowerer)?;
    let checked_state = lowerer
        .builder
        .emit_op(
            KirOp::SliceBoundsCheck {
                start: start_value,
                end: end_value,
                len: len_value,
                inclusive,
                state,
            },
            vec![lowerer.state_ty],
        )
        .map_err(build_error)?[0];
    lowerer.state = Some(checked_state);
    let elem_kir =
        kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: base_mutable,
    });
    let new_ptr = lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr,
                index: start_value,
                elem_stride: elem_stride_of(lowerer, &elem_ty),
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?[0];
    let diff = lowerer
        .builder
        .emit_op(KirOp::SubWrap(end_value, start_value), vec![usize_ty])
        .map_err(build_error)?[0];
    let new_len = if inclusive {
        let one = lowerer
            .builder
            .emit_const_int(usize_ty, 1)
            .map_err(build_error)?;
        lowerer
            .builder
            .emit_op(KirOp::AddWrap(diff, one), vec![usize_ty])
            .map_err(build_error)?[0]
    } else {
        diff
    };
    let slice_ty = lowerer.builder.ty(KirType::Slice {
        elem: elem_kir,
        mutable: false,
    });
    lowerer
        .builder
        .emit_op(
            KirOp::SliceMake {
                ptr: new_ptr,
                len: new_len,
                slice_ty,
            },
            vec![slice_ty],
        )
        .map_err(build_error)?
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("subslice produced no value"))
}

pub(super) fn lower_index_ptr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    index: HirExprId,
) -> Result<(KirValId, MonoTy), LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    if let MonoTy::Ptr { inner, mutable, .. } = &base_ty {
        let elem_ty = (**inner).clone();
        let mutable = *mutable;
        let base_ptr = lower_expr(lowerer, base)?;
        let index_value = lower_expr(lowerer, index)?;
        let elem_kir =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem_ty)?;
        let ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: elem_kir,
            mutable,
        });
        let ptr = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr,
                    index: index_value,
                    elem_stride: elem_stride_of(lowerer, &elem_ty),
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        return Ok((ptr, elem_ty));
    }
    let (base_ptr, len_value, elem_ty) = match base_ty {
        MonoTy::Array { elem, len } => {
            let value = lower_expr(lowerer, base)?;
            let len_value = lowerer
                .builder
                .emit_const_int(usize_ty, i128::from(mono_len_value(&len)))
                .map_err(build_error)?;
            (value, len_value, *elem)
        }
        MonoTy::Slice { elem, mutable } => {
            let value = lower_expr(lowerer, base)?;
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: elem_kir,
                mutable,
            });
            let base_ptr = lowerer
                .builder
                .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                .map_err(build_error)?[0];
            let len_value = lowerer
                .builder
                .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                .map_err(build_error)?[0];
            (base_ptr, len_value, *elem)
        }
        _ => return Err(LowerError::new("indexed value is not an array or slice")),
    };
    let pointer_mutable = match lowerer
        .builder
        .value_type(base_ptr)
        .and_then(|id| lowerer.builder.type_at(id))
    {
        Some(KirType::Ptr { mutable, .. }) => *mutable,
        _ => true,
    };
    let index_value = lower_expr(lowerer, index)?;
    lowerer
        .builder
        .emit_op(
            KirOp::BoundsCheck {
                index: index_value,
                len: len_value,
            },
            vec![],
        )
        .map_err(build_error)?;
    let elem_kir =
        kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: pointer_mutable,
    });
    let ptr = lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr,
                index: index_value,
                elem_stride: elem_stride_of(lowerer, &elem_ty),
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?[0];
    Ok((ptr, elem_ty))
}

pub(super) fn mono_len_value(len: &crate::lower::mono::MonoArrayLen) -> u64 {
    match len {
        crate::lower::mono::MonoArrayLen::Concrete(value) => *value,
        crate::lower::mono::MonoArrayLen::Param(_) => 0,
    }
}

pub(super) fn lower_repeat_count(
    lowerer: &Lowerer<'_>,
    count: HirExprId,
) -> Result<u64, LowerError> {
    if let Some(value) = lowerer.typed.meta_refs.get(&count) {
        return match value {
            kor_sema::ConstVal::Int(value) => u64::try_from(*value)
                .map_err(|_| LowerError::new("array repeat count is out of range")),
            kor_sema::ConstVal::Bool(_)
            | kor_sema::ConstVal::Symbol(_)
            | kor_sema::ConstVal::Param(_) => {
                Err(LowerError::new("array repeat count is not an integer"))
            }
        };
    }
    if let Some(index) = lowerer.typed.const_param_refs.get(&count).copied() {
        return match lowerer.subst.get(index as usize) {
            Some(MonoArg::ConstInt(value)) => u64::try_from(*value)
                .map_err(|_| LowerError::new("array repeat count is out of range")),
            _ => Err(LowerError::new(
                "array repeat count did not resolve to a constant",
            )),
        };
    }
    match lowerer.hir.exprs.get(count).map(|expr| &expr.kind) {
        Some(HirExprKind::IntLit(value)) if *value >= 0 => Ok(*value as u64),
        _ => Err(LowerError::new("array repeat count is not a constant")),
    }
}

pub(crate) fn lower_index(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    index: HirExprId,
) -> Result<KirValId, LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let elem_ty = match base_ty {
        MonoTy::Array { elem, .. }
        | MonoTy::Slice { elem, .. }
        | MonoTy::Ptr { inner: elem, .. } => *elem,
        _ => {
            return Err(LowerError::new(
                "indexed value is not an array, slice or pointer",
            ));
        }
    };
    let (ptr, _) = lower_index_ptr(lowerer, base, index)?;
    load(lowerer, ptr, elem_ty)
}
