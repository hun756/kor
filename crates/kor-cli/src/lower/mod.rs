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
mod mono;
mod plan;
mod types;

use std::collections::BTreeMap;
use std::fmt;

use kor_base::{Interner, SymId};
use kor_hir::{DeferKind, HirBlock, HirExprId, HirFunc, HirStmtKind, ParamMode};
use kor_kir::{KirBuilder, KirRegionId, KirType, KirTypeId, KirValId, Omega, verify_module};
use kor_sema::{Ty, TypedModule};

use memory::{alloc_slot, state_value, store_slot, void};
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
    receiver: Option<kor_hir::ReceiverMode>,
    receiver_ty: Option<Ty>,
    this_ty: Option<KirTypeId>,
    sret: Option<SretPlan>,
}

type PlanKey = (Option<SymId>, SymId);

#[derive(Debug, Clone, Copy)]
struct SretPlan {
    struct_ty: KirTypeId,
    ptr_ty: KirTypeId,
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
    mutable: bool,
    option: Option<OptionSlot>,
    slice: Option<SliceSlot>,
}

#[derive(Debug, Clone)]
struct SliceSlot {
    ptr_slot: KirValId,
    len_slot: KirValId,
    ptr_value_kir: KirTypeId,
    slice_kir: KirTypeId,
    len_ty: KirTypeId,
}

#[derive(Debug, Clone)]
struct OptionSlot {
    flag_ptr: KirValId,
    val_ptr: KirValId,
    val_kir: KirTypeId,
    inner_ty: Ty,
}

#[derive(Debug, Clone)]
struct LoopContext {
    break_slot: LocalSlot,
    continue_slot: LocalSlot,
    defer_base: usize,
}

#[derive(Debug, Clone)]
struct EarlyReturn {
    value_slot: LocalSlot,
    flag: LocalSlot,
}

type BranchSave = (BTreeMap<SymId, LocalSlot>, Option<KirValId>);
type BranchStart = (KirRegionId, Vec<KirValId>, BranchSave);

pub fn lower_to_kir(
    typed: &TypedModule,
    hir: &kor_hir::HirModule,
    interner: &Interner,
) -> Result<Omega, LowerError> {
    lower_workspace_to_kir(
        &[WorkspaceModule {
            name: String::new(),
            typed,
            hir,
            is_entry: true,
        }],
        interner,
    )
}

/// One already checked module participating in a workspace Q5 lowering.
#[derive(Debug)]
pub struct WorkspaceModule<'a> {
    pub name: String,
    pub typed: &'a TypedModule,
    pub hir: &'a kor_hir::HirModule,
    pub is_entry: bool,
}

pub fn lower_workspace_to_kir(
    modules: &[WorkspaceModule<'_>],
    interner: &Interner,
) -> Result<Omega, LowerError> {
    let mut builder = KirBuilder::new("program");
    let mut profile_mask = 0u32;
    for module in modules {
        profile_mask |= module.typed.profiles.0;
    }
    builder.set_profile_mask(profile_mask);
    let _global_types = mono::GlobalTypeArena::build(modules, interner);
    let state_ty = builder.ty_state_mem();
    let void_ty = builder.ty_void();
    let Some(first) = modules.first() else {
        return Ok(builder.finish());
    };

    // Plans of already lowered modules, keyed by module path, so importing
    // modules can call their lambdas without re-lowering their bodies.
    let mut module_plans: BTreeMap<String, BTreeMap<PlanKey, FuncPlan>> = BTreeMap::new();
    let mut lowerer = Lowerer {
        builder,
        typed: first.typed,
        hir: first.hir,
        interner,
        state_ty,
        void_ty,
        plans: BTreeMap::new(),
        env: BTreeMap::new(),
        defers: Vec::new(),
        loop_stack: Vec::new(),
        fallible: None,
        early_return: None,
        function_result_ty: void_ty,
        function_ret: Ty::Void,
        function_sret: None,
        this_mutable: false,
        state: None,
        void_value: None,
    };
    for module in modules {
        lowerer.typed = module.typed;
        lowerer.hir = module.hir;
        let prefix = if module.is_entry {
            String::new()
        } else {
            format!("{}__", module.name.replace('.', "_"))
        };
        let mut plans = plan::reserve_plans(
            &mut lowerer.builder,
            module.typed,
            interner,
            state_ty,
            &prefix,
        );
        plans.extend(seed_import_plans(
            &mut lowerer.builder,
            module.typed,
            interner,
            state_ty,
            &module_plans,
        ));
        lowerer.plans = plans;
        lowerer.env.clear();
        lowerer.defers.clear();
        lowerer.loop_stack.clear();
        lowerer.fallible = None;
        lowerer.early_return = None;
        lowerer.function_result_ty = void_ty;
        lowerer.function_ret = Ty::Void;
        lowerer.function_sret = None;
        lowerer.this_mutable = false;
        lowerer.state = None;
        lowerer.void_value = None;
        for function in &module.typed.functions {
            let Some(hir_func) = module.hir.functions.get(function.func).cloned() else {
                return Err(LowerError::new("typed function has no HIR body"));
            };
            lowerer.lower_function(function, &hir_func)?;
        }
        module_plans.insert(module.name.clone(), lowerer.plans.clone());
    }
    let omega = lowerer.builder.finish();
    verify_module(&omega, u64::MAX).map_err(|errors| {
        let detail = errors
            .iter()
            .map(|error| error.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        LowerError::new(format!(
            "Q5 produced invalid KIR: {} error(s); {detail}",
            errors.len()
        ))
    })?;
    Ok(omega)
}

fn seed_import_plans(
    builder: &mut KirBuilder,
    typed: &TypedModule,
    interner: &Interner,
    state_ty: KirTypeId,
    module_plans: &BTreeMap<String, BTreeMap<PlanKey, FuncPlan>>,
) -> BTreeMap<PlanKey, FuncPlan> {
    let mut plans = BTreeMap::new();
    for (alias, function) in &typed.imported_functions {
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            builder,
            typed,
            interner,
            state_ty,
            &function.signature,
            None,
            function.receiver_mode.clone(),
            target.lambda,
        );
        plans.insert((None, *alias), plan);
    }
    for ((owner, method), function) in &typed.imported_methods {
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            builder,
            typed,
            interner,
            state_ty,
            &function.signature,
            Some(*owner),
            function.receiver_mode.clone(),
            target.lambda,
        );
        plans.insert((Some(*owner), *method), plan);
    }
    for ((alias, method), function) in &typed.module_functions {
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            builder,
            typed,
            interner,
            state_ty,
            &function.signature,
            None,
            function.receiver_mode.clone(),
            target.lambda,
        );
        plans.insert((Some(*alias), *method), plan);
    }
    plans
}

struct Lowerer<'a> {
    builder: KirBuilder,
    typed: &'a TypedModule,
    hir: &'a kor_hir::HirModule,
    interner: &'a Interner,
    state_ty: KirTypeId,
    void_ty: KirTypeId,
    plans: BTreeMap<PlanKey, FuncPlan>,
    env: BTreeMap<SymId, LocalSlot>,
    defers: Vec<DeferHook>,
    loop_stack: Vec<LoopContext>,
    fallible: Option<FallibleInfo>,
    early_return: Option<EarlyReturn>,
    function_result_ty: KirTypeId,
    function_ret: Ty,
    function_sret: Option<KirValId>,
    this_mutable: bool,
    state: Option<KirValId>,
    void_value: Option<KirValId>,
}

impl Lowerer<'_> {
    fn lower_function(
        &mut self,
        typed: &kor_sema::TypedFunction,
        function: &HirFunc,
    ) -> Result<(), LowerError> {
        let plan = self
            .plans
            .get(&(function.owner_type, function.name))
            .cloned()
            .ok_or_else(|| LowerError::new("function has no reserved lambda"))?;
        let mut root_values = Vec::with_capacity(plan.params.len() + 3);
        if let Some(sret) = &plan.sret {
            root_values.push(self.builder.alloc_value(sret.ptr_ty));
        }
        let sret_index = plan.sret.map(|_| 0usize);
        let this_index = plan.this_ty.map(|this_ty| {
            root_values.push(self.builder.alloc_value(this_ty));
            root_values.len() - 1
        });
        let param_base = root_values.len();
        for (ty, mode) in plan.params.iter().zip(&plan.param_modes) {
            let ty_id = types::kir_param_type_of(
                &mut self.builder,
                &types::erase_enum(ty, &self.typed.enums),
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
        self.early_return = None;
        self.function_ret = plan.ret.clone();
        self.function_sret = sret_index.map(|index| root_values[index]);
        self.this_mutable = !matches!(plan.receiver, Some(kor_hir::ReceiverMode::In));
        self.function_result_ty = match plan.fallible {
            Some(info) => info.result_ty,
            None if plan.sret.is_some() => self.void_ty,
            None => types::kir_type(self, &plan.ret)?,
        };
        self.void_value = Some(self.builder.alloc_value(self.void_ty));

        if let (Some(this_ptr), Some(this_ty), Some(receiver_ty)) = (
            this_index.map(|index| root_values[index]),
            plan.this_ty,
            plan.receiver_ty.clone(),
        ) {
            let this_symbol = self.interner.intern("this");
            self.env.insert(
                this_symbol,
                LocalSlot {
                    ptr: this_ptr,
                    ty: receiver_ty,
                    ptr_ty: this_ty,
                    aggregate: true,
                    mutable: self.this_mutable,
                    option: None,
                    slice: None,
                },
            );
        }
        let _ = plan.receiver;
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
            let slot = if matches!(ty, Ty::Slice { .. }) {
                let slot = alloc_slot(self, &ty)?;
                store_slot(self, &slot, root_values[param_base + index])?;
                slot
            } else if aggregate || matches!(mode, ParamMode::Inout | ParamMode::Out) {
                let ptr_ty = types::kir_param_type_of(
                    &mut self.builder,
                    &types::erase_enum(&ty, &self.typed.enums),
                    mode,
                    &self.typed.types,
                    self.interner,
                );
                LocalSlot {
                    ptr: root_values[param_base + index],
                    ty,
                    ptr_ty,
                    aggregate,
                    mutable: matches!(mode, ParamMode::Inout | ParamMode::Out),
                    option: None,
                    slice: None,
                }
            } else {
                let slot = alloc_slot(self, &ty)?;
                store_slot(self, &slot, root_values[param_base + index])?;
                slot
            };
            self.env.insert(param.name, slot);
        }

        let result_value = flow::lower_scope(self, &function.body.stmts, 0, 0)?;
        let result_value = control::select_early_return(self, result_value)?;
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
                    let binding_ty = ty
                        .as_ref()
                        .map(|summary| types::binding_ty_from_summary(summary, &self.typed.units))
                        .unwrap_or(init_ty);
                    let value = expr::lower_expr(self, init)?;
                    let slot = if matches!(binding_ty, Ty::Aggregate(_) | Ty::Array { .. }) {
                        let ptr_ty = match &binding_ty {
                            Ty::Array { .. } => {
                                let array_ty = types::kir_type(self, &binding_ty)?;
                                self.builder.ty(KirType::Ptr {
                                    pointee: array_ty,
                                    mutable: true,
                                })
                            }
                            _ => types::kir_type(self, &binding_ty)?,
                        };
                        LocalSlot {
                            ptr: value,
                            ptr_ty,
                            ty: binding_ty,
                            aggregate: true,
                            mutable: true,
                            option: None,
                            slice: None,
                        }
                    } else {
                        let slot = alloc_slot(self, &binding_ty)?;
                        store_slot(self, &slot, value)?;
                        slot
                    };
                    self.env.insert(name, slot);
                    last = void(self)?;
                }
                HirStmtKind::Return { value } => {
                    if control::early_return_active(self)
                        && let Some(value) = value
                    {
                        control::lower_early_return(self, value)?;
                        return Ok((void(self)?, state_value(self)?));
                    }
                    let value = match value {
                        Some(value) => expr::lower_expr(self, value)?,
                        None => void(self)?,
                    };
                    let returned = flow::finish_return_value(self, value)?;
                    return Ok((returned, state_value(self)?));
                }
                HirStmtKind::Expr { expr } => {
                    last = expr::lower_expr(self, expr)?;
                }
                HirStmtKind::Defer { kind, body, .. } => {
                    self.defers.push(DeferHook { kind, body });
                    last = void(self)?;
                }
                HirStmtKind::Break { .. } => {
                    flow::lower_break(self)?;
                    last = void(self)?;
                }
                HirStmtKind::Continue { .. } => {
                    flow::lower_continue(self)?;
                    last = void(self)?;
                }
                HirStmtKind::GuardConst {
                    name,
                    value,
                    else_block,
                    ..
                } => {
                    flow::lower_guard_const_in_block(self, name, value, &else_block)?;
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
