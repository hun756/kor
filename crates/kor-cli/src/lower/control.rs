//! Gamma and Theta lowering for `if` and `while`, plus branch save/restore.

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId};
use kor_kir::{KirRegionId, KirValId};
use kor_sema::Ty;

use super::expr::lower_expr;
use super::memory::{alloc_slot, load, state_value, store, void};
use super::types::{build_error, kir_type};
use super::{BranchStart, LocalSlot, LowerError, Lowerer};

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
    let (then_region, then_ops) =
        lower_if_branch(lowerer, Some(then_block), &slots, &value_ty, None)?;
    let (else_region, _) = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            lower_if_branch(lowerer, Some(block), &slots, &value_ty, Some(then_ops))?
        }
        Some(kor_hir::HirElse::If(if_expr)) => {
            lower_else_if_branch(lowerer, *if_expr, &slots, Some(then_ops))?
        }
        None => lower_if_branch(lowerer, None, &slots, &value_ty, Some(then_ops))?,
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
    _value_ty: &Ty,
    target_linear_ops: Option<usize>,
) -> Result<(KirRegionId, usize), LowerError> {
    let saved_ops = lowerer.linear_ops;
    lowerer.linear_ops = 0;
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = if let Some(block) = block {
        let (value, _) = lowerer.lower_block(block)?;
        value
    } else {
        void(lowerer)?
    };
    let branch_ops = lowerer.linear_ops;
    if let Some(target) = target_linear_ops {
        fill_linear_ops(lowerer, target.saturating_sub(branch_ops))?;
    }
    let actual_ops = lowerer.linear_ops;
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.linear_ops = saved_ops;
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok((region, actual_ops))
}

fn lower_else_if_branch(
    lowerer: &mut Lowerer<'_>,
    if_expr: HirExprId,
    slots: &[(SymId, LocalSlot)],
    target_linear_ops: Option<usize>,
) -> Result<(KirRegionId, usize), LowerError> {
    let saved_ops = lowerer.linear_ops;
    lowerer.linear_ops = 0;
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    let value = lower_expr(lowerer, if_expr)?;
    let branch_ops = lowerer.linear_ops;
    if let Some(target) = target_linear_ops {
        fill_linear_ops(lowerer, target.saturating_sub(branch_ops))?;
    }
    let actual_ops = lowerer.linear_ops;
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.linear_ops = saved_ops;
    lowerer
        .builder
        .finish_region(region, vec![value, state])
        .map_err(build_error)?;
    let _ = params;
    Ok((region, actual_ops))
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
    let (then_region, then_ops) =
        lower_while_branch(lowerer, Some(body), &slots, branch_state, None)?;
    let (else_region, _) = lower_while_branch(lowerer, None, &slots, branch_state, Some(then_ops))?;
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
    target_linear_ops: Option<usize>,
) -> Result<(KirRegionId, usize), LowerError> {
    let saved_ops = lowerer.linear_ops;
    lowerer.linear_ops = 0;
    let (region, params, saved) = begin_branch(lowerer, slots)?;
    if let Some(block) = block {
        let _ = lowerer.lower_block(block)?;
    }
    let branch_ops = lowerer.linear_ops;
    if let Some(target) = target_linear_ops {
        fill_linear_ops(lowerer, target.saturating_sub(branch_ops))?;
    }
    let actual_ops = lowerer.linear_ops;
    let state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.linear_ops = saved_ops;
    let mut results = vec![state];
    results.extend(params.iter().skip(1).copied());
    lowerer
        .builder
        .finish_region(region, results)
        .map_err(build_error)?;
    Ok((region, actual_ops))
}

fn fill_linear_ops(lowerer: &mut Lowerer<'_>, count: usize) -> Result<(), LowerError> {
    if count == 0 {
        return Ok(());
    }
    let slot = match lowerer.env.values().find(|slot| !slot.aggregate).cloned() {
        Some(slot) => slot,
        None => alloc_slot(lowerer, &Ty::I32)?,
    };
    for _ in 0..count {
        let value = load(lowerer, slot.ptr, slot.ty.clone())?;
        store(lowerer, slot.ptr, value)?;
    }
    Ok(())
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

pub(super) fn emit_gamma_flow(
    lowerer: &mut Lowerer<'_>,
    condition: KirValId,
    branch_state: KirValId,
    slots: &[(SymId, LocalSlot)],
    branches: Vec<KirRegionId>,
) -> Result<KirValId, LowerError> {
    let mut inputs = vec![branch_state];
    inputs.extend(slots.iter().map(|(_, slot)| slot.ptr));
    let results = lowerer
        .builder
        .emit_gamma(
            condition,
            inputs,
            branches,
            vec![lowerer.function_result_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("flow gamma produced no value"))
}
