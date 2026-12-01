//! Expression, aggregate, field, and call lowering.

use std::collections::BTreeMap;

use kor_base::SymId;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, UnaryOp};
use kor_kir::{KirOp, KirType, KirValId};
use kor_sema::Ty;

use super::control::{lower_if, lower_while};
use super::memory::{load, state_value, store, void};
use super::types::{
    build_error, kir_field_type, kir_scalar_type_of, kir_struct_type, kir_type, resolve, type_info,
};
use super::{LowerError, Lowerer};

pub(super) fn lower_expr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("HIR expression is missing"));
    };
    let ty = lowerer.typed.expr_ty(expr);
    match node.kind {
        HirExprKind::IntLit(value) => {
            let ty_id = kir_type(lowerer, &ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)
        }
        HirExprKind::BoolLit(value) => lowerer.builder.emit_const_bool(value).map_err(build_error),
        HirExprKind::FloatLit(value) => {
            let ty_id = kir_type(lowerer, &ty)?;
            let bits = if ty == Ty::F32 {
                u64::from((value as f32).to_bits())
            } else {
                value.to_bits()
            };
            let results = lowerer
                .builder
                .emit_op(KirOp::ConstFloat { ty: ty_id, bits }, vec![ty_id])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("float literal produced no value"))
        }
        HirExprKind::LocalRef(name) => {
            let slot = lowerer.env.get(&name).cloned().ok_or_else(|| {
                LowerError::new(format!("unbound local `{}`", resolve(lowerer, name)))
            })?;
            if slot.aggregate {
                Ok(slot.ptr)
            } else {
                load(lowerer, slot.ptr, slot.ty)
            }
        }
        HirExprKind::Unary { op, operand } => {
            let operand = lower_expr(lowerer, operand)?;
            match op {
                UnaryOp::Neg => {
                    let ty_id = kir_type(lowerer, &ty)?;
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
                UnaryOp::Not => {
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
            }
        }
        HirExprKind::Binary { op, lhs, rhs } => lower_binary(lowerer, op, lhs, rhs, expr),
        HirExprKind::Call { callee, args } => lower_call(lowerer, callee, &args),
        HirExprKind::Move(inner) => lower_expr(lowerer, inner),
        HirExprKind::Inout(inner) => lower_expr(lowerer, inner),
        HirExprKind::StructLit { type_name, fields } => {
            lower_struct_lit(lowerer, type_name, &fields)
        }
        HirExprKind::FieldAccess { base, field } => {
            if let Some(base_node) = lowerer.hir.exprs.get(base)
                && let HirExprKind::LocalRef(name) = base_node.kind
                && let Some(enum_id) = lowerer.typed.enum_ids.get(&name).copied()
            {
                let Some(info) = lowerer.typed.enums.get(enum_id).cloned() else {
                    return Err(LowerError::new("enum declaration is missing"));
                };
                let Some(index) = info.variants.iter().position(|variant| *variant == field) else {
                    return Err(LowerError::new("unknown enum variant"));
                };
                let ty_id = kir_scalar_type_of(&mut lowerer.builder, &info.backing);
                return lowerer
                    .builder
                    .emit_const_int(ty_id, index as i128)
                    .map_err(build_error);
            }
            lower_field_access(lowerer, base, field)
        }
        HirExprKind::Deref(base) => {
            let pointer = lower_expr(lowerer, base)?;
            let result_ty = kir_type(lowerer, &ty)?;
            let results = lowerer
                .builder
                .emit_op(
                    KirOp::MemLoad {
                        mem: state_value(lowerer)?,
                        ptr: pointer,
                    },
                    vec![result_ty, lowerer.state_ty],
                )
                .map_err(build_error)?;
            lowerer.state = results.get(1).copied();
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("dereference produced no value"))
        }
        HirExprKind::If {
            cond,
            then_block,
            else_branch,
        } => lower_if(lowerer, expr, cond, &then_block, else_branch.as_ref()),
        HirExprKind::While { cond, body } => {
            lower_while(lowerer, cond, &body)?;
            void(lowerer)
        }
        HirExprKind::Block(block) => {
            let (value, _) = lowerer.lower_block(&block)?;
            Ok(value)
        }
        HirExprKind::Try(_) | HirExprKind::Throw(_) | HirExprKind::Catch { .. } => Err(
            LowerError::new("try/throw/catch must be lowered in flow position"),
        ),
        HirExprKind::StringLit(_) | HirExprKind::Null => Err(LowerError::new(
            "string and null values are not lowered by Tier-1",
        )),
        HirExprKind::Missing => void(lowerer),
    }
}

fn lower_struct_lit(
    lowerer: &mut Lowerer<'_>,
    type_name: SymId,
    fields: &[(SymId, HirExprId)],
) -> Result<KirValId, LowerError> {
    let Some((type_id, info)) = lowerer
        .typed
        .types
        .iter()
        .find(|(_, info)| info.name == type_name)
        .map(|(id, info)| (id, info.clone()))
    else {
        return Err(LowerError::new("struct literal has no aggregate layout"));
    };
    let struct_ty = kir_struct_type(lowerer, type_id)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: struct_ty,
        mutable: true,
    });
    let results = lowerer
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
        let value = lower_expr(lowerer, value_id)?;
        let offset = info.layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_type(lowerer, field_ty)?;
        let field_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let pointers = lowerer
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
        store(lowerer, pointer, value)?;
    }
    Ok(base)
}

fn lower_field_access(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
    let (pointer, field_ty) = lower_field_ptr(lowerer, base, field)?;
    if matches!(field_ty, Ty::Aggregate(_)) {
        Ok(pointer)
    } else {
        load(lowerer, pointer, field_ty)
    }
}

fn place_expr_type(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<Ty> {
    let node = lowerer.hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::LocalRef(name) => lowerer.env.get(name).map(|slot| slot.ty.clone()),
        HirExprKind::FieldAccess { base, field } => {
            let base_ty = place_expr_type(lowerer, *base)?;
            let info = type_info(lowerer, &base_ty)?;
            info.fields
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ty)| ty.clone())
        }
        HirExprKind::Move(inner) | HirExprKind::Inout(inner) => place_expr_type(lowerer, *inner),
        _ => None,
    }
}

fn lower_field_ptr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<(KirValId, Ty), LowerError> {
    let base_ty = place_expr_type(lowerer, base).unwrap_or_else(|| lowerer.typed.expr_ty(base));
    let Some(info) = type_info(lowerer, &base_ty).cloned() else {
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
    let base_ptr = lower_expr(lowerer, base)?;
    let field_elem = kir_field_type(lowerer, field_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: field_elem,
        mutable: true,
    });
    let results = lowerer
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

fn lower_place_ptr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<(KirValId, Ty), LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("place expression is missing"));
    };
    match node.kind {
        HirExprKind::LocalRef(name) => {
            let slot = lowerer
                .env
                .get(&name)
                .cloned()
                .ok_or_else(|| LowerError::new("place local is unbound"))?;
            Ok((slot.ptr, slot.ty))
        }
        HirExprKind::FieldAccess { base, field } => lower_field_ptr(lowerer, base, field),
        HirExprKind::Inout(inner) | HirExprKind::Move(inner) => lower_place_ptr(lowerer, inner),
        _ => Err(LowerError::new("expression is not an addressable place")),
    }
}

fn lower_binary(
    lowerer: &mut Lowerer<'_>,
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
        let (ptr, place_ty) = lower_place_ptr(lowerer, lhs)?;
        let rhs_value = lower_expr(lowerer, rhs)?;
        let value = match op {
            BinaryOp::Assign => rhs_value,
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
            _ => {
                return Err(LowerError::new("unknown assignment operator"));
            }
        };
        store(lowerer, ptr, value)?;
        return void(lowerer);
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let rhs_value = lower_expr(lowerer, rhs)?;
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
    let ty = lowerer.typed.expr_ty(expr);
    emit_binary_value(lowerer, op, &ty)
}

fn emit_binary_value(
    lowerer: &mut Lowerer<'_>,
    op: KirOp,
    ty: &Ty,
) -> Result<KirValId, LowerError> {
    let ty_id = kir_type(lowerer, ty)?;
    let results = lowerer
        .builder
        .emit_op(op, vec![ty_id])
        .map_err(build_error)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("binary operation produced no value"))
}

fn lower_call(
    lowerer: &mut Lowerer<'_>,
    callee: SymId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    if resolve(lowerer, callee) == "consume" {
        if let Some(arg) = args.first() {
            let _ = lower_expr(lowerer, *arg)?;
        }
        return void(lowerer);
    }
    let plan = lowerer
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
            .unwrap_or(kor_hir::ParamMode::In);
        if matches!(mode, kor_hir::ParamMode::Inout | kor_hir::ParamMode::Out) {
            let inner = match lowerer.hir.exprs.get(*arg).map(|expr| &expr.kind) {
                Some(HirExprKind::Inout(inner)) | Some(HirExprKind::Move(inner)) => *inner,
                _ => *arg,
            };
            let (pointer, _) = lower_place_ptr(lowerer, inner)?;
            values.push(pointer);
        } else {
            values.push(lower_expr(lowerer, *arg)?);
        }
    }
    values.push(state_value(lowerer)?);
    let ret_ty = match plan.fallible {
        Some(info) => info.result_ty,
        None => kir_type(lowerer, &plan.ret)?,
    };
    let results = lowerer
        .builder
        .emit_op(
            KirOp::Call {
                callee: plan.lambda,
                args: values,
            },
            vec![ret_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("call produced no value"))
}
