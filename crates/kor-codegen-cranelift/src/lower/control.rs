//! Gamma/Theta region control flow and cross-lambda calls.

use kor_kir::{KirLambdaId, KirRegionId, KirValId};

use cranelift_codegen::ir::InstBuilder;

use crate::CodegenError;

use super::{FunctionLowerer, LoweredVal, NodeOutcome};

impl FunctionLowerer<'_, '_, '_> {
    pub(super) fn lower_gamma(
        &mut self,
        cond: KirValId,
        inputs: &[KirValId],
        branches: &[KirRegionId],
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        if branches.len() != 2 {
            return Err(CodegenError::UnsupportedOp(
                "Gamma requires exactly two branches".into(),
            ));
        }
        let condition = self.eval_operand(cond)?;
        let mut input_values = Vec::new();
        let mut input_types = Vec::new();
        for input in inputs {
            let lowered = self.value(*input)?;
            input_types.extend(self.runtime_component_types(*input)?);
            input_values.extend(self.flatten(lowered));
        }
        let mut result_components = Vec::with_capacity(results.len());
        for result in results {
            result_components.push(self.runtime_component_types(*result)?);
        }
        let result_types = result_components
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        let then_block = self.builder.create_block();
        let else_block = self.builder.create_block();
        for ty in &input_types {
            self.builder.append_block_param(then_block, *ty);
            self.builder.append_block_param(else_block, *ty);
        }
        let merge_block = self.builder.create_block();
        for ty in &result_types {
            self.builder.append_block_param(merge_block, *ty);
        }
        self.builder.ins().brif(
            condition,
            then_block,
            &input_values,
            else_block,
            &input_values,
        );

        let mut all_terminated = true;
        for (branch_id, block) in branches.iter().zip([then_block, else_block]) {
            let branch = self
                .omega
                .regions
                .get(*branch_id)
                .ok_or_else(|| CodegenError::UnsupportedOp("unknown Gamma branch".into()))?
                .clone();
            let block_params = self.builder.block_params(block).to_vec();
            let mut branch_params = Vec::with_capacity(branch.params.len());
            let mut next = 0usize;
            for param in &branch.params {
                let components = self.runtime_component_types(*param)?;
                let end = next + components.len();
                let slice = block_params.get(next..end).ok_or_else(|| {
                    CodegenError::UnsupportedOp("Gamma branch parameter arity mismatch".into())
                })?;
                branch_params.push(self.lowered_from_components(*param, slice)?);
                next = end;
            }
            if next != block_params.len() {
                return Err(CodegenError::UnsupportedOp(
                    "Gamma branch runtime parameter arity mismatch".into(),
                ));
            }
            let outcome = self.lower_region(*branch_id, block, &branch_params)?;
            if !outcome.terminated {
                all_terminated = false;
                let values = self.flatten_values(&outcome.values);
                if values.len() != result_types.len() {
                    return Err(CodegenError::UnsupportedOp(
                        "Gamma branch result arity mismatch".into(),
                    ));
                }
                self.builder.ins().jump(merge_block, &values);
            }
        }

        self.builder.switch_to_block(merge_block);
        let merge_params = self.builder.block_params(merge_block).to_vec();
        let mut values = Vec::with_capacity(results.len());
        let mut next = 0usize;
        for (result, components) in results.iter().zip(&result_components) {
            let end = next + components.len();
            let slice = merge_params.get(next..end).ok_or_else(|| {
                CodegenError::UnsupportedOp("Gamma result parameter arity mismatch".into())
            })?;
            values.push(self.lowered_from_components(*result, slice)?);
            next = end;
        }
        if next != merge_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "Gamma result parameter arity mismatch".into(),
            ));
        }
        Ok(NodeOutcome {
            values,
            terminated: all_terminated,
        })
    }

    pub(super) fn lower_theta(
        &mut self,
        init_args: &[KirValId],
        body: KirRegionId,
        continue_cond_idx: usize,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let body_region = self
            .omega
            .regions
            .get(body)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown Theta body".into()))?
            .clone();
        let mut result_components = Vec::with_capacity(results.len());
        for result in results {
            result_components.push(self.runtime_component_types(*result)?);
        }
        let result_types = result_components
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        let mut init_values = Vec::new();
        let mut init_types = Vec::new();
        for arg in init_args {
            let lowered = self.value(*arg)?;
            init_types.extend(self.runtime_component_types(*arg)?);
            init_values.extend(self.flatten(lowered));
        }
        let header = self.builder.create_block();
        let exit = self.builder.create_block();
        for ty in &init_types {
            self.builder.append_block_param(header, *ty);
        }
        for ty in &result_types {
            self.builder.append_block_param(exit, *ty);
        }
        self.builder.ins().jump(header, &init_values);

        let header_params = self.builder.block_params(header).to_vec();
        let mut body_params = Vec::with_capacity(body_region.params.len());
        let mut next = 0usize;
        for param in &body_region.params {
            let components = self.runtime_component_types(*param)?;
            let end = next + components.len();
            let slice = header_params.get(next..end).ok_or_else(|| {
                CodegenError::UnsupportedOp("Theta body parameter arity mismatch".into())
            })?;
            body_params.push(self.lowered_from_components(*param, slice)?);
            next = end;
        }
        if next != header_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "Theta body runtime parameter arity mismatch".into(),
            ));
        }
        let outcome = self.lower_region(body, header, &body_params)?;
        if outcome.terminated {
            return Ok(NodeOutcome {
                values: vec![LoweredVal::Void; results.len()],
                terminated: true,
            });
        }
        let condition = match outcome.values.get(continue_cond_idx) {
            Some(LoweredVal::Scalar(value)) => *value,
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "Theta continue condition is not runtime bool".into(),
                ));
            }
        };
        let mut next_values = Vec::new();
        for (index, value) in outcome.values.iter().enumerate() {
            if index != continue_cond_idx {
                next_values.extend(self.flatten(*value));
            }
        }
        if next_values.len() != result_types.len() || next_values.len() != init_values.len() {
            return Err(CodegenError::UnsupportedOp(
                "Theta carried value arity mismatch".into(),
            ));
        }
        self.builder
            .ins()
            .brif(condition, header, &next_values, exit, &next_values);
        self.builder.switch_to_block(exit);
        let exit_params = self.builder.block_params(exit).to_vec();
        let mut values = Vec::with_capacity(results.len());
        let mut next = 0usize;
        for (result, components) in results.iter().zip(&result_components) {
            let end = next + components.len();
            let slice = exit_params.get(next..end).ok_or_else(|| {
                CodegenError::UnsupportedOp("Theta result parameter arity mismatch".into())
            })?;
            values.push(self.lowered_from_components(*result, slice)?);
            next = end;
        }
        if next != exit_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "Theta result parameter arity mismatch".into(),
            ));
        }
        Ok(NodeOutcome {
            values,
            terminated: false,
        })
    }

    pub(super) fn lower_call(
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
}
