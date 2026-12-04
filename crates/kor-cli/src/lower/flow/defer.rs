//! LIFO `defer` / `errdefer` / `okdefer` unwinding and cleanup emission.

use kor_hir::DeferKind;

use crate::lower::control::{
    and_not, begin_branch, capture_slots, emit_gamma_typed, restore_branch,
};
use crate::lower::expr::lower_expr;
use crate::lower::memory::{load_slot, state_value, void};
use crate::lower::types::build_error;
use crate::lower::{DeferHook, LowerError, Lowerer};
use kor_kir::KirValId;

/// Runs the hooks registered from `skip` upwards, leaving the hook list intact.
/// Used by loop bodies, which re-run their defers on every iteration.
pub(in crate::lower) fn emit_hooks_range(
    lowerer: &mut Lowerer<'_>,
    skip: usize,
    failure: bool,
) -> Result<(), LowerError> {
    let hooks = lowerer
        .defers
        .iter()
        .skip(skip)
        .cloned()
        .collect::<Vec<_>>();
    emit_hook_batch(lowerer, hooks, failure)
}

/// Runs and pops the hooks registered from `skip` upwards.
pub(super) fn run_hooks(
    lowerer: &mut Lowerer<'_>,
    skip: usize,
    failure: bool,
) -> Result<(), LowerError> {
    let hooks = lowerer.defers.split_off(skip);
    emit_hook_batch(lowerer, hooks, failure)
}

pub(in crate::lower) fn run_exit_hooks(
    lowerer: &mut Lowerer<'_>,
    failure: bool,
) -> Result<(), LowerError> {
    run_hooks(lowerer, 0, failure)
}

/// True while the current region has not already left the function through an
/// early `return` or a recorded `throw`. Unlike the loop-aware run condition in
/// `control`, this ignores the enclosing loop's break/continue flags: a block
/// that is exiting because of a `break` still owns the defers registered inside
/// it and must run them before its Gamma region closes.
fn block_still_running(lowerer: &mut Lowerer<'_>) -> Result<KirValId, LowerError> {
    let true_value = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    let mut run = true_value;
    if let Some(early) = lowerer.early_return.clone() {
        let returned = load_slot(lowerer, &early.flag)?;
        run = and_not(lowerer, run, returned)?;
    }
    if let Some(exit) = lowerer.result_exit.clone() {
        let errored = load_slot(lowerer, &exit.flag)?;
        run = and_not(lowerer, run, errored)?;
    }
    Ok(run)
}

/// Runs the defers a block registered since `base` and closes that block's
/// scope.
///
/// The hooks are emitted while the caller is still inside the block's own
/// region, so every local the defer body refers to is still bound in the
/// environment. An early `return`/`throw` inside the block already unwound the
/// whole pending list through [`emit_hooks_range`], so the normal-exit pass is
/// guarded and cannot run a hook a second time. Truncating afterwards is what
/// keeps a block-local defer from escaping into an enclosing scope, where its
/// locals would already be out of reach.
pub(in crate::lower) fn run_defer_scope(
    lowerer: &mut Lowerer<'_>,
    base: usize,
) -> Result<(), LowerError> {
    if lowerer.defers.len() <= base {
        lowerer.defers.truncate(base);
        return Ok(());
    }
    if lowerer.early_return.is_some() || lowerer.result_exit.is_some() {
        let run = block_still_running(lowerer)?;
        let branch_state = state_value(lowerer)?;
        let slots = capture_slots(lowerer);
        let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
        emit_hooks_range(lowerer, base, false)?;
        let then_state = state_value(lowerer)?;
        let then_value = void(lowerer)?;
        restore_branch(lowerer, saved);
        lowerer
            .builder
            .finish_region(then_region, vec![then_value, then_state])
            .map_err(build_error)?;
        let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
        let else_state = state_value(lowerer)?;
        let else_value = void(lowerer)?;
        restore_branch(lowerer, saved);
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
    } else {
        emit_hooks_range(lowerer, base, false)?;
    }
    lowerer.defers.truncate(base);
    Ok(())
}

/// Unwinds the batch in LIFO order, keeping only the hooks whose kind matches
/// the outcome the scope is leaving with.
fn emit_hook_batch(
    lowerer: &mut Lowerer<'_>,
    hooks: Vec<DeferHook>,
    failure: bool,
) -> Result<(), LowerError> {
    for hook in hooks.into_iter().rev() {
        let wanted = match hook.kind {
            DeferKind::Defer => true,
            DeferKind::Errdefer => failure,
            DeferKind::Okdefer => !failure,
        };
        if wanted {
            let _ = lower_expr(lowerer, hook.body)?;
        }
    }
    Ok(())
}
