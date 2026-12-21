//! Scalar, string and const-parameter literal lowering.

use super::mono_kir;
use crate::lower::mono::MonoTy;
use crate::lower::types::build_error;
use crate::lower::{LowerError, Lowerer};
use kor_base::SymId;
use kor_kir::{KirOp, KirType, KirValId};

pub(super) fn lower_string_lit(
    lowerer: &mut Lowerer<'_>,
    text: SymId,
    bytes: &[u8],
) -> Result<KirValId, LowerError> {
    let delta = if let Some(delta) = lowerer.rodata.get(&text).copied() {
        delta
    } else {
        let name = format!("__kor_rodata_{}", lowerer.rodata_counter);
        lowerer.rodata_counter += 1;
        let delta = lowerer.builder.add_delta(name, bytes.to_vec());
        lowerer.rodata.insert(text, delta);
        delta
    };
    let u8_ty = lowerer.builder.ty_u8();
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let ptr = lowerer
        .builder
        .emit_op(KirOp::GlobalDataAddr { delta }, vec![ptr_ty])
        .map_err(build_error)?[0];
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let len = lowerer
        .builder
        .emit_const_int(usize_ty, bytes.len() as i128)
        .map_err(build_error)?;
    let slice_ty = lowerer.builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    lowerer
        .builder
        .emit_op(KirOp::SliceMake { ptr, len, slice_ty }, vec![slice_ty])
        .map_err(build_error)?
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("string slice produced no value"))
}

pub(super) fn lower_const_value(
    lowerer: &mut Lowerer<'_>,
    ty: &MonoTy,
    value: kor_sema::ConstVal,
) -> Result<KirValId, LowerError> {
    match value {
        kor_sema::ConstVal::Int(value) => {
            let ty_id = mono_kir(lowerer, ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)
        }
        kor_sema::ConstVal::Bool(value) => {
            lowerer.builder.emit_const_bool(value).map_err(build_error)
        }
        kor_sema::ConstVal::Param(_) => Err(LowerError::new(
            "const generic parameter is not resolved at runtime",
        )),
        kor_sema::ConstVal::Symbol(_) => Err(LowerError::new("an enum tag is not a runtime value")),
    }
}

pub(super) fn lower_int_lit(
    lowerer: &mut Lowerer<'_>,
    value: i128,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    // Sema gives every integer literal a concrete width (`U8`, `U32`, `Usize`,
    // `I64`, …) and the constant must be emitted at exactly that width, or the
    // Cranelift operand types disagree with the operation they feed. Only a
    // literal whose type sema never resolved falls back, and it falls back to a
    // representable integer rather than the void-shaped mapping `Never` has.
    let ty = match ty {
        MonoTy::Void | MonoTy::Never => MonoTy::I32,
        other => other.clone(),
    };
    let ty_id = mono_kir(lowerer, &ty)?;
    lowerer
        .builder
        .emit_const_int(ty_id, value)
        .map_err(build_error)
}

pub(super) fn lower_byte_lit(lowerer: &mut Lowerer<'_>, value: u8) -> Result<KirValId, LowerError> {
    let ty_id = lowerer.builder.ty_u8();
    lowerer
        .builder
        .emit_const_int(ty_id, i128::from(value))
        .map_err(build_error)
}

pub(super) fn lower_bool_lit(
    lowerer: &mut Lowerer<'_>,
    value: bool,
) -> Result<KirValId, LowerError> {
    lowerer.builder.emit_const_bool(value).map_err(build_error)
}

pub(super) fn lower_float_lit(
    lowerer: &mut Lowerer<'_>,
    value: f64,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let ty_id = mono_kir(lowerer, ty)?;
    let bits = if matches!(ty, MonoTy::F32) {
        u64::from((value as f32).to_bits())
    } else {
        value.to_bits()
    };
    let results = lowerer
        .builder
        .emit_op(KirOp::ConstFloat { ty: ty_id, bits }, vec![ty_id])
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("float literal produced no value"))
}
