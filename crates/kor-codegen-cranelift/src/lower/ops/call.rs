//! Direct and extern calls, traps, and aborts.

use cranelift_codegen::ir::{InstBuilder, TrapCode};
use kor_kir::{KirLambdaId, KirOp, KirType, KirValId};

use crate::CodegenError;
use crate::lower::{FunctionLowerer, LoweredVal, NodeOutcome};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_call_family(
        &mut self,
        op: &KirOp,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::Call { callee, args } => self.lower_call(*callee, args, results),
            KirOp::ExternCall { callee, args } => self.lower_extern_call(*callee, args, results),
            KirOp::Trap { code } => {
                let trap_code = u8::try_from(*code)
                    .ok()
                    .and_then(TrapCode::user)
                    .unwrap_or(TrapCode::INTEGER_OVERFLOW);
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

    fn lower_call(
        &mut self,
        callee: KirLambdaId,
        args: &[KirValId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let func_ref = *self.func_refs.get(&callee).ok_or_else(|| {
            CodegenError::UnsupportedOp("call target is not declared in this module".into())
        })?;
        let mut call_args = Vec::new();
        for arg in args {
            let lowered = self.value(*arg)?;
            call_args.extend(self.abi_flatten(*arg, lowered)?);
        }
        let call = self.builder.ins().call(func_ref, &call_args);
        let call_results = self.builder.inst_results(call).to_vec();
        let mut values = Vec::with_capacity(results.len());
        let mut next = 0usize;
        for result in results {
            let components = self.abi_component_types(*result)?;
            let end = next + components.len();
            let slice = call_results
                .get(next..end)
                .ok_or_else(|| CodegenError::UnsupportedOp("call result arity mismatch".into()))?;
            values.push(self.abi_unpack(*result, slice)?);
            next = end;
        }
        if next != call_results.len() {
            return Err(CodegenError::UnsupportedOp(
                "call result arity mismatch".into(),
            ));
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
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
        let Some(KirType::FnSig {
            params,
            results: sig_results,
        }) = self.omega.types.get(extern_func.sig)
        else {
            return Err(CodegenError::UnsupportedOp(
                "extern callee has no signature".into(),
            ));
        };
        let func_ref = *self
            .extern_refs
            .get(&callee)
            .ok_or_else(|| CodegenError::UnsupportedOp("missing extern func ref".into()))?;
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
}
