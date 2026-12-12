//! Cranelift signatures and KIR-to-machine type mapping.

use cranelift_codegen::ir::{AbiParam, Signature, Type, types};
use kor_kir::{KirLambda, KirType, KirTypeId, Omega};

use crate::CodegenError;

pub(super) fn build_signature(
    omega: &Omega,
    lambda: &KirLambda,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
) -> Result<Signature, CodegenError> {
    let signature_type = omega
        .types
        .get(lambda.sig)
        .ok_or_else(|| CodegenError::UnsupportedOp("lambda signature type is missing".into()))?;
    let KirType::FnSig { params, results } = signature_type else {
        return Err(CodegenError::UnsupportedOp(
            "lambda signature is not a FnSig".into(),
        ));
    };
    let mut signature = Signature::new(call_conv);
    for param in params {
        push_signature_types(omega, *param, pointer_type, &mut signature.params)?;
    }
    for result in results {
        push_signature_types(omega, *result, pointer_type, &mut signature.returns)?;
    }
    Ok(signature)
}

pub(super) fn build_signature_of(
    omega: &Omega,
    sig: KirTypeId,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
) -> Result<Signature, CodegenError> {
    let signature_type = omega
        .types
        .get(sig)
        .ok_or_else(|| CodegenError::UnsupportedOp("signature type is missing".into()))?;
    let KirType::FnSig { params, results } = signature_type else {
        return Err(CodegenError::UnsupportedOp("expected a FnSig type".into()));
    };
    let mut signature = Signature::new(call_conv);
    for param in params {
        push_signature_types(omega, *param, pointer_type, &mut signature.params)?;
    }
    for result in results {
        push_signature_types(omega, *result, pointer_type, &mut signature.returns)?;
    }
    Ok(signature)
}

fn push_signature_types(
    omega: &Omega,
    ty: KirTypeId,
    pointer_type: Type,
    out: &mut Vec<AbiParam>,
) -> Result<(), CodegenError> {
    match omega.types.get(ty) {
        Some(KirType::Result { ok, err }) => {
            let _ = err;
            out.push(AbiParam::new(types::I64));
            if let Some(ok_ty) = clif_type(omega, *ok, pointer_type)? {
                out.push(AbiParam::new(ok_ty));
            }
        }
        Some(KirType::Option(inner)) => {
            out.push(AbiParam::new(types::I8));
            if let Some(inner_ty) = clif_type(omega, *inner, pointer_type)? {
                out.push(AbiParam::new(inner_ty));
            }
        }
        Some(KirType::Slice { .. }) => {
            out.push(AbiParam::new(pointer_type));
            out.push(AbiParam::new(pointer_type));
        }
        _ => {
            if let Some(clif) = clif_type(omega, ty, pointer_type)? {
                out.push(AbiParam::new(clif));
            }
        }
    }
    Ok(())
}

pub(super) fn clif_type(
    omega: &Omega,
    ty: KirTypeId,
    pointer_type: Type,
) -> Result<Option<Type>, CodegenError> {
    let ty = omega
        .types
        .get(ty)
        .ok_or_else(|| CodegenError::UnsupportedOp("unknown KIR type".into()))?;
    match ty {
        KirType::Void | KirType::State(_) => Ok(None),
        KirType::Bool => Ok(Some(types::I8)),
        KirType::I8 | KirType::U8 => Ok(Some(types::I8)),
        KirType::I16 | KirType::U16 => Ok(Some(types::I16)),
        KirType::I32 | KirType::U32 => Ok(Some(types::I32)),
        KirType::I64 | KirType::U64 => Ok(Some(types::I64)),
        KirType::Isize | KirType::Usize | KirType::Ptr { .. } => Ok(Some(pointer_type)),
        KirType::F32 => Ok(Some(types::F32)),
        KirType::F64 => Ok(Some(types::F64)),
        KirType::Linear(inner) => clif_type(omega, *inner, pointer_type),
        KirType::Simd { elem, lanes } => {
            let elem_ty = omega.types.get(*elem);
            let clif = match (elem_ty, *lanes) {
                (Some(KirType::I8 | KirType::U8), 16) => types::I8X16,
                (Some(KirType::I16 | KirType::U16), 8) => types::I16X8,
                (Some(KirType::I32 | KirType::U32), 4) => types::I32X4,
                (Some(KirType::I64 | KirType::U64), 2) => types::I64X2,
                (Some(KirType::F32), 4) => types::F32X4,
                (Some(KirType::F64), 2) => types::F64X2,
                _ => {
                    return Err(CodegenError::UnsupportedOp(
                        "invalid SIMD elem/lane combination".into(),
                    ));
                }
            };
            Ok(Some(clif))
        }
        KirType::Struct { .. } => Err(CodegenError::UnsupportedOp(
            "aggregate values must be accessed through FieldPtr".into(),
        )),
        KirType::TaggedUnion { .. } => Err(CodegenError::UnsupportedOp(
            "tagged union values must be accessed through VariantFieldPtr".into(),
        )),
        KirType::Array { .. } => Err(CodegenError::UnsupportedOp(
            "array values must be accessed through ElemPtr".into(),
        )),
        KirType::Slice { .. } => Err(CodegenError::UnsupportedOp(
            "slice values are expanded into pointer and length components".into(),
        )),
        KirType::Option(_) => Err(CodegenError::UnsupportedOp(
            "option values are expanded into flag and payload components".into(),
        )),
        KirType::Result { .. } | KirType::FnSig { .. } => Err(CodegenError::UnsupportedOp(
            "aggregate and function-pointer values are not lowered by Tier-1".into(),
        )),
    }
}
