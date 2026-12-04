//! LIFO `defer` / `errdefer` / `okdefer` unwinding and cleanup emission.

use kor_hir::DeferKind;

use crate::lower::expr::lower_expr;
use crate::lower::{DeferHook, LowerError, Lowerer};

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
