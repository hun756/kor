//! Built-in intrinsic lowering (consume, size, raw and cast).

use super::aggregate::place_mutability;
use super::calls::mono_arg_of;
use super::lower_expr;
use crate::lower::memory::{store, void};
use crate::lower::mono::{MonoArg, MonoTy};
use crate::lower::types::{build_error, kir_field_from_mono};
use crate::lower::{LowerError, Lowerer};
use kor_hir::HirExprId;
use kor_kir::{KirOp, KirType, KirValId};

pub(super) fn lower_intrinsic_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    name: &str,
    args: &[HirExprId],
) -> Result<Option<KirValId>, LowerError> {
    let value = match name {
        "sizeOf" | "alignOf" => lower_layout_intrinsic(lowerer, expr, name == "sizeOf")?,
        "ptrNull" => lower_ptr_null_intrinsic(lowerer, expr)?,
        "ptrIsNull" => lower_ptr_is_null_intrinsic(lowerer, args)?,
        "ptrCast" => lower_ptr_cast_intrinsic(lowerer, expr, args)?,
        "ptrSlice" => lower_ptr_slice_intrinsic(lowerer, expr, args)?,
        "ptrAdd" => lower_ptr_add_intrinsic(lowerer, args)?,
        "ptrRead" => lower_ptr_read_intrinsic(lowerer, args)?,
        "ptrWrite" => lower_ptr_write_intrinsic(lowerer, args)?,
        _ => return Ok(None),
    };
    Ok(Some(value))
}

/// `consume(value)` evaluates its argument for the ownership effect only.
pub(crate) fn lower_consume_intrinsic(
    lowerer: &mut Lowerer<'_>,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    if let Some(arg) = args.first() {
        let _ = lower_expr(lowerer, *arg)?;
    }
    void(lowerer)
}

fn lower_layout_intrinsic(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    is_size: bool,
) -> Result<KirValId, LowerError> {
    let mono = intrinsic_type_mono(lowerer, expr)?;
    let layout = lowerer.arena.layout_of(&mono)?;
    let value = if is_size { layout.size } else { layout.align };
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    lowerer
        .builder
        .emit_const_int(usize_ty, i128::from(value))
        .map_err(build_error)
}

fn lower_ptr_null_intrinsic(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let mono = intrinsic_type_mono(lowerer, expr)?;
    let pointee = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee,
        mutable: true,
    });
    Ok(lowerer
        .builder
        .emit_op(KirOp::PtrNull { ptr_ty }, vec![ptr_ty])
        .map_err(build_error)?[0])
}

fn lower_ptr_is_null_intrinsic(
    lowerer: &mut Lowerer<'_>,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(arg) = args.first() else {
        return Err(LowerError::new("ptrIsNull expects one argument"));
    };
    let pointer = lower_expr(lowerer, *arg)?;
    let bool_ty = lowerer.builder.ty_bool();
    Ok(lowerer
        .builder
        .emit_op(KirOp::PtrIsNull(pointer), vec![bool_ty])
        .map_err(build_error)?[0])
}

fn lower_ptr_cast_intrinsic(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(arg) = args.first() else {
        return Err(LowerError::new("ptrCast expects one argument"));
    };
    let pointer = lower_expr(lowerer, *arg)?;
    let mono = intrinsic_type_mono(lowerer, expr)?;
    let pointee = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let source_mutable = match lowerer.expr_ty(*arg) {
        MonoTy::Ptr { mutable, .. } => mutable,
        _ => true,
    };
    let dst_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee,
        mutable: source_mutable,
    });
    Ok(lowerer
        .builder
        .emit_op(
            KirOp::PtrCast {
                ptr: pointer,
                dst_ptr_ty,
            },
            vec![dst_ptr_ty],
        )
        .map_err(build_error)?[0])
}

fn lower_ptr_slice_intrinsic(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(pointer_expr) = args.first() else {
        return Err(LowerError::new("ptrSlice expects a pointer and a length"));
    };
    let Some(length_expr) = args.get(1) else {
        return Err(LowerError::new("ptrSlice expects a pointer and a length"));
    };
    let pointer = lower_expr(lowerer, *pointer_expr)?;
    let length = lower_expr(lowerer, *length_expr)?;
    let mono = intrinsic_type_mono(lowerer, expr)?;
    let elem_kir = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let slice_ty = lowerer.builder.ty(KirType::Slice {
        elem: elem_kir,
        mutable: false,
    });
    Ok(lowerer
        .builder
        .emit_op(
            KirOp::SliceMake {
                ptr: pointer,
                len: length,
                slice_ty,
            },
            vec![slice_ty],
        )
        .map_err(build_error)?[0])
}

fn lower_ptr_add_intrinsic(
    lowerer: &mut Lowerer<'_>,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(pointer_expr) = args.first() else {
        return Err(LowerError::new("ptrAdd expects a pointer and an index"));
    };
    let Some(index_expr) = args.get(1) else {
        return Err(LowerError::new("ptrAdd expects a pointer and an index"));
    };
    let (element, mutable) = match lowerer.expr_ty(*pointer_expr) {
        MonoTy::Ptr { inner, mutable, .. } => (*inner, mutable),
        _ => return Err(LowerError::new("ptrAdd pointer type is not a pointer")),
    };
    let pointer = lower_expr(lowerer, *pointer_expr)?;
    let index = lower_expr(lowerer, *index_expr)?;
    let stride = crate::lower::types::mono_size_align(lowerer.arena, &element)
        .0
        .max(1);
    let elem_kir =
        kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &element)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable,
    });
    Ok(lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr: pointer,
                index,
                elem_stride: stride,
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?[0])
}

fn lower_ptr_read_intrinsic(
    lowerer: &mut Lowerer<'_>,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(pointer_expr) = args.first() else {
        return Err(LowerError::new("ptrRead expects one argument"));
    };
    let value_ty = match lowerer.expr_ty(*pointer_expr) {
        MonoTy::Ptr { inner, .. } => *inner,
        _ => return Err(LowerError::new("ptrRead operand is not a pointer")),
    };
    let pointer = lower_expr(lowerer, *pointer_expr)?;
    if crate::lower::types::monoty_is_aggregate_like(lowerer.arena, &value_ty) {
        let inline_ty = crate::lower::types::kir_inline_aggregate_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            &value_ty,
        )?;
        let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: inline_ty,
            mutable: true,
        });
        let dest = lowerer
            .builder
            .emit_op(KirOp::StackSlot { elem_ty: inline_ty }, vec![dest_ptr_ty])
            .map_err(build_error)?[0];
        crate::lower::memory::copy_aggregate(lowerer, dest, pointer, &value_ty, true, true)?;
        Ok(dest)
    } else {
        Ok(crate::lower::memory::load(lowerer, pointer, value_ty)?)
    }
}

fn lower_ptr_write_intrinsic(
    lowerer: &mut Lowerer<'_>,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let Some(pointer_expr) = args.first() else {
        return Err(LowerError::new("ptrWrite expects a pointer and a value"));
    };
    let Some(value_expr) = args.get(1) else {
        return Err(LowerError::new("ptrWrite expects a pointer and a value"));
    };
    let pointer = lower_expr(lowerer, *pointer_expr)?;
    let value_ty = lowerer.expr_ty(*value_expr);
    let value = lower_expr(lowerer, *value_expr)?;
    if crate::lower::types::monoty_is_aggregate_like(lowerer.arena, &value_ty) {
        let src_mutable = place_mutability(lowerer, *value_expr);
        crate::lower::memory::copy_aggregate(
            lowerer,
            pointer,
            value,
            &value_ty,
            true,
            src_mutable,
        )?;
    } else {
        store(lowerer, pointer, value)?;
    }
    void(lowerer)
}

fn intrinsic_type_mono(lowerer: &mut Lowerer<'_>, expr: HirExprId) -> Result<MonoTy, LowerError> {
    let Some(arg) = lowerer
        .typed
        .instantiated_calls
        .get(&expr)
        .and_then(|args| args.first())
        .cloned()
    else {
        return Err(LowerError::new("intrinsic type argument is missing"));
    };
    match mono_arg_of(lowerer, &arg) {
        MonoArg::Ty(ty) => Ok(crate::lower::mono::substitute_mono_ty(&ty, &lowerer.subst)),
        _ => Err(LowerError::new("intrinsic type argument is not a type")),
    }
}
