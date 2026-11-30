//! Q5: lower checked HIR into a linear-state RVSDG Omega.

use std::collections::BTreeMap;
use std::fmt;

use kor_base::{Interner, SymId};
use kor_hir::{
    BinaryOp, HirBlock, HirExprId, HirExprKind, HirFunc, HirStmtKind, TypeRefSummary, UnaryOp,
};
use kor_kir::{
    CallingConv, KirBuilder, KirOp, KirRegionId, KirType, KirTypeId, KirValId, Omega, verify_module,
};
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
    ret: Ty,
}

#[derive(Debug, Clone)]
struct LocalSlot {
    ptr: KirValId,
    ty: Ty,
    ptr_ty: KirTypeId,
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
        let mut param_types = function
            .signature
            .params
            .iter()
            .map(|ty| kir_type_of(&mut builder, ty))
            .collect::<Vec<_>>();
        let ret_ty = kir_type_of(&mut builder, &function.signature.ret);
        let signature = builder.ty_fn_sig(
            {
                let mut types = std::mem::take(&mut param_types);
                types.push(state_ty);
                types
            },
            vec![ret_ty, state_ty],
        );
        let name = interner.resolve(function.name, str::to_string);
        let lambda = builder.reserve_lambda(name, signature, CallingConv::Kor);
        plans.insert(
            function.name,
            FuncPlan {
                lambda,
                params: function.signature.params.clone(),
                ret: function.signature.ret.clone(),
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
        for ty in &plan.params {
            let ty_id = self.kir_type(ty)?;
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
        self.void_value = Some(self.builder.alloc_value(self.void_ty));

        for (index, param) in function.params.iter().enumerate() {
            let ty = plan
                .params
                .get(index)
                .cloned()
                .ok_or_else(|| LowerError::new("parameter/type arity mismatch"))?;
            let slot = self.alloc_slot(&ty)?;
            self.store(slot.ptr, root_values[index])?;
            self.env.insert(param.name, slot);
        }

        let (value, state) = self.lower_block(&function.body)?;
        let result_value = if plan.ret == Ty::Void {
            self.void()?
        } else {
            value
        };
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
                    let slot = self.alloc_slot(&binding_ty)?;
                    self.store(slot.ptr, value)?;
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
            }
        }
        Ok((last, self.state_value()?))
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
                self.load(slot.ptr, slot.ty)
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
            HirExprKind::StringLit(_) | HirExprKind::Null => Err(LowerError::new(
                "string and null values are not lowered by Tier-1",
            )),
            HirExprKind::Missing => self.void(),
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
            let Some(lhs_node) = self.hir.exprs.get(lhs).cloned() else {
                return Err(LowerError::new("assignment target is missing"));
            };
            let HirExprKind::LocalRef(name) = lhs_node.kind else {
                return Err(LowerError::new("assignment target is not a local"));
            };
            let slot = self
                .env
                .get(&name)
                .cloned()
                .ok_or_else(|| LowerError::new("assignment target is unbound"))?;
            let rhs_value = self.lower_expr(rhs)?;
            let value = match op {
                BinaryOp::Assign => rhs_value,
                BinaryOp::AddAssign => {
                    let old = self.load(slot.ptr, slot.ty.clone())?;
                    self.emit_binary_value(KirOp::AddExact(old, rhs_value), &slot.ty)?
                }
                BinaryOp::SubAssign => {
                    let old = self.load(slot.ptr, slot.ty.clone())?;
                    self.emit_binary_value(KirOp::SubExact(old, rhs_value), &slot.ty)?
                }
                BinaryOp::MulAssign => {
                    let old = self.load(slot.ptr, slot.ty.clone())?;
                    self.emit_binary_value(KirOp::MulExact(old, rhs_value), &slot.ty)?
                }
                BinaryOp::DivAssign => {
                    return Err(LowerError::new("division assignment is not lowered"));
                }
                _ => {
                    return Err(LowerError::new("unknown assignment operator"));
                }
            };
            self.store(slot.ptr, value)?;
            return self.void();
        }
        let lhs_value = self.lower_expr(lhs)?;
        let rhs_value = self.lower_expr(rhs)?;
        let op = match op {
            BinaryOp::Add => KirOp::AddExact(lhs_value, rhs_value),
            BinaryOp::Sub => KirOp::SubExact(lhs_value, rhs_value),
            BinaryOp::Mul => KirOp::MulExact(lhs_value, rhs_value),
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
            BinaryOp::Div | BinaryOp::Rem | BinaryOp::And | BinaryOp::Or | BinaryOp::Other => {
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
        let plan = self
            .plans
            .get(&callee)
            .cloned()
            .ok_or_else(|| LowerError::new("call target has no KIR lambda"))?;
        let mut values = Vec::with_capacity(args.len() + 1);
        for arg in args {
            values.push(self.lower_expr(*arg)?);
        }
        values.push(self.state_value()?);
        let ret_ty = self.kir_type(&plan.ret)?;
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
        let slot = match self.env.values().next().cloned() {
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
            Ty::Ptr { inner, mutable } => {
                let pointee = self.kir_type(inner)?;
                KirType::Ptr {
                    pointee,
                    mutable: *mutable,
                }
            }
            Ty::Error => KirType::I32,
        };
        Ok(self.builder.ty(ty))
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

fn kir_type_of(builder: &mut KirBuilder, ty: &Ty) -> KirTypeId {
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
        Ty::Ptr { inner, mutable } => {
            let pointee = kir_type_of(builder, inner);
            KirType::Ptr {
                pointee,
                mutable: *mutable,
            }
        }
        Ty::Error => KirType::I32,
    };
    builder.ty(ty)
}

fn build_error(error: kor_kir::BuildError) -> LowerError {
    LowerError::new(format!("KIR builder error: {error:?}"))
}
