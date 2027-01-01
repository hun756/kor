//! Aggregate construction and projection: Option and Result values.

use cranelift_codegen::ir::{InstBuilder, types};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome, OkVal};

use super::{single_lowered, single_scalar};

fn ok_val_of(lowered: LoweredVal) -> Result<OkVal, CodegenError> {
    match lowered {
        LoweredVal::Void => Ok(OkVal::None),
        LoweredVal::Scalar(value) => Ok(OkVal::Scalar(value)),
        LoweredVal::Option { is_some, val } => Ok(OkVal::Option { is_some, val }),
        LoweredVal::OptionSlice { is_some, ptr, len } => {
            Ok(OkVal::OptionSlice { is_some, ptr, len })
        }
        LoweredVal::Slice { ptr, len } => Ok(OkVal::Slice { ptr, len }),
        LoweredVal::Result { .. } => Err(CodegenError::UnsupportedOp(
            "nested result success payload".into(),
        )),
    }
}

fn lowered_of_ok_val(ok: OkVal) -> LoweredVal {
    match ok {
        OkVal::None => LoweredVal::Void,
        OkVal::Scalar(value) => LoweredVal::Scalar(value),
        OkVal::Option { is_some, val } => LoweredVal::Option { is_some, val },
        OkVal::OptionSlice { is_some, ptr, len } => LoweredVal::OptionSlice { is_some, ptr, len },
        OkVal::Slice { ptr, len } => LoweredVal::Slice { ptr, len },
    }
}

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_agg(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::ResultOk { ok_val, result_ty } => {
                self.lower_result_ok(*ok_val, *result_ty, results)
            }
            KirOp::ResultErr { err_val, result_ty } => {
                self.lower_result_err(*err_val, *result_ty, results)
            }
            KirOp::ResultIsOk(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { is_ok, .. } => Ok(single_scalar(is_ok)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultIsOk operand is not a result value".into(),
                    )),
                }
            }
            KirOp::ResultUnwrapOk(value) => {
                let _result = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { ok_val, .. } => {
                        Ok(single_lowered(lowered_of_ok_val(ok_val)))
                    }
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultUnwrapOk operand is not a result value".into(),
                    )),
                }
            }
            KirOp::ResultUnwrapErr(value) => {
                let result = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Result { err_val, .. } => {
                        Ok(single_lowered(self.scalar_or_void(result, Some(err_val))?))
                    }
                    _ => Err(CodegenError::UnsupportedOp(
                        "ResultUnwrapErr operand is not a result value".into(),
                    )),
                }
            }
            KirOp::OptionSome { val, opt_ty } => {
                let _ = opt_ty;
                let _ = self.single_result(results)?;
                let is_some = self.builder.ins().iconst(types::I8, 1);
                match self.value(*val)? {
                    LoweredVal::Slice { ptr, len } => Ok(single_lowered(LoweredVal::OptionSlice {
                        is_some,
                        ptr,
                        len,
                    })),
                    LoweredVal::Scalar(payload) => Ok(single_lowered(LoweredVal::Option {
                        is_some,
                        val: payload,
                    })),
                    _ => Err(CodegenError::UnsupportedOp(
                        "OptionSome payload is not a runtime value".into(),
                    )),
                }
            }
            KirOp::OptionNone { opt_ty } => {
                let _ = self.single_result(results)?;
                let Some(KirType::Option(inner)) = self.omega.types.get(*opt_ty) else {
                    return Err(CodegenError::UnsupportedOp(
                        "OptionNone type is not an option".into(),
                    ));
                };
                let inner = *inner;
                let is_some = self.builder.ins().iconst(types::I8, 0);
                if self.is_slice_like(inner) {
                    let ptr = self.builder.ins().iconst(self.pointer_type, 0);
                    let len = self.builder.ins().iconst(self.pointer_type, 0);
                    return Ok(single_lowered(LoweredVal::OptionSlice {
                        is_some,
                        ptr,
                        len,
                    }));
                }
                let inner_ty = self.omega.types.get(inner).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload type is missing".into())
                })?;
                let clif = self.clif_type_id(inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                let val = self.zero_value(&inner_ty, clif)?;
                Ok(single_lowered(LoweredVal::Option { is_some, val }))
            }
            KirOp::OptionIsSome(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Option { is_some, .. }
                    | LoweredVal::OptionSlice { is_some, .. } => Ok(single_scalar(is_some)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "OptionIsSome operand is not an option".into(),
                    )),
                }
            }
            KirOp::OptionUnwrap(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::OptionSlice { ptr, len, .. } => {
                        Ok(single_lowered(LoweredVal::Slice { ptr, len }))
                    }
                    LoweredVal::Option { val, .. } => Ok(single_scalar(val)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "OptionUnwrap operand is not an option".into(),
                    )),
                }
            }
            _ => Err(CodegenError::UnsupportedOp(
                "operation outside the aggregate family passed to aggregate lowering".into(),
            )),
        }
    }

    fn lower_result_ok(
        &mut self,
        ok_val: Option<KirValId>,
        result_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let Some(KirType::Result { ok, err }) = self.omega.types.get(result_ty).cloned() else {
            return Err(CodegenError::UnsupportedOp(
                "ResultOk result type is not a result".into(),
            ));
        };
        let _ = ok;
        let is_ok = self.builder.ins().iconst(types::I8, 1);
        let ok_value = match ok_val {
            Some(value) => ok_val_of(self.value(value)?)?,
            None => OkVal::None,
        };
        let err_ty = self.clif_type_id(err)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
        })?;
        let err_val = self.builder.ins().iconst(err_ty, 0);
        Ok(single_lowered(LoweredVal::Result {
            is_ok,
            ok_val: ok_value,
            err_val,
        }))
    }

    fn lower_result_err(
        &mut self,
        err_val: KirValId,
        result_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let Some(KirType::Result { ok, err }) = self.omega.types.get(result_ty).cloned() else {
            return Err(CodegenError::UnsupportedOp(
                "ResultErr result type is not a result".into(),
            ));
        };
        let is_ok = self.builder.ins().iconst(types::I8, 0);
        let ok_value = self.zero_ok_val(ok)?;
        let err_runtime = self.eval_operand(err_val)?;
        let err_runtime = match super::super::aggregate_pointee(self.omega, err) {
            Some(pointee) => self.stabilize_aggregate_error(err_runtime, pointee)?,
            None => err_runtime,
        };
        Ok(single_lowered(LoweredVal::Result {
            is_ok,
            ok_val: ok_value,
            err_val: err_runtime,
        }))
    }

    /// Struct/tagged-union error values point at a stack slot in the throwing
    /// frame and would dangle after return. Copy the aggregate into stable
    /// runtime memory and return that pointer instead.
    fn stabilize_aggregate_error(
        &mut self,
        src: cranelift_codegen::ir::Value,
        pointee: KirTypeId,
    ) -> Result<cranelift_codegen::ir::Value, CodegenError> {
        let layout = kor_kir::layout_of(self.omega, pointee);
        let Some(func_ref) = self.err_alloc_func_ref() else {
            return Err(CodegenError::UnsupportedOp(
                "aggregate error payload requires the runtime allocator".into(),
            ));
        };
        let pt = self.pointer_type;
        let size_val = self.builder.ins().iconst(pt, i64::from(layout.size.max(1)));
        let align_val = self
            .builder
            .ins()
            .iconst(pt, i64::from(layout.align.max(1)));
        let call = self.builder.ins().call(func_ref, &[size_val, align_val]);
        let dst = self
            .builder
            .inst_results(call)
            .first()
            .copied()
            .ok_or_else(|| {
                CodegenError::UnsupportedOp("runtime allocator returned no pointer".into())
            })?;
        self.emit_copy_loop(dst, src, u64::from(layout.size.max(1)));
        Ok(dst)
    }

    /// Zeroed success payload for the error branch of a `Result`.
    fn zero_ok_val(&mut self, ok: KirTypeId) -> Result<OkVal, CodegenError> {
        match self.omega.types.get(ok).cloned() {
            Some(KirType::Option(inner)) => {
                let is_some = self.builder.ins().iconst(types::I8, 0);
                let Some(clif) = self.clif_type_id(inner)? else {
                    return Err(CodegenError::UnsupportedOp(
                        "Option payload is not a runtime type".into(),
                    ));
                };
                let inner_ty = self.omega.types.get(inner).cloned().ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload type is missing".into())
                })?;
                Ok(OkVal::Option {
                    is_some,
                    val: self.zero_value(&inner_ty, clif)?,
                })
            }
            Some(KirType::Slice { .. }) => {
                let ptr = self.builder.ins().iconst(self.pointer_type, 0);
                let len = self.builder.ins().iconst(self.pointer_type, 0);
                Ok(OkVal::Slice { ptr, len })
            }
            Some(KirType::Linear(inner)) => self.zero_ok_val(inner),
            Some(_) => match self.clif_type_id(ok)? {
                Some(clif) => Ok(OkVal::Scalar(self.builder.ins().iconst(clif, 0))),
                None => Ok(OkVal::None),
            },
            None => Err(CodegenError::UnsupportedOp(
                "Result success type is missing".into(),
            )),
        }
    }
}
