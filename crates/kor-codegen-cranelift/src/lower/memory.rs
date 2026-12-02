//! Stack slots and memory access lowering.

use cranelift_codegen::ir::{
    InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, condcodes::IntCC,
};
use kor_kir::{KirType, KirTypeId, KirValId};

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal, NodeOutcome};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_stack_slot(
        &mut self,
        elem_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let (size, align) = match self.omega.types.get(elem_ty) {
            Some(KirType::Struct { size, align, .. }) => (*size, *align),
            Some(KirType::TaggedUnion { size, align, .. }) => (*size, *align),
            Some(KirType::Array {
                len, stride, align, ..
            }) => {
                let size = u32::try_from(*len)
                    .unwrap_or(u32::MAX)
                    .saturating_mul(*stride)
                    .max(1);
                (size, *align)
            }
            Some(KirType::Slice { .. }) => {
                let width = self.pointer_type.bytes();
                (width.saturating_mul(2), width)
            }
            _ => {
                let elem = self.clif_type_id(elem_ty)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("StackSlot element is not a runtime type".into())
                })?;
                let size = elem.bytes();
                (size, 1u32 << size.trailing_zeros().min(31))
            }
        };
        let size = size.max(1);
        let align_shift = u8::try_from(align.max(1).trailing_zeros()).unwrap_or(0);
        let slot = self
            .builder
            .func
            .create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size,
                align_shift,
            ));
        let address = self.builder.ins().stack_addr(self.pointer_type, slot, 0);
        Ok(single_scalar(address))
    }

    pub(super) fn lower_field_ptr(
        &mut self,
        base_ptr: KirValId,
        byte_offset: u32,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        self.lower_address_offset(base_ptr, byte_offset)
    }

    pub(super) fn lower_tag_ptr(
        &mut self,
        base_ptr: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        Ok(single_scalar(self.eval_operand(base_ptr)?))
    }

    pub(super) fn lower_variant_field_ptr(
        &mut self,
        base_ptr: KirValId,
        byte_offset: u32,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        self.lower_address_offset(base_ptr, byte_offset)
    }

    fn lower_address_offset(
        &mut self,
        base_ptr: KirValId,
        byte_offset: u32,
    ) -> Result<NodeOutcome, CodegenError> {
        let base = self.eval_operand(base_ptr)?;
        let offset = self
            .builder
            .ins()
            .iconst(self.pointer_type, i64::from(byte_offset));
        let address = self.builder.ins().iadd(base, offset);
        Ok(single_scalar(address))
    }

    pub(super) fn lower_global_data(
        &mut self,
        delta: kor_kir::KirDeltaId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let global = *self
            .data_refs
            .get(&delta)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown data delta".into()))?;
        let address = self.builder.ins().symbol_value(self.pointer_type, global);
        Ok(single_scalar(address))
    }

    pub(super) fn lower_ptr_null(
        &mut self,
        _ptr_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let value = self.builder.ins().iconst(self.pointer_type, 0);
        Ok(single_scalar(value))
    }

    pub(super) fn lower_ptr_is_null(
        &mut self,
        value: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let pointer = self.eval_operand(value)?;
        let is_null = self.builder.ins().icmp_imm(IntCC::Equal, pointer, 0);
        Ok(single_scalar(is_null))
    }

    pub(super) fn lower_load(
        &mut self,
        mem: KirValId,
        ptr: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if results.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "MemLoad must produce a value and a state".into(),
            ));
        }
        let _ = self.value(mem)?;
        let pointer = self.eval_operand(ptr)?;
        let result_ty = self
            .omega
            .value_type(results[0])
            .ok_or_else(|| CodegenError::UnsupportedOp("MemLoad result has no type".into()))?;
        if matches!(self.omega.types.get(result_ty), Some(KirType::Slice { .. })) {
            let width = i32::try_from(self.pointer_type.bytes())
                .map_err(|_| CodegenError::UnsupportedOp("pointer too wide".into()))?;
            let ptr_val =
                self.builder
                    .ins()
                    .load(self.pointer_type, MemFlags::trusted(), pointer, 0);
            let len_val =
                self.builder
                    .ins()
                    .load(self.pointer_type, MemFlags::trusted(), pointer, width);
            return Ok(NodeOutcome {
                values: vec![
                    LoweredVal::Slice {
                        ptr: ptr_val,
                        len: len_val,
                    },
                    LoweredVal::Void,
                ],
                terminated: false,
            });
        }
        let load_ty = self.value_type_clif(results[0])?.ok_or_else(|| {
            CodegenError::UnsupportedOp("MemLoad result is not a runtime type".into())
        })?;
        let value = self
            .builder
            .ins()
            .load(load_ty, MemFlags::trusted(), pointer, 0);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Scalar(value), LoweredVal::Void],
            terminated: false,
        })
    }

    pub(super) fn lower_store(
        &mut self,
        mem: KirValId,
        ptr: KirValId,
        value: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(mem)?;
        let pointer = self.eval_operand(ptr)?;
        if let LoweredVal::Slice { ptr: data, len } = self.value(value)? {
            let width = i32::try_from(self.pointer_type.bytes())
                .map_err(|_| CodegenError::UnsupportedOp("pointer too wide".into()))?;
            self.builder
                .ins()
                .store(MemFlags::trusted(), data, pointer, 0);
            self.builder
                .ins()
                .store(MemFlags::trusted(), len, pointer, width);
        } else {
            let stored = self.eval_operand(value)?;
            self.builder
                .ins()
                .store(MemFlags::trusted(), stored, pointer, 0);
        }
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }
}

fn single_scalar(value: Value) -> NodeOutcome {
    NodeOutcome {
        values: vec![LoweredVal::Scalar(value)],
        terminated: false,
    }
}
