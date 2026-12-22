//! Component layout and ABI packing for scalar and Result values.

use cranelift_codegen::ir::{
    InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, Value, types,
};
use kor_kir::{KirType, KirTypeId, KirValId};

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal, OkVal};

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
                components.extend(self.ok_components(*ok)?);
                let err_ty = self.clif_type_id(*err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                components.push(err_ty);
                Ok(components)
            }
            Some(KirType::Option(inner)) => {
                let mut components = vec![types::I8];
                components.extend(self.option_payload_types(*inner)?);
                Ok(components)
            }
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            _ => Ok(self.clif_type_id(ty)?.into_iter().collect()),
        }
    }

    /// Runtime/ABI component types of an Option payload. A slice payload
    /// expands into its pointer and length registers; every other payload
    /// stays a single machine-typed component.
    fn option_payload_types(&self, inner: KirTypeId) -> Result<Vec<Type>, CodegenError> {
        match self.omega.types.get(inner) {
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            Some(KirType::Linear(nested)) => self.option_payload_types(*nested),
            _ => {
                let inner_ty = self.clif_type_id(inner)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Option payload is not a runtime type".into())
                })?;
                Ok(vec![inner_ty])
            }
        }
    }

    /// ABI components of a `Result` success payload. Options and slices
    /// expand into several registers; everything else is one component.
    fn ok_components(&self, ok: KirTypeId) -> Result<Vec<Type>, CodegenError> {
        match self.omega.types.get(ok) {
            Some(KirType::Option(inner)) => {
                let mut components = vec![types::I8];
                components.extend(self.option_payload_types(*inner)?);
                Ok(components)
            }
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            Some(KirType::Linear(inner)) => self.ok_components(*inner),
            _ => Ok(self.clif_type_id(ok)?.into_iter().collect()),
        }
    }

    pub(super) fn is_slice_like(&self, ty: KirTypeId) -> bool {
        match self.omega.types.get(ty) {
            Some(KirType::Slice { .. }) => true,
            Some(KirType::Linear(nested)) => self.is_slice_like(*nested),
            _ => false,
        }
    }

    pub(super) fn abi_component_types(&self, value: KirValId) -> Result<Vec<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        self.abi_type_component_types(ty)
    }

    fn abi_type_component_types(&self, ty: KirTypeId) -> Result<Vec<Type>, CodegenError> {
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
                components.extend(self.ok_components(*ok)?);
                Ok(components)
            }
            Some(KirType::Option(inner)) => {
                let mut components = vec![types::I8];
                components.extend(self.option_payload_types(*inner)?);
                Ok(components)
            }
            Some(KirType::Slice { .. }) => Ok(vec![self.pointer_type, self.pointer_type]),
            _ => Ok(self.clif_type_id(ty)?.into_iter().collect()),
        }
    }

    pub(super) fn result_component_types(
        &self,
        results: &[KirValId],
    ) -> Result<Vec<Type>, CodegenError> {
        let mut out = Vec::new();
        for result in results {
            out.extend(self.abi_component_types(*result)?);
        }
        Ok(out)
    }

    pub(super) fn alloc_sret_slot(&mut self, types: &[Type]) -> Value {
        let (size, _, align) = sret_layout(types);
        let slot = self
            .builder
            .func
            .create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size.max(1).div_ceil(16) * 16,
                u8::try_from(align.max(1).trailing_zeros()).unwrap_or(0),
            ));
        self.builder.ins().stack_addr(self.pointer_type, slot, 0)
    }

    pub(super) fn store_sret_values(
        &mut self,
        pointer: Value,
        types: &[Type],
        values: &[Value],
    ) -> Result<(), CodegenError> {
        if types.len() != values.len() {
            return Err(CodegenError::UnsupportedOp(
                "sret component count does not match result components".into(),
            ));
        }
        let (_, offsets, _) = sret_layout(types);
        for ((_ty, value), offset) in types.iter().zip(values).zip(offsets) {
            let offset = i32::try_from(offset).map_err(|_| {
                CodegenError::UnsupportedOp("sret buffer offset overflows i32".into())
            })?;
            self.builder
                .ins()
                .store(MemFlags::trusted(), *value, pointer, offset);
        }
        Ok(())
    }

    pub(super) fn load_sret_values(
        &mut self,
        pointer: Value,
        types: &[Type],
    ) -> Result<Vec<Value>, CodegenError> {
        let (_, offsets, _) = sret_layout(types);
        let mut values = Vec::with_capacity(types.len());
        for (ty, offset) in types.iter().zip(offsets) {
            let offset = i32::try_from(offset).map_err(|_| {
                CodegenError::UnsupportedOp("sret buffer offset overflows i32".into())
            })?;
            values.push(
                self.builder
                    .ins()
                    .load(*ty, MemFlags::trusted(), pointer, offset),
            );
        }
        Ok(values)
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
                values.extend(ok_val.flatten());
                Ok(values)
            }
            LoweredVal::Option { is_some, val } => Ok(vec![is_some, val]),
            LoweredVal::OptionSlice { is_some, ptr, len } => Ok(vec![is_some, ptr, len]),
            LoweredVal::Slice { ptr, len } => Ok(vec![ptr, len]),
            other => Ok(self.flatten(other)),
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
                let ok_count = self.ok_components(ok)?.len();
                let expected = 1 + ok_count;
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "result ABI component arity mismatch".into(),
                    ));
                }
                let err_ty = self.clif_type_id(err)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Result error type is not a runtime type".into())
                })?;
                let (is_ok, err_val) = self.unpack_result_tag(components[0], err_ty);
                let ok_val = self.ok_val_from_components(ok, &components[1..])?;
                Ok(LoweredVal::Result {
                    is_ok,
                    ok_val,
                    err_val,
                })
            }
            Some(KirType::Option(inner)) => {
                let expected = 1 + self.option_payload_types(inner)?.len();
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "option ABI component arity mismatch".into(),
                    ));
                }
                if self.is_slice_like(inner) {
                    Ok(LoweredVal::OptionSlice {
                        is_some: components[0],
                        ptr: components[1],
                        len: components[2],
                    })
                } else {
                    Ok(LoweredVal::Option {
                        is_some: components[0],
                        val: components[1],
                    })
                }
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

    /// Rebuilds a `Result` success payload from its ABI components.
    fn ok_val_from_components(
        &self,
        ok: KirTypeId,
        components: &[Value],
    ) -> Result<OkVal, CodegenError> {
        match self.omega.types.get(ok) {
            Some(KirType::Option(_)) if components.len() == 2 => Ok(OkVal::Option {
                is_some: components[0],
                val: components[1],
            }),
            Some(KirType::Slice { .. }) if components.len() == 2 => Ok(OkVal::Slice {
                ptr: components[0],
                len: components[1],
            }),
            Some(KirType::Linear(inner)) => self.ok_val_from_components(*inner, components),
            _ => match components {
                [] => Ok(OkVal::None),
                [value] => Ok(OkVal::Scalar(*value)),
                _ => Err(CodegenError::UnsupportedOp(
                    "unexpected result success component count".into(),
                )),
            },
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
                let ok_count = self.ok_components(*ok)?.len();
                let expected = 2 + ok_count;
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "result component arity mismatch".into(),
                    ));
                }
                let ok_val = self.ok_val_from_components(*ok, &components[1..1 + ok_count])?;
                Ok(LoweredVal::Result {
                    is_ok: components[0],
                    ok_val,
                    err_val: components[expected - 1],
                })
            }
            Some(KirType::Option(inner)) => {
                let expected = 1 + self.option_payload_types(*inner)?.len();
                if components.len() != expected {
                    return Err(CodegenError::UnsupportedOp(
                        "option component arity mismatch".into(),
                    ));
                }
                if self.is_slice_like(*inner) {
                    Ok(LoweredVal::OptionSlice {
                        is_some: components[0],
                        ptr: components[1],
                        len: components[2],
                    })
                } else {
                    Ok(LoweredVal::Option {
                        is_some: components[0],
                        val: components[1],
                    })
                }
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
            LoweredVal::OptionSlice { is_some, ptr, len } => vec![is_some, ptr, len],
            LoweredVal::Slice { ptr, len } => vec![ptr, len],
            LoweredVal::Result {
                is_ok,
                ok_val,
                err_val,
            } => {
                let mut values = vec![is_ok];
                values.extend(ok_val.flatten());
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

pub(super) fn sret_layout(types: &[Type]) -> (u32, Vec<u32>, u32) {
    let mut offset = 0u32;
    let mut align = 1u32;
    let mut offsets = Vec::with_capacity(types.len());
    for ty in types {
        let bytes = ty.bytes().max(1);
        let ty_align = bytes.next_power_of_two();
        align = align.max(ty_align);
        offset = offset.div_ceil(ty_align) * ty_align;
        offsets.push(offset);
        offset = offset.saturating_add(bytes);
    }
    let size = offset.div_ceil(align) * align;
    (size, offsets, align)
}
