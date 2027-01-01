//! Stack slots, memory access, pointer arithmetic, and slice/bounds checks.

use cranelift_codegen::ir::{
    InstBuilder, MemFlags, StackSlotData, StackSlotKind, TrapCode, Type, Value, condcodes::IntCC,
    types,
};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome};

use super::{arith::is_signed, single_lowered, single_scalar};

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
            KirOp::AtomicLoad {
                state,
                ptr,
                ordering,
            } => self.lower_atomic_load(*state, *ptr, *ordering, results),
            KirOp::AtomicStore {
                state,
                ptr,
                value,
                ordering,
            } => self.lower_atomic_store(*state, *ptr, *value, *ordering, results),
            KirOp::AtomicRmw {
                state,
                ptr,
                value,
                op,
                ordering,
            } => self.lower_atomic_rmw(*state, *ptr, *value, *op, *ordering, results),
            KirOp::AtomicCas {
                state,
                ptr,
                expected,
                desired,
                ordering,
            } => self.lower_atomic_cas(*state, *ptr, *expected, *desired, *ordering, results),
            KirOp::AtomicFence { state, ordering } => {
                self.lower_atomic_fence(*state, *ordering, results)
            }
            KirOp::AtomicCasWeak {
                state,
                ptr,
                expected,
                desired,
                ordering,
            } => self.lower_atomic_cas_weak(*state, *ptr, *expected, *desired, *ordering, results),
            KirOp::CpuPause { state } => self.lower_cpu_pause(*state, results),
            KirOp::ThreadYield { state } => self.lower_thread_yield(*state, results),
            KirOp::AtomicCompilerFence { state } => {
                self.lower_atomic_compiler_fence(*state, results)
            }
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
                self.emit_cond_trap(
                    out_of_bounds,
                    crate::lower::TRAP_CODE_BOUNDS,
                    TrapCode::HEAP_OUT_OF_BOUNDS,
                );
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
                self.emit_cond_trap(
                    out_of_bounds,
                    crate::lower::TRAP_CODE_BOUNDS,
                    TrapCode::HEAP_OUT_OF_BOUNDS,
                );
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
        let rounded_size = size
            .div_ceil(16)
            .checked_mul(16)
            .ok_or_else(|| CodegenError::UnsupportedOp("StackSlot size exceeds u32".into()))?;
        let align_shift = u8::try_from(align.max(1).trailing_zeros()).unwrap_or(0);
        let slot = self
            .builder
            .func
            .create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                // Sprint 39 (Faz 0.1): machinst frame layout
                // misassigns offsets for explicit slots whose size
                // is not a multiple of 16 (e.g. 72-byte HirItem
                // temps overlapped their neighbors, silently
                // corrupting KirEmitCtx/LCtx-adjacent lowering
                // state whenever those sizes were present — the
                // Sprint 35-38 "4176/4184-byte" corruption).
                // Rounding the allocation up to 16 bytes keeps
                // every slot range disjoint.
                rounded_size,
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
        let global = self.data_ref(delta)?;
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

    // Sprint 33 hardware atomics (tags 81..85). CLIF atomic ops are
    // sequentially consistent; weaker orderings are realized with plain
    // accesses plus fences (correct on x86_64 TSO and AArch64):
    //   load  Relaxed -> load; Acquire -> load+fence; SeqCst -> atomic_load
    //   store Relaxed -> store; Release -> fence+store;
    //         SeqCst -> atomic_rmw Xchg (defeats store-buffer reordering)
    //   rmw/cas -> CLIF atomic_rmw/atomic_cas (SC, stronger than asked)
    //   fence Relaxed -> nothing; else fence
    // Ordering codes: 0 Relaxed, 1 Acquire, 2 Release, 3 AcqRel, 4 SeqCst.
    // Sprint 79 (core.atomic contract): load/store realize their exact
    // ordering, while rmw/cas deliberately ignore the requested ordering and
    // always emit sequentially consistent CLIF atomics. That is stronger than
    // requested (never unsound), so alpha.1 documents it instead of weakening
    // the backend.
    fn atomic_clif_ty(&mut self, ptr: KirValId, result: KirValId) -> Result<Type, CodegenError> {
        let _ = ptr;
        self.value_type_clif(result)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("atomic result is not a runtime type".into())
        })
    }

    fn lower_atomic_load(
        &mut self,
        state: KirValId,
        ptr: KirValId,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if results.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "AtomicLoad must produce a value and a state".into(),
            ));
        }
        let _ = self.value(state)?;
        let pointer = self.eval_operand(ptr)?;
        let ty = self.atomic_clif_ty(ptr, results[0])?;
        let value = match ordering {
            1 => {
                let v = self.builder.ins().load(ty, MemFlags::trusted(), pointer, 0);
                self.builder.ins().fence();
                v
            }
            4 => self
                .builder
                .ins()
                .atomic_load(ty, MemFlags::trusted(), pointer),
            _ => self.builder.ins().load(ty, MemFlags::trusted(), pointer, 0),
        };
        Ok(NodeOutcome {
            values: vec![LoweredVal::Scalar(value), LoweredVal::Void],
            terminated: false,
        })
    }

    fn lower_atomic_store(
        &mut self,
        state: KirValId,
        ptr: KirValId,
        value: KirValId,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(state)?;
        let pointer = self.eval_operand(ptr)?;
        let stored = self.eval_operand(value)?;
        match ordering {
            2 => {
                self.builder.ins().fence();
                self.builder
                    .ins()
                    .store(MemFlags::trusted(), stored, pointer, 0);
            }
            4 => {
                let ty = self.atomic_clif_ty(ptr, value)?;
                let _ = self.builder.ins().atomic_rmw(
                    ty,
                    MemFlags::trusted(),
                    cranelift_codegen::ir::AtomicRmwOp::Xchg,
                    pointer,
                    stored,
                );
            }
            _ => {
                self.builder
                    .ins()
                    .store(MemFlags::trusted(), stored, pointer, 0);
            }
        }
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    fn lower_atomic_rmw(
        &mut self,
        state: KirValId,
        ptr: KirValId,
        value: KirValId,
        op: u8,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if results.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "AtomicRmw must produce a value and a state".into(),
            ));
        }
        // Sprint 79: ordering is intentionally not weakened; CLIF atomic_rmw
        // is sequentially consistent, which satisfies every legal ordering.
        let _ = ordering;
        let _ = self.value(state)?;
        let pointer = self.eval_operand(ptr)?;
        let operand = self.eval_operand(value)?;
        let ty = self.atomic_clif_ty(ptr, results[0])?;
        let signed_min_max = self.atomic_pointee_signed(results[0]);
        let clif_op = match op {
            0 => cranelift_codegen::ir::AtomicRmwOp::Add,
            1 => cranelift_codegen::ir::AtomicRmwOp::Sub,
            2 => cranelift_codegen::ir::AtomicRmwOp::And,
            3 => cranelift_codegen::ir::AtomicRmwOp::Or,
            4 => cranelift_codegen::ir::AtomicRmwOp::Xor,
            5 => cranelift_codegen::ir::AtomicRmwOp::Xchg,
            6 => cranelift_codegen::ir::AtomicRmwOp::Nand,
            // WP10: Min/Max are the only RMW ops whose result depends on the
            // pointee's signedness, mirroring how scalar `cmp` picks its
            // condition code. Non-integer pointees (bool, ptr) take the
            // unsigned branch, which is total for them.
            7 if signed_min_max => cranelift_codegen::ir::AtomicRmwOp::Smin,
            7 => cranelift_codegen::ir::AtomicRmwOp::Umin,
            8 if signed_min_max => cranelift_codegen::ir::AtomicRmwOp::Smax,
            8 => cranelift_codegen::ir::AtomicRmwOp::Umax,
            // The verifier caps `op` at 8; anything else keeps the exchange
            // behaviour this fallback had before WP10.
            _ => cranelift_codegen::ir::AtomicRmwOp::Xchg,
        };
        let old = self
            .builder
            .ins()
            .atomic_rmw(ty, MemFlags::trusted(), clif_op, pointer, operand);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Scalar(old), LoweredVal::Void],
            terminated: false,
        })
    }

    fn lower_atomic_cas(
        &mut self,
        state: KirValId,
        ptr: KirValId,
        expected: KirValId,
        desired: KirValId,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if results.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "AtomicCas must produce a value and a state".into(),
            ));
        }
        // Sprint 79: ordering is intentionally not weakened; CLIF atomic_cas
        // is sequentially consistent, which satisfies every legal ordering.
        let _ = ordering;
        let _ = self.value(state)?;
        let pointer = self.eval_operand(ptr)?;
        let exp = self.eval_operand(expected)?;
        let des = self.eval_operand(desired)?;
        let old = self
            .builder
            .ins()
            .atomic_cas(MemFlags::trusted(), pointer, exp, des);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Scalar(old), LoweredVal::Void],
            terminated: false,
        })
    }

    /// WP10: signedness of an atomic pointee, read from the KIR type of the
    /// op's value result. The verifier already forces that result type and
    /// the pointer's pointee type to agree.
    fn atomic_pointee_signed(&self, result: KirValId) -> bool {
        self.omega
            .value_type(result)
            .and_then(|ty| self.omega.types.get(ty))
            .is_some_and(is_signed)
    }

    /// WP10 tag 99. A strong compare-exchange is a valid implementation of
    /// the weak one: weak only *permits* spurious failure, and the callers
    /// that rely on it already retry, so reusing the strong emission is
    /// stronger-than-required rather than unsound.
    fn lower_atomic_cas_weak(
        &mut self,
        state: KirValId,
        ptr: KirValId,
        expected: KirValId,
        desired: KirValId,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if results.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "AtomicCasWeak must produce a value and a state".into(),
            ));
        }
        self.lower_atomic_cas(state, ptr, expected, desired, ordering, results)
    }

    /// WP10 tag 100. Cranelift 0.119 has no pause/spin-hint instruction in
    /// its IR, so the hint goes through the `__kor_pal_cpu_pause` runtime
    /// helper, which is `std::hint::spin_loop()` (`pause` on x86_64, `yield`
    /// on aarch64). The call is also a scheduling barrier — strictly stronger
    /// than a bare hint, never unsound, and never a trap path.
    fn lower_cpu_pause(
        &mut self,
        state: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(state)?;
        let Some(func_ref) = self.pause_func_ref() else {
            return Err(CodegenError::UnsupportedOp(
                "CpuPause has no cpu pause runtime import".into(),
            ));
        };
        self.builder.ins().call(func_ref, &[]);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    /// WP10 tag 101: calls the existing `__kor_pal_thread_yield` runtime
    /// helper (`std::thread::yield_now`). Only the state chain is threaded;
    /// the helper takes and returns nothing across the ABI.
    fn lower_thread_yield(
        &mut self,
        state: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(state)?;
        let Some(func_ref) = self.yield_func_ref() else {
            return Err(CodegenError::UnsupportedOp(
                "ThreadYield has no thread yield runtime import".into(),
            ));
        };
        self.builder.ins().call(func_ref, &[]);
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    /// WP10 tag 102: a compiler reordering barrier, so no hardware fence is
    /// emitted. Ordering comes from the node's place in the state chain and
    /// from the side effects of the surrounding CLIF memory operations, which
    /// the backend may not reorder past one another — the same instruction
    /// budget a C++ `atomic_signal_fence` compiles to.
    fn lower_atomic_compiler_fence(
        &mut self,
        state: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(state)?;
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: false,
        })
    }

    fn lower_atomic_fence(
        &mut self,
        state: KirValId,
        ordering: u8,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(state)?;
        if ordering != 0 {
            self.builder.ins().fence();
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
    pub(super) fn emit_copy_loop(&mut self, dst: Value, src: Value, size: u64) {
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
