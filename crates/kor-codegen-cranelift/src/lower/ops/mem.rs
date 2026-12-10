//! Stack slots, memory access, pointer arithmetic, and slice/bounds checks.

use cranelift_codegen::ir::{
    InstBuilder, MemFlags, StackSlotData, StackSlotKind, TrapCode, Value, condcodes::IntCC, types,
};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome};

use super::{single_lowered, single_scalar};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_mem(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::StackSlot { elem_ty } => self.lower_stack_slot(*elem_ty, results),
            KirOp::FieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => self.lower_field_ptr(*base_ptr, *byte_offset, results),
            KirOp::TagPtr { base_ptr } => self.lower_tag_ptr(*base_ptr, results),
            KirOp::VariantFieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => self.lower_variant_field_ptr(*base_ptr, *byte_offset, results),
            KirOp::GlobalDataAddr { delta } => self.lower_global_data(*delta, results),
            KirOp::PtrNull { ptr_ty } => self.lower_ptr_null(*ptr_ty, results),
            KirOp::PtrIsNull(value) => self.lower_ptr_is_null(*value, results),
            KirOp::MemLoad { mem, ptr } => self.lower_load(*mem, *ptr, results, true),
            KirOp::MemLoadUnaligned { mem, ptr } => self.lower_load(*mem, *ptr, results, false),
            KirOp::MemStore { mem, ptr, value } => {
                self.lower_store(*mem, *ptr, *value, results, true)
            }
            KirOp::MemStoreUnaligned { mem, ptr, value } => {
                self.lower_store(*mem, *ptr, *value, results, false)
            }
            KirOp::MemCopy { mem, dst, src } => self.lower_mem_copy(*mem, *dst, *src, results),
            KirOp::PtrCast { ptr, .. } => {
                let _ = self.single_result(results)?;
                Ok(single_lowered(self.value(*ptr)?))
            }
            KirOp::ElemPtr {
                base_ptr,
                index,
                elem_stride,
            } => {
                let _ = self.single_result(results)?;
                let base = self.eval_operand(*base_ptr)?;
                let index = self.eval_operand(*index)?;
                let offset = self.builder.ins().imul_imm(index, i64::from(*elem_stride));
                let ptr = self.builder.ins().iadd(base, offset);
                Ok(single_scalar(ptr))
            }
            KirOp::BoundsCheck { index, len } => {
                let index = self.eval_operand(*index)?;
                let len = self.eval_operand(*len)?;
                let out_of_bounds =
                    self.builder
                        .ins()
                        .icmp(IntCC::UnsignedGreaterThanOrEqual, index, len);
                self.builder
                    .ins()
                    .trapnz(out_of_bounds, TrapCode::HEAP_OUT_OF_BOUNDS);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::SliceBoundsCheck {
                start,
                end,
                len,
                inclusive,
                state,
            } => {
                let _ = state;
                let start = self.eval_operand(*start)?;
                let end = self.eval_operand(*end)?;
                let len = self.eval_operand(*len)?;
                let bad_order = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThan, start, end);
                let end_cc = if *inclusive {
                    IntCC::UnsignedGreaterThanOrEqual
                } else {
                    IntCC::UnsignedGreaterThan
                };
                let bad_end = self.builder.ins().icmp(end_cc, end, len);
                let out_of_bounds = self.builder.ins().bor(bad_order, bad_end);
                self.builder
                    .ins()
                    .trapnz(out_of_bounds, TrapCode::HEAP_OUT_OF_BOUNDS);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: false,
                })
            }
            KirOp::SliceMake { ptr, len, .. } => {
                let _ = self.single_result(results)?;
                let ptr = self.eval_operand(*ptr)?;
                let len = self.eval_operand(*len)?;
                Ok(single_lowered(LoweredVal::Slice { ptr, len }))
            }
            KirOp::SlicePtr(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Slice { ptr, .. } => Ok(single_scalar(ptr)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "SlicePtr operand is not a slice".into(),
                    )),
                }
            }
            KirOp::SliceLen(value) => {
                let _ = self.single_result(results)?;
                match self.value(*value)? {
                    LoweredVal::Slice { len, .. } => Ok(single_scalar(len)),
                    _ => Err(CodegenError::UnsupportedOp(
                        "SliceLen operand is not a slice".into(),
                    )),
                }
            }
            _ => Err(CodegenError::UnsupportedOp(
                "operation outside the memory family passed to memory lowering".into(),
            )),
        }
    }

    fn lower_stack_slot(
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

    fn lower_field_ptr(
        &mut self,
        base_ptr: KirValId,
        byte_offset: u32,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        self.lower_address_offset(base_ptr, byte_offset)
    }

    fn lower_tag_ptr(
        &mut self,
        base_ptr: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        Ok(single_scalar(self.eval_operand(base_ptr)?))
    }

    fn lower_variant_field_ptr(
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

    fn lower_global_data(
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

    fn lower_ptr_null(
        &mut self,
        _ptr_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let value = self.builder.ins().iconst(self.pointer_type, 0);
        Ok(single_scalar(value))
    }

    fn lower_ptr_is_null(
        &mut self,
        value: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let pointer = self.eval_operand(value)?;
        let is_null = self.builder.ins().icmp_imm(IntCC::Equal, pointer, 0);
        Ok(single_scalar(is_null))
    }

    fn lower_load(
        &mut self,
        mem: KirValId,
        ptr: KirValId,
        results: &[KirValId],
        aligned: bool,
    ) -> Result<NodeOutcome, CodegenError> {
        let flags = if aligned {
            MemFlags::trusted()
        } else {
            MemFlags::new()
        };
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
            let ptr_val = self
                .builder
                .ins()
                .load(self.pointer_type, flags, pointer, 0);
            let len_val = self
                .builder
                .ins()
                .load(self.pointer_type, flags, pointer, width);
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
        let value = self.builder.ins().load(load_ty, flags, pointer, 0);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Scalar(value), LoweredVal::Void],
            terminated: false,
        })
    }

    fn lower_store(
        &mut self,
        mem: KirValId,
        ptr: KirValId,
        value: KirValId,
        results: &[KirValId],
        aligned: bool,
    ) -> Result<NodeOutcome, CodegenError> {
        let flags = if aligned {
            MemFlags::trusted()
        } else {
            MemFlags::new()
        };
        let _ = self.value(mem)?;
        let pointer = self.eval_operand(ptr)?;
        if let LoweredVal::Slice { ptr: data, len } = self.value(value)? {
            let width = i32::try_from(self.pointer_type.bytes())
                .map_err(|_| CodegenError::UnsupportedOp("pointer too wide".into()))?;
            self.builder.ins().store(flags, data, pointer, 0);
            self.builder.ins().store(flags, len, pointer, width);
        } else {
            let stored = self.eval_operand(value)?;
            self.builder.ins().store(flags, stored, pointer, 0);
        }
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    fn lower_mem_copy(
        &mut self,
        mem: KirValId,
        dst: KirValId,
        src: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(mem)?;
        let dst_ptr = self.eval_operand(dst)?;
        let src_ptr = self.eval_operand(src)?;
        let dst_ty = self
            .omega
            .value_type(dst)
            .and_then(|ty| match self.omega.types.get(ty) {
                Some(KirType::Ptr { pointee, .. }) => Some(*pointee),
                _ => None,
            })
            .ok_or_else(|| {
                CodegenError::UnsupportedOp("MemCopy destination is not a pointer".into())
            })?;
        let size = u64::from(kor_kir::layout_of(self.omega, dst_ty).size);
        if size > 0 {
            self.emit_copy_loop(dst_ptr, src_ptr, size);
        }
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    /// Copies `size` bytes with an 8-byte word loop plus a byte tail. Fully
    /// inline, so it needs no `memcpy` symbol in the JIT or the AOT link.
    fn emit_copy_loop(&mut self, dst: Value, src: Value, size: u64) {
        let ptr_ty = self.pointer_type;
        let header = self.builder.create_block();
        let word = self.builder.create_block();
        let tail = self.builder.create_block();
        let byte = self.builder.create_block();
        let done = self.builder.create_block();
        for block in [header, tail] {
            self.builder.append_block_param(block, ptr_ty);
            self.builder.append_block_param(block, ptr_ty);
            self.builder.append_block_param(block, ptr_ty);
        }
        let size_val = self.builder.ins().iconst(ptr_ty, size as i64);
        self.builder.ins().jump(header, &[size_val, dst, src]);

        self.builder.switch_to_block(header);
        let head = self.builder.block_params(header).to_vec();
        let eight = self.builder.ins().iconst(ptr_ty, 8);
        let can_word = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, head[0], eight);
        self.builder
            .ins()
            .brif(can_word, word, &[], tail, &[head[0], head[1], head[2]]);

        self.builder.switch_to_block(word);
        let chunk = self
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), head[2], 0);
        self.builder.ins().store(MemFlags::new(), chunk, head[1], 0);
        let rem = self.builder.ins().isub(head[0], eight);
        let next_dst = self.builder.ins().iadd(head[1], eight);
        let next_src = self.builder.ins().iadd(head[2], eight);
        self.builder.ins().jump(header, &[rem, next_dst, next_src]);

        self.builder.switch_to_block(tail);
        let tail_params = self.builder.block_params(tail).to_vec();
        let zero = self.builder.ins().iconst(ptr_ty, 0);
        let is_zero = self.builder.ins().icmp(IntCC::Equal, tail_params[0], zero);
        self.builder.ins().brif(is_zero, done, &[], byte, &[]);

        self.builder.switch_to_block(byte);
        let one_byte = self
            .builder
            .ins()
            .load(types::I8, MemFlags::new(), tail_params[2], 0);
        self.builder
            .ins()
            .store(MemFlags::new(), one_byte, tail_params[1], 0);
        let one = self.builder.ins().iconst(ptr_ty, 1);
        let rem1 = self.builder.ins().isub(tail_params[0], one);
        let dst1 = self.builder.ins().iadd(tail_params[1], one);
        let src1 = self.builder.ins().iadd(tail_params[2], one);
        self.builder.ins().jump(tail, &[rem1, dst1, src1]);

        self.builder.switch_to_block(done);
    }
}
