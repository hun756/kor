//! Component layout and ABI packing for scalar and Result values.

use cranelift_codegen::ir::{InstBuilder, MemFlags, Type, Value, types};
use kor_kir::{KirType, KirValId};

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn runtime_component_types(
        &self,
        value: KirValId,
    ) -> Result<Vec<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        match self.omega.types.get(ty) {
            Some(KirType::Result { ok, err }) => {
                let mut components = vec![types::I8];
                if let Some(ok_ty) = self.clif_type_id(*ok)? {
                    components.push(ok_ty);
                }
                let err_ty = self.clif_type_id(*err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                components.push(err_ty);
                Ok(components)
            }
            Some(KirType::Option(inner)) => {
                let inner_ty = self.clif_type_id(*inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                Ok(vec![types::I8, inner_ty])
            }
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            _ => Ok(self.clif_type_id(ty)?.into_iter().collect()),
        }
    }

    pub(super) fn abi_component_types(&self, value: KirValId) -> Result<Vec<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        match self.omega.types.get(ty) {
            Some(KirType::Result { ok, err }) => {
                let err_ty = self.clif_type_id(*err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                if err_ty.bytes() > 8 {
                    return Err(CodegenError::UnsupportedOp(
                        "Result error payload must fit the ABI tag register".into(),
                    ));
                }
                let mut components = vec![types::I64];
                if let Some(ok_ty) = self.clif_type_id(*ok)? {
                    components.push(ok_ty);
                }
                Ok(components)
            }
            Some(KirType::Option(inner)) => {
                let inner_ty = self.clif_type_id(*inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                if inner_ty.bytes() > 8 {
                    return Err(CodegenError::UnsupportedOp(
                        "Option payload must fit the ABI tag register".into(),
                    ));
                }
                Ok(vec![types::I64])
            }
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            _ => Ok(self.clif_type_id(ty)?.into_iter().collect()),
        }
    }

    pub(super) fn abi_flatten(
        &mut self,
        value: KirValId,
        lowered: LoweredVal,
    ) -> Result<Vec<Value>, CodegenError> {
        match lowered {
            LoweredVal::Result {
                is_ok,
                ok_val,
                err_val,
            } => {
                let ty = self
                    .omega
                    .value_type(value)
                    .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
                let Some(KirType::Result { err, .. }) = self.omega.types.get(ty).cloned() else {
                    return Err(CodegenError::UnsupportedOp(
                        "Result value has a non-result type".into(),
                    ));
                };
                let err_ty = self.clif_type_id(err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                let tag = self.pack_result_tag(is_ok, err_val, err_ty);
                let mut values = vec![tag];
                if let Some(ok_val) = ok_val {
                    values.push(ok_val);
                }
                Ok(values)
            }
            LoweredVal::Option { is_some, val } => {
                let ty = self
                    .omega
                    .value_type(value)
                    .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
                let Some(KirType::Option(inner)) = self.omega.types.get(ty).cloned() else {
                    return Err(CodegenError::UnsupportedOp(
                        "Option value has a non-option type".into(),
                    ));
                };
                let inner_ty = self.clif_type_id(inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                Ok(vec![self.pack_option_tag(is_some, val, inner_ty)])
            }
            LoweredVal::Slice { ptr, len } => Ok(vec![ptr, len]),
            other => Ok(self.flatten(other)),
        }
    }

    fn pack_option_tag(&mut self, is_some: Value, val: Value, inner_ty: Type) -> Value {
        let payload = self.encode_payload_bits(val, inner_ty);
        let flag = self.builder.ins().uextend(types::I64, is_some);
        let one = self.builder.ins().iconst(types::I64, 1);
        let bit = self.builder.ins().band(flag, one);
        let shifted = self.builder.ins().ishl_imm(payload, 1);
        self.builder.ins().bor(shifted, bit)
    }

    fn unpack_option_tag(&mut self, tag: Value, inner_ty: Type) -> (Value, Value) {
        let one = self.builder.ins().iconst(types::I64, 1);
        let bit = self.builder.ins().band(tag, one);
        let is_some = self.builder.ins().ireduce(types::I8, bit);
        let payload = self.builder.ins().ushr_imm(tag, 1);
        let val = self.decode_payload_bits(payload, inner_ty);
        (is_some, val)
    }

    fn encode_payload_bits(&mut self, value: Value, inner_ty: Type) -> Value {
        if inner_ty == types::I64 || inner_ty == types::F64 {
            if inner_ty == types::F64 {
                self.builder
                    .ins()
                    .bitcast(types::I64, MemFlags::new(), value)
            } else {
                value
            }
        } else if inner_ty == types::F32 {
            let bits = self
                .builder
                .ins()
                .bitcast(types::I32, MemFlags::new(), value);
            self.builder.ins().uextend(types::I64, bits)
        } else if inner_ty.is_int() && inner_ty.bits() < 64 {
            self.builder.ins().uextend(types::I64, value)
        } else {
            value
        }
    }

    fn decode_payload_bits(&mut self, payload: Value, inner_ty: Type) -> Value {
        if inner_ty == types::I64 {
            payload
        } else if inner_ty == types::F64 {
            self.builder
                .ins()
                .bitcast(types::F64, MemFlags::new(), payload)
        } else if inner_ty == types::F32 {
            let bits = self.builder.ins().ireduce(types::I32, payload);
            self.builder
                .ins()
                .bitcast(types::F32, MemFlags::new(), bits)
        } else if inner_ty.is_int() && inner_ty.bits() < 64 {
            self.builder.ins().ireduce(inner_ty, payload)
        } else {
            payload
        }
    }

    pub(super) fn abi_unpack(
        &mut self,
        value: KirValId,
        components: &[Value],
    ) -> Result<LoweredVal, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        match self.omega.types.get(ty).cloned() {
            Some(KirType::Result { ok, err }) => {
                let has_ok = self.clif_type_id(ok)?.is_some();
                let expected = 1 + usize::from(has_ok);
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "result ABI component arity mismatch".into(),
                    ));
                }
                let err_ty = self.clif_type_id(err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                let (is_ok, err_val) = self.unpack_result_tag(components[0], err_ty);
                Ok(LoweredVal::Result {
                    is_ok,
                    ok_val: has_ok.then(|| components[1]),
                    err_val,
                })
            }
            Some(KirType::Option(inner)) => {
                if components.len() != 1 {
                    return Err(CodegenError::UnsupportedOp(
                        "option ABI component arity mismatch".into(),
                    ));
                }
                let inner_ty = self.clif_type_id(inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                let (is_some, val) = self.unpack_option_tag(components[0], inner_ty);
                Ok(LoweredVal::Option { is_some, val })
            }
            Some(KirType::Slice { .. }) => {
                if components.len() != 2 {
                    return Err(CodegenError::UnsupportedOp(
                        "slice ABI component arity mismatch".into(),
                    ));
                }
                Ok(LoweredVal::Slice {
                    ptr: components[0],
                    len: components[1],
                })
            }
            _ => self.lowered_from_components(value, components),
        }
    }

    fn pack_result_tag(&mut self, is_ok: Value, err_val: Value, err_ty: Type) -> Value {
        let err64 = if err_ty == types::I64 {
            err_val
        } else {
            self.builder.ins().uextend(types::I64, err_val)
        };
        let is_ok64 = self.builder.ins().uextend(types::I64, is_ok);
        let one = self.builder.ins().iconst(types::I64, 1);
        let bit = self.builder.ins().band(is_ok64, one);
        let shifted = self.builder.ins().ishl_imm(err64, 1);
        self.builder.ins().bor(shifted, bit)
    }

    fn unpack_result_tag(&mut self, tag: Value, err_ty: Type) -> (Value, Value) {
        let one = self.builder.ins().iconst(types::I64, 1);
        let bit = self.builder.ins().band(tag, one);
        let is_ok = self.builder.ins().ireduce(types::I8, bit);
        let err64 = self.builder.ins().ushr_imm(tag, 1);
        let err = if err_ty == types::I64 {
            err64
        } else {
            self.builder.ins().ireduce(err_ty, err64)
        };
        (is_ok, err)
    }

    pub(super) fn lowered_from_components(
        &self,
        value: KirValId,
        components: &[Value],
    ) -> Result<LoweredVal, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        match self.omega.types.get(ty) {
            Some(KirType::Result { ok, .. }) => {
                let has_ok = self.clif_type_id(*ok)?.is_some();
                let expected = 2 + usize::from(has_ok);
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "result component arity mismatch".into(),
                    ));
                }
                let ok_val = if has_ok { Some(components[1]) } else { None };
                Ok(LoweredVal::Result {
                    is_ok: components[0],
                    ok_val,
                    err_val: components[expected - 1],
                })
            }
            Some(KirType::Option(_)) => {
                if components.len() != 2 {
                    return Err(CodegenError::UnsupportedOp(
                        "option component arity mismatch".into(),
                    ));
                }
                Ok(LoweredVal::Option {
                    is_some: components[0],
                    val: components[1],
                })
            }
            Some(KirType::Slice { .. }) => {
                if components.len() != 2 {
                    return Err(CodegenError::UnsupportedOp(
                        "slice component arity mismatch".into(),
                    ));
                }
                Ok(LoweredVal::Slice {
                    ptr: components[0],
                    len: components[1],
                })
            }
            _ => match components {
                [] => Ok(LoweredVal::Void),
                [value] => Ok(LoweredVal::Scalar(*value)),
                _ => Err(CodegenError::UnsupportedOp(
                    "unexpected runtime component count".into(),
                )),
            },
        }
    }

    pub(super) fn flatten(&self, value: LoweredVal) -> Vec<Value> {
        match value {
            LoweredVal::Scalar(value) => vec![value],
            LoweredVal::Void => Vec::new(),
            LoweredVal::Option { is_some, val } => vec![is_some, val],
            LoweredVal::Slice { ptr, len } => vec![ptr, len],
            LoweredVal::Result {
                is_ok,
                ok_val,
                err_val,
            } => {
                let mut values = vec![is_ok];
                if let Some(ok_val) = ok_val {
                    values.push(ok_val);
                }
                values.push(err_val);
                values
            }
        }
    }

    pub(super) fn flatten_values(&self, values: &[LoweredVal]) -> Vec<Value> {
        values
            .iter()
            .flat_map(|value| self.flatten(*value))
            .collect()
    }
}
