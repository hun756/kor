//! Unary, binary, logical, comparison, checked and float lowering.

use super::aggregate::{lower_field_access, lower_place_ptr};
use super::option::{lower_option_agg_into, option_agg_inner};
use super::{lower_expr, mono_kir};
use crate::lower::control::{begin_branch, capture_slots, emit_gamma_typed, restore_branch};
use crate::lower::memory::{alloc_kir_slot, load, load_slot, state_value, store, store_slot, void};
use crate::lower::mono::MonoTy;
use crate::lower::types::build_error;
use crate::lower::{LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, HirStmtKind};
use kor_kir::{KirOp, KirType, KirValId};

fn float_ty_of(ty: &MonoTy) -> Option<MonoTy> {
    match ty {
        MonoTy::F32 | MonoTy::F64 => Some(ty.clone()),
        _ => None,
    }
}

fn lower_binary_as(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        let lhs_opt = option_agg_inner(lowerer.arena, &lowerer.expr_ty(lhs));
        let rhs_opt = option_agg_inner(lowerer.arena, &lowerer.expr_ty(rhs));
        let target = lhs_opt
            .as_ref()
            .filter(|_| is_null_expr(lowerer, rhs))
            .map(|inner| (lhs, inner))
            .or_else(|| {
                rhs_opt
                    .as_ref()
                    .filter(|_| is_null_expr(lowerer, lhs))
                    .map(|inner| (rhs, inner))
            });
        if let Some((opt_expr, inner)) = target {
            let payload_ty = crate::lower::types::kir_inline_aggregate_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                inner,
            )?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: payload_ty,
                mutable: true,
            });
            let temp = alloc_kir_slot(lowerer, payload_ty, ptr_ty)?;
            let bool_ty = lowerer.builder.ty_bool();
            let flag = lower_option_agg_into(lowerer, temp, opt_expr)?;
            if op == BinaryOp::Ne {
                return Ok(flag);
            }
            let false_value = lowerer
                .builder
                .emit_const_bool(false)
                .map_err(build_error)?;
            return Ok(lowerer
                .builder
                .emit_op(KirOp::CmpEq(flag, false_value), vec![bool_ty])
                .map_err(build_error)?[0]);
        }
    }
    if let Some(float_ty) = float_ty_of(ty) {
        let lhs_value = lower_expr(lowerer, lhs)?;
        let rhs_value = lower_expr(lowerer, rhs)?;
        let float_op = match op {
            BinaryOp::Add => Some(KirOp::FAdd(lhs_value, rhs_value)),
            BinaryOp::Sub => Some(KirOp::FSub(lhs_value, rhs_value)),
            BinaryOp::Mul => Some(KirOp::FMul(lhs_value, rhs_value)),
            BinaryOp::Div => Some(KirOp::FDiv(lhs_value, rhs_value)),
            BinaryOp::Eq => Some(KirOp::FCmpEq(lhs_value, rhs_value)),
            BinaryOp::Ne => Some(KirOp::FCmpNe(lhs_value, rhs_value)),
            BinaryOp::Lt => Some(KirOp::FCmpLt(lhs_value, rhs_value)),
            BinaryOp::Le => Some(KirOp::FCmpLe(lhs_value, rhs_value)),
            BinaryOp::Gt => Some(KirOp::FCmpGt(lhs_value, rhs_value)),
            BinaryOp::Ge => Some(KirOp::FCmpGe(lhs_value, rhs_value)),
            _ => None,
        };
        if let Some(float_op) = float_op {
            return emit_binary_value(lowerer, float_op, &float_ty);
        }
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let rhs_value = lower_expr(lowerer, rhs)?;
    let op = match op {
        BinaryOp::Add => KirOp::AddExact(lhs_value, rhs_value),
        BinaryOp::Sub => KirOp::SubExact(lhs_value, rhs_value),
        BinaryOp::Mul => KirOp::MulExact(lhs_value, rhs_value),
        BinaryOp::Div => KirOp::DivExact(lhs_value, rhs_value),
        BinaryOp::Rem => KirOp::RemExact(lhs_value, rhs_value),
        _ => {
            return Err(LowerError::new(
                "implicit lift does not support this operator",
            ));
        }
    };
    emit_binary_value(lowerer, op, ty)
}

/// Kinds that already lower their own option payload skip the scalar lift path.
pub(crate) fn try_lower_scalar_lift(
    lowerer: &mut Lowerer<'_>,
    node: &kor_hir::HirExpr,
    inner: &MonoTy,
) -> Result<Option<KirValId>, LowerError> {
    match &node.kind {
        HirExprKind::Null
        | HirExprKind::Coalesce { .. }
        | HirExprKind::IfConst { .. }
        | HirExprKind::Switch { .. }
        | HirExprKind::Call { .. }
        | HirExprKind::MethodCall { .. }
        | HirExprKind::Move(_)
        | HirExprKind::Inout(_)
        | HirExprKind::RawBlock(_)
        | HirExprKind::Block(_)
        | HirExprKind::If { .. } => {}
        HirExprKind::Binary {
            op:
                BinaryOp::AddChecked
                | BinaryOp::SubChecked
                | BinaryOp::MulChecked
                | BinaryOp::DivChecked,
            ..
        } => {}
        HirExprKind::Binary { op, lhs, .. }
            if matches!(op, BinaryOp::Add | BinaryOp::Sub)
                && matches!(lowerer.expr_ty(*lhs), MonoTy::Ptr { .. }) => {}
        _ => return lower_lifted_scalar(lowerer, node, inner).map(Some),
    }
    Ok(None)
}

fn lower_lifted_scalar(
    lowerer: &mut Lowerer<'_>,
    node: &kor_hir::HirExpr,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let value = match &node.kind {
        HirExprKind::IntLit(value) => {
            let ty_id = mono_kir(lowerer, inner)?;
            lowerer
                .builder
                .emit_const_int(ty_id, *value)
                .map_err(build_error)?
        }
        HirExprKind::BoolLit(value) => lowerer
            .builder
            .emit_const_bool(*value)
            .map_err(build_error)?,
        HirExprKind::FloatLit(value) => {
            let ty_id = mono_kir(lowerer, inner)?;
            let bits = if matches!(inner, MonoTy::F32) {
                u64::from((*value as f32).to_bits())
            } else {
                value.to_bits()
            };
            lowerer
                .builder
                .emit_op(KirOp::ConstFloat { ty: ty_id, bits }, vec![ty_id])
                .map_err(build_error)?[0]
        }
        HirExprKind::LocalRef(name) => {
            let slot = lowerer
                .env
                .get(name)
                .cloned()
                .ok_or_else(|| LowerError::new("lifted local is unbound"))?;
            if slot.option.is_some() {
                return load_slot(lowerer, &slot);
            }
            if slot.aggregate {
                return Err(LowerError::new(
                    "implicit option lift is not defined for aggregates",
                ));
            }
            load_slot(lowerer, &slot)?
        }
        HirExprKind::FieldAccess { base, field } => lower_field_access(lowerer, *base, *field)?,
        HirExprKind::Binary { op, lhs, rhs } => lower_binary_as(lowerer, *op, *lhs, *rhs, inner)?,
        HirExprKind::Deref(base) => {
            let pointer = lower_expr(lowerer, *base)?;
            super::aggregate::read_pointee(lowerer, pointer, inner)?
        }
        HirExprKind::Index { base, index } => {
            if let MonoTy::Ptr {
                inner: elem,
                mutable,
                ..
            } = lowerer.expr_ty(*base)
            {
                let element = (*elem).clone();
                let base_ptr = lower_expr(lowerer, *base)?;
                let index_value = lower_expr(lowerer, *index)?;
                let elem_kir = crate::lower::types::kir_field_from_mono(
                    &mut lowerer.builder,
                    lowerer.arena,
                    lowerer.mono,
                    &element,
                )?;
                let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                    pointee: elem_kir,
                    mutable,
                });
                let ptr = lowerer
                    .builder
                    .emit_op(
                        KirOp::ElemPtr {
                            base_ptr,
                            index: index_value,
                            elem_stride: crate::lower::types::mono_size_align(
                                lowerer.arena,
                                &element,
                            )
                            .0
                            .max(1),
                        },
                        vec![ptr_ty],
                    )
                    .map_err(build_error)?[0];
                super::aggregate::read_pointee(lowerer, ptr, inner)?
            } else {
                return Err(LowerError::new(
                    "implicit option lift is not lowered for this expression",
                ));
            }
        }
        _ => {
            return Err(LowerError::new(
                "implicit option lift is not lowered for this expression",
            ));
        }
    };
    let opt_ty = mono_kir(lowerer, &MonoTy::Option(Box::new(inner.clone())))?;
    let results = lowerer
        .builder
        .emit_op(KirOp::OptionSome { val: value, opt_ty }, vec![opt_ty])
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("option lift produced no value"))
}

fn is_null_expr(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    matches!(
        lowerer.hir.exprs.get(expr).map(|node| &node.kind),
        Some(HirExprKind::Null)
    )
}

fn option_local_slot(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<crate::lower::LocalSlot> {
    let node = lowerer.hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::LocalRef(name) => lowerer
            .env
            .get(name)
            .filter(|slot| slot.option.is_some())
            .cloned(),
        HirExprKind::Inout(inner) | HirExprKind::Move(inner) => option_local_slot(lowerer, *inner),
        _ => None,
    }
}

fn operator_target(lowerer: &Lowerer<'_>, op: BinaryOp, lhs: HirExprId, rhs: HirExprId) -> Option<SymId> {
    let lhs_mono = lowerer.expr_ty(lhs);
    let rhs_mono = lowerer.expr_ty(rhs);
    let op_key = format!(
        "{}|{:?}|{}",
        mono_type_key(lowerer, &lhs_mono),
        op,
        mono_type_key(lowerer, &rhs_mono)
    );
    lowerer.typed.operator_functions.get(&op_key).copied()
}

/// True when `expr` is a call to a RFC-0016 destination-passing operator.
pub(in crate::lower) fn is_dps_operator_expr(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    let Some(HirExprKind::Binary { op, lhs, rhs }) =
        lowerer.hir.exprs.get(expr).map(|node| &node.kind)
    else {
        return false;
    };
    let Some(name) = operator_target(lowerer, *op, *lhs, *rhs) else {
        return false;
    };
    lowerer
        .typed
        .functions
        .iter()
        .any(|func| func.name == name && func.dps_dest.is_some())
}

fn local_place(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<SymId> {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::LocalRef(name)) => Some(*name),
        Some(HirExprKind::Inout(inner) | HirExprKind::Move(inner)) => local_place(lowerer, *inner),
        _ => None,
    }
}

fn expr_uses_local(lowerer: &Lowerer<'_>, root: HirExprId, target: SymId) -> bool {
    let mut stack = vec![root];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(expr) = stack.pop() {
        if !seen.insert(expr) {
            continue;
        }
        let Some(node) = lowerer.hir.exprs.get(expr) else {
            continue;
        };
        match &node.kind {
            HirExprKind::LocalRef(name) if *name == target => return true,
            HirExprKind::Unary { operand, .. }
            | HirExprKind::Deref(operand)
            | HirExprKind::Move(operand)
            | HirExprKind::Inout(operand)
            | HirExprKind::TupleField { base: operand, .. }
            | HirExprKind::TypeInst { base: operand, .. }
            | HirExprKind::Try(operand)
            | HirExprKind::Throw(operand) => stack.push(*operand),
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Coalesce { lhs, rhs }
            | HirExprKind::Catch {
                expr: lhs,
                fallback: rhs,
            } => {
                stack.push(*lhs);
                stack.push(*rhs);
            }
            HirExprKind::Call { args, .. } | HirExprKind::ArrayLit(args) | HirExprKind::Tuple(args) => {
                stack.extend(args.iter().copied());
            }
            HirExprKind::MethodCall {
                receiver, args, ..
            } => {
                stack.push(*receiver);
                stack.extend(args.iter().copied());
            }
            HirExprKind::Switch { scrutinee, arms } => {
                stack.push(*scrutinee);
                stack.extend(arms.iter().map(|arm| arm.body));
            }
            HirExprKind::IfConst {
                value,
                then_block,
                else_branch,
                ..
            }
            | HirExprKind::If {
                cond: value,
                then_block,
                else_branch,
            } => {
                stack.push(*value);
                stack.extend(then_block.stmts.iter().filter_map(|stmt| {
                    match lowerer.hir.stmts.get(*stmt).map(|s| &s.kind) {
                        Some(HirStmtKind::Expr { expr }) => Some(*expr),
                        _ => None,
                    }
                }));
                if let Some(kor_hir::HirElse::Block(block)) = else_branch {
                    stack.extend(block.stmts.iter().filter_map(|stmt| {
                        match lowerer.hir.stmts.get(*stmt).map(|s| &s.kind) {
                            Some(HirStmtKind::Expr { expr }) => Some(*expr),
                            _ => None,
                        }
                    }));
                }
            }
            HirExprKind::ArrayRepeat { value, count }
            | HirExprKind::Index {
                base: value,
                index: count,
            } => {
                stack.push(*value);
                stack.push(*count);
            }
            HirExprKind::SubSlice {
                base, start, end, ..
            } => {
                stack.push(*base);
                stack.extend(start);
                stack.extend(end);
            }
            HirExprKind::Range {
                start, end, ..
            } => {
                stack.push(*start);
                stack.push(*end);
            }
            HirExprKind::For { iterable, body, .. } => {
                stack.push(*iterable);
                stack.extend(body.stmts.iter().filter_map(|stmt| {
                    match lowerer.hir.stmts.get(*stmt).map(|s| &s.kind) {
                        Some(HirStmtKind::Expr { expr }) => Some(*expr),
                        _ => None,
                    }
                }));
            }
            HirExprKind::StructLit { fields, .. } => {
                stack.extend(fields.iter().map(|(_, value)| *value));
            }
            HirExprKind::FieldAccess { base, .. } => stack.push(*base),
            HirExprKind::Loop { body }
            | HirExprKind::While { body, .. }
            | HirExprKind::Block(body)
            | HirExprKind::RawBlock(body) => {
                stack.extend(body.stmts.iter().filter_map(|stmt| {
                    match lowerer.hir.stmts.get(*stmt).map(|s| &s.kind) {
                        Some(HirStmtKind::Expr { expr }) => Some(*expr),
                        _ => None,
                    }
                }));
            }
            _ => {}
        }
    }
    false
}

/// RFC-0016 §4 case 2: a plain local destination is provably disjoint from
/// the operator's operands, so `&res` can be passed directly.
fn disjoint_local_place(lowerer: &Lowerer<'_>, lhs: HirExprId, rhs: HirExprId) -> bool {
    let Some(target) = local_place(lowerer, lhs) else {
        return false;
    };
    let Some(HirExprKind::Binary { lhs: a, rhs: b, .. }) =
        lowerer.hir.exprs.get(rhs).map(|node| &node.kind)
    else {
        return false;
    };
    !expr_uses_local(lowerer, *a, target) && !expr_uses_local(lowerer, *b, target)
}

pub(super) fn lower_binary(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
    expr: HirExprId,
    dest: Option<KirValId>,
) -> Result<KirValId, LowerError> {
    if let Some(func_name) = operator_target(lowerer, op, lhs, rhs) {
        let op_key = {
            let lhs_mono = lowerer.expr_ty(lhs);
            let rhs_mono = lowerer.expr_ty(rhs);
            format!(
                "{}|{:?}|{}",
                mono_type_key(lowerer, &lhs_mono),
                op,
                mono_type_key(lowerer, &rhs_mono)
            )
        };
        let symmetric = lowerer.typed.symmetric_operators.contains(&op_key);
        let lhs_value = lower_expr(lowerer, lhs)?;
        let rhs_value = lower_expr(lowerer, rhs)?;
        let plan = lowerer
            .plans
            .get(&(None, func_name))
            .cloned()
            .ok_or_else(|| LowerError::new("operator target has no KIR lambda"))?;
        let sret_slot = match dest {
            Some(ptr) => Some(ptr),
            None => super::calls::reserve_sret(lowerer, &plan)?,
        };
        let mut values = Vec::new();
        if let Some(slot) = sret_slot {
            values.push(slot);
        }
        if symmetric {
            values.push(rhs_value);
            values.push(lhs_value);
        } else {
            values.push(lhs_value);
            values.push(rhs_value);
        }
        values.push(state_value(lowerer)?);
        let results = super::calls::emit_call(lowerer, &plan, values)?;
        return super::calls::call_result(&plan, sret_slot, &results);
    }
    if matches!(op, BinaryOp::And | BinaryOp::Or) {
        return lower_logical(lowerer, op, lhs, rhs);
    }
    if is_assign_op(op) {
        return lower_assign(lowerer, op, lhs, rhs);
    }
    if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
        && let Some(value) = lower_null_compare(lowerer, op, lhs, rhs)?
    {
        return Ok(value);
    }
    if matches!(op, BinaryOp::Add | BinaryOp::Sub)
        && matches!(lowerer.expr_ty(lhs), MonoTy::Ptr { .. })
    {
        let value = lower_pointer_arith(lowerer, op, lhs, rhs, expr)?;
        let ty = lowerer.expr_ty(expr);
        if let MonoTy::Option(inner) = &ty {
            return super::wrap_optional_value(lowerer, value, inner);
        }
        return Ok(value);
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let rhs_value = lower_expr(lowerer, rhs)?;
    if let Some(value) = lower_float_op(lowerer, expr, op, lhs, lhs_value, rhs_value)? {
        return Ok(value);
    }
    let op = scalar_kir_op(op, lhs_value, rhs_value)?;
    let ty = lowerer.expr_ty(expr);
    emit_binary_value(lowerer, op, &ty)
}

fn lower_pointer_arith(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let MonoTy::Ptr { inner, .. } = lowerer.expr_ty(lhs) else {
        return Err(LowerError::new(
            "pointer arithmetic requires a pointer base",
        ));
    };
    let base_ptr = lower_expr(lowerer, lhs)?;
    let index = lower_expr(lowerer, rhs)?;
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let index = if op == BinaryOp::Sub {
        let zero = lowerer
            .builder
            .emit_const_int(usize_ty, 0)
            .map_err(build_error)?;
        lowerer
            .builder
            .emit_op(KirOp::SubWrap(zero, index), vec![usize_ty])
            .map_err(build_error)?[0]
    } else {
        index
    };
    let stride = crate::lower::types::mono_size_align(lowerer.arena, &inner)
        .0
        .max(1);
    let result_ty = match lowerer.expr_ty(expr) {
        MonoTy::Option(inner) => *inner,
        other => other,
    };
    let dst_ty = mono_kir(lowerer, &result_ty)?;
    Ok(lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr,
                index,
                elem_stride: stride,
            },
            vec![dst_ty],
        )
        .map_err(build_error)?[0])
}

fn mono_type_key(lowerer: &Lowerer<'_>, ty: &MonoTy) -> String {
    match ty {
        MonoTy::Aggregate(gid) | MonoTy::GenericApp { base: gid, .. } => lowerer
            .arena
            .type_info(*gid)
            .map(|info| info.name_text.clone())
            .unwrap_or_else(|| format!("{:?}", ty)),
        MonoTy::Enum(gid) => lowerer
            .arena
            .enum_info(*gid)
            .map(|info| info.name_text.clone())
            .unwrap_or_else(|| format!("{:?}", ty)),
        other => format!("{:?}", other),
    }
}

fn is_assign_op(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Assign
            | BinaryOp::AddAssign
            | BinaryOp::SubAssign
            | BinaryOp::MulAssign
            | BinaryOp::DivAssign
            | BinaryOp::BitAndAssign
            | BinaryOp::BitOrAssign
            | BinaryOp::BitXorAssign
            | BinaryOp::ShlAssign
            | BinaryOp::ShrAssign
    )
}

fn lower_assign(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
) -> Result<KirValId, LowerError> {
    if let Some(slot) = option_local_slot(lowerer, lhs) {
        let rhs_value = lower_expr(lowerer, rhs)?;
        store_slot(lowerer, &slot, rhs_value)?;
        return void(lowerer);
    }
    let (ptr, place_ty) = lower_place_ptr(lowerer, lhs)?;
    if op == BinaryOp::Assign
        && crate::lower::types::monoty_is_aggregate_like(lowerer.arena, &place_ty)
        && is_dps_operator_expr(lowerer, rhs)
        && disjoint_local_place(lowerer, lhs, rhs)
    {
        // Case 2: provably disjoint local — pass `&res` directly, 0 temps.
        lowerer.dps_dest = Some(ptr);
    }
    let rhs_value = lower_expr(lowerer, rhs)?;
    let value = match op {
        BinaryOp::Assign => {
            if crate::lower::types::monoty_is_aggregate_like(lowerer.arena, &place_ty) {
                // Case 3 falls here: op wrote into a temp, copy into the target.
                // Case 2 already wrote directly into `ptr`, so skip the self-copy.
                if rhs_value != ptr {
                    crate::lower::memory::copy_aggregate(
                        lowerer, ptr, rhs_value, &place_ty, true, true,
                    )?;
                }
                return void(lowerer);
            }
            rhs_value
        }
        BinaryOp::AddAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::AddExact(old, rhs_value), &place_ty)?
        }
        BinaryOp::SubAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::SubExact(old, rhs_value), &place_ty)?
        }
        BinaryOp::MulAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::MulExact(old, rhs_value), &place_ty)?
        }
        BinaryOp::DivAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::DivExact(old, rhs_value), &place_ty)?
        }
        BinaryOp::BitAndAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::BitAnd(old, rhs_value), &place_ty)?
        }
        BinaryOp::BitOrAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::BitOr(old, rhs_value), &place_ty)?
        }
        BinaryOp::BitXorAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::BitXor(old, rhs_value), &place_ty)?
        }
        BinaryOp::ShlAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::ShlExact(old, rhs_value), &place_ty)?
        }
        BinaryOp::ShrAssign => {
            let old = load(lowerer, ptr, place_ty.clone())?;
            emit_binary_value(lowerer, KirOp::ShrExact(old, rhs_value), &place_ty)?
        }
        _ => {
            return Err(LowerError::new("unknown assignment operator"));
        }
    };
    store(lowerer, ptr, value)?;
    void(lowerer)
}

fn lower_null_compare(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
) -> Result<Option<KirValId>, LowerError> {
    let lhs_null = is_null_expr(lowerer, lhs);
    let rhs_null = is_null_expr(lowerer, rhs);
    if lhs_null != rhs_null {
        let optional = if lhs_null { rhs } else { lhs };
        if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(optional)) {
            let payload_ty = crate::lower::types::kir_inline_aggregate_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &inner,
            )?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: payload_ty,
                mutable: true,
            });
            let temp = alloc_kir_slot(lowerer, payload_ty, ptr_ty)?;
            let bool_ty = lowerer.builder.ty_bool();
            let is_some = lower_option_agg_into(lowerer, temp, optional)?;
            if op == BinaryOp::Ne {
                return Ok(Some(is_some));
            }
            let false_value = lowerer
                .builder
                .emit_const_bool(false)
                .map_err(build_error)?;
            return Ok(Some(
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(is_some, false_value), vec![bool_ty])
                    .map_err(build_error)?[0],
            ));
        }
        let opt_value = lower_expr(lowerer, optional)?;
        let bool_ty = lowerer.builder.ty_bool();
        let is_some = lowerer
            .builder
            .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
            .map_err(build_error)?[0];
        if op == BinaryOp::Ne {
            return Ok(Some(is_some));
        }
        let false_value = lowerer
            .builder
            .emit_const_bool(false)
            .map_err(build_error)?;
        return Ok(Some(
            lowerer
                .builder
                .emit_op(KirOp::CmpEq(is_some, false_value), vec![bool_ty])
                .map_err(build_error)?[0],
        ));
    }
    Ok(None)
}

fn lower_float_op(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    op: BinaryOp,
    lhs: HirExprId,
    lhs_value: KirValId,
    rhs_value: KirValId,
) -> Result<Option<KirValId>, LowerError> {
    if float_ty_of(&lowerer.expr_ty(lhs)).is_some() {
        let float_op = match op {
            BinaryOp::Add => Some(KirOp::FAdd(lhs_value, rhs_value)),
            BinaryOp::Sub => Some(KirOp::FSub(lhs_value, rhs_value)),
            BinaryOp::Mul => Some(KirOp::FMul(lhs_value, rhs_value)),
            BinaryOp::Div => Some(KirOp::FDiv(lhs_value, rhs_value)),
            BinaryOp::Eq => Some(KirOp::FCmpEq(lhs_value, rhs_value)),
            BinaryOp::Ne => Some(KirOp::FCmpNe(lhs_value, rhs_value)),
            BinaryOp::Lt => Some(KirOp::FCmpLt(lhs_value, rhs_value)),
            BinaryOp::Le => Some(KirOp::FCmpLe(lhs_value, rhs_value)),
            BinaryOp::Gt => Some(KirOp::FCmpGt(lhs_value, rhs_value)),
            BinaryOp::Ge => Some(KirOp::FCmpGe(lhs_value, rhs_value)),
            _ => None,
        };
        if let Some(float_op) = float_op {
            let ty = lowerer.expr_ty(expr);
            return emit_binary_value(lowerer, float_op, &ty).map(Some);
        }
    }
    Ok(None)
}

fn scalar_kir_op(
    op: BinaryOp,
    lhs_value: KirValId,
    rhs_value: KirValId,
) -> Result<KirOp, LowerError> {
    Ok(match op {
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
        BinaryOp::BitAnd => KirOp::BitAnd(lhs_value, rhs_value),
        BinaryOp::BitOr => KirOp::BitOr(lhs_value, rhs_value),
        BinaryOp::BitXor => KirOp::BitXor(lhs_value, rhs_value),
        BinaryOp::Shl => KirOp::ShlExact(lhs_value, rhs_value),
        BinaryOp::Shr => KirOp::ShrExact(lhs_value, rhs_value),
        BinaryOp::AddChecked => KirOp::AddChecked(lhs_value, rhs_value),
        BinaryOp::SubChecked => KirOp::SubChecked(lhs_value, rhs_value),
        BinaryOp::MulChecked => KirOp::MulChecked(lhs_value, rhs_value),
        BinaryOp::DivChecked => KirOp::DivChecked(lhs_value, rhs_value),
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
    })
}

fn lower_logical(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    lhs: HirExprId,
    rhs: HirExprId,
) -> Result<KirValId, LowerError> {
    let lhs_value = lower_expr(lowerer, lhs)?;
    let bool_ty = lowerer.builder.ty_bool();
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (rhs_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let rhs_value = lower_expr(lowerer, rhs)?;
    let rhs_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(rhs_region, vec![rhs_value, rhs_state])
        .map_err(build_error)?;

    let (short_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let short_value = lowerer
        .builder
        .emit_const_bool(op == BinaryOp::Or)
        .map_err(build_error)?;
    let short_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(short_region, vec![short_value, short_state])
        .map_err(build_error)?;

    let condition = if op == BinaryOp::And {
        lhs_value
    } else {
        let false_value = lowerer
            .builder
            .emit_const_bool(false)
            .map_err(build_error)?;
        lowerer
            .builder
            .emit_op(KirOp::CmpEq(lhs_value, false_value), vec![bool_ty])
            .map_err(build_error)?[0]
    };
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![rhs_region, short_region],
        bool_ty,
    )
}

fn emit_binary_value(
    lowerer: &mut Lowerer<'_>,
    op: KirOp,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let ty_id = mono_kir(lowerer, ty)?;
    let results = lowerer
        .builder
        .emit_op(op, vec![ty_id])
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("binary operation produced no value"))
}

pub(crate) fn lower_unary(
    lowerer: &mut Lowerer<'_>,
    op: kor_hir::UnaryOp,
    operand: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let operand = lower_expr(lowerer, operand)?;
    match op {
        kor_hir::UnaryOp::Neg => {
            let ty_id = mono_kir(lowerer, ty)?;
            let zero = lowerer
                .builder
                .emit_const_int(ty_id, 0)
                .map_err(build_error)?;
            let results = lowerer
                .builder
                .emit_op(KirOp::SubWrap(zero, operand), vec![ty_id])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("negation produced no value"))
        }
        kor_hir::UnaryOp::Not => {
            let false_value = lowerer
                .builder
                .emit_const_bool(false)
                .map_err(build_error)?;
            let bool_ty = lowerer.builder.ty_bool();
            let results = lowerer
                .builder
                .emit_op(KirOp::CmpEq(operand, false_value), vec![bool_ty])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("logical not produced no value"))
        }
        kor_hir::UnaryOp::BitNot => {
            let ty_id = mono_kir(lowerer, ty)?;
            let results = lowerer
                .builder
                .emit_op(KirOp::BitNot(operand), vec![ty_id])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("bitwise not produced no value"))
        }
    }
}
