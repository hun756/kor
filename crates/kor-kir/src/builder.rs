//! Ergonomic, panic-free builder over the KOR-0 RVSDG model.

use std::collections::HashMap;

use crate::ir::{
    CallingConv, KirDelta, KirDeltaId, KirExternFunc, KirExternId, KirLambda, KirLambdaId, KirNode,
    KirOp, KirRegion, KirRegionId, KirValId, KirValue, Omega,
};
use crate::types::{KirType, KirTypeId, StateKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    RegionAlreadyOpen,
    NoCurrentRegion,
    UnknownValue(KirValId),
    UnknownType(KirTypeId),
    MissingResult,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LambdaDraft {
    pub name: String,
    pub sig: KirTypeId,
    pub calling_conv: CallingConv,
}

#[derive(Debug)]
pub struct KirBuilder {
    omega: Omega,
    region_stack: Vec<KirRegionId>,
    type_index: HashMap<KirType, KirTypeId>,
}

impl KirBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            omega: Omega::new(name),
            region_stack: Vec::new(),
            type_index: HashMap::new(),
        }
    }

    pub fn set_cap_mask(&mut self, mask: u64) {
        self.omega.cap_mask = mask;
    }

    pub fn set_profile_mask(&mut self, mask: u32) {
        self.omega.profile_mask = mask;
    }

    pub fn add_rec_group(&mut self, group: Vec<KirLambdaId>) {
        self.omega.rec_groups.push(group);
    }

    pub fn value_type(&self, value: KirValId) -> Option<KirTypeId> {
        self.omega.value_type(value)
    }

    pub fn type_at(&self, ty: KirTypeId) -> Option<&KirType> {
        self.omega.types.get(ty)
    }

    pub fn ty_u8(&mut self) -> KirTypeId {
        self.ty(KirType::U8)
    }

    pub fn declare_extern(
        &mut self,
        name: impl Into<String>,
        sig: KirTypeId,
        calling_conv: CallingConv,
    ) -> KirExternId {
        self.omega.externs.alloc(KirExternFunc {
            name: name.into(),
            sig,
            calling_conv,
        })
    }

    pub fn add_delta(&mut self, name: impl Into<String>, bytes: Vec<u8>) -> KirDeltaId {
        self.omega.deltas.alloc(KirDelta {
            name: name.into(),
            bytes,
            align: 1,
            writable: false,
            relocs: Vec::new(),
        })
    }

    pub fn add_delta_aligned(
        &mut self,
        name: impl Into<String>,
        bytes: Vec<u8>,
        align: u32,
        relocs: Vec<(u32, KirLambdaId)>,
    ) -> KirDeltaId {
        self.omega.deltas.alloc(KirDelta {
            name: name.into(),
            bytes,
            align: align.max(1),
            writable: false,
            relocs,
        })
    }

    /// Writable static-storage object (zero-initialized `.bss` when
    /// `bytes` is all zeros): `GlobalDataAddr` yields a mutable pointer.
    pub fn add_delta_writable(
        &mut self,
        name: impl Into<String>,
        bytes: Vec<u8>,
        align: u32,
    ) -> KirDeltaId {
        self.omega.deltas.alloc(KirDelta {
            name: name.into(),
            bytes,
            align: align.max(1),
            writable: true,
            relocs: Vec::new(),
        })
    }

    pub fn ty_void(&mut self) -> KirTypeId {
        self.intern_type(KirType::Void)
    }

    pub fn ty_bool(&mut self) -> KirTypeId {
        self.intern_type(KirType::Bool)
    }

    pub fn ty_i32(&mut self) -> KirTypeId {
        self.intern_type(KirType::I32)
    }

    pub fn ty_state_mem(&mut self) -> KirTypeId {
        self.intern_type(KirType::State(StateKind::Mem))
    }

    pub fn ty_linear(&mut self, inner: KirTypeId) -> KirTypeId {
        self.intern_type(KirType::Linear(inner))
    }

    pub fn ty_fn_sig(&mut self, params: Vec<KirTypeId>, results: Vec<KirTypeId>) -> KirTypeId {
        self.intern_type(KirType::FnSig { params, results })
    }

    pub fn ty(&mut self, ty: KirType) -> KirTypeId {
        self.intern_type(ty)
    }

    fn intern_type(&mut self, ty: KirType) -> KirTypeId {
        if let Some(index) = self.type_index.get(&ty).copied() {
            return index;
        }
        let index = self.omega.types.alloc(ty.clone());
        self.type_index.insert(ty, index);
        index
    }

    pub fn alloc_value(&mut self, ty: KirTypeId) -> KirValId {
        self.omega.values.alloc(KirValue { ty, producer: None })
    }

    pub fn begin_region(&mut self, params: Vec<KirValId>) -> Result<KirRegionId, BuildError> {
        let region = self.omega.regions.alloc(KirRegion {
            params,
            nodes: Vec::new(),
            results: Vec::new(),
        });
        self.region_stack.push(region);
        Ok(region)
    }

    pub fn finish_region(
        &mut self,
        region: KirRegionId,
        results: Vec<KirValId>,
    ) -> Result<(), BuildError> {
        if self.region_stack.last().copied() != Some(region) {
            return Err(BuildError::NoCurrentRegion);
        }
        for value in &results {
            if self.omega.value_type(*value).is_none() {
                return Err(BuildError::UnknownValue(*value));
            }
        }
        self.omega.regions[region].results = results;
        self.region_stack.pop();
        Ok(())
    }

    pub fn begin_lambda(
        &mut self,
        name: impl Into<String>,
        sig: KirTypeId,
        calling_conv: CallingConv,
    ) -> LambdaDraft {
        LambdaDraft {
            name: name.into(),
            sig,
            calling_conv,
        }
    }

    pub fn reserve_lambda(
        &mut self,
        name: impl Into<String>,
        sig: KirTypeId,
        calling_conv: CallingConv,
    ) -> KirLambdaId {
        let placeholder = self.omega.regions.alloc(KirRegion {
            params: Vec::new(),
            nodes: Vec::new(),
            results: Vec::new(),
        });
        self.omega.lambdas.alloc(KirLambda {
            name: name.into(),
            sig,
            calling_conv,
            root_region: placeholder,
        })
    }

    pub fn set_lambda_root(&mut self, lambda: KirLambdaId, root_region: KirRegionId) {
        self.omega.lambdas[lambda].root_region = root_region;
    }

    pub fn finish_lambda(&mut self, draft: LambdaDraft, root_region: KirRegionId) -> KirLambdaId {
        self.omega.lambdas.alloc(KirLambda {
            name: draft.name,
            sig: draft.sig,
            calling_conv: draft.calling_conv,
            root_region,
        })
    }

    pub fn emit_const_int(&mut self, ty: KirTypeId, value: i128) -> Result<KirValId, BuildError> {
        self.emit_op(KirOp::ConstInt { ty, value }, vec![ty])?
            .into_iter()
            .next()
            .ok_or(BuildError::MissingResult)
    }

    pub fn emit_const_bool(&mut self, value: bool) -> Result<KirValId, BuildError> {
        let ty = self.ty_bool();
        self.emit_op(KirOp::ConstBool(value), vec![ty])?
            .into_iter()
            .next()
            .ok_or(BuildError::MissingResult)
    }

    pub fn emit_const_float(&mut self, ty: KirTypeId, bits: u64) -> Result<KirValId, BuildError> {
        self.emit_op(KirOp::ConstFloat { ty, bits }, vec![ty])?
            .into_iter()
            .next()
            .ok_or(BuildError::MissingResult)
    }

    pub fn emit_add_exact(
        &mut self,
        ty: KirTypeId,
        lhs: KirValId,
        rhs: KirValId,
    ) -> Result<KirValId, BuildError> {
        self.emit_binary(KirOp::AddExact(lhs, rhs), ty)
    }

    pub fn emit_add_wrap(
        &mut self,
        ty: KirTypeId,
        lhs: KirValId,
        rhs: KirValId,
    ) -> Result<KirValId, BuildError> {
        self.emit_binary(KirOp::AddWrap(lhs, rhs), ty)
    }

    pub fn emit_add_sat(
        &mut self,
        ty: KirTypeId,
        lhs: KirValId,
        rhs: KirValId,
    ) -> Result<KirValId, BuildError> {
        self.emit_binary(KirOp::AddSat(lhs, rhs), ty)
    }

    fn emit_binary(&mut self, op: KirOp, ty: KirTypeId) -> Result<KirValId, BuildError> {
        self.emit_op(op, vec![ty])?
            .into_iter()
            .next()
            .ok_or(BuildError::MissingResult)
    }

    pub fn emit_gamma(
        &mut self,
        cond: KirValId,
        inputs: Vec<KirValId>,
        branches: Vec<KirRegionId>,
        result_types: Vec<KirTypeId>,
    ) -> Result<Vec<KirValId>, BuildError> {
        self.emit_op(
            KirOp::Gamma {
                cond,
                inputs,
                branches,
            },
            result_types,
        )
    }

    pub fn emit_theta(
        &mut self,
        init_args: Vec<KirValId>,
        body: KirRegionId,
        continue_cond_idx: usize,
        result_types: Vec<KirTypeId>,
    ) -> Result<Vec<KirValId>, BuildError> {
        self.emit_op(
            KirOp::Theta {
                init_args,
                body,
                continue_cond_idx,
            },
            result_types,
        )
    }

    pub fn emit_call(
        &mut self,
        callee: KirLambdaId,
        args: Vec<KirValId>,
        result_types: Vec<KirTypeId>,
    ) -> Result<Vec<KirValId>, BuildError> {
        self.emit_op(KirOp::Call { callee, args }, result_types)
    }

    pub fn emit_op(
        &mut self,
        op: KirOp,
        result_types: Vec<KirTypeId>,
    ) -> Result<Vec<KirValId>, BuildError> {
        let region = self
            .region_stack
            .last()
            .copied()
            .ok_or(BuildError::NoCurrentRegion)?;
        let mut results = Vec::with_capacity(result_types.len());
        for ty in result_types {
            if ty.into_usize() >= self.omega.types.len() {
                return Err(BuildError::UnknownType(ty));
            }
            results.push(self.alloc_value(ty));
        }
        let node = self.omega.nodes.alloc(KirNode {
            op,
            results: results.clone(),
        });
        for value in &results {
            self.omega.values[*value].producer = Some(node);
        }
        self.omega.regions[region].nodes.push(node);
        Ok(results)
    }

    pub fn finish(self) -> Omega {
        self.omega
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::emit_text;

    fn demo_omega() -> Omega {
        let mut builder = KirBuilder::new("demo");
        let i32_ty = builder.ty_i32();
        let lhs = builder.alloc_value(i32_ty);
        let rhs = builder.alloc_value(i32_ty);
        let region = builder.begin_region(Vec::new()).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.intern_type(KirType::FnSig {
            params: Vec::new(),
            results: vec![i32_ty],
        });
        let draft = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(draft, region);
        builder.finish()
    }

    #[test]
    fn builder_is_deterministic() {
        let first = emit_text(&demo_omega());
        let second = emit_text(&demo_omega());
        assert_eq!(first, second);
        assert!(first.contains("region @r0"));
        assert!(first.contains("lambda @main sig="));
    }

    #[test]
    fn builder_reports_missing_region() {
        let mut builder = KirBuilder::new("no-region");
        let ty = builder.ty_i32();
        let lhs = builder.alloc_value(ty);
        let rhs = builder.alloc_value(ty);
        assert_eq!(
            builder.emit_add_exact(ty, lhs, rhs),
            Err(BuildError::NoCurrentRegion)
        );
    }
}
