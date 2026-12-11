//! Pure RVSDG-to-Cranelift lowering. No `unsafe` code lives here.

use std::collections::HashMap;

use cranelift_codegen::ir::{
    Block, FuncRef, Function, GlobalValue, InstBuilder, SigRef, Type, UserFuncName, Value,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use kor_kir::{
    KirDeltaId, KirExternId, KirLambda, KirLambdaId, KirNodeId, KirRegionId, KirType, KirTypeId,
    KirValId, Omega,
};

use crate::CodegenError;

mod abi;
mod control;
mod ops;
mod signature;

use signature::{build_signature, build_signature_of};

pub(crate) struct LoweredFunction {
    pub lambda: KirLambdaId,
    pub function: Function,
}

/// Lambdas that must use `CallConv::Tail`: every lambda containing a
/// `TailCall` node plus every lambda reachable as a tail-call target from
/// that set (closure). Cranelift's verifier requires both sides of a
/// `return_call` to carry the tail convention; all other lambdas keep the
/// target default (C ABI), so entry points called from Rust shims are
/// unaffected unless they themselves participate in tail calls.
fn tail_cc_set(omega: &Omega) -> std::collections::HashSet<usize> {
    // Entry points invoked through C shims (`main`, `kor_entry_main`) keep
    // the default convention: their TailCall nodes fall back to call+return
    // in the lowering, which is always available.
    let is_entry = |name: &str| name == "main" || name == "kor_entry_main";
    let mut set: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (lambda_id, lambda) in omega.lambdas.iter() {
            // Visit every region reachable from this lambda's root.
            let mut stack = vec![lambda.root_region];
            let mut visited: Vec<kor_kir::KirRegionId> = Vec::new();
            while let Some(region_id) = stack.pop() {
                if visited.contains(&region_id) {
                    continue;
                }
                visited.push(region_id);
                let Some(region) = omega.regions.get(region_id) else {
                    continue;
                };
                for node_id in &region.nodes {
                    let Some(node) = omega.nodes.get(*node_id) else {
                        continue;
                    };
                    match &node.op {
                        kor_kir::KirOp::TailCall { callee, .. } => {
                            if !is_entry(&lambda.name) && set.insert(lambda_id.into_usize()) {
                                changed = true;
                            }
                            let callee_is_entry = omega
                                .lambdas
                                .get(*callee)
                                .is_some_and(|target| is_entry(&target.name));
                            if !callee_is_entry && set.insert(callee.into_usize()) {
                                changed = true;
                            }
                        }
                        kor_kir::KirOp::Gamma { branches, .. } => {
                            stack.extend(branches.iter().copied());
                        }
                        kor_kir::KirOp::Theta { body, .. } => {
                            stack.push(*body);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    set
}

fn lambda_call_conv(
    default_conv: CallConv,
    tail_set: &std::collections::HashSet<usize>,
    lambda_id: KirLambdaId,
) -> CallConv {
    if tail_set.contains(&lambda_id.into_usize()) {
        CallConv::Tail
    } else {
        default_conv
    }
}

pub(crate) fn declare_lambdas<M: Module>(
    module: &mut M,
    omega: &Omega,
) -> Result<Vec<FuncId>, CodegenError> {
    let call_conv = module.isa().default_call_conv();
    let tail_set = tail_cc_set(omega);
    let pointer_type = module.target_config().pointer_type();
    let mut ids = Vec::with_capacity(omega.lambdas.len());
    for (lambda_id, lambda) in omega.lambdas.iter() {
        let conv = lambda_call_conv(call_conv, &tail_set, lambda_id);
        let signature = build_signature(omega, lambda, conv, pointer_type)?;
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
    let mut extern_ids = Vec::with_capacity(omega.externs.len());
    for (_, extern_func) in omega.externs.iter() {
        let signature = build_signature_of(omega, extern_func.sig, call_conv, pointer_type)?;
        let id = module
            .declare_function(&extern_func.name, Linkage::Import, &signature)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        extern_ids.push(id);
    }
    let mut data_ids = Vec::with_capacity(omega.deltas.len());
    for (_, delta) in omega.deltas.iter() {
        let id = module
            .declare_data(&delta.name, Linkage::Local, false, false)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        let mut description = DataDescription::new();
        description.define(delta.bytes.clone().into_boxed_slice());
        if delta.align > 1 && delta.align.is_power_of_two() {
            description.set_align(u64::from(delta.align));
        }
        for (offset, lambda) in &delta.relocs {
            let Some(func_id) = func_ids.get(lambda.into_usize()) else {
                return Err(CodegenError::CraneliftError(
                    "delta relocation references an unknown lambda".into(),
                ));
            };
            let func_ref = module.declare_func_in_data(*func_id, &mut description);
            description.write_function_addr(*offset, func_ref);
        }
        module
            .define_data(id, &description)
            .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
        data_ids.push(id);
    }
    let mut clif_types = HashMap::new();
    for (ty_id, _) in omega.types.iter() {
        if let Ok(Some(clif)) = signature::clif_type(omega, ty_id, pointer_type) {
            clif_types.insert(ty_id, clif);
        }
    }
    let tail_set = tail_cc_set(omega);
    let mut lowered = Vec::with_capacity(omega.lambdas.len());

    for (lambda_id, lambda) in omega.lambdas.iter() {
        let conv = lambda_call_conv(call_conv, &tail_set, lambda_id);
        let signature = build_signature(omega, lambda, conv, pointer_type)?;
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
        let mut extern_refs = HashMap::new();
        for (extern_id, _) in omega.externs.iter() {
            let Some(extern_func) = extern_ids.get(extern_id.into_usize()) else {
                return Err(CodegenError::CraneliftError(
                    "missing extern function id".into(),
                ));
            };
            let func_ref = module.declare_func_in_func(*extern_func, &mut function);
            extern_refs.insert(extern_id, func_ref);
        }
        let mut data_refs = HashMap::new();
        for (delta_id, _) in omega.deltas.iter() {
            let Some(data_id) = data_ids.get(delta_id.into_usize()) else {
                return Err(CodegenError::CraneliftError("missing delta data id".into()));
            };
            let global = module.declare_data_in_func(*data_id, &mut function);
            data_refs.insert(delta_id, global);
        }

        let mut builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut function, &mut builder_context);
            let mut lowerer = FunctionLowerer {
                omega,
                builder: &mut builder,
                values: HashMap::new(),
                func_refs,
                extern_refs,
                data_refs,
                sig_refs: HashMap::new(),
                tail_lambdas: &tail_set,
                pointer_type,
                pointer_bits,
                clif_types: &clif_types,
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

/// Runs Cranelift's CLIF verifier on every lowered function before machine
/// lowering, naming the failing lambda and its IR in the error.
pub(crate) fn verify_lowered(
    omega: &Omega,
    lowered: &[LoweredFunction],
    isa: &dyn cranelift_codegen::isa::TargetIsa,
) -> Result<(), CodegenError> {
    for function in lowered {
        if let Err(errors) = cranelift_codegen::verify_function(&function.function, isa) {
            let name = omega
                .lambdas
                .get(function.lambda)
                .map_or("<unknown>", |lambda| lambda.name.as_str());
            return Err(CodegenError::CraneliftError(format!(
                "verifier rejected lambda `{name}`:\n{errors}"
            )));
        }
    }
    Ok(())
}

struct FunctionLowerer<'omega, 'func, 'builder> {
    omega: &'omega Omega,
    builder: &'builder mut FunctionBuilder<'func>,
    values: HashMap<KirValId, LoweredVal>,
    func_refs: HashMap<KirLambdaId, FuncRef>,
    extern_refs: HashMap<KirExternId, FuncRef>,
    data_refs: HashMap<KirDeltaId, GlobalValue>,
    sig_refs: HashMap<KirTypeId, SigRef>,
    tail_lambdas: &'omega std::collections::HashSet<usize>,
    pointer_type: Type,
    pointer_bits: u16,
    clif_types: &'omega HashMap<KirTypeId, Type>,
}

#[derive(Copy, Clone)]
enum LoweredVal {
    Scalar(Value),
    Void,
    Option {
        is_some: Value,
        val: Value,
    },
    Slice {
        ptr: Value,
        len: Value,
    },
    Result {
        is_ok: Value,
        ok_val: Option<Value>,
        err_val: Value,
    },
}

struct NodeOutcome {
    values: Vec<LoweredVal>,
    terminated: bool,
}

struct RegionOutcome {
    values: Vec<LoweredVal>,
    terminated: bool,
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
            let components = self.abi_component_types(*param)?;
            let end = next_param + components.len();
            let slice = function_params.get(next_param..end).ok_or_else(|| {
                CodegenError::UnsupportedOp("root parameter count exceeds ABI parameters".into())
            })?;
            root_params.push(self.abi_unpack(*param, slice)?);
            next_param = end;
        }
        if next_param != function_params.len() {
            return Err(CodegenError::UnsupportedOp(
                "ABI parameters do not match runtime root parameters".into(),
            ));
        }

        let outcome = self.lower_region(lambda.root_region, entry, &root_params)?;
        if !outcome.terminated {
            let mut returns = Vec::new();
            for (result, value) in root.results.iter().zip(&outcome.values) {
                returns.extend(self.abi_flatten(*result, *value)?);
            }
            self.builder.ins().return_(&returns);
        }
        Ok(())
    }

    fn lower_region(
        &mut self,
        region_id: KirRegionId,
        block: Block,
        params: &[LoweredVal],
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
                    values: vec![LoweredVal::Void; region.results.len()],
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

    fn lower_node(&mut self, node_id: KirNodeId) -> Result<NodeOutcome, CodegenError> {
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

    fn value_type_clif(&self, value: KirValId) -> Result<Option<Type>, CodegenError> {
        let ty = self
            .omega
            .value_type(value)
            .ok_or_else(|| CodegenError::UnsupportedOp("value has no KIR type".into()))?;
        self.clif_type_id(ty)
    }

    fn clif_type_id(&self, ty: KirTypeId) -> Result<Option<Type>, CodegenError> {
        if let Some(clif) = self.clif_types.get(&ty) {
            return Ok(Some(*clif));
        }
        signature::clif_type(self.omega, ty, self.pointer_type)
    }

    fn eval_operand(&self, value: KirValId) -> Result<Value, CodegenError> {
        match self.value(value)? {
            LoweredVal::Scalar(value) => Ok(value),
            LoweredVal::Void => Err(CodegenError::UnsupportedOp(
                "state value used as a runtime operand".into(),
            )),
            LoweredVal::Result { .. } => Err(CodegenError::UnsupportedOp(
                "result value used as a scalar operand".into(),
            )),
            LoweredVal::Option { .. } => Err(CodegenError::UnsupportedOp(
                "option value used as a scalar operand".into(),
            )),
            LoweredVal::Slice { .. } => Err(CodegenError::UnsupportedOp(
                "slice value used as a scalar operand".into(),
            )),
        }
    }

    fn value(&self, value: KirValId) -> Result<LoweredVal, CodegenError> {
        if let Some(value) = self.values.get(&value).copied() {
            return Ok(value);
        }
        let Some(type_id) = self.omega.value_type(value) else {
            return Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} has no type"
            )));
        };
        if matches!(
            self.omega.types.get(type_id),
            Some(KirType::Void | KirType::State(_))
        ) {
            Ok(LoweredVal::Void)
        } else {
            Err(CodegenError::UnsupportedOp(format!(
                "KIR value {value:?} used before its definition"
            )))
        }
    }

    fn scalar_or_void(
        &self,
        result: KirValId,
        value: Option<Value>,
    ) -> Result<LoweredVal, CodegenError> {
        let ty = self
            .omega
            .value_type(result)
            .ok_or_else(|| CodegenError::UnsupportedOp("result has no KIR type".into()))?;
        if self.clif_type_id(ty)?.is_none() {
            Ok(LoweredVal::Void)
        } else {
            value.map(LoweredVal::Scalar).ok_or_else(|| {
                CodegenError::UnsupportedOp("missing runtime payload for result".into())
            })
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
