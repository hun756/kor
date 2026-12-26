//! Control-flow-aware statement lowering: the scope walker and its tail.

mod defer;
mod errors;

use kor_base::SymId;
use kor_hir::{HirBlock, HirExprId, HirExprKind, HirStmtKind, TypeRefSummary};
use kor_kir::{KirOp, KirValId};

pub(super) use self::defer::{emit_hooks_range, run_defer_scope, run_exit_hooks};
pub(super) use self::errors::{
    GuardConst, finish_return_value, lower_guard_block, lower_guard_const_bind_here,
    lower_guard_const_block, lower_nested_throw, lower_throw_expr, result_info,
};
use self::errors::{
    finish_ok, lower_catch_flow, lower_catch_return, lower_guard, lower_guard_condition,
    lower_guard_const_flow, lower_if_return_flow, lower_throw, lower_try_flow, lower_try_return,
    negated_condition,
};
use super::expr::lower_expr;
use super::memory::{alloc_slot, store, void};
use super::mono::MonoTy;
use super::types::build_error;
use super::{DeferHook, LowerError, Lowerer};

pub(super) fn lower_scope(
    lowerer: &mut Lowerer<'_>,
    stmts: &[kor_hir::HirStmtId],
    start: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let Some(stmt_id) = stmts.get(start).copied() else {
        return lower_scope_tail(lowerer, base);
    };
    let Some(stmt) = lowerer.hir.stmts.get(stmt_id).cloned() else {
        return lower_scope(lowerer, stmts, start + 1, base);
    };
    let next = start + 1;
    match stmt.kind {
        HirStmtKind::Binding { name, init, ty, .. } => {
            scope_binding(lowerer, name, init, ty, stmts, next, base)
        }
        HirStmtKind::Hold {
            bindings, value, ..
        } => {
            if bindings.len() != 1 {
                return Err(LowerError::new(
                    "tuple hold bindings are not supported by the Stage-0 runtime",
                ));
            }
            scope_binding(lowerer, bindings[0].name, value, None, stmts, next, base)
        }
        HirStmtKind::Release { .. } => lower_scope(lowerer, stmts, next, base),
        HirStmtKind::Return { value } => scope_return(lowerer, value, stmts, next, base),
        HirStmtKind::Guard {
            cond, else_block, ..
        } => lower_guard(lowerer, cond, &else_block, stmts, next, base),
        HirStmtKind::GuardConst {
            name,
            value,
            else_block,
            ..
        } => lower_guard_const_flow(
            lowerer,
            &GuardConst {
                name,
                value,
                else_block: &else_block,
                stmts,
                next,
                base,
            },
        ),
        HirStmtKind::Break { .. } => {
            lower_break(lowerer)?;
            lower_scope(lowerer, stmts, next, base)
        }
        HirStmtKind::Continue { .. } => {
            lower_continue(lowerer)?;
            lower_scope(lowerer, stmts, next, base)
        }
        HirStmtKind::Defer { kind, body, .. } => {
            lowerer.defers.push(DeferHook { kind, body });
            lower_scope(lowerer, stmts, next, base)
        }
        HirStmtKind::MetaConst { .. } => lower_scope(lowerer, stmts, next, base),
        HirStmtKind::Expr { expr } => scope_expr_stmt(lowerer, expr, stmts, next, base),
    }
}

/// Runs out the statement window: unwind the defers this scope introduced and
/// wrap the value the function is expected to yield.
fn lower_scope_tail(lowerer: &mut Lowerer<'_>, base: usize) -> Result<KirValId, LowerError> {
    run_defer_scope(lowerer, base)?;
    if lowerer.function_ret != MonoTy::Void
        && (lowerer.fallible.is_some_and(|info| !info.ok_is_void)
            || (lowerer.early_return.is_some() && lowerer.function_sret.is_none()))
    {
        // The tail is only reached after an early return; still produce a
        // correctly typed placeholder so the enclosing Gamma / ResultOk verifies.
        let fallback = default_return_value(lowerer)?;
        return finish_return_value(lowerer, fallback);
    }
    finish_ok(lowerer, None)
}

/// A `let` statement: aggregate-option slots, flow-aware `try`/`catch`
/// bindings and plain value bindings each take their own path.
fn scope_binding(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    init: HirExprId,
    ty: Option<TypeRefSummary>,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let binding_ty = ty
        .as_ref()
        .map(|summary| {
            let local = super::types::binding_ty_from_summary(
                summary,
                &lowerer.typed.units,
                lowerer.typed,
                lowerer.interner,
            );
            lowerer.mono_ty_of(&local)
        })
        .unwrap_or_else(|| lowerer.expr_ty(init));
    if let Some(inner) = super::expr::option_agg_inner(lowerer.arena, &binding_ty) {
        let slot = super::expr::alloc_option_agg_slot(lowerer, &inner)?;
        let option = slot
            .option
            .clone()
            .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
        super::expr::lower_option_agg_into(lowerer, option.val_ptr, init)?;
        lowerer.env.insert(name, slot);
        return lower_scope(lowerer, stmts, next, base);
    }
    match lowerer.hir.exprs.get(init).map(|expr| expr.kind.clone()) {
        Some(HirExprKind::Try(inner)) => {
            lower_try_flow(lowerer, Some((name, binding_ty)), inner, stmts, next, base)
        }
        Some(HirExprKind::Catch {
            expr: inner,
            fallback,
        }) => lower_catch_flow(
            lowerer,
            Some((name, binding_ty)),
            inner,
            fallback,
            stmts,
            next,
            base,
        ),
        _ => {
            let value = lower_expr(lowerer, init)?;
            bind_value(lowerer, name, binding_ty, value)?;
            if lowerer.early_return.is_some()
                && next < stmts.len()
                && super::control::expr_needs_early_return(lowerer, init, false)
            {
                return scope_mixed_switch_gate(lowerer, init, stmts, next, base);
            }
            lower_scope(lowerer, stmts, next, base)
        }
    }
}

/// A `return` statement: early-return recording wins over the value paths,
/// then the operand decides whether it diverges through try/catch/throw.
fn scope_return(
    lowerer: &mut Lowerer<'_>,
    value: Option<HirExprId>,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    // An option-of-aggregate result is written through the `%sret` destination
    // by the option-lowering path, which is the only one that knows how to pack
    // the flag and the payload. Recording it in a plain early-return slot would
    // hand `copy_aggregate` an `Option<Aggregate>` it cannot lay out, so the
    // destination path keeps priority over the slot machinery.
    if let Some(value) = value
        && lowerer.function_sret_option
    {
        return scope_return_expr(lowerer, value);
    }
    if let Some(value) = value
        && lowerer.early_return.is_some()
        && super::control::early_return_active(lowerer)
    {
        super::control::lower_early_return(lowerer, value)?;
        return lower_scope(lowerer, stmts, next, base);
    }
    if lowerer.early_return.is_some() && lowerer.loop_stack.is_empty() {
        return super::control::lower_guarded_return(lowerer, value);
    }
    match value {
        Some(value) => scope_return_expr(lowerer, value),
        None => {
            run_exit_hooks(lowerer, false)?;
            finish_ok(lowerer, None)
        }
    }
}

fn scope_return_expr(lowerer: &mut Lowerer<'_>, value: HirExprId) -> Result<KirValId, LowerError> {
    if lowerer.function_sret_option {
        let sret = lowerer
            .function_sret
            .ok_or_else(|| LowerError::new("option sret is missing"))?;
        let flag = super::expr::lower_option_agg_into(lowerer, sret, value)?;
        run_exit_hooks(lowerer, false)?;
        return Ok(flag);
    }
    match lowerer.hir.exprs.get(value).map(|expr| expr.kind.clone()) {
        Some(HirExprKind::Switch { scrutinee, arms })
            if lowerer.fallible.is_some()
                && arms
                    .iter()
                    .any(|arm| lowerer.expr_ty(arm.body) == MonoTy::Never) =>
        {
            super::expr::lower_switch_return(lowerer, scrutinee, &arms)
        }
        Some(HirExprKind::Try(inner)) => lower_try_return(lowerer, inner),
        Some(HirExprKind::Catch {
            expr: inner,
            fallback,
        }) => lower_catch_return(lowerer, inner, fallback),
        Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
        _ => {
            let value = prelower_return_operand(lowerer, value)?;
            run_exit_hooks(lowerer, false)?;
            finish_return_value(lowerer, value)
        }
    }
}

/// An expression statement, routed to the flow-aware lowering for the
/// constructs that can diverge or propagate a result.
fn scope_expr_stmt(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    match lowerer.hir.exprs.get(expr).map(|expr| expr.kind.clone()) {
        Some(HirExprKind::Try(inner)) => lower_try_flow(lowerer, None, inner, stmts, next, base),
        Some(HirExprKind::Catch {
            expr: inner,
            fallback,
        }) => lower_catch_flow(lowerer, None, inner, fallback, stmts, next, base),
        Some(HirExprKind::Throw(inner)) => lower_throw(lowerer, inner),
        Some(HirExprKind::If {
            cond,
            then_block,
            else_branch: None,
        }) if next < stmts.len()
            && lowerer.loop_stack.is_empty()
            && block_returns(lowerer, &then_block) =>
        {
            lower_if_return_flow(lowerer, cond, &then_block, stmts, next, base)
        }
        Some(HirExprKind::IfConst {
            name,
            value,
            then_block,
            else_branch: None,
        }) if next < stmts.len()
            && lowerer.loop_stack.is_empty()
            && block_returns(lowerer, &then_block) =>
        {
            let condition = super::expr::bind_if_const_payload(lowerer, name, value)?;
            let negated = negated_condition(lowerer, condition)?;
            lower_guard_condition(lowerer, negated, &then_block, stmts, next, base, None)
        }
        Some(HirExprKind::Switch { scrutinee, arms })
            if lowerer.loop_stack.is_empty()
                && arms.iter().all(|arm| arm_returns(lowerer, arm.body)) =>
        {
            super::expr::lower_switch_return(lowerer, scrutinee, &arms)
        }
        _ => scope_expr_value(lowerer, expr, stmts, next, base),
    }
}

/// Plain expression statement: finish the scope when it is the tail, gate the
/// rest when it mixes returning and non-returning switch arms, else continue.
fn scope_expr_value(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let value = lower_expr(lowerer, expr)?;
    if next == stmts.len() {
        return scope_finish_value(lowerer, value);
    }
    let is_loop = matches!(
        lowerer.hir.exprs.get(expr).map(|node| &node.kind),
        Some(HirExprKind::While { .. } | HirExprKind::For { .. } | HirExprKind::Loop { .. })
    );
    if lowerer.early_return.is_some()
        && next < stmts.len()
        && (is_loop || super::control::expr_needs_early_return(lowerer, expr, false))
    {
        return scope_mixed_switch_gate(lowerer, expr, stmts, next, base);
    }
    lower_scope(lowerer, stmts, next, base)
}

fn scope_finish_value(lowerer: &mut Lowerer<'_>, value: KirValId) -> Result<KirValId, LowerError> {
    run_exit_hooks(lowerer, false)?;
    // A DPS operator delivers its result through `dst` (the `%sret` pointer);
    // a void tail must not be replaced with a default aggregate and copied back.
    if lowerer.function_dps {
        return void(lowerer);
    }
    let value_is_void = lowerer
        .builder
        .value_type(value)
        .and_then(|ty| lowerer.builder.type_at(ty))
        .is_some_and(|ty| matches!(ty, kor_kir::KirType::Void));
    if value_is_void && lowerer.function_ret != MonoTy::Void {
        // Unreachable tail after a fully-returning construct:
        // still produce a correctly typed placeholder value.
        let fallback = default_return_value(lowerer)?;
        finish_return_value(lowerer, fallback)
    } else {
        finish_return_value(lowerer, value)
    }
}

fn scope_mixed_switch_gate(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    stmts: &[kor_hir::HirStmtId],
    next: usize,
    base: usize,
) -> Result<KirValId, LowerError> {
    let run = super::control::run_condition(lowerer)?;
    let empty = HirBlock {
        span: lowerer
            .hir
            .exprs
            .get(expr)
            .map(|node| node.span)
            .unwrap_or(kor_base::TextSpan { start: 0, end: 0 }),
        stmts: Vec::new(),
    };
    lower_guard_condition(lowerer, run, &empty, stmts, next, base, None)
}

pub(super) fn default_return_value(lowerer: &mut Lowerer<'_>) -> Result<KirValId, LowerError> {
    default_value_of(lowerer, &lowerer.function_ret.clone())
}

/// A zero-shaped value of `ty`, for the paths that structurally cannot produce
/// one: an unreachable tail, or a branch arm that left through an early return
/// while its Gamma still expects a value of the arm type.
pub(in crate::lower) fn default_value_of(
    lowerer: &mut Lowerer<'_>,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let ret = ty.clone();
    match &ret {
        MonoTy::Void => void(lowerer),
        MonoTy::Bool => lowerer.builder.emit_const_bool(false).map_err(build_error),
        MonoTy::I8
        | MonoTy::I16
        | MonoTy::I32
        | MonoTy::I64
        | MonoTy::U8
        | MonoTy::U16
        | MonoTy::U32
        | MonoTy::U64
        | MonoTy::Isize
        | MonoTy::Usize => {
            let ty = super::expr::mono_kir(lowerer, &ret)?;
            lowerer.builder.emit_const_int(ty, 0).map_err(build_error)
        }
        MonoTy::Option(_) => {
            let opt_ty = super::expr::mono_kir(lowerer, &ret)?;
            Ok(lowerer
                .builder
                .emit_op(KirOp::OptionNone { opt_ty }, vec![opt_ty])
                .map_err(build_error)?[0])
        }
        MonoTy::Ptr { .. } => {
            let ptr_ty = super::expr::mono_kir(lowerer, &ret)?;
            Ok(lowerer
                .builder
                .emit_op(KirOp::PtrNull { ptr_ty }, vec![ptr_ty])
                .map_err(build_error)?[0])
        }
        MonoTy::F32 => {
            let f32_ty = lowerer.builder.ty(kor_kir::KirType::F32);
            lowerer
                .builder
                .emit_const_float(f32_ty, 0)
                .map_err(build_error)
        }
        MonoTy::F64 => {
            let f64_ty = lowerer.builder.ty(kor_kir::KirType::F64);
            lowerer
                .builder
                .emit_const_float(f64_ty, 0)
                .map_err(build_error)
        }
        MonoTy::Enum(_) if !super::types::monoty_is_aggregate_like(lowerer.arena, &ret) => {
            let ty = super::expr::mono_kir(lowerer, &ret)?;
            lowerer.builder.emit_const_int(ty, 0).map_err(build_error)
        }
        MonoTy::Slice { elem, mutable } => {
            let elem_kir = super::types::kir_field_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                elem,
            )?;
            let ptr_ty = lowerer.builder.ty(kor_kir::KirType::Ptr {
                pointee: elem_kir,
                mutable: *mutable,
            });
            let null_ptr = lowerer
                .builder
                .emit_op(KirOp::PtrNull { ptr_ty }, vec![ptr_ty])
                .map_err(build_error)?[0];
            let usize_ty = lowerer.builder.ty(kor_kir::KirType::Usize);
            let zero_len = lowerer
                .builder
                .emit_const_int(usize_ty, 0)
                .map_err(build_error)?;
            let slice_ty = super::expr::mono_kir(lowerer, &ret)?;
            Ok(lowerer
                .builder
                .emit_op(
                    KirOp::SliceMake {
                        ptr: null_ptr,
                        len: zero_len,
                        slice_ty,
                    },
                    vec![slice_ty],
                )
                .map_err(build_error)?[0])
        }
        _ if super::types::monoty_is_aggregate_like(lowerer.arena, &ret) => {
            let struct_ty = super::types::kir_inline_aggregate_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &ret,
            )?;
            let ptr_ty = lowerer.builder.ty(kor_kir::KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            });
            Ok(lowerer
                .builder
                .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![ptr_ty])
                .map_err(build_error)?[0])
        }
        _ => void(lowerer),
    }
}

fn prelower_return_operand(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let sret = lowerer.function_sret;
    let is_struct_lit = matches!(
        lowerer.hir.exprs.get(expr).map(|node| &node.kind),
        Some(HirExprKind::StructLit { .. })
    );
    if let (Some(sret), true) = (sret, is_struct_lit) {
        super::expr::lower_struct_into_sret(lowerer, sret, expr)?;
        return Ok(sret);
    }
    lower_expr(lowerer, expr)
}

pub(super) fn bind_value(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    ty: MonoTy,
    value: KirValId,
) -> Result<(), LowerError> {
    let slot = if super::types::monoty_is_aggregate_like(lowerer.arena, &ty)
        || matches!(ty, MonoTy::Array { .. })
    {
        super::memory::bind_aggregate_slot(lowerer, ty, value)?
    } else {
        let slot = alloc_slot(lowerer, &ty)?;
        super::memory::store_slot(lowerer, &slot, value)?;
        slot
    };
    lowerer.env.insert(name, slot);
    Ok(())
}

pub(super) fn lower_break(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    let context = lowerer
        .loop_stack
        .last()
        .cloned()
        .ok_or_else(|| LowerError::new("break outside a lowered loop"))?;
    let flag = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, context.break_slot.ptr, flag)
}

pub(super) fn lower_continue(lowerer: &mut Lowerer<'_>) -> Result<(), LowerError> {
    let context = lowerer
        .loop_stack
        .last()
        .cloned()
        .ok_or_else(|| LowerError::new("continue outside a lowered loop"))?;
    let flag = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    store(lowerer, context.continue_slot.ptr, flag)
}

pub(super) fn block_returns(lowerer: &Lowerer<'_>, block: &HirBlock) -> bool {
    let Some(stmt) = block
        .stmts
        .last()
        .and_then(|stmt| lowerer.hir.stmts.get(*stmt))
    else {
        return false;
    };
    match &stmt.kind {
        HirStmtKind::Return { .. } => true,
        HirStmtKind::Expr { expr } => expr_returns(lowerer, *expr),
        _ => false,
    }
}

pub(super) fn expr_returns(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::Throw(_)) => true,
        Some(HirExprKind::Block(block) | HirExprKind::RawBlock(block)) => {
            block_returns(lowerer, block)
        }
        Some(HirExprKind::If {
            then_block,
            else_branch,
            ..
        }) => {
            if !block_returns(lowerer, then_block) {
                return false;
            }
            match else_branch {
                Some(kor_hir::HirElse::Block(block)) => block_returns(lowerer, block),
                Some(kor_hir::HirElse::If(inner)) => expr_returns(lowerer, *inner),
                None => false,
            }
        }
        Some(HirExprKind::Switch { arms, .. }) => {
            arms.iter().all(|arm| arm_returns(lowerer, arm.body))
        }
        _ => false,
    }
}

pub(super) fn arm_returns(lowerer: &Lowerer<'_>, body: HirExprId) -> bool {
    expr_returns(lowerer, body)
}
