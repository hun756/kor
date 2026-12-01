//! Q5: lower checked HIR into a linear-state RVSDG Omega.
//!
//! The lowering pipeline is split by concern: [`plan`] reserves lambdas and
//! signatures, [`flow`] models guard/try/catch and LIFO defers, [`expr`]
//! lowers expressions and calls, [`control`] lowers Gamma/Theta branches,
//! [`memory`] owns the linear memory-state helpers, and [`types`] maps semantic
//! types onto KIR types.

mod control;
mod expr;
mod flow;
mod memory;
mod plan;
mod types;

use std::collections::BTreeMap;
use std::fmt;

use kor_base::{Interner, SymId};
use kor_hir::{DeferKind, HirBlock, HirExprId, HirFunc, HirStmtKind, ParamMode};
use kor_kir::{KirBuilder, KirRegionId, KirTypeId, KirValId, Omega, verify_module};
use kor_sema::{Ty, TypedModule};

use memory::{alloc_slot, state_value, store, void};
use types::build_error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerError {
    pub message: String,
}

impl LowerError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for LowerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for LowerError {}

#[derive(Debug, Clone)]
struct FuncPlan {
    lambda: kor_kir::KirLambdaId,
    params: Vec<Ty>,
    param_modes: Vec<ParamMode>,
    ret: Ty,
    fallible: Option<FallibleInfo>,
}

#[derive(Debug, Clone, Copy)]
struct FallibleInfo {
    ok_ty: KirTypeId,
    ok_is_void: bool,
    err_ty: KirTypeId,
    result_ty: KirTypeId,
}

#[derive(Debug, Clone, Copy)]
struct DeferHook {
    kind: DeferKind,
    body: HirExprId,
}

#[derive(Debug, Clone)]
struct LocalSlot {
    ptr: KirValId,
    ty: Ty,
    ptr_ty: KirTypeId,
    aggregate: bool,
}

type BranchSave = (BTreeMap<SymId, LocalSlot>, Option<KirValId>);
type BranchStart = (KirRegionId, Vec<KirValId>, BranchSave);

pub fn lower_to_kir(
    typed: &TypedModule,
    hir: &kor_hir::HirModule,
    interner: &Interner,
) -> Result<Omega, LowerError> {
    let mut builder = KirBuilder::new("program");
    builder.set_profile_mask(typed.profiles.0);
    let state_ty = builder.ty_state_mem();
    let void_ty = builder.ty_void();
    let plans = plan::reserve_plans(&mut builder, typed, interner, state_ty);

    let mut lowerer = Lowerer {
        builder,
        typed,
        hir,
        interner,
        state_ty,
        void_ty,
        plans,
        env: BTreeMap::new(),
        defers: Vec::new(),
        fallible: None,
        function_result_ty: void_ty,
        state: None,
        void_value: None,
        linear_ops: 0,
    };
    for function in &typed.functions {
        let Some(hir_func) = hir.functions.get(function.func).cloned() else {
            return Err(LowerError::new("typed function has no HIR body"));
        };
        lowerer.lower_function(function, &hir_func)?;
    }
    let omega = lowerer.builder.finish();
    verify_module(&omega, u64::MAX).map_err(|errors| {
        let detail = errors
            .first()
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "unknown verifier failure".into());
        LowerError::new(format!(
            "Q5 produced invalid KIR: {} error(s); {detail}",
            errors.len()
        ))
    })?;
    Ok(omega)
}

struct Lowerer<'a> {
    builder: KirBuilder,
    typed: &'a TypedModule,
    hir: &'a kor_hir::HirModule,
    interner: &'a Interner,
    state_ty: KirTypeId,
    void_ty: KirTypeId,
    plans: BTreeMap<SymId, FuncPlan>,
    env: BTreeMap<SymId, LocalSlot>,
    defers: Vec<DeferHook>,
    fallible: Option<FallibleInfo>,
    function_result_ty: KirTypeId,
    state: Option<KirValId>,
    void_value: Option<KirValId>,
    linear_ops: usize,
}

impl Lowerer<'_> {
    fn lower_function(
        &mut self,
        typed: &kor_sema::TypedFunction,
        function: &HirFunc,
    ) -> Result<(), LowerError> {
        let plan = self
            .plans
            .get(&function.name)
            .cloned()
            .ok_or_else(|| LowerError::new("function has no reserved lambda"))?;
        let mut root_values = Vec::with_capacity(plan.params.len() + 1);
        for (ty, mode) in plan.params.iter().zip(&plan.param_modes) {
            let ty_id = types::kir_param_type_of(
                &mut self.builder,
                ty,
                *mode,
                &self.typed.types,
                self.interner,
            );
            root_values.push(self.builder.alloc_value(ty_id));
        }
        let state_init = self.builder.alloc_value(self.state_ty);
        root_values.push(state_init);
        let root = self
            .builder
            .begin_region(root_values.clone())
            .map_err(build_error)?;
        self.state = Some(state_init);
        self.env.clear();
        self.defers.clear();
        self.fallible = plan.fallible;
        self.function_result_ty = match plan.fallible {
            Some(info) => info.result_ty,
            None => types::kir_type(self, &plan.ret)?,
        };
        self.void_value = Some(self.builder.alloc_value(self.void_ty));

        for (index, param) in function.params.iter().enumerate() {
            let ty = plan
                .params
                .get(index)
                .cloned()
                .ok_or_else(|| LowerError::new("parameter/type arity mismatch"))?;
            let mode = plan
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            let aggregate = matches!(ty, Ty::Aggregate(_));
            let slot = if aggregate || matches!(mode, ParamMode::Inout | ParamMode::Out) {
                let ptr_ty = types::kir_param_type_of(
                    &mut self.builder,
                    &ty,
                    mode,
                    &self.typed.types,
                    self.interner,
                );
                LocalSlot {
                    ptr: root_values[index],
                    ty,
                    ptr_ty,
                    aggregate,
                }
            } else {
                let slot = alloc_slot(self, &ty)?;
                store(self, slot.ptr, root_values[index])?;
                slot
            };
            self.env.insert(param.name, slot);
        }

        let result_value = flow::lower_scope(self, &function.body.stmts, 0, 0)?;
        let state = state_value(self)?;
        self.builder
            .finish_region(root, vec![result_value, state])
            .map_err(build_error)?;
        self.builder.set_lambda_root(plan.lambda, root);
        let _ = typed;
        Ok(())
    }

    fn lower_block(&mut self, block: &HirBlock) -> Result<(KirValId, KirValId), LowerError> {
        let mut last = void(self)?;
        for stmt_id in &block.stmts {
            let Some(stmt) = self.hir.stmts.get(*stmt_id).cloned() else {
                continue;
            };
            match stmt.kind {
                HirStmtKind::Binding {
                    is_mut: _,
                    name,
                    ty,
                    init,
                } => {
                    let init_ty = self.typed.expr_ty(init);
                    let binding_ty = ty.as_ref().map(types::ty_from_summary).unwrap_or(init_ty);
                    let value = expr::lower_expr(self, init)?;
                    let slot = if matches!(binding_ty, Ty::Aggregate(_)) {
                        LocalSlot {
                            ptr: value,
                            ptr_ty: types::kir_type(self, &binding_ty)?,
                            ty: binding_ty,
                            aggregate: true,
                        }
                    } else {
                        let slot = alloc_slot(self, &binding_ty)?;
                        store(self, slot.ptr, value)?;
                        slot
                    };
                    self.env.insert(name, slot);
                    last = void(self)?;
                }
                HirStmtKind::Return { value } => {
                    let value = match value {
                        Some(value) => expr::lower_expr(self, value)?,
                        None => void(self)?,
                    };
                    return Ok((value, state_value(self)?));
                }
                HirStmtKind::Expr { expr } => {
                    last = expr::lower_expr(self, expr)?;
                }
                HirStmtKind::Defer { kind, body, .. } => {
                    self.defers.push(DeferHook { kind, body });
                    last = void(self)?;
                }
                HirStmtKind::Guard { .. } => {
                    return Err(LowerError::new(
                        "guard is not lowered inside an expression block",
                    ));
                }
            }
        }
        Ok((last, state_value(self)?))
    }
}
