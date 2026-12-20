//! Direct and extern calls, traps, and aborts.

use cranelift_codegen::ir::{InstBuilder, MemFlags, TrapCode, Value};
use kor_kir::{KirLambdaId, KirOp, KirType, KirTypeId, KirValId};

use crate::CodegenError;
use crate::lower::{
    FunctionLowerer, LoweredVal, MemIntrinsic, NodeOutcome, WasmMemoryIntrinsic, mem_intrinsic_of,
    wasm_memory_intrinsic_of,
};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_call_family(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::Call { callee, args } => self.lower_call(*callee, args, results),
            KirOp::FuncAddr { callee } => self.lower_func_addr(*callee, results),
            KirOp::CallIndirect { sig, fn_ptr, args } => {
                self.lower_call_indirect(*sig, *fn_ptr, args, results)
            }
            KirOp::TailCall { callee, args } => self.lower_tail_call(*callee, args, results),
            KirOp::ExternCall { callee, args } => self.lower_extern_call(*callee, args, results),
            KirOp::Trap { code } => {
                let trap_code = u8::try_from(*code)
                    .ok()
                    .and_then(TrapCode::user)
                    .unwrap_or(TrapCode::INTEGER_OVERFLOW);
                // Sprint 44: report with the enclosing lambda name first.
                self.emit_trap_at_call(u32::from(*code));
                self.builder.ins().trap(trap_code);
                Ok(NodeOutcome {
                    values: vec![LoweredVal::Void; results.len()],
                    terminated: true,
                })
            }
            _ => Err(CodegenError::UnsupportedOp(
                "operation outside the call family passed to call lowering".into(),
            )),
        }
    }

    fn callee_returns_via_sret(&self, callee: KirLambdaId) -> Result<bool, CodegenError> {
        let lambda = self
            .omega
            .lambdas
            .get(callee)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown callee lambda".into()))?;
        super::super::signature::sig_returns_via_sret(self.omega, lambda.sig, self.pointer_type)
    }

    fn unpack_call_results(
        &mut self,
        results: &[KirValId],
        components: Vec<Value>,
    ) -> Result<Vec<LoweredVal>, CodegenError> {
        let mut values = Vec::with_capacity(results.len());
        let mut next = 0usize;
        for result in results {
            let expected = self.abi_component_types(*result)?;
            let end = next + expected.len();
            let slice = components
                .get(next..end)
                .ok_or_else(|| CodegenError::UnsupportedOp("call result arity mismatch".into()))?;
            values.push(self.abi_unpack(*result, slice)?);
            next = end;
        }
        if next != components.len() {
            return Err(CodegenError::UnsupportedOp(
                "call result arity mismatch".into(),
            ));
        }
        Ok(values)
    }

    fn lower_call(
        &mut self,
        callee: KirLambdaId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let func_ref = self.func_ref(callee)?;
        let sret = self.callee_returns_via_sret(callee)?;
        let mut call_args = Vec::new();
        for arg in args {
            let lowered = self.value(*arg)?;
            call_args.extend(self.abi_flatten(*arg, lowered)?);
        }
        let components = if sret {
            let types = self.result_component_types(results)?;
            let slot = self.alloc_sret_slot(&types);
            let mut sret_args = Vec::with_capacity(call_args.len() + 1);
            sret_args.push(slot);
            sret_args.extend(call_args);
            let call = self.builder.ins().call(func_ref, &sret_args);
            let call_results = self.builder.inst_results(call).to_vec();
            if !call_results.is_empty() {
                return Err(CodegenError::UnsupportedOp(
                    "sret call returned register values".into(),
                ));
            }
            self.load_sret_values(slot, &types)?
        } else {
            let call = self.builder.ins().call(func_ref, &call_args);
            self.builder.inst_results(call).to_vec()
        };
        let values = self.unpack_call_results(results, components)?;
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_func_addr(
        &mut self,
        callee: KirLambdaId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let func_ref = self.func_ref(callee)?;
        let address = self.builder.ins().func_addr(self.pointer_type, func_ref);
        Ok(super::single_scalar(address))
    }

    fn lower_call_indirect(
        &mut self,
        sig: KirTypeId,
        fn_ptr: KirValId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let sret =
            super::super::signature::sig_returns_via_sret(self.omega, sig, self.pointer_type)?;
        let sig_ref = match self.sig_refs.get(&sig) {
            Some(sig_ref) => *sig_ref,
            None => {
                let call_conv = self.builder.func.signature.call_conv;
                let signature = super::super::signature::build_indirect_signature_of(
                    self.omega,
                    sig,
                    call_conv,
                    self.pointer_type,
                )?;
                let sig_ref = self.builder.import_signature(signature);
                self.sig_refs.insert(sig, sig_ref);
                sig_ref
            }
        };
        let target = self.eval_operand(fn_ptr)?;
        let mut call_args = Vec::new();
        for arg in args {
            let lowered = self.value(*arg)?;
            call_args.extend(self.abi_flatten(*arg, lowered)?);
        }
        let components = if sret {
            let types = self.result_component_types(results)?;
            let slot = self.alloc_sret_slot(&types);
            let mut sret_args = Vec::with_capacity(call_args.len() + 1);
            sret_args.push(slot);
            sret_args.extend(call_args);
            let call = self
                .builder
                .ins()
                .call_indirect(sig_ref, target, &sret_args);
            let call_results = self.builder.inst_results(call).to_vec();
            if !call_results.is_empty() {
                return Err(CodegenError::UnsupportedOp(
                    "sret indirect call returned register values".into(),
                ));
            }
            self.load_sret_values(slot, &types)?
        } else {
            let call = self
                .builder
                .ins()
                .call_indirect(sig_ref, target, &call_args);
            self.builder.inst_results(call).to_vec()
        };
        let values = self.unpack_call_results(results, components)?;
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_tail_call(
        &mut self,
        callee: KirLambdaId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let func_ref = self.func_ref(callee)?;
        let callee_sret = self.callee_returns_via_sret(callee)?;
        let mut call_args = Vec::new();
        for arg in args {
            let lowered = self.value(*arg)?;
            call_args.extend(self.abi_flatten(*arg, lowered)?);
        }
        let callee_is_tail = self.tail_lambdas.contains(&callee.into_usize());
        if callee_sret {
            if let Some(sret_ptr) = self.sret_ptr {
                let mut sret_args = Vec::with_capacity(call_args.len() + 1);
                sret_args.push(sret_ptr);
                sret_args.extend(call_args);
                self.builder.ins().call(func_ref, &sret_args);
                self.builder.ins().return_(&[]);
            } else {
                let types = self.result_component_types(results)?;
                let slot = self.alloc_sret_slot(&types);
                let mut sret_args = Vec::with_capacity(call_args.len() + 1);
                sret_args.push(slot);
                sret_args.extend(call_args);
                self.builder.ins().call(func_ref, &sret_args);
                let loaded = self.load_sret_values(slot, &types)?;
                self.builder.ins().return_(&loaded);
            }
        } else if let Some(sret_ptr) = self.sret_ptr {
            let call = self.builder.ins().call(func_ref, &call_args);
            let call_results = self.builder.inst_results(call).to_vec();
            let types = self.result_component_types(results)?;
            self.store_sret_values(sret_ptr, &types, &call_results)?;
            self.builder.ins().return_(&[]);
        } else if self.builder.func.signature.call_conv == cranelift_codegen::isa::CallConv::Tail
            && callee_is_tail
        {
            self.builder.ins().return_call(func_ref, &call_args);
        } else {
            // The caller is not on the tail convention (e.g. an entry point
            // invoked through a C shim): a `return_call` would be rejected,
            // so fall back to a normal call whose results are returned
            // directly. Semantically identical; only the stack guarantee
            // for this edge is lost.
            let call = self.builder.ins().call(func_ref, &call_args);
            let call_results = self.builder.inst_results(call).to_vec();
            self.builder.ins().return_(&call_results);
        }
        Ok(NodeOutcome {
            values: vec![LoweredVal::Void; results.len()],
            terminated: true,
        })
    }

    fn lower_extern_call(
        &mut self,
        callee: kor_kir::KirExternId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let extern_func = self
            .omega
            .externs
            .get(callee)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown extern callee".into()))?;
        if let Some(kind) = mem_intrinsic_of(&extern_func.name) {
            return self.lower_mem_intrinsic(kind, args, results);
        }
        if let Some(kind) = wasm_memory_intrinsic_of(&extern_func.name) {
            return self.lower_wasm_memory_intrinsic(kind, args, results);
        }
        let Some(KirType::FnSig {
            params,
            results: sig_results,
        }) = self.omega.types.get(extern_func.sig)
        else {
            return Err(CodegenError::UnsupportedOp(
                "extern callee has no signature".into(),
            ));
        };
        let redirect = self
            .catalog
            .extern_lambda
            .get(callee.into_usize())
            .copied()
            .flatten();
        let func_ref = match redirect {
            Some(lambda_id) => self.func_ref(lambda_id)?,
            None => self.extern_ref(callee)?,
        };
        let mut call_args = Vec::new();
        let mut state_arg = None;
        for (arg, param) in args.iter().zip(params.iter()) {
            if matches!(self.omega.types.get(*param), Some(KirType::State(_))) {
                state_arg = Some(self.value(*arg)?);
            } else {
                call_args.push(self.eval_operand(*arg)?);
            }
        }
        let call = self.builder.ins().call(func_ref, &call_args);
        let returned = self.builder.inst_results(call).to_vec();
        let mut returned = returned.into_iter();
        let mut values = Vec::with_capacity(sig_results.len());
        for result in sig_results {
            match self.omega.types.get(*result) {
                Some(KirType::State(_)) => values.push(state_arg.unwrap_or(LoweredVal::Void)),
                Some(KirType::Void) => values.push(LoweredVal::Void),
                _ => {
                    let value = returned.next().ok_or_else(|| {
                        CodegenError::UnsupportedOp("extern call returned too few values".into())
                    })?;
                    values.push(LoweredVal::Scalar(value));
                }
            }
        }
        if values.len() != results.len() {
            return Err(CodegenError::UnsupportedOp(
                "extern call result arity mismatch".into(),
            ));
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    fn ptr_sized(&mut self, value: Value) -> Value {
        let ty = self.builder.func.dfg.value_type(value);
        if ty == self.pointer_type {
            value
        } else if ty.bits() < self.pointer_type.bits() {
            self.builder.ins().uextend(self.pointer_type, value)
        } else {
            self.builder.ins().ireduce(self.pointer_type, value)
        }
    }

    fn const_int_of(&self, value: KirValId) -> Option<i128> {
        let producer = self.omega.values.get(value)?.producer?;
        match &self.omega.nodes.get(producer)?.op {
            KirOp::ConstInt { value, .. } => Some(*value),
            _ => None,
        }
    }

    fn lower_wasm_memory_intrinsic(
        &mut self,
        kind: WasmMemoryIntrinsic,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let state = match args.last() {
            Some(arg) => self.value(*arg)?,
            None => LoweredVal::Void,
        };
        let constant = match kind {
            WasmMemoryIntrinsic::Size => 0,
            WasmMemoryIntrinsic::Grow => -1,
        };
        let value = self.builder.ins().iconst(self.pointer_type, constant);
        let mut values = Vec::with_capacity(results.len());
        for result in results {
            let is_state = self
                .omega
                .value_type(*result)
                .and_then(|ty| self.omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::State(_)));
            values.push(if is_state {
                state
            } else {
                LoweredVal::Scalar(value)
            });
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_mem_intrinsic(
        &mut self,
        kind: MemIntrinsic,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if args.len() != 4 {
            return Err(CodegenError::UnsupportedOp(
                "memory intrinsic expects 3 arguments and a state".into(),
            ));
        }
        let dst = self.eval_operand(args[0])?;
        let second = self.eval_operand(args[1])?;
        let len = self.eval_operand(args[2])?;
        let state = self.value(args[3])?;
        let config = self.frontend_config;
        let size = self.const_int_of(args[2]);
        match kind {
            MemIntrinsic::Copy => {
                if size == Some(0) {
                } else if let Some(n) = size.filter(|n| *n > 0 && *n <= 32) {
                    self.builder.emit_small_memory_copy(
                        config,
                        dst,
                        second,
                        n as u64,
                        1,
                        1,
                        true,
                        MemFlags::new(),
                    );
                } else {
                    let len_ptr = self.ptr_sized(len);
                    self.builder.call_memcpy(config, dst, second, len_ptr);
                }
            }
            MemIntrinsic::Move => {
                if size == Some(0) {
                } else if let Some(n) = size.filter(|n| *n > 0 && *n <= 32) {
                    self.builder.emit_small_memory_copy(
                        config,
                        dst,
                        second,
                        n as u64,
                        1,
                        1,
                        false,
                        MemFlags::new(),
                    );
                } else {
                    let len_ptr = self.ptr_sized(len);
                    self.builder.call_memmove(config, dst, second, len_ptr);
                }
            }
            MemIntrinsic::Set => {
                let val = self.const_int_of(args[1]);
                if size == Some(0) {
                } else if let (Some(v), Some(n)) = (val, size.filter(|n| *n > 0 && *n <= 32)) {
                    self.builder.emit_small_memset(
                        config,
                        dst,
                        (v & 0xff) as u8,
                        n as u64,
                        1,
                        MemFlags::new(),
                    );
                } else {
                    let len_ptr = self.ptr_sized(len);
                    self.builder.call_memset(config, dst, second, len_ptr);
                }
            }
        }
        let mut values = Vec::with_capacity(results.len());
        for result in results {
            let is_state = self
                .omega
                .value_type(*result)
                .and_then(|ty| self.omega.types.get(ty))
                .is_some_and(|ty| matches!(ty, KirType::State(_)));
            values.push(if is_state { state } else { LoweredVal::Void });
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }
}
