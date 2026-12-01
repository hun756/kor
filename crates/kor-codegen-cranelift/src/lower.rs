//! Pure RVSDG-to-Cranelift lowering. No `unsafe` code lives here.

use std::collections::HashMap;

use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, Function, InstBuilder, MemFlags, Signature, StackSlotData,
    StackSlotKind, TrapCode, Type, UserFuncName, Value, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use kor_kir::{KirLambda, KirLambdaId, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega};

use crate::CodegenError;

pub(crate) struct LoweredFunction {
    pub lambda: KirLambdaId,
    pub function: Function,
}

pub(crate) fn declare_lambdas<M: Module>(
    module: &mut M,
    omega: &Omega,
) -> Result<Vec<FuncId>, CodegenError> {
    let call_conv = module.isa().default_call_conv();
    let pointer_type = module.target_config().pointer_type();
    let mut ids = Vec::with_capacity(omega.lambdas.len());
    for (_, lambda) in omega.lambdas.iter() {
        let signature = build_signature(omega, lambda, call_conv, pointer_type)?;
        let id = module
            .declare_function(&lambda.name, Linkage::Export, &signature)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        ids.push(id);
    }
    Ok(ids)
}

pub(crate) fn lower_module<M: Module>(
    module: &mut M,
    omega: &Omega,
    func_ids: &[FuncId],
) -> Result<Vec<LoweredFunction>, CodegenError> {
    if func_ids.len() != omega.lambdas.len() {
        return Err(CodegenError::CraneliftError(
            "function id table does not match lambda count".into(),
        ));
    }
    let call_conv = module.isa().default_call_conv();
    let pointer_type = module.target_config().pointer_type();
    let pointer_bits = u16::try_from(pointer_type.bytes().saturating_mul(8)).unwrap_or(64);
    let mut lowered = Vec::with_capacity(omega.lambdas.len());

    for (lambda_id, lambda) in omega.lambdas.iter() {
        let signature = build_signature(omega, lambda, call_conv, pointer_type)?;
        let mut function =
            Function::with_name_signature(UserFuncName::user(0, lambda_id.raw_u32()), signature);
        let mut func_refs = HashMap::new();
        for (callee_id, _) in omega.lambdas.iter() {
            let callee_func = *func_ids
                .get(callee_id.into_usize())
                .ok_or_else(|| CodegenError::CraneliftError("missing callee function id".into()))?;
            let func_ref = module.declare_func_in_func(callee_func, &mut function);
            func_refs.insert(callee_id, func_ref);
        }

        let mut builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut function, &mut builder_context);
            let mut lowerer = FunctionLowerer {
                omega,
                builder: &mut builder,
                values: HashMap::new(),
                func_refs,
                pointer_type,
                pointer_bits,
            };
            lowerer.lower_lambda(lambda)?;
            builder.seal_all_blocks();
            builder.finalize();
        }
        lowered.push(LoweredFunction {
            lambda: lambda_id,
            function,
        });
    }

    Ok(lowered)
}

fn build_signature(
    omega: &Omega,
    lambda: &KirLambda,
    call_conv: cranelift_codegen::isa::CallConv,
    pointer_type: Type,
) -> Result<Signature, CodegenError> {
    let signature_type = omega
        .types
        .get(lambda.sig)
        .ok_or_else(|| CodegenError::UnsupportedOp("lambda signature type is missing".into()))?;
    let KirType::FnSig { params, results } = signature_type else {
        return Err(CodegenError::UnsupportedOp(
            "lambda signature is not a FnSig".into(),
        ));
    };
    let mut signature = Signature::new(call_conv);
    for param in params {
        if let Some(ty) = clif_type(omega, *param, pointer_type)? {
            signature.params.push(AbiParam::new(ty));
        }
    }
    for result in results {
        if let Some(ty) = clif_type(omega, *result, pointer_type)? {
            signature.returns.push(AbiParam::new(ty));
        }
    }
    Ok(signature)
}

fn clif_type(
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
        KirType::Isize | KirType::Usize | KirType::Ptr { .. } => Ok(Some(pointer_type)),
        KirType::F32 => Ok(Some(types::F32)),
        KirType::F64 => Ok(Some(types::F64)),
        KirType::Linear(inner) => clif_type(omega, *inner, pointer_type),
        KirType::Struct { .. } => Err(CodegenError::UnsupportedOp(
            "aggregate values must be accessed through FieldPtr".into(),
        )),
        KirType::Result { .. } | KirType::FnSig { .. } => Err(CodegenError::UnsupportedOp(
            "aggregate and function-pointer values are not lowered by Tier-1".into(),
        )),
    }
}

struct FunctionLowerer<'omega, 'func, 'builder> {
    omega: &'omega Omega,
    builder: &'builder mut FunctionBuilder<'func>,
    values: HashMap<KirValId, Option<Value>>,
    func_refs: HashMap<KirLambdaId, FuncRef>,
    pointer_type: Type,
    pointer_bits: u16,
}

struct NodeOutcome {
    values: Vec<Option<Value>>,
    terminated: bool,
}

struct RegionOutcome {
    values: Vec<Option<Value>>,
    terminated: bool,
}

#[derive(Copy, Clone)]
enum SaturatingOp {
    Add,
    Sub,
}

impl FunctionLowerer<'_, '_, '_> {
    fn lower_lambda(&mut self, lambda: &KirLambda) -> Result<(), CodegenError> {
        let root = self
            .omega
            .regions
            .get(lambda.root_region)
            .ok_or_else(|| CodegenError::UnsupportedOp("lambda root region is missing".into()))?
            .clone();
        let entry = self.builder.create_block();
        self.builder.switch_to_block(entry);
        self.builder.append_block_params_for_function_params(entry);
        let function_params = self.builder.block_params(entry).to_vec();

        let mut next_param = 0usize;
        let mut root_params = Vec::with_capacity(root.params.len());
        for param in &root.params {
            if self.value_type_clif(*param)?.is_some() {
                let value = *function_params.get(next_param).ok_or_else(|| {
                    CodegenError::UnsupportedOp(
                        "root parameter count exceeds ABI parameters".into(),
                    )
                })?;
                next_param += 1;
                root_params.push(Some(value));
            } else {
                root_params.push(None);
            }
        }
        if next_param != function_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "ABI parameters do not match runtime root parameters".into(),
            ));
        }

        let outcome = self.lower_region(lambda.root_region, entry, &root_params)?;
        if !outcome.terminated {
            let returns = self.runtime_values(&outcome.values);
            self.builder.ins().return_(&returns);
        }
        Ok(())
    }

    fn lower_region(
        &mut self,
        region_id: KirRegionId,
        block: Block,
        params: &[Option<Value>],
    ) -> Result<RegionOutcome, CodegenError> {
        let region = self
            .omega
            .regions
            .get(region_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown KIR region".into()))?
            .clone();
        if params.len() != region.params.len() {
            return Err(CodegenError::UnsupportedOp(
                "region parameter arity mismatch".into(),
            ));
        }
        self.builder.switch_to_block(block);
        for (param, value) in region.params.iter().zip(params) {
            self.values.insert(*param, *value);
        }
        for node_id in &region.nodes {
            let outcome = self.lower_node(*node_id)?;
            if outcome.terminated {
                return Ok(RegionOutcome {
                    values: vec![None; region.results.len()],
                    terminated: true,
                });
            }
        }
        let mut values = Vec::with_capacity(region.results.len());
        for result in &region.results {
            values.push(self.value(*result)?);
        }
        Ok(RegionOutcome {
            values,
            terminated: false,
        })
    }

    fn lower_node(&mut self, node_id: kor_kir::KirNodeId) -> Result<NodeOutcome, CodegenError> {
        let node = self
            .omega
            .nodes
            .get(node_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("unknown KIR node".into()))?
            .clone();
        let outcome = self.lower_op(&node.op, &node.results)?;
        if outcome.values.len() != node.results.len() {
            return Err(CodegenError::UnsupportedOp(
                "lowering produced the wrong result arity".into(),
            ));
        }
        for (result, value) in node.results.iter().zip(&outcome.values) {
            self.values.insert(*result, *value);
        }
        Ok(outcome)
    }

    fn lower_op(&mut self, op: &KirOp, results: &[KirValId]) -> Result<NodeOutcome, CodegenError> {
        match op {
            KirOp::ConstInt { value, .. } => {
                let result = self.single_result(results)?;
                let ty = self.value_type_clif(result)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("ConstInt result is not a runtime type".into())
                })?;
                let value = self.builder.ins().iconst(ty, *value as i64);
                Ok(single(Some(value)))
            }
            KirOp::ConstBool(value) => {
                let _ = self.single_result(results)?;
                let value = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(u8::from(*value)));
                Ok(single(Some(value)))
            }
            KirOp::ConstFloat { bits, .. } => {
                let result = self.single_result(results)?;
                let ty = self.value_type_clif(result)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("ConstFloat result is not a runtime type".into())
                })?;
                let value = match ty {
                    types::F32 => self.builder.ins().f32const(Ieee32::with_bits(*bits as u32)),
                    types::F64 => self.builder.ins().f64const(Ieee64::with_bits(*bits)),
                    _ => {
                        return Err(CodegenError::UnsupportedOp(
                            "ConstFloat result is not F32 or F64".into(),
                        ));
                    }
                };
                Ok(single(Some(value)))
            }
            KirOp::AddExact(a, b)
            | KirOp::SubExact(a, b)
            | KirOp::MulExact(a, b)
            | KirOp::AddWrap(a, b)
            | KirOp::SubWrap(a, b)
            | KirOp::MulWrap(a, b)
            | KirOp::AddSat(a, b)
            | KirOp::SubSat(a, b)
            | KirOp::MulSat(a, b) => self.lower_arithmetic(op, *a, *b, results),
            KirOp::CmpEq(a, b)
            | KirOp::CmpNe(a, b)
            | KirOp::CmpSlt(a, b)
            | KirOp::CmpSle(a, b)
            | KirOp::CmpSgt(a, b)
            | KirOp::CmpSge(a, b) => self.lower_comparison(op, *a, *b, results),
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            } => self.lower_gamma(*cond, inputs, branches, results),
            KirOp::Theta {
                init_args,
                body,
                continue_cond_idx,
            } => self.lower_theta(init_args, *body, *continue_cond_idx, results),
            KirOp::Call { callee, args } => self.lower_call(*callee, args, results),
            KirOp::StackSlot { elem_ty } => self.lower_stack_slot(*elem_ty, results),
            KirOp::FieldPtr {
                base_ptr,
                byte_offset,
                ..
            } => self.lower_field_ptr(*base_ptr, *byte_offset, results),
            KirOp::MemLoad { mem, ptr } => self.lower_load(*mem, *ptr, results),
            KirOp::MemStore { mem, ptr, value } => self.lower_store(*mem, *ptr, *value, results),
            KirOp::Consume(value) => {
                let _ = self.value(*value)?;
                Ok(NodeOutcome {
                    values: vec![None; results.len()],
                    terminated: false,
                })
            }
            KirOp::OpaqueBarrier(value) => {
                let _ = self.single_result(results)?;
                Ok(single(self.value(*value)?))
            }
            KirOp::Trap { code } => {
                let trap_code = u8::try_from(*code)
                    .ok()
                    .and_then(TrapCode::user)
                    .unwrap_or(TrapCode::INTEGER_OVERFLOW);
                self.builder.ins().trap(trap_code);
                Ok(NodeOutcome {
                    values: vec![None; results.len()],
                    terminated: true,
                })
            }
        }
    }

    fn lower_arithmetic(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, clif) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let value = match op {
            KirOp::AddExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().sadd_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().uadd_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("AddExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::SubExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().ssub_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().usub_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("SubExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::MulExact(..) => {
                let (value, overflow) = if is_signed(&ty) {
                    self.builder.ins().smul_overflow(lhs, rhs)
                } else if is_unsigned(&ty) {
                    self.builder.ins().umul_overflow(lhs, rhs)
                } else {
                    return Err(unsupported_integer_op("MulExact", &ty));
                };
                self.builder
                    .ins()
                    .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
                value
            }
            KirOp::AddWrap(..) => self.builder.ins().iadd(lhs, rhs),
            KirOp::SubWrap(..) => self.builder.ins().isub(lhs, rhs),
            KirOp::MulWrap(..) => self.builder.ins().imul(lhs, rhs),
            KirOp::AddSat(..) => self.lower_saturating(lhs, rhs, &ty, clif, SaturatingOp::Add)?,
            KirOp::SubSat(..) => self.lower_saturating(lhs, rhs, &ty, clif, SaturatingOp::Sub)?,
            KirOp::MulSat(..) => self.lower_mul_sat(lhs, rhs, &ty, clif)?,
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-arithmetic operation passed to arithmetic lowering".into(),
                ));
            }
        };
        let _ = self.single_result(results)?;
        Ok(single(Some(value)))
    }

    fn lower_saturating(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
        operation: SaturatingOp,
    ) -> Result<Value, CodegenError> {
        let bits = self.bits_for_type(ty);
        if bits == 0 {
            return Err(CodegenError::UnsupportedOp(format!(
                "saturating arithmetic does not support {ty:?}"
            )));
        }
        if is_signed(ty) {
            let (value, overflow) = match operation {
                SaturatingOp::Add => self.builder.ins().sadd_overflow(lhs, rhs),
                SaturatingOp::Sub => self.builder.ins().ssub_overflow(lhs, rhs),
            };
            let max = self.builder.ins().iconst(clif, signed_max(bits));
            let min = self.builder.ins().iconst(clif, signed_min(bits));
            let zero = self.builder.ins().iconst(clif, 0);
            let negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow, bound) = match operation {
                SaturatingOp::Add => {
                    let (value, overflow) = self.builder.ins().uadd_overflow(lhs, rhs);
                    (value, overflow, unsigned_max(bits))
                }
                SaturatingOp::Sub => {
                    let (value, overflow) = self.builder.ins().usub_overflow(lhs, rhs);
                    (value, overflow, 0)
                }
            };
            let saturated = self.builder.ins().iconst(clif, bound);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else {
            Err(CodegenError::UnsupportedOp(format!(
                "saturating arithmetic does not support {ty:?}"
            )))
        }
    }

    fn lower_mul_sat(
        &mut self,
        lhs: Value,
        rhs: Value,
        ty: &KirType,
        clif: Type,
    ) -> Result<Value, CodegenError> {
        let bits = self.bits_for_type(ty);
        if bits == 0 {
            return Err(unsupported_integer_op("MulSat", ty));
        }
        if is_signed(ty) {
            let (value, overflow) = self.builder.ins().smul_overflow(lhs, rhs);
            let max = self.builder.ins().iconst(clif, signed_max(bits));
            let min = self.builder.ins().iconst(clif, signed_min(bits));
            let zero = self.builder.ins().iconst(clif, 0);
            let lhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, lhs, zero);
            let rhs_negative = self.builder.ins().icmp(IntCC::SignedLessThan, rhs, zero);
            let negative = self
                .builder
                .ins()
                .icmp(IntCC::NotEqual, lhs_negative, rhs_negative);
            let saturated = self.builder.ins().select(negative, min, max);
            Ok(self.builder.ins().select(overflow, saturated, value))
        } else if is_unsigned(ty) {
            let (value, overflow) = self.builder.ins().umul_overflow(lhs, rhs);
            let max = self.builder.ins().iconst(clif, unsigned_max(bits));
            Ok(self.builder.ins().select(overflow, max, value))
        } else {
            Err(unsupported_integer_op("MulSat", ty))
        }
    }

    fn lower_comparison(
        &mut self,
        op: &KirOp,
        a: KirValId,
        b: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let (lhs, ty, _) = self.operand_type(a)?;
        let rhs = self.eval_operand(b)?;
        let signed = is_signed(&ty) || matches!(ty, KirType::Bool);
        let cc = match op {
            KirOp::CmpEq(..) => IntCC::Equal,
            KirOp::CmpNe(..) => IntCC::NotEqual,
            KirOp::CmpSlt(..) if signed => IntCC::SignedLessThan,
            KirOp::CmpSlt(..) => IntCC::UnsignedLessThan,
            KirOp::CmpSle(..) if signed => IntCC::SignedLessThanOrEqual,
            KirOp::CmpSle(..) => IntCC::UnsignedLessThanOrEqual,
            KirOp::CmpSgt(..) if signed => IntCC::SignedGreaterThan,
            KirOp::CmpSgt(..) => IntCC::UnsignedGreaterThan,
            KirOp::CmpSge(..) if signed => IntCC::SignedGreaterThanOrEqual,
            KirOp::CmpSge(..) => IntCC::UnsignedGreaterThanOrEqual,
            _ => {
                return Err(CodegenError::UnsupportedOp(
                    "non-comparison operation passed to comparison lowering".into(),
                ));
            }
        };
        let value = self.builder.ins().icmp(cc, lhs, rhs);
        let _ = self.single_result(results)?;
        Ok(single(Some(value)))
    }

    fn lower_gamma(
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
            if let Some(value) = self.value(*input)? {
                input_values.push(value);
                input_types.push(self.value_type_clif(*input)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Gamma input has no runtime type".into())
                })?);
            }
        }
        let (result_slots, result_types) = self.runtime_slots(results)?;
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
                if self.value_type_clif(*param)?.is_some() {
                    let value = *block_params.get(next).ok_or_else(|| {
                        CodegenError::UnsupportedOp("Gamma branch parameter arity mismatch".into())
                    })?;
                    next += 1;
                    branch_params.push(Some(value));
                } else {
                    branch_params.push(None);
                }
            }
            if next != block_params.len() {
                return Err(CodegenError::UnsupportedOp(
                    "Gamma branch runtime parameter arity mismatch".into(),
                ));
            }
            let outcome = self.lower_region(*branch_id, block, &branch_params)?;
            if !outcome.terminated {
                all_terminated = false;
                let values = self.runtime_values(&outcome.values);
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
        let mut values = vec![None; results.len()];
        let mut next = 0usize;
        for (slot, value) in result_slots.iter().zip(&mut values) {
            if slot.is_some() {
                *value = merge_params.get(next).copied();
                next += 1;
            }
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

    fn lower_theta(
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
        let (result_slots, result_types) = self.runtime_slots(results)?;
        let mut init_values = Vec::new();
        let mut init_types = Vec::new();
        for arg in init_args {
            if let Some(value) = self.value(*arg)? {
                init_values.push(value);
                init_types.push(self.value_type_clif(*arg)?.ok_or_else(|| {
                    CodegenError::UnsupportedOp("Theta initial value has no runtime type".into())
                })?);
            }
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
            if self.value_type_clif(*param)?.is_some() {
                let value = *header_params.get(next).ok_or_else(|| {
                    CodegenError::UnsupportedOp("Theta body parameter arity mismatch".into())
                })?;
                next += 1;
                body_params.push(Some(value));
            } else {
                body_params.push(None);
            }
        }
        if next != header_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "Theta body runtime parameter arity mismatch".into(),
            ));
        }
        let outcome = self.lower_region(body, header, &body_params)?;
        if outcome.terminated {
            return Ok(NodeOutcome {
                values: vec![None; results.len()],
                terminated: true,
            });
        }
        let condition = outcome
            .values
            .get(continue_cond_idx)
            .copied()
            .flatten()
            .ok_or_else(|| {
                CodegenError::UnsupportedOp("Theta continue condition is not runtime bool".into())
            })?;
        let mut next_values = Vec::new();
        for (index, value) in outcome.values.iter().enumerate() {
            if index != continue_cond_idx
                && let Some(value) = value
            {
                next_values.push(*value);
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
        let mut values = vec![None; results.len()];
        let mut next = 0usize;
        for (slot, value) in result_slots.iter().zip(&mut values) {
            if slot.is_some() {
                *value = exit_params.get(next).copied();
                next += 1;
            }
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
            if let Some(value) = self.value(*arg)? {
                call_args.push(value);
            }
        }
        let call = self.builder.ins().call(func_ref, &call_args);
        let call_results = self.builder.inst_results(call).to_vec();
        let (result_slots, _) = self.runtime_slots(results)?;
        let mut values = vec![None; results.len()];
        let mut next = 0usize;
        for (slot, value) in result_slots.iter().zip(&mut values) {
            if slot.is_some() {
                *value = call_results.get(next).copied();
                next += 1;
            }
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

    fn lower_stack_slot(
        &mut self,
        elem_ty: KirTypeId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let (size, align) = match self.omega.types.get(elem_ty) {
            Some(KirType::Struct { size, align, .. }) => (*size, *align),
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
        Ok(single(Some(address)))
    }

    fn lower_field_ptr(
        &mut self,
        base_ptr: KirValId,
        byte_offset: u32,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.single_result(results)?;
        let base = self.eval_operand(base_ptr)?;
        let offset = self
            .builder
            .ins()
            .iconst(self.pointer_type, i64::from(byte_offset));
        let address = self.builder.ins().iadd(base, offset);
        Ok(single(Some(address)))
    }

    fn lower_load(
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
        let load_ty = self.value_type_clif(results[0])?.ok_or_else(|| {
            CodegenError::UnsupportedOp("MemLoad result is not a runtime type".into())
        })?;
        let value = self
            .builder
            .ins()
            .load(load_ty, MemFlags::trusted(), pointer, 0);
        Ok(NodeOutcome {
            values: vec![Some(value), None],
            terminated: false,
        })
    }

    fn lower_store(
        &mut self,
        mem: KirValId,
        ptr: KirValId,
        value: KirValId,
        results: &[KirValId],
    ) -> Result<NodeOutcome, CodegenError> {
        let _ = self.value(mem)?;
        let pointer = self.eval_operand(ptr)?;
        let stored = self.eval_operand(value)?;
        self.builder
            .ins()
            .store(MemFlags::trusted(), stored, pointer, 0);
        Ok(NodeOutcome {
            values: vec![None; results.len()],
            terminated: false,
        })
    }

    fn operand_type(&self, value: KirValId) -> Result<(Value, KirType, Type), CodegenError> {
        let runtime = self.eval_operand(value)?;
        let type_id = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("operand has no KIR type".into()))?;
        let ty = self
            .omega
            .types
            .get(type_id)
            .ok_or_else(|| CodegenError::UnsupportedOp("operand KIR type is missing".into()))?;
        let clif = self
            .clif_type_id(type_id)?
            .ok_or_else(|| CodegenError::UnsupportedOp("operand is not a runtime type".into()))?;
        Ok((runtime, ty.clone(), clif))
    }

    fn runtime_slots(
        &self,
        values: &[KirValId],
    ) -> Result<(Vec<Option<Type>>, Vec<Type>), CodegenError> {
        let mut slots = Vec::with_capacity(values.len());
        let mut runtime = Vec::new();
        for value in values {
            let slot = self.value_type_clif(*value)?;
            if let Some(ty) = slot {
                runtime.push(ty);
            }
            slots.push(slot);
        }
        Ok((slots, runtime))
    }

    fn value_type_clif(&self, value: KirValId) -> Result<Option<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        self.clif_type_id(ty)
    }

    fn clif_type_id(&self, ty: KirTypeId) -> Result<Option<Type>, CodegenError> {
        clif_type(self.omega, ty, self.pointer_type)
    }

    fn eval_operand(&self, value: KirValId) -> Result<Value, CodegenError> {
        self.value(value)?.ok_or_else(|| {
            CodegenError::UnsupportedOp("state value used as a runtime operand".into())
        })
    }

    fn value(&self, value: KirValId) -> Result<Option<Value>, CodegenError> {
        if let Some(value) = self.values.get(&value).copied() {
            return Ok(value);
        }
        let Some(type_id) = self.omega.value_type(value) else {
            return Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} has no type"
            )));
        };
        if self.clif_type_id(type_id)?.is_none() {
            Ok(None)
        } else {
            Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} used before its definition"
            )))
        }
    }

    fn single_result(&self, results: &[KirValId]) -> Result<KirValId, CodegenError> {
        if results.len() != 1 {
            return Err(CodegenError::UnsupportedOp(
                "operation expected exactly one result".into(),
            ));
        }
        Ok(results[0])
    }

    fn runtime_values(&self, values: &[Option<Value>]) -> Vec<Value> {
        values.iter().filter_map(|value| *value).collect()
    }

    fn bits_for_type(&self, ty: &KirType) -> u16 {
        match ty {
            KirType::I8 | KirType::U8 => 8,
            KirType::I16 | KirType::U16 => 16,
            KirType::I32 | KirType::U32 => 32,
            KirType::I64 | KirType::U64 => 64,
            KirType::Isize | KirType::Usize => self.pointer_bits,
            _ => 0,
        }
    }
}

fn single(value: Option<Value>) -> NodeOutcome {
    NodeOutcome {
        values: vec![value],
        terminated: false,
    }
}

fn is_signed(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::I8 | KirType::I16 | KirType::I32 | KirType::I64 | KirType::Isize
    )
}

fn is_unsigned(ty: &KirType) -> bool {
    matches!(
        ty,
        KirType::U8 | KirType::U16 | KirType::U32 | KirType::U64 | KirType::Usize
    )
}

fn unsupported_integer_op(op: &str, ty: &KirType) -> CodegenError {
    CodegenError::UnsupportedOp(format!("{op} does not support {ty:?}"))
}

fn signed_max(bits: u16) -> i64 {
    if bits >= 64 {
        i64::MAX
    } else {
        (1i64 << (bits - 1)) - 1
    }
}

fn signed_min(bits: u16) -> i64 {
    if bits >= 64 {
        i64::MIN
    } else {
        -(1i64 << (bits - 1))
    }
}

fn unsigned_max(bits: u16) -> i64 {
    if bits >= 64 {
        -1
    } else {
        ((1u64 << bits) - 1) as i64
    }
}
