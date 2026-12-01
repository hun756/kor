//! Q5: lower checked HIR into a linear-state RVSDG Omega.

use std::collections::BTreeMap;
use std::fmt;

use kor_base::{Arena, Interner, SymId};
use kor_hir::{
    BinaryOp, DeferKind, HirBlock, HirExprId, HirExprKind, HirFunc, HirStmtKind, ParamMode,
    TypeRefSummary, UnaryOp,
};
use kor_kir::{
    CallingConv, KirBuilder, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega, verify_module,
};
use kor_sema::layout::TypeInfo;
use kor_sema::{Ty, TypedModule};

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
    let mut plans = BTreeMap::new();

    for function in &typed.functions {
        let param_types = function
            .signature
            .params
            .iter()
            .zip(&function.signature.param_modes)
            .map(|(ty, mode)| kir_param_type_of(&mut builder, ty, *mode, &typed.types, interner))
            .collect::<Vec<_>>();
        let ret_ty = kir_value_type_of(
            &mut builder,
            &function.signature.ret,
            &typed.types,
            interner,
        );
        let fallible = function.signature.error_effects.first().map(|enum_id| {
            let err_ty = typed
                .enums
                .get(*enum_id)
                .map(|info| kir_value_type_of(&mut builder, &info.backing, &typed.types, interner))
                .unwrap_or_else(|| builder.ty_i32());
            let result_ty = builder.ty(KirType::Result {
                ok: ret_ty,
                err: err_ty,
            });
            FallibleInfo {
                ok_ty: ret_ty,
                ok_is_void: function.signature.ret == Ty::Void,
                err_ty,
                result_ty,
            }
        });
        let signature_ret = fallible.map(|info| info.result_ty).unwrap_or(ret_ty);
        let signature = builder.ty_fn_sig(
            {
                let mut types = param_types;
                types.push(state_ty);
                types
            },
            vec![signature_ret, state_ty],
        );
        let name = interner.resolve(function.name, str::to_string);
        let lambda = builder.reserve_lambda(name, signature, CallingConv::Kor);
        plans.insert(
            function.name,
            FuncPlan {
                lambda,
                params: function.signature.params.clone(),
                param_modes: function.signature.param_modes.clone(),
                ret: function.signature.ret.clone(),
                fallible,
            },
        );
    }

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
        ret_is_void: true,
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
    ret_is_void: bool,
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
            let ty_id = kir_param_type_of(
                &mut self.builder,
                ty,
                *mode,
                &self.typed.types,
                self.interner,
            );
            root_values.push(self.builder.alloc_value(ty_id));
        }
        let state_value = self.builder.alloc_value(self.state_ty);
        root_values.push(state_value);
        let root = self
            .builder
            .begin_region(root_values.clone())
            .map_err(build_error)?;
        self.state = Some(state_value);
        self.env.clear();
        self.defers.clear();
        self.fallible = plan.fallible;
        self.ret_is_void = plan.ret == Ty::Void;
        self.function_result_ty = match plan.fallible {
            Some(info) => info.result_ty,
            None => self.kir_type(&plan.ret)?,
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
                let ptr_ty = kir_param_type_of(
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
                let slot = self.alloc_slot(&ty)?;
                self.store(slot.ptr, root_values[index])?;
                slot
            };
            self.env.insert(param.name, slot);
        }

        let result_value = self.lower_scope(&function.body.stmts, 0, 0)?;
        let state = self.state_value()?;
        self.builder
            .finish_region(root, vec![result_value, state])
            .map_err(build_error)?;
        self.builder.set_lambda_root(plan.lambda, root);
        let _ = typed;
        Ok(())
    }

    fn lower_block(&mut self, block: &HirBlock) -> Result<(KirValId, KirValId), LowerError> {
        let mut last = self.void()?;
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
                    let binding_ty = ty.as_ref().map(ty_from_summary).unwrap_or(init_ty);
                    let value = self.lower_expr(init)?;
                    let slot = if matches!(binding_ty, Ty::Aggregate(_)) {
                        LocalSlot {
                            ptr: value,
                            ptr_ty: self.kir_type(&binding_ty)?,
                            ty: binding_ty,
                            aggregate: true,
                        }
                    } else {
                        let slot = self.alloc_slot(&binding_ty)?;
                        self.store(slot.ptr, value)?;
                        slot
                    };
                    self.env.insert(name, slot);
                    last = self.void()?;
                }
                HirStmtKind::Return { value } => {
                    let value = match value {
                        Some(value) => self.lower_expr(value)?,
                        None => self.void()?,
                    };
                    return Ok((value, self.state_value()?));
                }
                HirStmtKind::Expr { expr } => {
                    last = self.lower_expr(expr)?;
                }
                HirStmtKind::Defer { kind, body, .. } => {
                    self.defers.push(DeferHook { kind, body });
                    last = self.void()?;
                }
                HirStmtKind::Guard { .. } => {
                    return Err(LowerError::new(
                        "guard is not lowered inside an expression block",
                    ));
                }
            }
        }
        Ok((last, self.state_value()?))
    }

    fn lower_scope(
        &mut self,
        stmts: &[kor_hir::HirStmtId],
        start: usize,
        base: usize,
    ) -> Result<KirValId, LowerError> {
        let Some(stmt_id) = stmts.get(start).copied() else {
            self.run_hooks(base, false)?;
            return self.finish_ok(None);
        };
        let Some(stmt) = self.hir.stmts.get(stmt_id).cloned() else {
            return self.lower_scope(stmts, start + 1, base);
        };
        match stmt.kind {
            HirStmtKind::Binding { name, init, ty, .. } => {
                let binding_ty = ty
                    .as_ref()
                    .map(ty_from_summary)
                    .unwrap_or_else(|| self.typed.expr_ty(init));
                match self.hir.exprs.get(init).map(|expr| expr.kind.clone()) {
                    Some(HirExprKind::Try(inner)) => {
                        self.lower_try_flow(Some((name, binding_ty)), inner, stmts, start + 1, base)
                    }
                    Some(HirExprKind::Catch {
                        expr: inner,
                        fallback,
                    }) => self.lower_catch_flow(
                        Some((name, binding_ty)),
                        inner,
                        fallback,
                        stmts,
                        start + 1,
                        base,
                    ),
                    _ => {
                        let value = self.lower_expr(init)?;
                        self.bind_value(name, binding_ty, value)?;
                        self.lower_scope(stmts, start + 1, base)
                    }
                }
            }
            HirStmtKind::Return { value } => match value {
                Some(value) => match self.hir.exprs.get(value).map(|expr| expr.kind.clone()) {
                    Some(HirExprKind::Try(inner)) => self.lower_try_return(inner),
                    Some(HirExprKind::Catch {
                        expr: inner,
                        fallback,
                    }) => self.lower_catch_return(inner, fallback),
                    Some(HirExprKind::Throw(inner)) => self.lower_throw(inner),
                    _ => {
                        let value = self.lower_expr(value)?;
                        self.run_exit_hooks(false)?;
                        self.finish_ok(Some(value))
                    }
                },
                None => {
                    self.run_exit_hooks(false)?;
                    self.finish_ok(None)
                }
            },
            HirStmtKind::Guard {
                cond, else_block, ..
            } => self.lower_guard(cond, &else_block, stmts, start + 1, base),
            HirStmtKind::Defer { kind, body, .. } => {
                self.defers.push(DeferHook { kind, body });
                self.lower_scope(stmts, start + 1, base)
            }
            HirStmtKind::Expr { expr } => {
                match self.hir.exprs.get(expr).map(|expr| expr.kind.clone()) {
                    Some(HirExprKind::Try(inner)) => {
                        self.lower_try_flow(None, inner, stmts, start + 1, base)
                    }
                    Some(HirExprKind::Catch {
                        expr: inner,
                        fallback,
                    }) => self.lower_catch_flow(None, inner, fallback, stmts, start + 1, base),
                    Some(HirExprKind::Throw(inner)) => self.lower_throw(inner),
                    _ => {
                        let _ = self.lower_expr(expr)?;
                        self.lower_scope(stmts, start + 1, base)
                    }
                }
            }
        }
    }

    fn bind_value(&mut self, name: SymId, ty: Ty, value: KirValId) -> Result<(), LowerError> {
        let slot = if matches!(ty, Ty::Aggregate(_)) {
            LocalSlot {
                ptr: value,
                ptr_ty: self.kir_type(&ty)?,
                ty,
                aggregate: true,
            }
        } else {
            let slot = self.alloc_slot(&ty)?;
            self.store(slot.ptr, value)?;
            slot
        };
        self.env.insert(name, slot);
        Ok(())
    }

    fn finish_ok(&mut self, value: Option<KirValId>) -> Result<KirValId, LowerError> {
        match self.fallible {
            Some(info) => {
                let ok_val = if info.ok_is_void {
                    None
                } else {
                    Some(match value {
                        Some(value) => value,
                        None => self.void()?,
                    })
                };
                let results = self
                    .builder
                    .emit_op(
                        KirOp::ResultOk {
                            ok_val,
                            result_ty: info.result_ty,
                        },
                        vec![info.result_ty],
                    )
                    .map_err(build_error)?;
                results
                    .first()
                    .copied()
                    .ok_or_else(|| LowerError::new("ResultOk produced no value"))
            }
            None => match value {
                Some(value) => Ok(value),
                None => self.void(),
            },
        }
    }

    fn finish_err(&mut self, err_value: KirValId) -> Result<KirValId, LowerError> {
        let info = self
            .fallible
            .ok_or_else(|| LowerError::new("throw outside a fallible function"))?;
        let results = self
            .builder
            .emit_op(
                KirOp::ResultErr {
                    err_val: err_value,
                    result_ty: info.result_ty,
                },
                vec![info.result_ty],
            )
            .map_err(build_error)?;
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("ResultErr produced no value"))
    }

    fn run_hooks(&mut self, skip: usize, failure: bool) -> Result<(), LowerError> {
        let hooks = self.defers.split_off(skip);
        for hook in hooks.into_iter().rev() {
            let wanted = match hook.kind {
                DeferKind::Defer => true,
                DeferKind::Errdefer => failure,
                DeferKind::Okdefer => !failure,
            };
            if wanted {
                let _ = self.lower_expr(hook.body)?;
            }
        }
        Ok(())
    }

    fn run_exit_hooks(&mut self, failure: bool) -> Result<(), LowerError> {
        self.run_hooks(0, failure)
    }

    fn lower_throw(&mut self, inner: HirExprId) -> Result<KirValId, LowerError> {
        let err_value = self.lower_expr(inner)?;
        self.run_exit_hooks(true)?;
        self.finish_err(err_value)
    }

    fn emit_gamma_flow(
        &mut self,
        condition: KirValId,
        branch_state: KirValId,
        slots: &[(SymId, LocalSlot)],
        branches: Vec<KirRegionId>,
    ) -> Result<KirValId, LowerError> {
        let mut inputs = vec![branch_state];
        inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
        let results = self
            .builder
            .emit_gamma(
                condition,
                inputs,
                branches,
                vec![self.function_result_ty, self.state_ty],
            )
            .map_err(build_error)?;
        self.state = results.get(1).copied();
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("flow gamma produced no value"))
    }

    fn lower_guard(
        &mut self,
        cond: HirExprId,
        else_block: &HirBlock,
        stmts: &[kor_hir::HirStmtId],
        next: usize,
        base: usize,
    ) -> Result<KirValId, LowerError> {
        let condition = self.lower_expr(cond)?;
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let saved_defers = self.defers.clone();

        let (then_region, _params, saved) = self.begin_branch(&slots)?;
        let then_value = self.lower_scope(stmts, next, base)?;
        let then_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = self.begin_branch(&slots)?;
        let else_base = self.defers.len();
        let else_value = self.lower_scope(&else_block.stmts, 0, else_base)?;
        self.defers.truncate(else_base);
        let else_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![else_value, else_state])
            .map_err(build_error)?;

        self.emit_gamma_flow(
            condition,
            branch_state,
            &slots,
            vec![then_region, else_region],
        )
    }

    fn result_info(&self, expr: HirExprId) -> Result<FallibleInfo, LowerError> {
        match self.hir.exprs.get(expr).map(|node| node.kind.clone()) {
            Some(HirExprKind::Call { callee, .. }) => self
                .plans
                .get(&callee)
                .and_then(|plan| plan.fallible)
                .ok_or_else(|| LowerError::new("call does not produce a result value")),
            Some(HirExprKind::Try(inner)) => self.result_info(inner),
            _ => Err(LowerError::new(
                "expression does not produce a result value",
            )),
        }
    }

    fn lower_try_flow(
        &mut self,
        binding: Option<(SymId, Ty)>,
        inner: HirExprId,
        stmts: &[kor_hir::HirStmtId],
        next: usize,
        base: usize,
    ) -> Result<KirValId, LowerError> {
        let info = self.result_info(inner)?;
        let result = self.lower_expr(inner)?;
        let bool_ty = self.builder.ty_bool();
        let is_ok = self
            .builder
            .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
            .map_err(build_error)?[0];
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let saved_defers = self.defers.clone();

        let (then_region, _params, saved) = self.begin_branch(&slots)?;
        let ok_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
            .map_err(build_error)?[0];
        if let Some((name, ty)) = binding {
            self.bind_value(name, ty, ok_value)?;
        }
        let then_value = self.lower_scope(stmts, next, base)?;
        let then_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = self.begin_branch(&slots)?;
        let err_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapErr(result), vec![info.err_ty])
            .map_err(build_error)?[0];
        self.run_exit_hooks(true)?;
        let err_result = self.finish_err(err_value)?;
        let else_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![err_result, else_state])
            .map_err(build_error)?;

        self.emit_gamma_flow(is_ok, branch_state, &slots, vec![then_region, else_region])
    }

    fn lower_catch_flow(
        &mut self,
        binding: Option<(SymId, Ty)>,
        inner: HirExprId,
        fallback: HirExprId,
        stmts: &[kor_hir::HirStmtId],
        next: usize,
        base: usize,
    ) -> Result<KirValId, LowerError> {
        let info = self.result_info(inner)?;
        let result = self.lower_expr(inner)?;
        let bool_ty = self.builder.ty_bool();
        let is_ok = self
            .builder
            .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
            .map_err(build_error)?[0];
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let saved_defers = self.defers.clone();

        let (then_region, _params, saved) = self.begin_branch(&slots)?;
        let ok_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
            .map_err(build_error)?[0];
        if let Some((name, ty)) = binding.clone() {
            self.bind_value(name, ty, ok_value)?;
        }
        let then_value = self.lower_scope(stmts, next, base)?;
        let then_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = self.begin_branch(&slots)?;
        let else_value = if self.typed.expr_ty(fallback) == Ty::Never {
            self.lower_diverging_fallback(fallback)?
        } else {
            let fallback_value = self.lower_expr(fallback)?;
            if let Some((name, ty)) = binding.clone() {
                self.bind_value(name, ty, fallback_value)?;
            }
            self.lower_scope(stmts, next, base)?
        };
        let else_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![else_value, else_state])
            .map_err(build_error)?;

        self.emit_gamma_flow(is_ok, branch_state, &slots, vec![then_region, else_region])
    }

    fn lower_try_return(&mut self, inner: HirExprId) -> Result<KirValId, LowerError> {
        let info = self.result_info(inner)?;
        let result = self.lower_expr(inner)?;
        let bool_ty = self.builder.ty_bool();
        let is_ok = self
            .builder
            .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
            .map_err(build_error)?[0];
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let saved_defers = self.defers.clone();

        let (then_region, _params, saved) = self.begin_branch(&slots)?;
        let ok_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
            .map_err(build_error)?[0];
        self.run_exit_hooks(false)?;
        let ok_result = self.finish_ok(Some(ok_value))?;
        let then_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![ok_result, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = self.begin_branch(&slots)?;
        let err_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapErr(result), vec![info.err_ty])
            .map_err(build_error)?[0];
        self.run_exit_hooks(true)?;
        let err_result = self.finish_err(err_value)?;
        let else_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![err_result, else_state])
            .map_err(build_error)?;

        self.emit_gamma_flow(is_ok, branch_state, &slots, vec![then_region, else_region])
    }

    fn lower_catch_return(
        &mut self,
        inner: HirExprId,
        fallback: HirExprId,
    ) -> Result<KirValId, LowerError> {
        let info = self.result_info(inner)?;
        let result = self.lower_expr(inner)?;
        let bool_ty = self.builder.ty_bool();
        let is_ok = self
            .builder
            .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
            .map_err(build_error)?[0];
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let saved_defers = self.defers.clone();

        let (then_region, _params, saved) = self.begin_branch(&slots)?;
        let ok_value = self
            .builder
            .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
            .map_err(build_error)?[0];
        self.run_exit_hooks(false)?;
        let ok_result = self.finish_ok(Some(ok_value))?;
        let then_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers.clone();
        self.builder
            .finish_region(then_region, vec![ok_result, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = self.begin_branch(&slots)?;
        let else_result = if self.typed.expr_ty(fallback) == Ty::Never {
            self.lower_diverging_fallback(fallback)?
        } else {
            let fallback_value = self.lower_expr(fallback)?;
            self.run_exit_hooks(false)?;
            self.finish_ok(Some(fallback_value))?
        };
        let else_state = self.state_value()?;
        self.restore_branch(saved);
        self.defers = saved_defers;
        self.builder
            .finish_region(else_region, vec![else_result, else_state])
            .map_err(build_error)?;

        self.emit_gamma_flow(is_ok, branch_state, &slots, vec![then_region, else_region])
    }

    fn lower_diverging_fallback(&mut self, fallback: HirExprId) -> Result<KirValId, LowerError> {
        match self.hir.exprs.get(fallback).map(|expr| expr.kind.clone()) {
            Some(HirExprKind::Throw(inner)) => self.lower_throw(inner),
            Some(HirExprKind::Block(block)) => {
                let base = self.defers.len();
                self.lower_scope(&block.stmts, 0, base)
            }
            _ => Err(LowerError::new("diverging catch fallback is not lowered")),
        }
    }

    fn lower_expr(&mut self, expr: HirExprId) -> Result<KirValId, LowerError> {
        let Some(node) = self.hir.exprs.get(expr).cloned() else {
            return Err(LowerError::new("HIR expression is missing"));
        };
        let ty = self.typed.expr_ty(expr);
        match node.kind {
            HirExprKind::IntLit(value) => {
                let ty_id = self.kir_type(&ty)?;
                self.builder
                    .emit_const_int(ty_id, value)
                    .map_err(build_error)
            }
            HirExprKind::BoolLit(value) => self.builder.emit_const_bool(value).map_err(build_error),
            HirExprKind::FloatLit(value) => {
                let ty_id = self.kir_type(&ty)?;
                let bits = if ty == Ty::F32 {
                    u64::from((value as f32).to_bits())
                } else {
                    value.to_bits()
                };
                let results = self
                    .builder
                    .emit_op(KirOp::ConstFloat { ty: ty_id, bits }, vec![ty_id])
                    .map_err(build_error)?;
                results
                    .first()
                    .copied()
                    .ok_or_else(|| LowerError::new("float literal produced no value"))
            }
            HirExprKind::LocalRef(name) => {
                let slot = self.env.get(&name).cloned().ok_or_else(|| {
                    LowerError::new(format!("unbound local `{}`", self.resolve(name)))
                })?;
                if slot.aggregate {
                    Ok(slot.ptr)
                } else {
                    self.load(slot.ptr, slot.ty)
                }
            }
            HirExprKind::Unary { op, operand } => {
                let operand = self.lower_expr(operand)?;
                match op {
                    UnaryOp::Neg => {
                        let ty_id = self.kir_type(&ty)?;
                        let zero = self.builder.emit_const_int(ty_id, 0).map_err(build_error)?;
                        let results = self
                            .builder
                            .emit_op(KirOp::SubWrap(zero, operand), vec![ty_id])
                            .map_err(build_error)?;
                        results
                            .first()
                            .copied()
                            .ok_or_else(|| LowerError::new("negation produced no value"))
                    }
                    UnaryOp::Not => {
                        let false_value =
                            self.builder.emit_const_bool(false).map_err(build_error)?;
                        let bool_ty = self.builder.ty_bool();
                        let results = self
                            .builder
                            .emit_op(KirOp::CmpEq(operand, false_value), vec![bool_ty])
                            .map_err(build_error)?;
                        results
                            .first()
                            .copied()
                            .ok_or_else(|| LowerError::new("logical not produced no value"))
                    }
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => self.lower_binary(op, lhs, rhs, expr),
            HirExprKind::Call { callee, args } => self.lower_call(callee, &args),
            HirExprKind::Move(inner) => self.lower_expr(inner),
            HirExprKind::Inout(inner) => self.lower_expr(inner),
            HirExprKind::StructLit { type_name, fields } => {
                self.lower_struct_lit(type_name, &fields)
            }
            HirExprKind::FieldAccess { base, field } => {
                if let Some(base_node) = self.hir.exprs.get(base)
                    && let HirExprKind::LocalRef(name) = base_node.kind
                    && let Some(enum_id) = self.typed.enum_ids.get(&name).copied()
                {
                    let Some(info) = self.typed.enums.get(enum_id).cloned() else {
                        return Err(LowerError::new("enum declaration is missing"));
                    };
                    let Some(index) = info.variants.iter().position(|variant| *variant == field)
                    else {
                        return Err(LowerError::new("unknown enum variant"));
                    };
                    let ty_id = kir_scalar_type_of(&mut self.builder, &info.backing);
                    return self
                        .builder
                        .emit_const_int(ty_id, index as i128)
                        .map_err(build_error);
                }
                self.lower_field_access(base, field)
            }
            HirExprKind::Deref(base) => {
                let pointer = self.lower_expr(base)?;
                let result_ty = self.kir_type(&ty)?;
                let results = self
                    .builder
                    .emit_op(
                        KirOp::MemLoad {
                            mem: self.state_value()?,
                            ptr: pointer,
                        },
                        vec![result_ty, self.state_ty],
                    )
                    .map_err(build_error)?;
                self.state = results.get(1).copied();
                results
                    .first()
                    .copied()
                    .ok_or_else(|| LowerError::new("dereference produced no value"))
            }
            HirExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.lower_if(expr, cond, &then_block, else_branch.as_ref()),
            HirExprKind::While { cond, body } => {
                self.lower_while(cond, &body)?;
                self.void()
            }
            HirExprKind::Block(block) => {
                let (value, _) = self.lower_block(&block)?;
                Ok(value)
            }
            HirExprKind::Try(_) | HirExprKind::Throw(_) | HirExprKind::Catch { .. } => Err(
                LowerError::new("try/throw/catch must be lowered in flow position"),
            ),
            HirExprKind::StringLit(_) | HirExprKind::Null => Err(LowerError::new(
                "string and null values are not lowered by Tier-1",
            )),
            HirExprKind::Missing => self.void(),
        }
    }

    fn lower_struct_lit(
        &mut self,
        type_name: SymId,
        fields: &[(SymId, HirExprId)],
    ) -> Result<KirValId, LowerError> {
        let Some((type_id, info)) = self
            .typed
            .types
            .iter()
            .find(|(_, info)| info.name == type_name)
            .map(|(id, info)| (id, info.clone()))
        else {
            return Err(LowerError::new("struct literal has no aggregate layout"));
        };
        let struct_ty = self.kir_struct_type(type_id)?;
        let ptr_ty = self.builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        });
        let results = self
            .builder
            .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![ptr_ty])
            .map_err(build_error)?;
        let base = results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("struct allocation produced no pointer"))?;
        let mut by_name = BTreeMap::new();
        for (name, value) in fields {
            by_name.insert(*name, *value);
        }
        for (index, (field_name, field_ty)) in info.fields.iter().enumerate() {
            let Some(value_id) = by_name.get(field_name).copied() else {
                return Err(LowerError::new("struct literal is missing a field"));
            };
            let value = self.lower_expr(value_id)?;
            let offset = info.layout.field_offsets.get(index).copied().unwrap_or(0);
            let field_elem = self.kir_field_type(field_ty)?;
            let field_ptr_ty = self.builder.ty(KirType::Ptr {
                pointee: field_elem,
                mutable: true,
            });
            let pointers = self
                .builder
                .emit_op(
                    KirOp::FieldPtr {
                        base_ptr: base,
                        field_index: u32::try_from(index).unwrap_or(u32::MAX),
                        byte_offset: offset,
                    },
                    vec![field_ptr_ty],
                )
                .map_err(build_error)?;
            let pointer = pointers
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("field address produced no pointer"))?;
            self.store(pointer, value)?;
        }
        Ok(base)
    }

    fn lower_field_access(
        &mut self,
        base: HirExprId,
        field: SymId,
    ) -> Result<KirValId, LowerError> {
        let (pointer, field_ty) = self.lower_field_ptr(base, field)?;
        if matches!(field_ty, Ty::Aggregate(_)) {
            Ok(pointer)
        } else {
            self.load(pointer, field_ty)
        }
    }

    fn place_expr_type(&self, expr: HirExprId) -> Option<Ty> {
        let node = self.hir.exprs.get(expr)?;
        match &node.kind {
            HirExprKind::LocalRef(name) => self.env.get(name).map(|slot| slot.ty.clone()),
            HirExprKind::FieldAccess { base, field } => {
                let base_ty = self.place_expr_type(*base)?;
                let info = self.type_info(&base_ty)?;
                info.fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, ty)| ty.clone())
            }
            HirExprKind::Move(inner) | HirExprKind::Inout(inner) => self.place_expr_type(*inner),
            _ => None,
        }
    }

    fn lower_field_ptr(
        &mut self,
        base: HirExprId,
        field: SymId,
    ) -> Result<(KirValId, Ty), LowerError> {
        let base_ty = self
            .place_expr_type(base)
            .unwrap_or_else(|| self.typed.expr_ty(base));
        let Some(info) = self.type_info(&base_ty).cloned() else {
            return Err(LowerError::new(format!(
                "field access base is not an aggregate: {base_ty:?}"
            )));
        };
        let Some((index, (_, field_ty))) = info
            .fields
            .iter()
            .enumerate()
            .find(|(_, (name, _))| name == &field)
        else {
            return Err(LowerError::new("unknown aggregate field"));
        };
        let offset = info.layout.field_offsets.get(index).copied().unwrap_or(0);
        let base_ptr = self.lower_expr(base)?;
        let field_elem = self.kir_field_type(field_ty)?;
        let ptr_ty = self.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let results = self
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?;
        let pointer = results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("field access produced no pointer"))?;
        Ok((pointer, field_ty.clone()))
    }

    fn lower_place_ptr(&mut self, expr: HirExprId) -> Result<(KirValId, Ty), LowerError> {
        let Some(node) = self.hir.exprs.get(expr).cloned() else {
            return Err(LowerError::new("place expression is missing"));
        };
        match node.kind {
            HirExprKind::LocalRef(name) => {
                let slot = self
                    .env
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| LowerError::new("place local is unbound"))?;
                Ok((slot.ptr, slot.ty))
            }
            HirExprKind::FieldAccess { base, field } => self.lower_field_ptr(base, field),
            HirExprKind::Inout(inner) | HirExprKind::Move(inner) => self.lower_place_ptr(inner),
            _ => Err(LowerError::new("expression is not an addressable place")),
        }
    }

    fn lower_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        expr: HirExprId,
    ) -> Result<KirValId, LowerError> {
        if matches!(
            op,
            BinaryOp::Assign
                | BinaryOp::AddAssign
                | BinaryOp::SubAssign
                | BinaryOp::MulAssign
                | BinaryOp::DivAssign
        ) {
            let (ptr, place_ty) = self.lower_place_ptr(lhs)?;
            let rhs_value = self.lower_expr(rhs)?;
            let value = match op {
                BinaryOp::Assign => rhs_value,
                BinaryOp::AddAssign => {
                    let old = self.load(ptr, place_ty.clone())?;
                    self.emit_binary_value(KirOp::AddExact(old, rhs_value), &place_ty)?
                }
                BinaryOp::SubAssign => {
                    let old = self.load(ptr, place_ty.clone())?;
                    self.emit_binary_value(KirOp::SubExact(old, rhs_value), &place_ty)?
                }
                BinaryOp::MulAssign => {
                    let old = self.load(ptr, place_ty.clone())?;
                    self.emit_binary_value(KirOp::MulExact(old, rhs_value), &place_ty)?
                }
                BinaryOp::DivAssign => {
                    let old = self.load(ptr, place_ty.clone())?;
                    self.emit_binary_value(KirOp::DivExact(old, rhs_value), &place_ty)?
                }
                _ => {
                    return Err(LowerError::new("unknown assignment operator"));
                }
            };
            self.store(ptr, value)?;
            return self.void();
        }
        let lhs_value = self.lower_expr(lhs)?;
        let rhs_value = self.lower_expr(rhs)?;
        let op = match op {
            BinaryOp::Add => KirOp::AddExact(lhs_value, rhs_value),
            BinaryOp::Sub => KirOp::SubExact(lhs_value, rhs_value),
            BinaryOp::Mul => KirOp::MulExact(lhs_value, rhs_value),
            BinaryOp::Div => KirOp::DivExact(lhs_value, rhs_value),
            BinaryOp::Rem => KirOp::RemExact(lhs_value, rhs_value),
            BinaryOp::AddWrap => KirOp::AddWrap(lhs_value, rhs_value),
            BinaryOp::SubWrap => KirOp::SubWrap(lhs_value, rhs_value),
            BinaryOp::MulWrap => KirOp::MulWrap(lhs_value, rhs_value),
            BinaryOp::AddSat => KirOp::AddSat(lhs_value, rhs_value),
            BinaryOp::SubSat => KirOp::SubSat(lhs_value, rhs_value),
            BinaryOp::MulSat => KirOp::MulSat(lhs_value, rhs_value),
            BinaryOp::Eq => KirOp::CmpEq(lhs_value, rhs_value),
            BinaryOp::Ne => KirOp::CmpNe(lhs_value, rhs_value),
            BinaryOp::Lt => KirOp::CmpSlt(lhs_value, rhs_value),
            BinaryOp::Le => KirOp::CmpSle(lhs_value, rhs_value),
            BinaryOp::Gt => KirOp::CmpSgt(lhs_value, rhs_value),
            BinaryOp::Ge => KirOp::CmpSge(lhs_value, rhs_value),
            BinaryOp::And | BinaryOp::Or | BinaryOp::Other => {
                return Err(LowerError::new("binary operation is not lowered"));
            }
            _ => return Err(LowerError::new("assignment reached arithmetic lowering")),
        };
        let ty = self.typed.expr_ty(expr);
        self.emit_binary_value(op, &ty)
    }

    fn emit_binary_value(&mut self, op: KirOp, ty: &Ty) -> Result<KirValId, LowerError> {
        let ty_id = self.kir_type(ty)?;
        let results = self.builder.emit_op(op, vec![ty_id]).map_err(build_error)?;
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("binary operation produced no value"))
    }

    fn lower_call(&mut self, callee: SymId, args: &[HirExprId]) -> Result<KirValId, LowerError> {
        if self.resolve(callee) == "consume" {
            if let Some(arg) = args.first() {
                let _ = self.lower_expr(*arg)?;
            }
            return self.void();
        }
        let plan = self
            .plans
            .get(&callee)
            .cloned()
            .ok_or_else(|| LowerError::new("call target has no KIR lambda"))?;
        let mut values = Vec::with_capacity(args.len() + 1);
        for (index, arg) in args.iter().enumerate() {
            let mode = plan
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            if matches!(mode, ParamMode::Inout | ParamMode::Out) {
                let inner = match self.hir.exprs.get(*arg).map(|expr| &expr.kind) {
                    Some(HirExprKind::Inout(inner)) | Some(HirExprKind::Move(inner)) => *inner,
                    _ => *arg,
                };
                let (pointer, _) = self.lower_place_ptr(inner)?;
                values.push(pointer);
            } else {
                values.push(self.lower_expr(*arg)?);
            }
        }
        values.push(self.state_value()?);
        let ret_ty = match plan.fallible {
            Some(info) => info.result_ty,
            None => self.kir_type(&plan.ret)?,
        };
        let results = self
            .builder
            .emit_op(
                KirOp::Call {
                    callee: plan.lambda,
                    args: values,
                },
                vec![ret_ty, self.state_ty],
            )
            .map_err(build_error)?;
        self.state = results.get(1).copied();
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("call produced no value"))
    }

    fn lower_if(
        &mut self,
        expr: HirExprId,
        cond: HirExprId,
        then_block: &HirBlock,
        else_branch: Option<&kor_hir::HirElse>,
    ) -> Result<KirValId, LowerError> {
        let condition = self.lower_expr(cond)?;
        let value_ty = self.typed.expr_ty(expr);
        let branch_state = self.state_value()?;
        let slots = self.capture_slots();
        let (then_region, then_ops) =
            self.lower_if_branch(Some(then_block), &slots, &value_ty, None)?;
        let (else_region, _) = match else_branch {
            Some(kor_hir::HirElse::Block(block)) => {
                self.lower_if_branch(Some(block), &slots, &value_ty, Some(then_ops))?
            }
            Some(kor_hir::HirElse::If(if_expr)) => {
                self.lower_else_if_branch(*if_expr, &slots, Some(then_ops))?
            }
            None => self.lower_if_branch(None, &slots, &value_ty, Some(then_ops))?,
        };
        let mut inputs = vec![branch_state];
        for (_, slot) in &slots {
            inputs.push(slot.ptr);
        }
        let value_ty_id = self.kir_type(&value_ty)?;
        let results = self
            .builder
            .emit_gamma(
                condition,
                inputs,
                vec![then_region, else_region],
                vec![value_ty_id, self.state_ty],
            )
            .map_err(build_error)?;
        self.state = results.get(1).copied();
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("if produced no value"))
    }

    fn lower_if_branch(
        &mut self,
        block: Option<&HirBlock>,
        slots: &[(SymId, LocalSlot)],
        _value_ty: &Ty,
        target_linear_ops: Option<usize>,
    ) -> Result<(KirRegionId, usize), LowerError> {
        let saved_ops = self.linear_ops;
        self.linear_ops = 0;
        let (region, params, saved) = self.begin_branch(slots)?;
        let value = if let Some(block) = block {
            let (value, _) = self.lower_block(block)?;
            value
        } else {
            self.void()?
        };
        let branch_ops = self.linear_ops;
        if let Some(target) = target_linear_ops {
            self.fill_linear_ops(target.saturating_sub(branch_ops))?;
        }
        let actual_ops = self.linear_ops;
        let state = self.state_value()?;
        self.restore_branch(saved);
        self.linear_ops = saved_ops;
        self.builder
            .finish_region(region, vec![value, state])
            .map_err(build_error)?;
        let _ = params;
        Ok((region, actual_ops))
    }

    fn lower_else_if_branch(
        &mut self,
        if_expr: HirExprId,
        slots: &[(SymId, LocalSlot)],
        target_linear_ops: Option<usize>,
    ) -> Result<(KirRegionId, usize), LowerError> {
        let saved_ops = self.linear_ops;
        self.linear_ops = 0;
        let (region, params, saved) = self.begin_branch(slots)?;
        let value = self.lower_expr(if_expr)?;
        let branch_ops = self.linear_ops;
        if let Some(target) = target_linear_ops {
            self.fill_linear_ops(target.saturating_sub(branch_ops))?;
        }
        let actual_ops = self.linear_ops;
        let state = self.state_value()?;
        self.restore_branch(saved);
        self.linear_ops = saved_ops;
        self.builder
            .finish_region(region, vec![value, state])
            .map_err(build_error)?;
        let _ = params;
        Ok((region, actual_ops))
    }

    fn lower_while(&mut self, cond: HirExprId, body: &HirBlock) -> Result<(), LowerError> {
        let slots = self.capture_slots();
        let base_state = self.state_value()?;
        let mut body_params = vec![self.builder.alloc_value(self.state_ty)];
        for (_, slot) in &slots {
            body_params.push(self.builder.alloc_value(slot.ptr_ty));
        }
        let body_region = self
            .builder
            .begin_region(body_params.clone())
            .map_err(build_error)?;
        let saved_env = self.env.clone();
        let saved_state = self.state;
        self.state = Some(body_params[0]);
        for (index, (name, _)) in slots.iter().enumerate() {
            if let Some(slot) = self.env.get_mut(name) {
                slot.ptr = body_params[index + 1];
            }
        }

        let condition = self.lower_expr(cond)?;
        let branch_state = self.state_value()?;
        let (then_region, then_ops) =
            self.lower_while_branch(Some(body), &slots, branch_state, None)?;
        let (else_region, _) =
            self.lower_while_branch(None, &slots, branch_state, Some(then_ops))?;
        let mut inputs = vec![branch_state];
        inputs.extend(body_params.iter().skip(1).copied());
        let mut result_types = vec![self.state_ty];
        result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
        let gamma = self
            .builder
            .emit_gamma(
                condition,
                inputs,
                vec![then_region, else_region],
                result_types.clone(),
            )
            .map_err(build_error)?;
        let body_state = gamma
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("while branch produced no state"))?;
        let mut body_results = vec![body_state];
        body_results.extend(body_params.iter().skip(1).copied());
        body_results.push(condition);
        self.builder
            .finish_region(body_region, body_results)
            .map_err(build_error)?;
        self.env = saved_env;
        self.state = saved_state;

        let mut init_args = vec![base_state];
        init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
        let theta = self
            .builder
            .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
            .map_err(build_error)?;
        self.state = theta.first().copied();
        Ok(())
    }

    fn lower_while_branch(
        &mut self,
        block: Option<&HirBlock>,
        slots: &[(SymId, LocalSlot)],
        _base_state: KirValId,
        target_linear_ops: Option<usize>,
    ) -> Result<(KirRegionId, usize), LowerError> {
        let saved_ops = self.linear_ops;
        self.linear_ops = 0;
        let (region, params, saved) = self.begin_branch(slots)?;
        if let Some(block) = block {
            let _ = self.lower_block(block)?;
        }
        let branch_ops = self.linear_ops;
        if let Some(target) = target_linear_ops {
            self.fill_linear_ops(target.saturating_sub(branch_ops))?;
        }
        let actual_ops = self.linear_ops;
        let state = self.state_value()?;
        self.restore_branch(saved);
        self.linear_ops = saved_ops;
        let mut results = vec![state];
        results.extend(params.iter().skip(1).copied());
        self.builder
            .finish_region(region, results)
            .map_err(build_error)?;
        Ok((region, actual_ops))
    }

    fn fill_linear_ops(&mut self, count: usize) -> Result<(), LowerError> {
        if count == 0 {
            return Ok(());
        }
        let slot = match self.env.values().find(|slot| !slot.aggregate).cloned() {
            Some(slot) => slot,
            None => self.alloc_slot(&Ty::I32)?,
        };
        for _ in 0..count {
            let value = self.load(slot.ptr, slot.ty.clone())?;
            self.store(slot.ptr, value)?;
        }
        Ok(())
    }

    fn begin_branch(&mut self, slots: &[(SymId, LocalSlot)]) -> Result<BranchStart, LowerError> {
        let saved_env = self.env.clone();
        let saved_state = self.state;
        let mut params = vec![self.builder.alloc_value(self.state_ty)];
        for (_, slot) in slots {
            params.push(self.builder.alloc_value(slot.ptr_ty));
        }
        let region = self
            .builder
            .begin_region(params.clone())
            .map_err(build_error)?;
        self.state = Some(params[0]);
        for (index, (name, _)) in slots.iter().enumerate() {
            if let Some(slot) = self.env.get_mut(name) {
                slot.ptr = params[index + 1];
            }
        }
        Ok((region, params, (saved_env, saved_state)))
    }

    fn restore_branch(&mut self, saved: (BTreeMap<SymId, LocalSlot>, Option<KirValId>)) {
        self.env = saved.0;
        self.state = saved.1;
    }

    fn capture_slots(&self) -> Vec<(SymId, LocalSlot)> {
        self.env
            .iter()
            .map(|(name, slot)| (*name, slot.clone()))
            .collect()
    }

    fn alloc_slot(&mut self, ty: &Ty) -> Result<LocalSlot, LowerError> {
        let elem_ty = self.kir_type(ty)?;
        let ptr_ty = self.builder.ty(KirType::Ptr {
            pointee: elem_ty,
            mutable: true,
        });
        let results = self
            .builder
            .emit_op(KirOp::StackSlot { elem_ty }, vec![ptr_ty])
            .map_err(build_error)?;
        let ptr = results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("stack slot produced no pointer"))?;
        Ok(LocalSlot {
            ptr,
            ty: ty.clone(),
            ptr_ty,
            aggregate: false,
        })
    }

    fn store(&mut self, ptr: KirValId, value: KirValId) -> Result<(), LowerError> {
        let results = self
            .builder
            .emit_op(
                KirOp::MemStore {
                    mem: self.state_value()?,
                    ptr,
                    value,
                },
                vec![self.state_ty],
            )
            .map_err(build_error)?;
        self.linear_ops = self.linear_ops.saturating_add(1);
        self.state = results.first().copied();
        Ok(())
    }

    fn load(&mut self, ptr: KirValId, ty: Ty) -> Result<KirValId, LowerError> {
        let ty_id = self.kir_type(&ty)?;
        let results = self
            .builder
            .emit_op(
                KirOp::MemLoad {
                    mem: self.state_value()?,
                    ptr,
                },
                vec![ty_id, self.state_ty],
            )
            .map_err(build_error)?;
        self.state = results.get(1).copied();
        results
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("memory load produced no value"))
    }

    fn state_value(&self) -> Result<KirValId, LowerError> {
        self.state
            .ok_or_else(|| LowerError::new("memory state is not initialized"))
    }

    fn void(&mut self) -> Result<KirValId, LowerError> {
        if let Some(value) = self.void_value {
            Ok(value)
        } else {
            let value = self.builder.alloc_value(self.void_ty);
            self.void_value = Some(value);
            Ok(value)
        }
    }

    fn kir_type(&mut self, ty: &Ty) -> Result<KirTypeId, LowerError> {
        if let Ty::Aggregate(id) = ty {
            let struct_ty = self.kir_struct_type(*id)?;
            let ptr = KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            };
            return Ok(self.builder.ty(ptr));
        }
        if let Ty::Enum(id) = ty {
            let backing = self
                .typed
                .enums
                .get(*id)
                .map(|info| info.backing.clone())
                .unwrap_or(Ty::U8);
            return Ok(kir_scalar_type_of(&mut self.builder, &backing));
        }
        if let Ty::Ptr { inner, mutable } = ty {
            let pointee =
                kir_value_type_of(&mut self.builder, inner, &self.typed.types, self.interner);
            return Ok(self.builder.ty(KirType::Ptr {
                pointee,
                mutable: *mutable,
            }));
        }
        Ok(kir_scalar_type_of(&mut self.builder, ty))
    }

    fn type_info(&self, ty: &Ty) -> Option<&TypeInfo> {
        if let Ty::Aggregate(id) = ty {
            self.typed.types.get(*id)
        } else {
            None
        }
    }

    fn kir_struct_type(&mut self, id: kor_sema::layout::TypeId) -> Result<KirTypeId, LowerError> {
        Ok(kir_struct_type_of(
            &mut self.builder,
            id,
            &self.typed.types,
            self.interner,
        ))
    }

    fn kir_field_type(&mut self, ty: &Ty) -> Result<KirTypeId, LowerError> {
        Ok(kir_field_type_of(
            &mut self.builder,
            ty,
            &self.typed.types,
            self.interner,
        ))
    }

    fn resolve(&self, symbol: SymId) -> String {
        self.interner.resolve(symbol, str::to_string)
    }
}

fn ty_from_summary(summary: &TypeRefSummary) -> Ty {
    if summary.pointer {
        return Ty::Ptr {
            inner: Box::new(ty_from_name(&summary.name)),
            mutable: true,
        };
    }
    if summary.optional || summary.array {
        return Ty::Error;
    }
    ty_from_name(&summary.name)
}

fn ty_from_name(name: &str) -> Ty {
    match name.trim() {
        "void" => Ty::Void,
        "bool" => Ty::Bool,
        "i8" => Ty::I8,
        "i16" => Ty::I16,
        "i32" => Ty::I32,
        "i64" => Ty::I64,
        "u8" => Ty::U8,
        "u16" => Ty::U16,
        "u32" => Ty::U32,
        "u64" => Ty::U64,
        "isize" => Ty::Isize,
        "usize" => Ty::Usize,
        "f32" => Ty::F32,
        "f64" => Ty::F64,
        _ => Ty::Error,
    }
}

fn kir_scalar_type_of(builder: &mut KirBuilder, ty: &Ty) -> KirTypeId {
    let ty = match ty {
        Ty::Void => KirType::Void,
        Ty::Bool => KirType::Bool,
        Ty::I8 => KirType::I8,
        Ty::I16 => KirType::I16,
        Ty::I32 => KirType::I32,
        Ty::I64 => KirType::I64,
        Ty::U8 => KirType::U8,
        Ty::U16 => KirType::U16,
        Ty::U32 => KirType::U32,
        Ty::U64 => KirType::U64,
        Ty::Isize => KirType::Isize,
        Ty::Usize => KirType::Usize,
        Ty::F32 => KirType::F32,
        Ty::F64 => KirType::F64,
        Ty::Ptr { .. } | Ty::Aggregate(_) | Ty::Enum(_) | Ty::Error => KirType::I32,
        Ty::Never => KirType::Void,
    };
    builder.ty(ty)
}

fn kir_value_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    if let Ty::Aggregate(id) = ty {
        let struct_ty = kir_struct_type_of(builder, *id, types, interner);
        return builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        });
    }
    if let Ty::Ptr { inner, mutable } = ty {
        let pointee = kir_value_type_of(builder, inner, types, interner);
        return builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        });
    }
    kir_scalar_type_of(builder, ty)
}

fn kir_param_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    mode: ParamMode,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    let value = kir_value_type_of(builder, ty, types, interner);
    if matches!(mode, ParamMode::Inout | ParamMode::Out)
        && !matches!(ty, Ty::Aggregate(_) | Ty::Ptr { .. })
    {
        builder.ty(KirType::Ptr {
            pointee: value,
            mutable: true,
        })
    } else {
        value
    }
}

fn kir_field_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    if let Ty::Aggregate(id) = ty {
        kir_struct_type_of(builder, *id, types, interner)
    } else if let Ty::Ptr { inner, mutable } = ty {
        let pointee = kir_value_type_of(builder, inner, types, interner);
        builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        })
    } else {
        kir_scalar_type_of(builder, ty)
    }
}

fn kir_struct_type_of(
    builder: &mut KirBuilder,
    id: kor_sema::layout::TypeId,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    let Some(info) = types.get(id) else {
        return builder.ty_i32();
    };
    let fields = info
        .fields
        .iter()
        .map(|(_, ty)| kir_field_type_of(builder, ty, types, interner))
        .collect::<Vec<_>>();
    let name = interner.resolve(info.name, str::to_string);
    builder.ty(KirType::Struct {
        name,
        fields,
        size: info.layout.size,
        align: info.layout.align,
        offsets: info.layout.field_offsets.clone(),
    })
}

fn build_error(error: kor_kir::BuildError) -> LowerError {
    LowerError::new(format!("KIR builder error: {error:?}"))
}
