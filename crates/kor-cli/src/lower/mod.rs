//! Q5: lower checked HIR into a linear-state RVSDG Omega.
//!
//! The lowering pipeline is split by concern: [`plan`] reserves lambdas and
//! signatures, [`flow`] models guard/try/catch and LIFO defers, [`expr`]
//! lowers expressions and calls, [`control`] lowers Gamma/Theta branches,
//! [`memory`] owns the linear memory-state helpers, and [`types`] maps global
//! monomorphized types onto KIR types.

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
use kor_hir::{DeferKind, HirBlock, HirExprId, HirExprKind, HirFunc, HirStmtKind, ParamMode};
use kor_kir::{
    KirBuilder, KirDeltaId, KirExternId, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega,
    verify_module,
};
use kor_sema::{Ty, TypedModule};

use memory::{alloc_slot, state_value, store_slot, void};
use mono::MonoTy;
use types::{build_error, mono_of, mono_substituted};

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
    params: Vec<MonoTy>,
    param_modes: Vec<ParamMode>,
    ret: MonoTy,
    fallible: Option<FallibleInfo>,
    receiver: Option<kor_hir::ReceiverMode>,
    receiver_ty: Option<MonoTy>,
    this_ty: Option<KirTypeId>,
    sret: Option<SretPlan>,
    option_sret: Option<MonoTy>,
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
    ty: MonoTy,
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
    inner_ty: MonoTy,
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

/// Function-level slot for a `throw` that happened inside a nested block and
/// would otherwise be lost when a statement gamma discards branch values.
#[derive(Debug, Clone)]
struct ResultExit {
    err_slot: LocalSlot,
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

pub fn lower_workspace_to_kir<'a>(
    modules: &'a [WorkspaceModule<'a>],
    interner: &Interner,
) -> Result<Omega, LowerError> {
    let mut builder = KirBuilder::new("program");
    let mut profile_mask = 0u32;
    for module in modules {
        profile_mask |= module.typed.profiles.0;
    }
    builder.set_profile_mask(profile_mask);
    let arena = mono::GlobalTypeArena::build(modules, interner);
    let mut mono_runtime = mono::MonoRuntime::default();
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
        arena: &arena,
        mono: &mut mono_runtime,
        modules,
        module_idx: 0,
        subst: Vec::new(),
        state_ty,
        void_ty,
        plans: BTreeMap::new(),
        env: BTreeMap::new(),
        defers: Vec::new(),
        loop_stack: Vec::new(),
        fallible: None,
        early_return: None,
        result_exit: None,
        function_result_ty: void_ty,
        function_ret: MonoTy::Void,
        function_sret: None,
        function_sret_ptr_ty: None,
        function_sret_option: false,
        function_option_inner: None,
        function_dps: false,
        dps_dest: None,
        suppress_option_lift: false,
        this_mutable: false,
        function_has_loop: false,
        state: None,
        void_value: None,
        extern_kir: BTreeMap::new(),
        rodata: BTreeMap::new(),
        rodata_counter: 0,
        current_function: String::new(),
    };
    for (module_idx, module) in modules.iter().enumerate() {
        lowerer.typed = module.typed;
        lowerer.hir = module.hir;
        lowerer.module_idx = module_idx;
        lowerer.subst.clear();
        let prefix = if module.is_entry {
            String::new()
        } else {
            format!("{}__", module.name.replace('.', "_"))
        };
        let mut ctx = plan::PlanCtx {
            builder: &mut lowerer.builder,
            arena: lowerer.arena,
            mono: &mut *lowerer.mono,
            state_ty,
        };
        let mut plans = plan::reserve_plans(&mut ctx, module.typed, module_idx, interner, &prefix)?;
        plans.extend(seed_import_plans(
            &mut ctx,
            module.typed,
            module_idx,
            &module_plans,
        )?);
        lowerer.plans = plans;
        reset_function_state(&mut lowerer);
        for function in &module.typed.functions {
            if !function.generic_params.is_empty() {
                continue;
            }
            let Some(hir_func) = module.hir.functions.get(function.func).cloned() else {
                return Err(LowerError::new("typed function has no HIR body"));
            };
            let plan = lowerer
                .plans
                .get(&(function.owner_type, function.name))
                .cloned()
                .ok_or_else(|| LowerError::new("function has no reserved lambda"))?;
            lowerer.lower_function(function, &hir_func, plan)?;
        }
        module_plans.insert(module.name.clone(), lowerer.plans.clone());
    }

    // Instantiate every generic body requested during concrete lowering.
    while let Some(key) = lowerer.mono.worklist.pop() {
        let Some(entry) = lowerer.mono.mono_lambdas.get(&key).cloned() else {
            return Err(LowerError::new("worklist entry has no mono plan"));
        };
        let module = modules
            .get(key.module_idx)
            .ok_or_else(|| LowerError::new("mono body module is out of range"))?;
        lowerer.typed = module.typed;
        lowerer.hir = module.hir;
        lowerer.module_idx = key.module_idx;
        lowerer.subst = key.subst.clone();
        lowerer.plans = module_plans.get(&module.name).cloned().unwrap_or_default();
        reset_function_state(&mut lowerer);
        let Some(function) = module
            .typed
            .functions
            .iter()
            .find(|function| function.func == key.func_id)
            .cloned()
        else {
            return Err(LowerError::new("mono target has no typed function"));
        };
        let Some(hir_func) = module.hir.functions.get(function.func).cloned() else {
            return Err(LowerError::new("typed function has no HIR body"));
        };
        lowerer.lower_function(&function, &hir_func, entry.plan)?;
    }

    let omega = lowerer.builder.finish();
    verify_module(&omega, u64::MAX).map_err(|errors| {
        let detail = errors
            .iter()
            .map(|error| {
                let mut owner = "?";
                if let Some(region) = error.region {
                    for (_id, lambda) in omega.lambdas.iter() {
                        if lambda.root_region.into_usize() <= region.into_usize() {
                            owner = lambda.name.as_str();
                        }
                    }
                }
                format!(
                    "{} [{}] (region={:?}, node={:?})",
                    error.message, owner, error.region, error.node
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        LowerError::new(format!(
            "Q5 produced invalid KIR: {} error(s); {detail}",
            errors.len()
        ))
    })?;
    Ok(omega)
}

fn reset_function_state(lowerer: &mut Lowerer<'_>) {
    lowerer.env.clear();
    lowerer.defers.clear();
    lowerer.loop_stack.clear();
    lowerer.fallible = None;
    lowerer.early_return = None;
    lowerer.function_result_ty = lowerer.void_ty;
    lowerer.function_ret = MonoTy::Void;
    lowerer.function_sret = None;
    lowerer.function_sret_ptr_ty = None;
    lowerer.function_dps = false;
    lowerer.dps_dest = None;
    lowerer.this_mutable = false;
    lowerer.state = None;
    lowerer.void_value = None;
}

fn seed_import_plans(
    ctx: &mut plan::PlanCtx<'_>,
    typed: &TypedModule,
    module_idx: usize,
    module_plans: &BTreeMap<String, BTreeMap<PlanKey, FuncPlan>>,
) -> Result<BTreeMap<PlanKey, FuncPlan>, LowerError> {
    let mut plans = BTreeMap::new();
    for (alias, function) in &typed.imported_functions {
        if !function.generic_params.is_empty() {
            continue;
        }
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            ctx,
            module_idx,
            &function.signature,
            None,
            function.receiver_mode.clone(),
            target.lambda,
        )?;
        plans.insert((None, *alias), plan);
    }
    for ((owner, method), function) in &typed.imported_methods {
        if !function.generic_params.is_empty() {
            continue;
        }
        let owner_is_generic = typed
            .types
            .iter()
            .find(|(_, info)| info.name == *owner)
            .is_some_and(|(slot, _)| {
                ctx.arena.generic_param_count(module_idx, slot.into_usize()) > 0
            });
        if owner_is_generic {
            continue;
        }
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            ctx,
            module_idx,
            &function.signature,
            Some(*owner),
            function.receiver_mode.clone(),
            target.lambda,
        )?;
        plans.insert((Some(*owner), *method), plan);
    }
    for ((alias, method), function) in &typed.module_functions {
        if !function.generic_params.is_empty() {
            continue;
        }
        let Some(target) = module_plans
            .get(&function.symbol.module)
            .and_then(|plans| plans.get(&(function.owner, function.symbol.name)))
        else {
            continue;
        };
        let plan = plan::plan_for_import(
            ctx,
            module_idx,
            &function.signature,
            None,
            function.receiver_mode.clone(),
            target.lambda,
        )?;
        plans.insert((Some(*alias), *method), plan);
    }
    Ok(plans)
}

struct Lowerer<'a> {
    builder: KirBuilder,
    typed: &'a TypedModule,
    hir: &'a kor_hir::HirModule,
    interner: &'a Interner,
    arena: &'a mono::GlobalTypeArena,
    mono: &'a mut mono::MonoRuntime,
    modules: &'a [WorkspaceModule<'a>],
    module_idx: usize,
    subst: Vec<mono::MonoArg>,
    state_ty: KirTypeId,
    void_ty: KirTypeId,
    plans: BTreeMap<PlanKey, FuncPlan>,
    env: BTreeMap<SymId, LocalSlot>,
    defers: Vec<DeferHook>,
    loop_stack: Vec<LoopContext>,
    fallible: Option<FallibleInfo>,
    early_return: Option<EarlyReturn>,
    result_exit: Option<ResultExit>,
    function_result_ty: KirTypeId,
    function_ret: MonoTy,
    function_sret: Option<KirValId>,
    function_sret_ptr_ty: Option<KirTypeId>,
    function_sret_option: bool,
    function_option_inner: Option<MonoTy>,
    /// True while lowering a RFC-0016 DPS operator body (`dst` aliases `%sret`).
    function_dps: bool,
    /// One-shot destination pointer for a destination-passing operator call.
    dps_dest: Option<KirValId>,
    suppress_option_lift: bool,
    this_mutable: bool,
    function_has_loop: bool,
    state: Option<KirValId>,
    void_value: Option<KirValId>,
    extern_kir: BTreeMap<String, KirExternId>,
    rodata: BTreeMap<SymId, KirDeltaId>,
    rodata_counter: usize,
    current_function: String,
}

impl Lowerer<'_> {
    /// Monomorphized type of a HIR expression.
    fn expr_ty(&self, expr: HirExprId) -> MonoTy {
        mono_substituted(
            self.arena,
            self.module_idx,
            &self.subst,
            &self.typed.expr_ty(expr),
        )
    }

    /// Monomorphized view of a local semantic type.
    fn mono_ty_of(&self, ty: &Ty) -> MonoTy {
        mono_substituted(self.arena, self.module_idx, &self.subst, ty)
    }

    fn mono_plain_ty(&self, ty: &Ty) -> MonoTy {
        mono_of(self.arena, self.module_idx, ty)
    }

    fn ensure_mono_lambda(
        &mut self,
        key: &mono::MonoCallKey,
    ) -> Result<mono::MonoLambdaPlan, LowerError> {
        let mut ctx = plan::PlanCtx {
            builder: &mut self.builder,
            arena: self.arena,
            mono: &mut *self.mono,
            state_ty: self.state_ty,
        };
        plan::ensure_mono_lambda(&mut ctx, self.modules, self.interner, key)
    }

    fn lower_function(
        &mut self,
        _typed: &kor_sema::TypedFunction,
        function: &HirFunc,
        plan: FuncPlan,
    ) -> Result<(), LowerError> {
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
            let ty_id =
                types::kir_param_from_mono(&mut self.builder, self.arena, self.mono, ty, *mode)?;
            root_values.push(self.builder.alloc_value(ty_id));
        }
        let state_init = self.builder.alloc_value(self.state_ty);
        root_values.push(state_init);
        let root = self
            .builder
            .begin_region(root_values.clone())
            .map_err(build_error)?;
        self.state = Some(state_init);
        self.current_function = self.interner.resolve(function.name, str::to_string);
        self.env.clear();
        self.defers.clear();
        self.fallible = plan.fallible;
        self.early_return = None;
        self.result_exit = None;
        self.function_ret = plan.ret.clone();
        self.function_sret = sret_index.map(|index| root_values[index]);
        self.function_sret_ptr_ty = plan.sret.map(|sret| sret.ptr_ty);
        self.function_dps = function.dps_dest.is_some();
        self.dps_dest = None;
        self.function_sret_option = plan.option_sret.is_some();
        self.function_option_inner = plan.option_sret.clone();
        self.this_mutable = !matches!(plan.receiver, Some(kor_hir::ReceiverMode::In));
        self.function_result_ty = match plan.fallible {
            Some(info) => info.result_ty,
            None if plan.option_sret.is_some() => self.builder.ty_bool(),
            None if plan.sret.is_some() => self.void_ty,
            None => types::kir_type_from_mono(&mut self.builder, self.arena, self.mono, &plan.ret)?,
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
            let aggregate = types::monoty_is_aggregate_like(self.arena, &ty);
            let slot = if matches!(ty, MonoTy::Slice { .. }) {
                let slot = alloc_slot(self, &ty)?;
                store_slot(self, &slot, root_values[param_base + index])?;
                slot
            } else if aggregate || matches!(mode, ParamMode::Inout) {
                let ptr_ty = types::kir_param_from_mono(
                    &mut self.builder,
                    self.arena,
                    self.mono,
                    &ty,
                    mode,
                )?;
                LocalSlot {
                    ptr: root_values[param_base + index],
                    ty,
                    ptr_ty,
                    aggregate,
                    mutable: matches!(mode, ParamMode::Inout),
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
        if let Some((dst_name, _)) = function.dps_dest {
            let ptr = self
                .function_sret
                .ok_or_else(|| LowerError::new("DPS operator has no destination pointer"))?;
            let ptr_ty = self
                .function_sret_ptr_ty
                .ok_or_else(|| LowerError::new("DPS operator has no destination pointer type"))?;
            self.env.insert(
                dst_name,
                LocalSlot {
                    ptr,
                    ty: plan.ret.clone(),
                    ptr_ty,
                    aggregate: true,
                    mutable: true,
                    option: None,
                    slice: None,
                },
            );
        }

        // Option-of-aggregate results are delivered by packing straight into the
        // `%sret` destination, which has no slot representation the early-return
        // value slot could round-trip; those bodies keep their existing path.
        let needs_slots = control::body_has_loop(self, &function.body)
            || (!self.function_sret_option
                && control::body_has_nested_early_return(self, &function.body));
        self.function_has_loop = control::body_has_real_loop(self, &function.body);
        if needs_slots {
            control::ensure_early_return(self)?;
        }
        if self.fallible.is_some() {
            control::ensure_result_exit(self)?;
        }
        let mut result_value = flow::lower_scope(self, &function.body.stmts, 0, 0)?;
        // An `%sret` function already delivers its payload through the destination
        // pointer and declares a void region result, so its tail must stay void;
        // substituting a default aggregate here would make the tail disagree with
        // `function_result_ty` and break the early-return Gamma.
        if self.early_return.is_some()
            && !self.function_has_loop
            && self.function_sret.is_none()
            && self.function_ret != MonoTy::Void
            && self
                .builder
                .value_type(result_value)
                .and_then(|ty| self.builder.type_at(ty))
                .is_some_and(|ty| matches!(ty, kor_kir::KirType::Void))
        {
            result_value = flow::default_return_value(self)?;
        }
        let result_value = control::select_early_return(self, result_value)?;
        let result_value = control::select_result_exit(self, result_value)?;
        let state = state_value(self)?;
        self.builder
            .finish_region(root, vec![result_value, state])
            .map_err(build_error)?;
        self.builder.set_lambda_root(plan.lambda, root);
        Ok(())
    }

    fn lower_block(&mut self, block: &HirBlock) -> Result<(KirValId, KirValId), LowerError> {
        self.lower_block_stmts(&block.stmts, 0, self.defers.len())
    }

    /// Lowers a block that owns its own defer scope: an `if` arm, an `else`
    /// arm or a `switch` arm. The hooks the block registers run before its
    /// Gamma region closes, while the bindings the hook bodies read are still
    /// live, instead of escaping to an enclosing scope where they are not.
    fn lower_block_scoped(&mut self, block: &HirBlock) -> Result<(KirValId, KirValId), LowerError> {
        let base = self.defers.len();
        let (value, _) = self.lower_block_stmts(&block.stmts, 0, base)?;
        flow::run_defer_scope(self, base)?;
        Ok((value, state_value(self)?))
    }

    fn lower_block_stmts(
        &mut self,
        stmts: &[kor_hir::HirStmtId],
        start: usize,
        base: usize,
    ) -> Result<(KirValId, KirValId), LowerError> {
        let mut last = void(self)?;
        let mut index = start;
        while index < stmts.len() {
            let Some(stmt) = self.hir.stmts.get(stmts[index]).cloned() else {
                index += 1;
                continue;
            };
            let step = match stmt.kind {
                HirStmtKind::Binding {
                    is_mut: _,
                    name,
                    ty,
                    init,
                } => self.block_binding(name, init, ty)?,
                HirStmtKind::Hold {
                    bindings, value, ..
                } => {
                    if bindings.len() != 1 {
                        return Err(LowerError::new(
                            "tuple hold bindings are not supported by the Stage-0 runtime",
                        ));
                    }
                    self.block_binding(bindings[0].name, value, None)?
                }
                HirStmtKind::Release { .. } => StmtStep::Next(void(self)?),
                HirStmtKind::Return { value } => self.block_return(value)?,
                HirStmtKind::Expr { expr } => self.block_expr(expr, stmts, index)?,
                HirStmtKind::Defer { kind, body, .. } => {
                    self.defers.push(DeferHook { kind, body });
                    StmtStep::Next(void(self)?)
                }
                HirStmtKind::MetaConst { .. } => StmtStep::Next(void(self)?),
                HirStmtKind::Break { .. } => {
                    flow::lower_break(self)?;
                    StmtStep::Next(void(self)?)
                }
                HirStmtKind::Continue { .. } => {
                    flow::lower_continue(self)?;
                    StmtStep::Next(void(self)?)
                }
                HirStmtKind::GuardConst {
                    name,
                    value,
                    else_block,
                    ..
                } => {
                    if index + 1 >= stmts.len() {
                        flow::lower_guard_const_bind_here(self, name, value, &else_block)?;
                        StmtStep::Next(void(self)?)
                    } else {
                        let (value, state) = flow::lower_guard_const_block(
                            self,
                            &flow::GuardConst {
                                name,
                                value,
                                else_block: &else_block,
                                stmts,
                                next: index + 1,
                                base,
                            },
                        )?;
                        StmtStep::Done(value, state)
                    }
                }
                HirStmtKind::Guard {
                    cond, else_block, ..
                } => {
                    let condition = expr::lower_expr(self, cond)?;
                    let (value, state) = flow::lower_guard_block(
                        self,
                        condition,
                        &else_block,
                        stmts,
                        index + 1,
                        base,
                    )?;
                    StmtStep::Done(value, state)
                }
            };
            match step {
                StmtStep::Next(value) => {
                    last = value;
                    index += 1;
                }
                StmtStep::Done(value, state) => return Ok((value, state)),
            }
        }
        Ok((last, state_value(self)?))
    }

    /// A `let` statement: aggregate-option slots take the place-forming path,
    /// otherwise an active early-return gate wraps the initializer in a gamma.
    fn block_binding(
        &mut self,
        name: SymId,
        init: HirExprId,
        ty: Option<kor_hir::TypeRefSummary>,
    ) -> Result<StmtStep, LowerError> {
        let init_ty = self.expr_ty(init);
        let binding_ty = ty
            .as_ref()
            .map(|summary| {
                let local = types::binding_ty_from_summary(
                    summary,
                    &self.typed.units,
                    self.typed,
                    self.interner,
                );
                self.mono_ty_of(&local)
            })
            .unwrap_or(init_ty);
        if let Some(inner) = expr::option_agg_inner(self.arena, &binding_ty) {
            let slot = expr::alloc_option_agg_slot(self, &inner)?;
            let option = slot
                .option
                .clone()
                .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
            expr::lower_option_agg_into(self, option.val_ptr, init)?;
            self.env.insert(name, slot);
            return Ok(StmtStep::Next(void(self)?));
        }
        if self.early_return.is_some() {
            let aggregate = types::monoty_is_aggregate_like(self.arena, &binding_ty)
                || matches!(binding_ty, MonoTy::Array { .. });
            return self.block_gated_binding(name, init, binding_ty, aggregate);
        }
        self.block_plain_binding(name, init, binding_ty)
    }

    /// Binding under an early-return gate: the initializer runs only while the
    /// region is still live, so the slot must survive both branches.
    fn block_gated_binding(
        &mut self,
        name: SymId,
        init: HirExprId,
        binding_ty: MonoTy,
        aggregate: bool,
    ) -> Result<StmtStep, LowerError> {
        let run = control::run_condition(self)?;
        let slot = self.gated_binding_slot(&binding_ty, aggregate)?;
        let slots = control::capture_slots(self);
        let saved_defers = self.defers.clone();
        let branch_state = state_value(self)?;
        let (then_region, _params, saved) = control::begin_branch(self, &slots)?;
        if aggregate && expr::is_dps_operator_expr(self, init) {
            // Case 1: fresh binding — pass `&res` directly, zero temporaries.
            self.dps_dest = Some(slot.ptr);
        }
        let value = expr::lower_expr(self, init)?;
        if aggregate {
            if value != slot.ptr {
                memory::copy_aggregate(self, slot.ptr, value, &binding_ty, true, true)?;
            }
        } else {
            store_slot(self, &slot, value)?;
        }
        let then_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers.clone();
        let then_void = void(self)?;
        self.builder
            .finish_region(then_region, vec![then_void, then_state])
            .map_err(build_error)?;
        let (else_region, _params, saved) = control::begin_branch(self, &slots)?;
        let else_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers;
        let else_void = void(self)?;
        self.builder
            .finish_region(else_region, vec![else_void, else_state])
            .map_err(build_error)?;
        control::emit_gamma_typed(
            self,
            run,
            branch_state,
            &slots,
            vec![then_region, else_region],
            self.void_ty,
        )?;
        self.env.insert(name, slot);
        Ok(StmtStep::Next(void(self)?))
    }

    /// The destination slot for a gated binding: aggregates get a stack slot in
    /// the enclosing region, scalars get an ordinary local slot.
    fn gated_binding_slot(
        &mut self,
        binding_ty: &MonoTy,
        aggregate: bool,
    ) -> Result<LocalSlot, LowerError> {
        if !aggregate {
            return alloc_slot(self, binding_ty);
        }
        let elem_ty = if matches!(binding_ty, MonoTy::Array { .. }) {
            types::kir_type_from_mono(&mut self.builder, self.arena, self.mono, binding_ty)?
        } else {
            types::kir_struct_from_mono(&mut self.builder, self.arena, self.mono, binding_ty)?
        };
        let ptr_ty = self.builder.ty(KirType::Ptr {
            pointee: elem_ty,
            mutable: true,
        });
        let dst = self
            .builder
            .emit_op(KirOp::StackSlot { elem_ty }, vec![ptr_ty])
            .map_err(build_error)?[0];
        Ok(LocalSlot {
            ptr: dst,
            ptr_ty,
            ty: binding_ty.clone(),
            aggregate: true,
            mutable: true,
            option: None,
            slice: None,
        })
    }

    /// Ungated binding: aggregates keep the pointer the initializer produced,
    /// scalars are stored into a fresh slot.
    fn block_plain_binding(
        &mut self,
        name: SymId,
        init: HirExprId,
        binding_ty: MonoTy,
    ) -> Result<StmtStep, LowerError> {
        let aggregate = types::monoty_is_aggregate_like(self.arena, &binding_ty)
            || matches!(binding_ty, MonoTy::Array { .. });
        if aggregate && expr::is_dps_operator_expr(self, init) {
            // Case 1: fresh binding — allocate `res` and pass `&res` directly,
            // with no stack temporary and no aggregate copy.
            let slot = self.gated_binding_slot(&binding_ty, true)?;
            self.dps_dest = Some(slot.ptr);
            let _ = expr::lower_expr(self, init)?;
            self.env.insert(name, slot);
            return Ok(StmtStep::Next(void(self)?));
        }
        let value = expr::lower_expr(self, init)?;
        let slot = if aggregate {
            memory::bind_aggregate_slot(self, binding_ty, value)?
        } else {
            let slot = alloc_slot(self, &binding_ty)?;
            store_slot(self, &slot, value)?;
            slot
        };
        self.env.insert(name, slot);
        Ok(StmtStep::Next(void(self)?))
    }

    /// A `return` statement: always leaves the block.
    fn block_return(&mut self, value: Option<HirExprId>) -> Result<StmtStep, LowerError> {
        if self.function_dps && value.is_none() {
            if self.early_return.is_some() {
                control::guarded_early_return(self, None)?;
            }
            return Ok(StmtStep::Done(void(self)?, state_value(self)?));
        }
        if self.function_sret_option {
            let sret = self
                .function_sret
                .ok_or_else(|| LowerError::new("option sret is missing"))?;
            if let Some(value) = value {
                let flag = expr::lower_option_agg_into(self, sret, value)?;
                return Ok(StmtStep::Done(flag, state_value(self)?));
            }
        }
        if self.early_return.is_some() {
            control::guarded_early_return(self, value)?;
            return Ok(StmtStep::Done(void(self)?, state_value(self)?));
        }
        let value = match value {
            Some(value) => expr::lower_expr(self, value)?,
            None => void(self)?,
        };
        let returned = flow::finish_return_value(self, value)?;
        Ok(StmtStep::Done(returned, state_value(self)?))
    }

    /// An expression statement. A `throw` leaves the block through the
    /// function-level exit slot; other expressions only need gating when more
    /// statements follow.
    fn block_expr(
        &mut self,
        expr_id: HirExprId,
        stmts: &[kor_hir::HirStmtId],
        index: usize,
    ) -> Result<StmtStep, LowerError> {
        if matches!(
            self.hir.exprs.get(expr_id).map(|node| &node.kind),
            Some(HirExprKind::Throw(_))
        ) {
            let (value, state) = flow::lower_nested_throw(self, expr_id)?;
            return Ok(StmtStep::Done(value, state));
        }
        if self.early_return.is_some() || self.result_exit.is_some() {
            if index + 1 < stmts.len() {
                let last = self.block_gated_expr(expr_id)?;
                return Ok(StmtStep::Next(last));
            }
            let last = self.block_gated_expr_value(expr_id)?;
            return Ok(StmtStep::Next(last));
        }
        let value = expr::lower_expr(self, expr_id)?;
        Ok(StmtStep::Next(value))
    }

    /// Runs the final expression of a block only while the region is still live,
    /// keeping its value type for the block tail. A block that already recorded
    /// an early return must not let its last statement run either, but the tail
    /// still has to match the type the enclosing Gamma declared, so the skipped
    /// path yields a placeholder instead of void.
    fn block_gated_expr_value(&mut self, expr_id: HirExprId) -> Result<KirValId, LowerError> {
        let value_ty = self.expr_ty(expr_id);
        if matches!(value_ty, MonoTy::Void | MonoTy::Never) {
            return self.block_gated_expr(expr_id);
        }
        let run = control::run_condition(self)?;
        let branch_state = state_value(self)?;
        let slots = control::capture_slots(self);
        let saved_defers = self.defers.clone();
        let kir_ty = expr::mono_kir(self, &value_ty)?;

        let (then_region, _params, saved) = control::begin_branch(self, &slots)?;
        let value = expr::lower_expr(self, expr_id)?;
        let then_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = control::begin_branch(self, &slots)?;
        let fallback = flow::default_value_of(self, &value_ty)?;
        let else_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![fallback, else_state])
            .map_err(build_error)?;

        let mut inputs = vec![branch_state];
        inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
        let results = self
            .builder
            .emit_gamma(
                run,
                inputs,
                vec![then_region, else_region],
                vec![kir_ty, self.state_ty],
            )
            .map_err(build_error)?;
        self.state = results.get(1).copied();
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("gated tail expression produced no value"))
    }

    /// Runs the expression only while the region is still live, discarding its
    /// value so the following statements see a void tail.
    fn block_gated_expr(&mut self, expr_id: HirExprId) -> Result<KirValId, LowerError> {
        let run = control::run_condition(self)?;
        let branch_state = state_value(self)?;
        let slots = control::capture_slots(self);
        let saved_defers = self.defers.clone();
        let (then_region, _params, saved) = control::begin_branch(self, &slots)?;
        let value = expr::lower_expr(self, expr_id)?;
        let then_value = void(self)?;
        let _ = value;
        let then_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;
        let (else_region, _params, saved) = control::begin_branch(self, &slots)?;
        let else_value = void(self)?;
        let else_state = state_value(self)?;
        control::restore_branch(self, saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![else_value, else_state])
            .map_err(build_error)?;
        control::emit_gamma_typed(
            self,
            run,
            branch_state,
            &slots,
            vec![then_region, else_region],
            self.void_ty,
        )
    }
}

/// Outcome of lowering one statement of a block: either keep walking with a new
/// tail value, or leave the block with a finished (value, state) pair.
enum StmtStep {
    Next(KirValId),
    Done(KirValId, KirValId),
}
