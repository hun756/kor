//! Gamma and Theta lowering for `if` and `while`, plus branch save/restore.

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId};
use kor_kir::{KirOp, KirRegionId, KirTypeId, KirValId};
use kor_sema::Ty;

use super::expr::lower_expr;
use super::memory::{alloc_slot, load_slot, state_value, store, void};
use super::types::{build_error, kir_type};
use super::{BranchStart, LocalSlot, LoopContext, LowerError, Lowerer};

pub(super) fn lower_if(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    cond: HirExprId,
    then_block: &HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
) -> Result<KirValId, LowerError> {
    let condition = lower_expr(lowerer, cond)?;
    let value_ty = lowerer.typed.expr_ty(expr);
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let then_region = lower_if_branch(lowerer, Some(then_block), &slots)?;
    let else_region = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => lower_if_branch(lowerer, Some(block), &slots)?,
        Some(kor_hir::HirElse::If(if_expr)) => lower_else_if_branch(lowerer, *if_expr, &slots)?,
        None => lower_if_branch(lowerer, None, &slots)?,
    };
    let mut inputs = vec![branch_state];
    for (_, slot) in &slots {
        inputs.push(slot.ptr);
    }
    let value_ty_id = kir_type(lowerer, &value_ty)?;
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            vec![then_region, else_region],
            vec![value_ty_id, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("if produced no value"))
}

fn lower_if_branch(
    lowerer: &mut Lowerer<'_>,
    block: Option<&HirBlock>,
    slots: &[(SymId, LocalSlot)],
) -> Result<KirRegionId, LowerError> {
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = if let Some(block) = block {
        let (value, _) = lowerer.lower_block(block)?;
        value
    } else {
        void(lowerer)?
    };
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok(region)
}

fn lower_else_if_branch(
    lowerer: &mut Lowerer<'_>,
    if_expr: HirExprId,
    slots: &[(SymId, LocalSlot)],
) -> Result<KirRegionId, LowerError> {
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = lower_expr(lowerer, if_expr)?;
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok(region)
}

pub(super) fn lower_while(
    lowerer: &mut Lowerer<'_>,
    cond: HirExprId,
    body: &HirBlock,
) -> Result<(), LowerError> {
    let slots = capture_slots(lowerer);
    let base_state = state_value(lowerer)?;
    let mut body_params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in &slots {
        body_params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let body_region = lowerer
        .builder
        .begin_region(body_params.clone())
        .map_err(build_error)?;
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    lowerer.state = Some(body_params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = body_params[index + 1];
        }
    }

    let condition = lower_expr(lowerer, cond)?;
    let branch_state = state_value(lowerer)?;
    let then_region = lower_while_branch(lowerer, Some(body), &slots, branch_state)?;
    let else_region = lower_while_branch(lowerer, None, &slots, branch_state)?;
    let mut inputs = vec![branch_state];
    inputs.extend(body_params.iter().skip(1).copied());
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
    let gamma = lowerer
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
    lowerer
        .builder
        .finish_region(body_region, body_results)
        .map_err(build_error)?;
    lowerer.env = saved_env;
    lowerer.state = saved_state;

    let mut init_args = vec![base_state];
    init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let theta = lowerer
        .builder
        .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
        .map_err(build_error)?;
    lowerer.state = theta.first().copied();
    Ok(())
}

fn lower_while_branch(
    lowerer: &mut Lowerer<'_>,
    block: Option<&HirBlock>,
    slots: &[(SymId, LocalSlot)],
    _base_state: KirValId,
) -> Result<KirRegionId, LowerError> {
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    if let Some(block) = block {
        let _ = lowerer.lower_block(block)?;
    }
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    let mut results = vec![state];
    results.extend(params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(region, results)
        .map_err(build_error)?;
    Ok(region)
}

pub(super) fn begin_branch(
    lowerer: &mut Lowerer<'_>,
    slots: &[(SymId, LocalSlot)],
) -> Result<BranchStart, LowerError> {
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    let mut params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in slots {
        params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let region = lowerer
        .builder
        .begin_region(params.clone())
        .map_err(build_error)?;
    lowerer.state = Some(params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = params[index + 1];
        }
    }
    Ok((region, params, (saved_env, saved_state)))
}

pub(super) fn restore_branch(
    lowerer: &mut Lowerer<'_>,
    saved: (
        std::collections::BTreeMap<SymId, LocalSlot>,
        Option<KirValId>,
    ),
) {
    lowerer.env = saved.0;
    lowerer.state = saved.1;
}

pub(super) fn capture_slots(lowerer: &Lowerer<'_>) -> Vec<(SymId, LocalSlot)> {
    lowerer
        .env
        .iter()
        .map(|(name, slot)| (*name, slot.clone()))
        .collect()
}

pub(super) fn lower_loop(lowerer: &mut Lowerer<'_>, body: &HirBlock) -> Result<(), LowerError> {
    let slots = capture_slots(lowerer);
    let break_slot = alloc_slot(lowerer, &Ty::Bool)?;
    let continue_slot = alloc_slot(lowerer, &Ty::Bool)?;
    let initial = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, initial)?;
    store(lowerer, continue_slot.ptr, initial)?;
    let base_state = state_value(lowerer)?;

    let mut body_params = vec![lowerer.builder.alloc_value(lowerer.state_ty)];
    for (_, slot) in &slots {
        body_params.push(lowerer.builder.alloc_value(slot.ptr_ty));
    }
    let body_region = lowerer
        .builder
        .begin_region(body_params.clone())
        .map_err(build_error)?;
    let saved_env = lowerer.env.clone();
    let saved_state = lowerer.state;
    lowerer.state = Some(body_params[0]);
    for (index, (name, _)) in slots.iter().enumerate() {
        if let Some(slot) = lowerer.env.get_mut(name) {
            slot.ptr = body_params[index + 1];
        }
    }
    lowerer.loop_stack.push(LoopContext {
        break_slot: break_slot.clone(),
        continue_slot: continue_slot.clone(),
    });
    let cleared = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    store(lowerer, break_slot.ptr, cleared)?;
    store(lowerer, continue_slot.ptr, cleared)?;
    lower_loop_body(lowerer, body)?;
    lowerer.loop_stack.pop();

    let broken = load_slot(lowerer, &break_slot)?;
    let false_value = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    let next_condition = lowerer
        .builder
        .emit_op(KirOp::CmpEq(broken, false_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let mut body_results = vec![state_value(lowerer)?];
    body_results.extend(body_params.iter().skip(1).copied());
    body_results.push(next_condition);
    lowerer
        .builder
        .finish_region(body_region, body_results)
        .map_err(build_error)?;
    lowerer.env = saved_env;
    lowerer.state = saved_state;

    let mut init_args = vec![base_state];
    init_args.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let mut result_types = vec![lowerer.state_ty];
    result_types.extend(slots.iter().map(|(_, slot)| slot.ptr_ty));
    let theta = lowerer
        .builder
        .emit_theta(init_args, body_region, 1 + slots.len(), result_types)
        .map_err(build_error)?;
    lowerer.state = theta.first().copied();
    Ok(())
}

fn lower_loop_body(lowerer: &mut Lowerer<'_>, body: &HirBlock) -> Result<(), LowerError> {
    let Some(context) = lowerer.loop_stack.last().cloned() else {
        return Err(LowerError::new("loop body has no loop context"));
    };
    for stmt_id in &body.stmts {
        let guard_const = matches!(
            lowerer.hir.stmts.get(*stmt_id).map(|stmt| &stmt.kind),
            Some(kor_hir::HirStmtKind::GuardConst { .. })
        );
        if guard_const {
            let single = HirBlock {
                span: body.span,
                stmts: vec![*stmt_id],
            };
            let _ = lowerer.lower_block(&single)?;
            continue;
        }
        let broken = load_slot(lowerer, &context.break_slot)?;
        let continued = load_slot(lowerer, &context.continue_slot)?;
        let bool_ty = lowerer.builder.ty_bool();
        let total = lowerer
            .builder
            .emit_op(KirOp::AddWrap(continued, broken), vec![bool_ty])
            .map_err(build_error)?[0];
        let false_value = lowerer
            .builder
            .emit_const_bool(false)
            .map_err(build_error)?;
        let run = lowerer
            .builder
            .emit_op(KirOp::CmpEq(total, false_value), vec![bool_ty])
            .map_err(build_error)?[0];

        let branch_state = state_value(lowerer)?;
        let slots = capture_slots(lowerer);
        let saved_defers = lowerer.defers.clone();

        let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
        let single = HirBlock {
            span: body.span,
            stmts: vec![*stmt_id],
        };
        let (then_value, _) = lowerer.lower_block(&single)?;
        let then_state = state_value(lowerer)?;
        restore_branch(lowerer, saved);
        lowerer.defers = saved_defers.clone();
        lowerer
            .builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;

        let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
        let else_value = void(lowerer)?;
        let else_state = state_value(lowerer)?;
        restore_branch(lowerer, saved);
        lowerer.defers = saved_defers;
        lowerer
            .builder
            .finish_region(else_region, vec![else_value, else_state])
            .map_err(build_error)?;

        emit_gamma_typed(
            lowerer,
            run,
            branch_state,
            &slots,
            vec![then_region, else_region],
            lowerer.void_ty,
        )?;
    }
    Ok(())
}

pub(super) fn emit_gamma_flow(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    branch_state: KirValId,
    slots: &[(SymId, LocalSlot)],
    branches: Vec<KirRegionId>,
) -> Result<KirValId, LowerError> {
    let value_ty = lowerer.function_result_ty;
    emit_gamma_typed(lowerer, condition, branch_state, slots, branches, value_ty)
}

pub(super) fn emit_gamma_typed(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    branch_state: KirValId,
    slots: &[(SymId, LocalSlot)],
    branches: Vec<KirRegionId>,
    value_ty: KirTypeId,
) -> Result<KirValId, LowerError> {
    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            branches,
            vec![value_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("flow gamma produced no value"))
}
