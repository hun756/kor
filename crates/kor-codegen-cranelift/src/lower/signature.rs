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
    let sret = sig_returns_via_sret(omega, lambda.sig, pointer_type)?;
    build_signature_parts(omega, lambda.sig, call_conv, pointer_type, sret)
}

pub(super) fn build_signature_of(
    omega: &Omega,
    sig: KirTypeId,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
) -> Result<Signature, CodegenError> {
    build_signature_parts(omega, sig, call_conv, pointer_type, false)
}

pub(super) fn build_indirect_signature_of(
    omega: &Omega,
    sig: KirTypeId,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
) -> Result<Signature, CodegenError> {
    let sret = sig_returns_via_sret(omega, sig, pointer_type)?;
    build_signature_parts(omega, sig, call_conv, pointer_type, sret)
}

/// An ABI result whose flattened component count exceeds Cranelift's
/// register multi-return limit travels through a hidden first pointer
/// parameter instead of return registers. `Option<slice>` (flag + ptr + len)
/// is the canonical case.
pub(super) fn sig_returns_via_sret(
    omega: &Omega,
    sig: KirTypeId,
    pointer_type: Type,
) -> Result<bool, CodegenError> {
    let Some(KirType::FnSig { results, .. }) = omega.types.get(sig) else {
        return Err(CodegenError::UnsupportedOp(
            "lambda signature is not a FnSig".into(),
        ));
    };
    let mut count = 0usize;
    for result in results {
        count += abi_param_count(omega, *result, pointer_type)?;
    }
    Ok(count > 2)
}

/// Number of ABI parameters `push_signature_types` emits for `ty`.
fn abi_param_count(
    omega: &Omega,
    ty: KirTypeId,
    pointer_type: Type,
) -> Result<usize, CodegenError> {
    match omega.types.get(ty) {
        Some(KirType::Result { ok, .. }) => Ok(1 + abi_param_count(omega, *ok, pointer_type)?),
        Some(KirType::Option(inner)) => {
            Ok(1 + option_payload_abi_count(omega, *inner, pointer_type)?)
        }
        Some(KirType::Slice { .. }) => Ok(2),
        Some(KirType::Linear(inner)) => abi_param_count(omega, *inner, pointer_type),
        _ => Ok(usize::from(clif_type(omega, ty, pointer_type)?.is_some())),
    }
}

fn option_payload_abi_count(
    omega: &Omega,
    ty: KirTypeId,
    pointer_type: Type,
) -> Result<usize, CodegenError> {
    match omega.types.get(ty) {
        Some(KirType::Slice { .. }) => Ok(2),
        Some(KirType::Linear(inner)) => option_payload_abi_count(omega, *inner, pointer_type),
        _ => Ok(usize::from(clif_type(omega, ty, pointer_type)?.is_some())),
    }
}

fn build_signature_parts(
    omega: &Omega,
    sig: KirTypeId,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
    sret: bool,
) -> Result<Signature, CodegenError> {
    let signature_type = omega
        .types
        .get(sig)
        .ok_or_else(|| CodegenError::UnsupportedOp("signature type is missing".into()))?;
    let KirType::FnSig { params, results } = signature_type else {
        return Err(CodegenError::UnsupportedOp("expected a FnSig type".into()));
    };
    let mut signature = Signature::new(call_conv);
    if sret {
        signature.params.push(AbiParam::new(pointer_type));
    }
    for param in params {
        push_signature_types(omega, *param, pointer_type, &mut signature.params)?;
    }
    if !sret {
        for result in results {
            push_signature_types(omega, *result, pointer_type, &mut signature.returns)?;
        }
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
            match omega.types.get(*inner) {
                Some(KirType::Slice { .. }) => {
                    out.push(AbiParam::new(pointer_type));
                    out.push(AbiParam::new(pointer_type));
                }
                Some(KirType::Linear(nested)) => {
                    push_option_payload_types(omega, *nested, pointer_type, out)?;
                }
                _ => {
                    if let Some(inner_ty) = clif_type(omega, *inner, pointer_type)? {
                        out.push(AbiParam::new(inner_ty));
                    }
                }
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

fn push_option_payload_types(
    omega: &Omega,
    ty: KirTypeId,
    pointer_type: Type,
    out: &mut Vec<AbiParam>,
) -> Result<(), CodegenError> {
    match omega.types.get(ty) {
        Some(KirType::Slice { .. }) => {
            out.push(AbiParam::new(pointer_type));
            out.push(AbiParam::new(pointer_type));
            Ok(())
        }
        Some(KirType::Linear(nested)) => {
            push_option_payload_types(omega, *nested, pointer_type, out)
        }
        _ => {
            if let Some(inner_ty) = clif_type(omega, ty, pointer_type)? {
                out.push(AbiParam::new(inner_ty));
            }
            Ok(())
        }
    }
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
        KirType::I128 | KirType::U128 => Ok(Some(types::I128)),
        KirType::Isize | KirType::Usize | KirType::Ptr { .. } => Ok(Some(pointer_type)),
        KirType::F32 => Ok(Some(types::F32)),
        KirType::F64 => Ok(Some(types::F64)),
        KirType::Linear(inner) | KirType::InteriorMut(inner) => {
            clif_type(omega, *inner, pointer_type)
        }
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
