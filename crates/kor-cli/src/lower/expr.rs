//! Expression, aggregate, field, and call lowering.

use std::collections::BTreeMap;

use kor_base::SymId;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, HirPattern, HirSwitchArm, UnaryOp};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};

use super::control::{
    begin_branch, capture_slots, emit_gamma_typed, lower_for, lower_if, lower_loop, lower_while,
    restore_branch,
};
use super::memory::{
    alloc_kir_slot, alloc_slot, copy_aggregate, load, load_slot, state_value, store, store_slot,
    void,
};
use super::mono::{MonoArg, MonoCallKey, MonoTy};
use super::types::{
    build_error, kir_field_from_mono, kir_scalar_from_mono, kir_struct_from_mono,
    kir_type_from_mono, kir_union_from_mono, mono_size_align, mono_substituted,
    monoty_is_aggregate_like, resolve, tagged_enum_info,
};
use super::{FuncPlan, LowerError, Lowerer};

pub(super) fn lower_expr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("HIR expression is missing"));
    };
    let ty = lowerer.expr_ty(expr);
    if !lowerer.suppress_option_lift
        && let MonoTy::Option(inner) = &ty
    {
        match &node.kind {
            HirExprKind::Call { callee, args, .. } if !call_returns_optional(lowerer, *callee) => {
                let value = lower_call(lowerer, expr, *callee, args)?;
                return wrap_optional_value(lowerer, value, inner);
            }
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } if !method_returns_optional(lowerer, *receiver, *method) => {
                let value = lower_method_call(lowerer, expr, *receiver, *method, args)?;
                return wrap_optional_value(lowerer, value, inner);
            }
            _ => {}
        }
    }
    if !lowerer.suppress_option_lift
        && let MonoTy::Option(inner) = &ty
    {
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
            _ => return lower_lifted_scalar(lowerer, &node, inner),
        }
    }
    match node.kind {
        HirExprKind::IntLit(value) => {
            let ty_id = mono_kir(lowerer, &ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)
        }
        HirExprKind::ByteLit(value) => {
            let ty_id = lowerer.builder.ty_u8();
            lowerer
                .builder
                .emit_const_int(ty_id, i128::from(value))
                .map_err(build_error)
        }
        HirExprKind::BoolLit(value) => lowerer.builder.emit_const_bool(value).map_err(build_error),
        HirExprKind::FloatLit(value) => {
            let ty_id = mono_kir(lowerer, &ty)?;
            let bits = if matches!(ty, MonoTy::F32) {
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
            if !lowerer.env.contains_key(&name) {
                let meta_value = lowerer.typed.meta_refs.get(&expr).cloned();
                if let Some(value) = meta_value {
                    return lower_const_value(lowerer, &ty, value);
                }
                if let Some(index) = lowerer.typed.const_param_refs.get(&expr).copied() {
                    let value = match lowerer.subst.get(index as usize) {
                        Some(super::mono::MonoArg::ConstInt(value)) => Some(*value),
                        _ => None,
                    };
                    let Some(value) = value else {
                        return Err(LowerError::new(
                            "const generic parameter is not resolved at runtime",
                        ));
                    };
                    let ty_id = mono_kir(lowerer, &ty)?;
                    return lowerer
                        .builder
                        .emit_const_int(ty_id, value)
                        .map_err(build_error);
                }
            }
            let slot = lowerer.env.get(&name).cloned().ok_or_else(|| {
                LowerError::new(format!(
                    "unbound local `{}`",
                    resolve(lowerer.interner, name)
                ))
            })?;
            if slot.aggregate {
                Ok(slot.ptr)
            } else {
                load_slot(lowerer, &slot)
            }
        }
        HirExprKind::Unary { op, operand } => {
            let operand = lower_expr(lowerer, operand)?;
            match op {
                UnaryOp::Neg => {
                    let ty_id = mono_kir(lowerer, &ty)?;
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
                UnaryOp::BitNot => {
                    let ty_id = mono_kir(lowerer, &ty)?;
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
        HirExprKind::Binary { op, lhs, rhs } => lower_binary(lowerer, op, lhs, rhs, expr),
        HirExprKind::Call { callee, args, .. } => lower_call(lowerer, expr, callee, &args),
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => lower_method_call(lowerer, expr, receiver, method, &args),
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            let slot = lowerer
                .env
                .get(&this_symbol)
                .cloned()
                .ok_or_else(|| LowerError::new("`this` is not bound outside a method"))?;
            Ok(slot.ptr)
        }
        HirExprKind::Switch { scrutinee, arms } => lower_switch(lowerer, scrutinee, &arms, &ty),
        HirExprKind::Coalesce { lhs, rhs } => lower_coalesce(lowerer, lhs, rhs, &ty),
        HirExprKind::IfConst {
            name,
            value,
            then_block,
            else_branch,
        } => lower_if_const(lowerer, name, value, &then_block, else_branch.as_ref(), &ty),
        HirExprKind::Loop { body } => {
            lower_loop(lowerer, &body)?;
            void(lowerer)
        }
        HirExprKind::For {
            binding,
            iterable,
            body,
            ..
        } => {
            lower_for(lowerer, binding, iterable, &body)?;
            void(lowerer)
        }
        HirExprKind::Range { .. } => Err(LowerError::new(
            "range expression is only valid in a `for` header",
        )),
        HirExprKind::ArrayLit(elems) => lower_array_lit(lowerer, &elems, expr),
        HirExprKind::ArrayRepeat { value, count } => {
            let count = lower_repeat_count(lowerer, count)?;
            lower_array_repeat(lowerer, value, count, expr)
        }
        HirExprKind::Index { base, index } => {
            let base_ty = lowerer.expr_ty(base);
            let elem_ty = match base_ty {
                MonoTy::Array { elem, .. } | MonoTy::Slice { elem, .. } => *elem,
                _ => return Err(LowerError::new("indexed value is not an array or slice")),
            };
            let (ptr, _) = lower_index_ptr(lowerer, base, index)?;
            load(lowerer, ptr, elem_ty)
        }
        HirExprKind::SubSlice {
            base,
            start,
            end,
            inclusive,
        } => lower_subslice(lowerer, base, start, end, inclusive),
        HirExprKind::Null => {
            let opt_ty = mono_kir(lowerer, &ty)?;
            let results = lowerer
                .builder
                .emit_op(KirOp::OptionNone { opt_ty }, vec![opt_ty])
                .map_err(build_error)?;
            results
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("null produced no option value"))
        }
        HirExprKind::TypeInst { base, .. } => lower_expr(lowerer, base),
        HirExprKind::Move(inner) => lower_expr(lowerer, inner),
        HirExprKind::Inout(inner) => lower_expr(lowerer, inner),
        HirExprKind::DotVariant(_) => lower_dot_variant(lowerer, expr),
        HirExprKind::StructLit {
            type_name, fields, ..
        } => lower_struct_lit(lowerer, expr, type_name, &fields),
        HirExprKind::FieldAccess { base, field } => {
            let base_ty = lowerer.expr_ty(base);
            let local_ty = lowerer.typed.expr_ty(base);
            if matches!(
                local_ty,
                kor_sema::Ty::Unit { .. } | kor_sema::Ty::AffineUnit { .. }
            ) && resolve(lowerer.interner, field) == "value"
            {
                return lower_expr(lowerer, base);
            }
            if resolve(lowerer.interner, field) == "ptr"
                && let MonoTy::Slice { elem, mutable } = &base_ty
            {
                let slice = lower_expr(lowerer, base)?;
                let elem_kir =
                    kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem)?;
                let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                    pointee: elem_kir,
                    mutable: *mutable,
                });
                return Ok(lowerer
                    .builder
                    .emit_op(KirOp::SlicePtr(slice), vec![ptr_ty])
                    .map_err(build_error)?[0]);
            }
            if resolve(lowerer.interner, field) == "len" {
                match &base_ty {
                    MonoTy::Array { len, .. } => {
                        let usize_ty = lowerer.builder.ty(KirType::Usize);
                        return lowerer
                            .builder
                            .emit_const_int(usize_ty, i128::from(mono_len_value(len)))
                            .map_err(build_error);
                    }
                    MonoTy::Slice { .. } => {
                        let slice = lower_expr(lowerer, base)?;
                        let usize_ty = lowerer.builder.ty(KirType::Usize);
                        return Ok(lowerer
                            .builder
                            .emit_op(KirOp::SliceLen(slice), vec![usize_ty])
                            .map_err(build_error)?[0]);
                    }
                    _ => {}
                }
            }
            if let Some(base_node) = lowerer.hir.exprs.get(base)
                && let HirExprKind::LocalRef(name) = base_node.kind
                && let Some(enum_id) = lowerer.typed.enum_ids.get(&name).copied()
            {
                let Some(info) = lowerer.typed.enums.get(enum_id).cloned() else {
                    return Err(LowerError::new("enum declaration is missing"));
                };
                let Some(index) = info
                    .variants
                    .iter()
                    .position(|variant| variant.name == field)
                else {
                    return Err(LowerError::new("unknown enum variant"));
                };
                if info.is_tagged_union() {
                    return lower_tagged_variant(lowerer, enum_id, index, &[]);
                }
                let backing = lowerer.mono_plain_ty(&info.backing);
                let ty_id = kir_scalar_from_mono(&mut lowerer.builder, &backing);
                return lowerer
                    .builder
                    .emit_const_int(ty_id, index as i128)
                    .map_err(build_error);
            }
            lower_field_access(lowerer, base, field)
        }
        HirExprKind::Deref(base) => {
            let pointer = lower_expr(lowerer, base)?;
            let result_ty = mono_kir(lowerer, &ty)?;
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
        HirExprKind::RawBlock(block) | HirExprKind::Block(block) => {
            let (value, _) = lowerer.lower_block(&block)?;
            Ok(value)
        }
        HirExprKind::Catch { expr, fallback } => lower_catch_value(lowerer, expr, fallback),
        HirExprKind::Try(_) | HirExprKind::Throw(_) => Err(LowerError::new(format!(
            "try/throw must be lowered in flow position (in `{}`)",
            lowerer.current_function
        ))),
        HirExprKind::StringLit { text, bytes } => lower_string_lit(lowerer, text, &bytes),
        HirExprKind::Missing => void(lowerer),
    }
}

pub(super) fn mono_kir(lowerer: &mut Lowerer<'_>, ty: &MonoTy) -> Result<KirTypeId, LowerError> {
    kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, ty)
}

fn lower_string_lit(
    lowerer: &mut Lowerer<'_>,
    text: SymId,
    bytes: &[u8],
) -> Result<KirValId, LowerError> {
    let delta = if let Some(delta) = lowerer.rodata.get(&text).copied() {
        delta
    } else {
        let name = format!("__kor_rodata_{}", lowerer.rodata_counter);
        lowerer.rodata_counter += 1;
        let delta = lowerer.builder.add_delta(name, bytes.to_vec());
        lowerer.rodata.insert(text, delta);
        delta
    };
    let u8_ty = lowerer.builder.ty_u8();
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: u8_ty,
        mutable: false,
    });
    let ptr = lowerer
        .builder
        .emit_op(KirOp::GlobalDataAddr { delta }, vec![ptr_ty])
        .map_err(build_error)?[0];
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let len = lowerer
        .builder
        .emit_const_int(usize_ty, bytes.len() as i128)
        .map_err(build_error)?;
    let slice_ty = lowerer.builder.ty(KirType::Slice {
        elem: u8_ty,
        mutable: false,
    });
    lowerer
        .builder
        .emit_op(KirOp::SliceMake { ptr, len, slice_ty }, vec![slice_ty])
        .map_err(build_error)?
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("string slice produced no value"))
}

fn elem_stride_of(lowerer: &Lowerer<'_>, ty: &MonoTy) -> u32 {
    match ty {
        MonoTy::Bool | MonoTy::I8 | MonoTy::U8 => 1,
        MonoTy::I16 | MonoTy::U16 => 2,
        MonoTy::I32 | MonoTy::U32 | MonoTy::F32 => 4,
        MonoTy::Option(inner) => elem_stride_of(lowerer, inner).saturating_add(1),
        _ => mono_size_align(lowerer.arena, ty).0,
    }
}

fn float_ty_of(ty: &MonoTy) -> Option<MonoTy> {
    match ty {
        MonoTy::F32 | MonoTy::F64 => Some(ty.clone()),
        _ => None,
    }
}

fn lower_array_lit(
    lowerer: &mut Lowerer<'_>,
    elems: &[HirExprId],
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let array_ty = lowerer.expr_ty(expr);
    let (elem_ty, _len) = match array_ty {
        MonoTy::Array { elem, len } => (*elem, len),
        _ => return Err(LowerError::new("array literal has no array type")),
    };
    let array_kir = mono_kir(lowerer, &lowerer.expr_ty(expr))?;
    let slot_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: array_kir,
        mutable: true,
    });
    let base = alloc_kir_slot(lowerer, array_kir, slot_ty)?;
    let mut lowered = Vec::with_capacity(elems.len());
    for element in elems {
        lowered.push(lower_expr(lowerer, *element)?);
    }
    write_array_elements(lowerer, base, &elem_ty, lowered.into_iter())?;
    Ok(base)
}

fn lower_array_repeat(
    lowerer: &mut Lowerer<'_>,
    value: HirExprId,
    count: u64,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let array_ty = lowerer.expr_ty(expr);
    let elem_ty = match array_ty {
        MonoTy::Array { elem, .. } => *elem,
        _ => return Err(LowerError::new("array repeat has no array type")),
    };
    let array_kir = mono_kir(lowerer, &lowerer.expr_ty(expr))?;
    let slot_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: array_kir,
        mutable: true,
    });
    let base = alloc_kir_slot(lowerer, array_kir, slot_ty)?;
    let repeated = lower_expr(lowerer, value)?;
    let values = std::iter::repeat_n(repeated, count as usize).collect::<Vec<_>>();
    write_array_elements(lowerer, base, &elem_ty, values.into_iter())?;
    Ok(base)
}

fn write_array_elements(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    elem_ty: &MonoTy,
    values: impl Iterator<Item = KirValId>,
) -> Result<(), LowerError> {
    let elem_kir = kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: true,
    });
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let stride = elem_stride_of(lowerer, elem_ty);
    for (index, value) in values.enumerate() {
        let index_value = lowerer
            .builder
            .emit_const_int(usize_ty, index as i128)
            .map_err(build_error)?;
        let ptr = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: base,
                    index: index_value,
                    elem_stride: stride,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        store(lowerer, ptr, value)?;
    }
    Ok(())
}

fn lower_subslice(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    start: Option<HirExprId>,
    end: Option<HirExprId>,
    inclusive: bool,
) -> Result<KirValId, LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let (base_ptr, base_mutable, len_value, elem_ty) = match base_ty {
        MonoTy::Array { elem, len } => {
            let value = lower_expr(lowerer, base)?;
            let base_mutable = match lowerer
                .builder
                .value_type(value)
                .and_then(|ty| lowerer.builder.type_at(ty))
            {
                Some(KirType::Ptr { mutable, .. }) => *mutable,
                _ => true,
            };
            let len_value = lowerer
                .builder
                .emit_const_int(usize_ty, i128::from(mono_len_value(&len)))
                .map_err(build_error)?;
            (value, base_mutable, len_value, *elem)
        }
        MonoTy::Slice { elem, mutable } => {
            let value = lower_expr(lowerer, base)?;
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: elem_kir,
                mutable,
            });
            let base_ptr = lowerer
                .builder
                .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                .map_err(build_error)?[0];
            let len_value = lowerer
                .builder
                .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                .map_err(build_error)?[0];
            (base_ptr, mutable, len_value, *elem)
        }
        _ => return Err(LowerError::new("subslice base is not an array or slice")),
    };
    let start_value = match start {
        Some(start) => lower_expr(lowerer, start)?,
        None => lowerer
            .builder
            .emit_const_int(usize_ty, 0)
            .map_err(build_error)?,
    };
    let end_value = match end {
        Some(end) => lower_expr(lowerer, end)?,
        None => len_value,
    };
    let state = state_value(lowerer)?;
    let checked_state = lowerer
        .builder
        .emit_op(
            KirOp::SliceBoundsCheck {
                start: start_value,
                end: end_value,
                len: len_value,
                inclusive,
                state,
            },
            vec![lowerer.state_ty],
        )
        .map_err(build_error)?[0];
    lowerer.state = Some(checked_state);
    let elem_kir =
        kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: base_mutable,
    });
    let new_ptr = lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr,
                index: start_value,
                elem_stride: elem_stride_of(lowerer, &elem_ty),
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?[0];
    let diff = lowerer
        .builder
        .emit_op(KirOp::SubWrap(end_value, start_value), vec![usize_ty])
        .map_err(build_error)?[0];
    let new_len = if inclusive {
        let one = lowerer
            .builder
            .emit_const_int(usize_ty, 1)
            .map_err(build_error)?;
        lowerer
            .builder
            .emit_op(KirOp::AddWrap(diff, one), vec![usize_ty])
            .map_err(build_error)?[0]
    } else {
        diff
    };
    let slice_ty = lowerer.builder.ty(KirType::Slice {
        elem: elem_kir,
        mutable: false,
    });
    lowerer
        .builder
        .emit_op(
            KirOp::SliceMake {
                ptr: new_ptr,
                len: new_len,
                slice_ty,
            },
            vec![slice_ty],
        )
        .map_err(build_error)?
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("subslice produced no value"))
}

fn lower_index_ptr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    index: HirExprId,
) -> Result<(KirValId, MonoTy), LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let (base_ptr, len_value, elem_ty) = match base_ty {
        MonoTy::Array { elem, len } => {
            let value = lower_expr(lowerer, base)?;
            let len_value = lowerer
                .builder
                .emit_const_int(usize_ty, i128::from(mono_len_value(&len)))
                .map_err(build_error)?;
            (value, len_value, *elem)
        }
        MonoTy::Slice { elem, mutable } => {
            let value = lower_expr(lowerer, base)?;
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: elem_kir,
                mutable,
            });
            let base_ptr = lowerer
                .builder
                .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                .map_err(build_error)?[0];
            let len_value = lowerer
                .builder
                .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                .map_err(build_error)?[0];
            (base_ptr, len_value, *elem)
        }
        _ => return Err(LowerError::new("indexed value is not an array or slice")),
    };
    let pointer_mutable = match lowerer
        .builder
        .value_type(base_ptr)
        .and_then(|id| lowerer.builder.type_at(id))
    {
        Some(KirType::Ptr { mutable, .. }) => *mutable,
        _ => true,
    };
    let index_value = lower_expr(lowerer, index)?;
    lowerer
        .builder
        .emit_op(
            KirOp::BoundsCheck {
                index: index_value,
                len: len_value,
            },
            vec![],
        )
        .map_err(build_error)?;
    let elem_kir =
        kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &elem_ty)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_kir,
        mutable: pointer_mutable,
    });
    let ptr = lowerer
        .builder
        .emit_op(
            KirOp::ElemPtr {
                base_ptr,
                index: index_value,
                elem_stride: elem_stride_of(lowerer, &elem_ty),
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?[0];
    Ok((ptr, elem_ty))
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
            let payload_ty = super::types::kir_inline_aggregate_from_mono(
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

fn call_returns_optional(lowerer: &Lowerer<'_>, callee: SymId) -> bool {
    let name = resolve(lowerer.interner, callee);
    if matches!(
        name.as_str(),
        "sizeOf"
            | "alignOf"
            | "ptrNull"
            | "ptrIsNull"
            | "ptrCast"
            | "ptrAdd"
            | "ptrSlice"
            | "ptrRead"
            | "ptrWrite"
    ) {
        return false;
    }
    lowerer
        .plans
        .get(&(None, callee))
        .is_none_or(|plan| plan.fallible.is_none() && matches!(plan.ret, MonoTy::Option(_)))
}

fn method_returns_optional(lowerer: &Lowerer<'_>, receiver: HirExprId, method: SymId) -> bool {
    let target = strip_move(lowerer, receiver);
    let receiver_ty = lowerer.expr_ty(target);
    match &receiver_ty {
        MonoTy::Aggregate(gid) => {
            if let Some(entry) = lowerer.mono.concrete_method_lambdas.get(&(*gid, method)) {
                return entry.plan.fallible.is_none()
                    && matches!(entry.plan.ret, MonoTy::Option(_));
            }
            let Some(owner) = lowerer.arena.type_info(*gid).map(|info| info.name) else {
                return false;
            };
            match lowerer.plans.get(&(Some(owner), method)) {
                Some(plan) => plan.fallible.is_none() && matches!(plan.ret, MonoTy::Option(_)),
                None => false,
            }
        }
        MonoTy::GenericApp { base, args } => {
            let Some(info) = lowerer.arena.type_info(*base) else {
                return false;
            };
            let Some(method_info) = info.methods.get(&method) else {
                return false;
            };
            let key = MonoCallKey {
                module_idx: method_info.owner_module_idx,
                func_id: method_info.func_id,
                subst: args.clone(),
            };
            if let Some(entry) = lowerer.mono.mono_lambdas.get(&key) {
                return entry.plan.fallible.is_none()
                    && matches!(entry.plan.ret, MonoTy::Option(_));
            }
            let Some(module) = lowerer.modules.get(method_info.owner_module_idx) else {
                return false;
            };
            let Some(function) = module
                .typed
                .functions
                .iter()
                .find(|function| function.func == method_info.func_id)
            else {
                return false;
            };
            let ret = mono_substituted(
                lowerer.arena,
                method_info.owner_module_idx,
                args,
                &function.signature.ret,
            );
            function.signature.error_effects.is_empty() && matches!(ret, MonoTy::Option(_))
        }
        _ => false,
    }
}

fn wrap_optional_value(
    lowerer: &mut Lowerer<'_>,
    value: KirValId,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let opt_ty = mono_kir(lowerer, &MonoTy::Option(Box::new(inner.clone())))?;
    Ok(lowerer
        .builder
        .emit_op(KirOp::OptionSome { val: value, opt_ty }, vec![opt_ty])
        .map_err(build_error)?[0])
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

pub(super) fn option_agg_inner(
    arena: &super::mono::GlobalTypeArena,
    ty: &MonoTy,
) -> Option<MonoTy> {
    match ty {
        MonoTy::Option(inner) if monoty_is_aggregate_like_ty(arena, inner) => {
            Some((**inner).clone())
        }
        _ => None,
    }
}

pub(super) fn monoty_is_aggregate_like_ty(
    arena: &super::mono::GlobalTypeArena,
    ty: &MonoTy,
) -> bool {
    super::types::monoty_is_aggregate_like(arena, ty) || matches!(ty, MonoTy::Array { .. })
}

pub(super) fn alloc_option_agg_slot(
    lowerer: &mut Lowerer<'_>,
    inner: &MonoTy,
) -> Result<super::LocalSlot, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let flag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: bool_ty,
        mutable: true,
    });
    let payload_ty = super::types::kir_inline_aggregate_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        inner,
    )?;
    let payload_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: payload_ty,
        mutable: true,
    });
    let flag_ptr = alloc_kir_slot(lowerer, bool_ty, flag_ptr_ty)?;
    let payload_ptr = alloc_kir_slot(lowerer, payload_ty, payload_ptr_ty)?;
    Ok(super::LocalSlot {
        ptr: flag_ptr,
        ty: MonoTy::Option(Box::new(inner.clone())),
        ptr_ty: flag_ptr_ty,
        aggregate: false,
        mutable: true,
        option: Some(super::OptionSlot {
            flag_ptr,
            val_ptr: payload_ptr,
            val_kir: payload_ty,
            inner_ty: inner.clone(),
        }),
        slice: None,
    })
}

pub(super) fn lower_option_agg_into(
    lowerer: &mut Lowerer<'_>,
    dst: KirValId,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
    let node = lowerer
        .hir
        .exprs
        .get(expr)
        .cloned()
        .ok_or_else(|| LowerError::new("option aggregate expression is missing"))?;
    let inner = option_agg_inner(lowerer.arena, &lowerer.expr_ty(expr))
        .ok_or_else(|| LowerError::new("expression is not an aggregate option"))?;
    match node.kind {
        HirExprKind::Null => lowerer.builder.emit_const_bool(false).map_err(build_error),
        HirExprKind::LocalRef(name) => {
            let slot = lowerer
                .env
                .get(&name)
                .cloned()
                .ok_or_else(|| LowerError::new("option binding is unbound"))?;
            let Some(option) = slot.option else {
                // Implicit lift: a plain `V` local used where `V?` is expected.
                copy_aggregate(lowerer, dst, slot.ptr, &inner, true, true)?;
                return lowerer.builder.emit_const_bool(true).map_err(build_error);
            };
            let flag = load(lowerer, option.flag_ptr, MonoTy::Bool)?;
            copy_aggregate(lowerer, dst, option.val_ptr, &inner, true, true)?;
            Ok(flag)
        }
        HirExprKind::Call { .. } | HirExprKind::MethodCall { .. } => {
            if let Some((enum_id, variant_index)) = lowerer.typed.variant_calls.get(&expr).copied()
            {
                let args = match &node.kind {
                    HirExprKind::Call { args, .. } | HirExprKind::MethodCall { args, .. } => {
                        args.clone()
                    }
                    _ => Vec::new(),
                };
                let value = lower_tagged_variant(lowerer, enum_id, variant_index as usize, &args)?;
                copy_aggregate(lowerer, dst, value, &inner, true, true)?;
                return lowerer.builder.emit_const_bool(true).map_err(build_error);
            }
            let (plan, args, receiver_ptr) = option_agg_call_plan(lowerer, expr, &node)?;
            if plan.option_sret.is_none() {
                if plan.ret == inner {
                    // Implicit lift: `V` returned where `V?` is expected. Lower the
                    // call directly so the payload is not wrapped into an option.
                    let value = match &node.kind {
                        HirExprKind::MethodCall {
                            receiver,
                            method,
                            args,
                            ..
                        } => lower_method_call(lowerer, expr, *receiver, *method, args)?,
                        HirExprKind::Call { callee, args, .. } => {
                            lower_call(lowerer, expr, *callee, args)?
                        }
                        _ => lower_expr(lowerer, expr)?,
                    };
                    copy_aggregate(lowerer, dst, value, &inner, true, true)?;
                    return lowerer.builder.emit_const_bool(true).map_err(build_error);
                }
                let label = match &node.kind {
                    HirExprKind::MethodCall { method, .. } => {
                        lowerer.interner.resolve(*method, str::to_string)
                    }
                    HirExprKind::Call { callee, .. } => {
                        lowerer.interner.resolve(*callee, str::to_string)
                    }
                    _ => "?".to_string(),
                };
                return Err(LowerError::new(format!(
                    "call does not return an aggregate option: `{label}` ret={:?} in `{}`",
                    plan.ret, lowerer.current_function
                )));
            }
            emit_option_agg_call_into(lowerer, &plan, &args, receiver_ptr, dst)
        }
        HirExprKind::StructLit {
            type_name, fields, ..
        } => {
            let _ = type_name;
            let struct_ty =
                kir_struct_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &inner)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: struct_ty,
                mutable: true,
            });
            let base = alloc_kir_slot(lowerer, struct_ty, ptr_ty)?;
            fill_struct_fields(lowerer, base, &inner, &fields)?;
            copy_aggregate(lowerer, dst, base, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
        HirExprKind::RawBlock(block) | HirExprKind::Block(block) => {
            let saved = lowerer.suppress_option_lift;
            lowerer.suppress_option_lift = true;
            let lowered = lowerer.lower_block(&block);
            lowerer.suppress_option_lift = saved;
            let (value, _) = lowered?;
            copy_aggregate(lowerer, dst, value, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
        _ => {
            let value = lower_expr(lowerer, expr)?;
            copy_aggregate(lowerer, dst, value, &inner, true, true)?;
            lowerer.builder.emit_const_bool(true).map_err(build_error)
        }
    }
}

fn option_agg_call_plan(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    node: &kor_hir::HirExpr,
) -> Result<(FuncPlan, Vec<HirExprId>, Option<KirValId>), LowerError> {
    match &node.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let Some(plan) = lowerer.plans.get(&(None, *callee)).cloned() {
                return Ok((plan, args.clone(), None));
            }
            if let Some(inst_args) = lowerer.typed.instantiated_calls.get(&expr).cloned()
                && !inst_args.is_empty()
            {
                let subst = inst_args
                    .iter()
                    .map(|arg| mono_arg_of(lowerer, arg))
                    .collect::<Vec<_>>();
                let plan = generic_free_plan(lowerer, *callee, subst)?;
                return Ok((plan, args.clone(), None));
            }
            Err(LowerError::new("aggregate option call has no plan"))
        }
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            let plan = resolve_value_method_plan(lowerer, *receiver, *method)?
                .ok_or_else(|| LowerError::new("aggregate option method has no plan"))?;
            let receiver_ptr = if plan.receiver.is_some() {
                let (pointer, _) = lower_place_ptr(lowerer, strip_move(lowerer, *receiver))?;
                Some(coerce_move_receiver(
                    lowerer,
                    pointer,
                    plan.this_ty,
                    plan.receiver_ty.as_ref(),
                )?)
            } else {
                None
            };
            Ok((plan, args.clone(), receiver_ptr))
        }
        _ => Err(LowerError::new("expression is not a call")),
    }
}

fn emit_option_agg_call_into(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    receiver_ptr: Option<KirValId>,
    dst: KirValId,
) -> Result<KirValId, LowerError> {
    let mut values = Vec::with_capacity(args.len() + 3);
    values.push(dst);
    if let Some(pointer) = receiver_ptr {
        values.push(pointer);
    }
    push_call_args(lowerer, plan, args, &mut values)?;
    values.push(state_value(lowerer)?);
    let results = emit_call(lowerer, plan, values)?;
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("aggregate option call produced no flag"))
}

fn lower_catch_value(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
    fallback: HirExprId,
) -> Result<KirValId, LowerError> {
    let info = super::flow::result_info(lowerer, inner)?;
    let result = lower_expr(lowerer, inner)?;
    let bool_ty = lowerer.builder.ty_bool();
    let is_ok = lowerer
        .builder
        .emit_op(KirOp::ResultIsOk(result), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let ok_value = lowerer
        .builder
        .emit_op(KirOp::ResultUnwrapOk(result), vec![info.ok_ty])
        .map_err(build_error)?[0];
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![ok_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let fallback_value = lower_expr(lowerer, fallback)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![fallback_value, else_state])
        .map_err(build_error)?;

    super::control::emit_gamma_typed(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
        info.ok_ty,
    )
}

fn lower_coalesce(
    lowerer: &mut Lowerer<'_>,
    lhs: HirExprId,
    rhs: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(lhs)) {
        return lower_coalesce_agg(lowerer, lhs, rhs, &inner);
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(lhs_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let then_value = if matches!(ty, MonoTy::Option(_)) {
        lhs_value
    } else {
        let inner = match lowerer.expr_ty(lhs) {
            MonoTy::Option(inner) => *inner,
            _ => MonoTy::Never,
        };
        let inner_ty = mono_kir(lowerer, &inner)?;
        lowerer
            .builder
            .emit_op(KirOp::OptionUnwrap(lhs_value), vec![inner_ty])
            .map_err(build_error)?[0]
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = lower_expr(lowerer, rhs)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn lower_coalesce_agg(
    lowerer: &mut Lowerer<'_>,
    lhs: HirExprId,
    rhs: HirExprId,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let payload_ty = super::types::kir_inline_aggregate_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        inner,
    )?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: payload_ty,
        mutable: true,
    });
    let dst = alloc_kir_slot(lowerer, payload_ty, ptr_ty)?;
    let condition = lower_option_agg_into(lowerer, dst, lhs)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let then_value = dst;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let fallback = lower_expr(lowerer, rhs)?;
    copy_aggregate(lowerer, dst, fallback, inner, true, true)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![dst, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        ptr_ty,
    )
}

/// Lowers an `if const name = value` scrutinee, binds `name` in the current
/// scope, and returns the is-some condition. Used by the statement-level
/// guard restructure so the branch body can use the binding.
pub(super) fn bind_if_const_payload(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
        let option_slot = alloc_option_agg_slot(lowerer, &inner)?;
        let option = option_slot
            .option
            .clone()
            .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
        let condition = lower_option_agg_into(lowerer, option.val_ptr, value)?;
        let payload_slot = super::LocalSlot {
            ptr: option.val_ptr,
            ty: inner.clone(),
            ptr_ty: lowerer.builder.ty(KirType::Ptr {
                pointee: option.val_kir,
                mutable: true,
            }),
            aggregate: true,
            mutable: true,
            option: None,
            slice: None,
        };
        lowerer.env.insert(name, payload_slot);
        return Ok(condition);
    }
    let opt_value = lower_expr(lowerer, value)?;
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let inner_ty = mono_kir(lowerer, &inner)?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    let slot = alloc_slot(lowerer, &inner)?;
    store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    Ok(condition)
}

fn lower_if_const(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
    then_block: &kor_hir::HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
    expr_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(value)) {
        return lower_if_const_agg(
            lowerer,
            name,
            value,
            then_block,
            else_branch,
            expr_ty,
            &inner,
        );
    }
    let opt_value = lower_expr(lowerer, value)?;
    let want_value = !matches!(expr_ty, MonoTy::Void | MonoTy::Never);
    let bool_ty = lowerer.builder.ty_bool();
    let condition = lowerer
        .builder
        .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
        .map_err(build_error)?[0];
    let inner = match lowerer.expr_ty(value) {
        MonoTy::Option(inner) => *inner,
        _ => MonoTy::Never,
    };
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let inner_ty = mono_kir(lowerer, &inner)?;
    let payload = lowerer
        .builder
        .emit_op(KirOp::OptionUnwrap(opt_value), vec![inner_ty])
        .map_err(build_error)?[0];
    let slot = alloc_slot(lowerer, &inner)?;
    store_slot(lowerer, &slot, payload)?;
    lowerer.env.insert(name, slot);
    let (then_value, _then_state) = lowerer.lower_block(then_block)?;
    let then_value = if want_value {
        then_value
    } else {
        void(lowerer)?
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            let (value, _state) = lowerer.lower_block(block)?;
            value
        }
        Some(kor_hir::HirElse::If(if_expr)) => lower_expr(lowerer, *if_expr)?,
        None => void(lowerer)?,
    };
    let else_value = if want_value {
        else_value
    } else {
        void(lowerer)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, expr_ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn lower_if_const_agg(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    value: HirExprId,
    then_block: &kor_hir::HirBlock,
    else_branch: Option<&kor_hir::HirElse>,
    expr_ty: &MonoTy,
    inner: &MonoTy,
) -> Result<KirValId, LowerError> {
    let want_value = !matches!(expr_ty, MonoTy::Void | MonoTy::Never);
    let option_slot = alloc_option_agg_slot(lowerer, inner)?;
    let option = option_slot
        .option
        .clone()
        .ok_or_else(|| LowerError::new("aggregate option slot is missing"))?;
    let condition = lower_option_agg_into(lowerer, option.val_ptr, value)?;
    let payload_slot = super::LocalSlot {
        ptr: option.val_ptr,
        ty: inner.clone(),
        ptr_ty: lowerer.builder.ty(KirType::Ptr {
            pointee: option.val_kir,
            mutable: true,
        }),
        aggregate: true,
        mutable: true,
        option: None,
        slice: None,
    };
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    lowerer.env.insert(name, payload_slot);
    let (then_value, _then_state) = lowerer.lower_block(then_block)?;
    let then_value = if want_value {
        then_value
    } else {
        void(lowerer)?
    };
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = match else_branch {
        Some(kor_hir::HirElse::Block(block)) => {
            let (value, _state) = lowerer.lower_block(block)?;
            value
        }
        Some(kor_hir::HirElse::If(if_expr)) => lower_expr(lowerer, *if_expr)?,
        None => void(lowerer)?,
    };
    let else_value = if want_value {
        else_value
    } else {
        void(lowerer)?
    };
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    let value_ty = mono_kir(lowerer, expr_ty)?;
    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn is_null_expr(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    matches!(
        lowerer.hir.exprs.get(expr).map(|node| &node.kind),
        Some(HirExprKind::Null)
    )
}

fn option_local_slot(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<super::LocalSlot> {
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

fn struct_lit_mono_ty(
    lowerer: &Lowerer<'_>,
    expr: HirExprId,
    type_name: SymId,
) -> Result<MonoTy, LowerError> {
    let Some((slot, _)) = lowerer
        .typed
        .types
        .iter()
        .find(|(_, info)| info.name == type_name)
    else {
        return Err(LowerError::new("struct literal has no aggregate layout"));
    };
    let global = lowerer
        .arena
        .local_type_global(lowerer.module_idx, slot.into_usize())
        .ok_or_else(|| LowerError::new("struct literal type has no global id"))?;
    let generic_count = lowerer
        .arena
        .generic_param_count(lowerer.module_idx, slot.into_usize());
    if generic_count == 0 {
        return Ok(MonoTy::Aggregate(global));
    }
    let args = lowerer
        .typed
        .instantiated_types
        .get(&expr)
        .map(|args| {
            args.iter()
                .map(|arg| mono_arg_of(lowerer, arg))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(MonoTy::GenericApp { base: global, args })
}

fn lower_struct_lit(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    type_name: SymId,
    fields: &[(SymId, HirExprId)],
) -> Result<KirValId, LowerError> {
    let mono = struct_lit_mono_ty(lowerer, expr, type_name)?;
    let struct_ty = kir_struct_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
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
    fill_struct_fields(lowerer, base, &mono, fields)?;
    Ok(base)
}

fn lower_const_value(
    lowerer: &mut Lowerer<'_>,
    ty: &MonoTy,
    value: kor_sema::ConstVal,
) -> Result<KirValId, LowerError> {
    match value {
        kor_sema::ConstVal::Int(value) => {
            let ty_id = mono_kir(lowerer, ty)?;
            lowerer
                .builder
                .emit_const_int(ty_id, value)
                .map_err(build_error)
        }
        kor_sema::ConstVal::Bool(value) => {
            lowerer.builder.emit_const_bool(value).map_err(build_error)
        }
        kor_sema::ConstVal::Param(_) => Err(LowerError::new(
            "const generic parameter is not resolved at runtime",
        )),
    }
}

fn lower_dot_variant(lowerer: &mut Lowerer<'_>, expr: HirExprId) -> Result<KirValId, LowerError> {
    let (enum_id, variant_index) = lowerer
        .typed
        .variant_calls
        .get(&expr)
        .copied()
        .ok_or_else(|| LowerError::new("dot variant has no resolved enum"))?;
    let info = lowerer
        .typed
        .enums
        .get(enum_id)
        .cloned()
        .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
    if info.is_tagged_union() {
        return lower_tagged_variant(lowerer, enum_id, variant_index as usize, &[]);
    }
    let global = lowerer
        .arena
        .mono_enum(lowerer.module_idx, enum_id.into_usize())
        .ok_or_else(|| LowerError::new("enum has no global identity"))?;
    let mono = MonoTy::Enum(global);
    let ty_id = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    lowerer
        .builder
        .emit_const_int(ty_id, variant_index as i128)
        .map_err(build_error)
}

fn lower_tagged_variant(
    lowerer: &mut Lowerer<'_>,
    enum_id: kor_sema::EnumId,
    variant_index: usize,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let info = lowerer
        .typed
        .enums
        .get(enum_id)
        .cloned()
        .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
    let global = lowerer
        .arena
        .mono_enum(lowerer.module_idx, enum_id.into_usize())
        .ok_or_else(|| LowerError::new("enum has no global identity"))?;
    let mono = MonoTy::Enum(global);
    let union_ty = kir_union_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: union_ty,
        mutable: true,
    });
    let base = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: union_ty }, vec![ptr_ty])
        .map_err(build_error)?[0];
    let backing = lowerer.mono_plain_ty(&info.backing);
    let tag_ty = kir_scalar_from_mono(&mut lowerer.builder, &backing);
    let tag = lowerer
        .builder
        .emit_const_int(tag_ty, variant_index as i128)
        .map_err(build_error)?;
    let tag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_ty,
        mutable: true,
    });
    let tag_ptr = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: base }, vec![tag_ptr_ty])
        .map_err(build_error)?[0];
    store(lowerer, tag_ptr, tag)?;
    let Some(variant) = info.variants.get(variant_index) else {
        return Err(LowerError::new("unknown enum variant"));
    };
    let offsets = info
        .variant_offsets
        .get(variant_index)
        .cloned()
        .unwrap_or_default();
    for (field_index, arg) in args.iter().enumerate() {
        let Some(field_ty) = variant.fields.get(field_index) else {
            return Err(LowerError::new("variant payload arity mismatch"));
        };
        let Some(offset) = offsets.get(field_index).copied() else {
            return Err(LowerError::new("variant field offset is missing"));
        };
        let field_ty = lowerer.mono_plain_ty(field_ty);
        let field_elem =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &field_ty)?;
        let field_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let field_ptr = lowerer
            .builder
            .emit_op(
                KirOp::VariantFieldPtr {
                    base_ptr: base,
                    variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                    field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![field_ptr_ty],
            )
            .map_err(build_error)?[0];
        let value = lower_expr(lowerer, *arg)?;
        if monoty_is_aggregate_like(lowerer.arena, &field_ty) {
            let src_mutable = place_mutability(lowerer, *arg);
            super::memory::copy_aggregate(lowerer, field_ptr, value, &field_ty, true, src_mutable)?;
        } else {
            store(lowerer, field_ptr, value)?;
        }
    }
    Ok(base)
}

pub(super) fn lower_struct_into_sret(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    expr: HirExprId,
) -> Result<(), LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr) else {
        return Err(LowerError::new("struct literal is missing"));
    };
    let HirExprKind::StructLit {
        type_name, fields, ..
    } = &node.kind
    else {
        return Err(LowerError::new("sret return expects a struct literal"));
    };
    let type_name = *type_name;
    let fields = fields.clone();
    let mono = struct_lit_mono_ty(lowerer, expr, type_name)?;
    fill_struct_fields(lowerer, base, &mono, &fields)
}

fn fill_struct_fields(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    mono: &MonoTy,
    fields: &[(SymId, HirExprId)],
) -> Result<(), LowerError> {
    let mut by_name = BTreeMap::new();
    for (name, value) in fields {
        by_name.insert(*name, *value);
    }
    let arena = lowerer.arena;
    let Some(field_defs) = arena.concrete_fields(mono) else {
        return Err(LowerError::new("struct literal has no aggregate layout"));
    };
    let layout = arena.layout_of(mono)?;
    for (index, (field_name, field_ty)) in field_defs.iter().enumerate() {
        let Some(value_id) = by_name.get(field_name).copied() else {
            return Err(LowerError::new("struct literal is missing a field"));
        };
        let value = lower_expr(lowerer, value_id)?;
        let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_from_mono(&mut lowerer.builder, arena, lowerer.mono, field_ty)?;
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
            .map_err(|error| {
                LowerError::new(format!(
                    "struct field `{}` of {:?}: {error:?} in `{}`",
                    resolve(lowerer.interner, *field_name),
                    mono,
                    lowerer.current_function
                ))
            })?;
        let pointer = pointers
            .first()
            .copied()
            .ok_or_else(|| LowerError::new("field address produced no pointer"))?;
        if super::types::monoty_is_place_value(lowerer.arena, field_ty) {
            let src_mutable = place_mutability(lowerer, value_id);
            super::memory::copy_aggregate(lowerer, pointer, value, field_ty, true, src_mutable)?;
        } else {
            store(lowerer, pointer, value)?;
        }
    }
    Ok(())
}

fn lower_field_access(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
    let (pointer, field_ty) = lower_field_ptr(lowerer, base, field)?;
    if super::types::monoty_is_place_value(lowerer.arena, &field_ty) {
        Ok(pointer)
    } else {
        load(lowerer, pointer, field_ty)
    }
}

fn place_expr_type(lowerer: &Lowerer<'_>, expr: HirExprId) -> Option<MonoTy> {
    let node = lowerer.hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::LocalRef(name) => lowerer.env.get(name).map(|slot| slot.ty.clone()),
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            lowerer.env.get(&this_symbol).map(|slot| slot.ty.clone())
        }
        HirExprKind::FieldAccess { base, field } => {
            let base_ty = place_expr_type(lowerer, *base)?;
            let fields = lowerer.arena.concrete_fields(&base_ty)?;
            fields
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
) -> Result<(KirValId, MonoTy), LowerError> {
    let base_ty = place_expr_type(lowerer, base).unwrap_or_else(|| lowerer.expr_ty(base));
    let arena = lowerer.arena;
    let Some(field_defs) = arena.concrete_fields(&base_ty) else {
        return Err(LowerError::new(format!(
            "field access base is not an aggregate: {base_ty:?}"
        )));
    };
    let layout = arena.layout_of(&base_ty)?;
    let Some((index, (_, field_ty))) = field_defs
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name == &field)
    else {
        return Err(LowerError::new("unknown aggregate field"));
    };
    let field_ty = field_ty.clone();
    let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
    let base_ptr = lower_expr(lowerer, base)?;
    let field_elem = kir_field_from_mono(&mut lowerer.builder, arena, lowerer.mono, &field_ty)?;
    let mutable = place_mutability(lowerer, base);
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: field_elem,
        mutable,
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
    Ok((pointer, field_ty))
}
fn place_mutability(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::This) => lowerer.this_mutable,
        Some(HirExprKind::LocalRef(name)) => lowerer
            .env
            .get(name)
            .map(|slot| slot.mutable)
            .unwrap_or(true),
        Some(
            HirExprKind::FieldAccess { base, .. }
            | HirExprKind::Inout(base)
            | HirExprKind::Move(base)
            | HirExprKind::Deref(base),
        ) => place_mutability(lowerer, *base),
        _ => true,
    }
}

/// A move/inout receiver owns its value: when the caller only has a
/// read-only pointer to an owned aggregate (e.g. a by-value parameter),
/// copy it into a fresh mutable slot so the ownership transfer checks out.
fn coerce_move_receiver(
    lowerer: &mut Lowerer<'_>,
    pointer: KirValId,
    expected: Option<KirTypeId>,
    ty: Option<&MonoTy>,
) -> Result<KirValId, LowerError> {
    let (Some(expected), Some(ty)) = (expected, ty) else {
        return Ok(pointer);
    };
    let Some(KirType::Ptr {
        pointee: want,
        mutable: true,
    }) = lowerer.builder.type_at(expected).cloned()
    else {
        return Ok(pointer);
    };
    let Some(actual) = lowerer.builder.value_type(pointer) else {
        return Ok(pointer);
    };
    let Some(KirType::Ptr {
        pointee: have,
        mutable: false,
    }) = lowerer.builder.type_at(actual).cloned()
    else {
        return Ok(pointer);
    };
    if have != want {
        return Ok(pointer);
    }
    let slot = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: want }, vec![expected])
        .map_err(build_error)?[0];
    copy_aggregate(lowerer, slot, pointer, ty, true, false)?;
    Ok(slot)
}

fn lower_place_ptr(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<(KirValId, MonoTy), LowerError> {
    let Some(node) = lowerer.hir.exprs.get(expr).cloned() else {
        return Err(LowerError::new("place expression is missing"));
    };
    match node.kind {
        HirExprKind::LocalRef(name) => {
            let slot = lowerer.env.get(&name).cloned().ok_or_else(|| {
                LowerError::new(format!(
                    "place local is unbound: `{}`",
                    lowerer.interner.resolve(name, |text| text.to_string())
                ))
            })?;
            Ok((slot.ptr, slot.ty))
        }
        HirExprKind::This => {
            let this_symbol = lowerer.interner.intern("this");
            let slot = lowerer
                .env
                .get(&this_symbol)
                .cloned()
                .ok_or_else(|| LowerError::new("`this` is unbound outside a method"))?;
            Ok((slot.ptr, slot.ty))
        }
        HirExprKind::FieldAccess { base, field } => lower_field_ptr(lowerer, base, field),
        HirExprKind::Index { base, index } => lower_index_ptr(lowerer, base, index),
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
    if matches!(op, BinaryOp::And | BinaryOp::Or) {
        return lower_logical(lowerer, op, lhs, rhs);
    }
    if matches!(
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
    ) {
        if let Some(slot) = option_local_slot(lowerer, lhs) {
            let rhs_value = lower_expr(lowerer, rhs)?;
            store_slot(lowerer, &slot, rhs_value)?;
            return void(lowerer);
        }
        let (ptr, place_ty) = lower_place_ptr(lowerer, lhs)?;
        let rhs_value = lower_expr(lowerer, rhs)?;
        let value = match op {
            BinaryOp::Assign => {
                if super::types::monoty_is_aggregate_like(lowerer.arena, &place_ty) {
                    super::memory::copy_aggregate(lowerer, ptr, rhs_value, &place_ty, true, true)?;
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
        return void(lowerer);
    }
    if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
        let lhs_null = is_null_expr(lowerer, lhs);
        let rhs_null = is_null_expr(lowerer, rhs);
        if lhs_null != rhs_null {
            let optional = if lhs_null { rhs } else { lhs };
            if let Some(inner) = option_agg_inner(lowerer.arena, &lowerer.expr_ty(optional)) {
                let payload_ty = super::types::kir_inline_aggregate_from_mono(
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
                    return Ok(is_some);
                }
                let false_value = lowerer
                    .builder
                    .emit_const_bool(false)
                    .map_err(build_error)?;
                return Ok(lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(is_some, false_value), vec![bool_ty])
                    .map_err(build_error)?[0]);
            }
            let opt_value = lower_expr(lowerer, optional)?;
            let bool_ty = lowerer.builder.ty_bool();
            let is_some = lowerer
                .builder
                .emit_op(KirOp::OptionIsSome(opt_value), vec![bool_ty])
                .map_err(build_error)?[0];
            if op == BinaryOp::Ne {
                return Ok(is_some);
            }
            let false_value = lowerer
                .builder
                .emit_const_bool(false)
                .map_err(build_error)?;
            return Ok(lowerer
                .builder
                .emit_op(KirOp::CmpEq(is_some, false_value), vec![bool_ty])
                .map_err(build_error)?[0]);
        }
    }
    let lhs_value = lower_expr(lowerer, lhs)?;
    let rhs_value = lower_expr(lowerer, rhs)?;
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
            return emit_binary_value(lowerer, float_op, &ty);
        }
    }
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
    };
    let ty = lowerer.expr_ty(expr);
    emit_binary_value(lowerer, op, &ty)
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

fn strip_move(lowerer: &Lowerer<'_>, receiver: HirExprId) -> HirExprId {
    match lowerer.hir.exprs.get(receiver).map(|expr| &expr.kind) {
        Some(HirExprKind::Move(inner)) => *inner,
        _ => receiver,
    }
}

fn static_type_name(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<(SymId, HirExprId)> {
    let node = lowerer.hir.exprs.get(receiver)?;
    let HirExprKind::TypeInst { base, .. } = &node.kind else {
        return None;
    };
    match lowerer.hir.exprs.get(*base).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name)) if !lowerer.env.contains_key(name) => {
            Some((*name, receiver))
        }
        _ => None,
    }
}

fn plain_type_receiver(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<SymId> {
    match lowerer.hir.exprs.get(receiver).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name))
            if !lowerer.env.contains_key(name)
                && !lowerer.typed.enum_ids.contains_key(name)
                && lowerer
                    .typed
                    .types
                    .iter()
                    .any(|(_, info)| info.name == *name) =>
        {
            Some(*name)
        }
        _ => None,
    }
}

fn mono_len_value(len: &super::mono::MonoArrayLen) -> u64 {
    match len {
        super::mono::MonoArrayLen::Concrete(value) => *value,
        super::mono::MonoArrayLen::Param(_) => 0,
    }
}

fn mono_arg_of(lowerer: &Lowerer<'_>, arg: &kor_sema::GenericArgVal) -> MonoArg {
    match arg {
        kor_sema::GenericArgVal::Ty(ty) => MonoArg::Ty(lowerer.mono_ty_of(ty)),
        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Int(value)) => MonoArg::ConstInt(*value),
        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Param(index)) => MonoArg::Param(*index),
        kor_sema::GenericArgVal::Const(kor_sema::ConstVal::Bool(_)) => MonoArg::ConstInt(0),
    }
}

fn lower_repeat_count(lowerer: &Lowerer<'_>, count: HirExprId) -> Result<u64, LowerError> {
    if let Some(value) = lowerer.typed.meta_refs.get(&count) {
        return match value {
            kor_sema::ConstVal::Int(value) => u64::try_from(*value)
                .map_err(|_| LowerError::new("array repeat count is out of range")),
            kor_sema::ConstVal::Bool(_) | kor_sema::ConstVal::Param(_) => {
                Err(LowerError::new("array repeat count is not an integer"))
            }
        };
    }
    if let Some(index) = lowerer.typed.const_param_refs.get(&count).copied() {
        return match lowerer.subst.get(index as usize) {
            Some(MonoArg::ConstInt(value)) => u64::try_from(*value)
                .map_err(|_| LowerError::new("array repeat count is out of range")),
            _ => Err(LowerError::new(
                "array repeat count did not resolve to a constant",
            )),
        };
    }
    match lowerer.hir.exprs.get(count).map(|expr| &expr.kind) {
        Some(HirExprKind::IntLit(value)) if *value >= 0 => Ok(*value as u64),
        _ => Err(LowerError::new("array repeat count is not a constant")),
    }
}

fn static_generic_args(lowerer: &Lowerer<'_>, receiver: HirExprId) -> Option<Vec<MonoArg>> {
    let args = lowerer.typed.instantiated_types.get(&receiver)?;
    if args.is_empty() {
        return None;
    }
    Some(args.iter().map(|arg| mono_arg_of(lowerer, arg)).collect())
}

fn concrete_method_plan(
    lowerer: &Lowerer<'_>,
    gid: super::mono::GlobalTypeId,
    method: SymId,
) -> Option<FuncPlan> {
    if let Some(entry) = lowerer.mono.concrete_method_lambdas.get(&(gid, method)) {
        return Some(entry.plan.clone());
    }
    let owner = lowerer.arena.type_info(gid)?.name;
    lowerer.plans.get(&(Some(owner), method)).cloned()
}

/// Resolves the plan for a value-receiver method call.
pub(super) fn resolve_value_method_plan(
    lowerer: &mut Lowerer<'_>,
    receiver: HirExprId,
    method: SymId,
) -> Result<Option<FuncPlan>, LowerError> {
    let target = strip_move(lowerer, receiver);
    let receiver_mono = lowerer.expr_ty(target);
    match &receiver_mono {
        MonoTy::Aggregate(gid) => Ok(concrete_method_plan(lowerer, *gid, method)),
        MonoTy::GenericApp { base, args } => {
            let Some(info) = lowerer.arena.type_info(*base) else {
                return Ok(None);
            };
            let Some(method_info) = info.methods.get(&method) else {
                return Ok(None);
            };
            let key = MonoCallKey {
                module_idx: method_info.owner_module_idx,
                func_id: method_info.func_id,
                subst: args.clone(),
            };
            Ok(Some(lowerer.ensure_mono_lambda(&key)?.plan))
        }
        _ => Ok(None),
    }
}

fn generic_static_plan(
    lowerer: &mut Lowerer<'_>,
    type_name: SymId,
    method: SymId,
    subst: Vec<MonoArg>,
) -> Result<FuncPlan, LowerError> {
    let target = if let Some(function) = lowerer
        .typed
        .functions
        .iter()
        .find(|function| function.owner_type == Some(type_name) && function.name == method)
    {
        MonoCallKey {
            module_idx: lowerer.module_idx,
            func_id: function.func,
            subst,
        }
    } else {
        let imported = lowerer
            .typed
            .imported_methods
            .get(&(type_name, method))
            .ok_or_else(|| LowerError::new("generic static method is not imported"))?;
        let module_idx = lowerer
            .arena
            .module_idx(&imported.symbol.module)
            .ok_or_else(|| LowerError::new("generic static method module is unknown"))?;
        let target_name = imported.symbol.name;
        let owner = imported.owner;
        let function =
            lowerer
                .modules
                .get(module_idx)
                .and_then(|module| {
                    module.typed.functions.iter().find(|function| {
                        function.name == target_name && function.owner_type == owner
                    })
                })
                .ok_or_else(|| LowerError::new("generic static method has no typed body"))?;
        MonoCallKey {
            module_idx,
            func_id: function.func,
            subst,
        }
    };
    Ok(lowerer.ensure_mono_lambda(&target)?.plan)
}

fn generic_free_plan(
    lowerer: &mut Lowerer<'_>,
    callee: SymId,
    subst: Vec<MonoArg>,
) -> Result<FuncPlan, LowerError> {
    if let Some(function) = lowerer
        .typed
        .functions
        .iter()
        .find(|function| function.owner_type.is_none() && function.name == callee)
    {
        let key = MonoCallKey {
            module_idx: lowerer.module_idx,
            func_id: function.func,
            subst,
        };
        return Ok(lowerer.ensure_mono_lambda(&key)?.plan);
    }
    let imported = lowerer
        .typed
        .imported_functions
        .get(&callee)
        .ok_or_else(|| LowerError::new("generic call target is unknown"))?;
    let module_idx = lowerer
        .arena
        .module_idx(&imported.symbol.module)
        .ok_or_else(|| LowerError::new("generic call target module is unknown"))?;
    let target_name = imported.symbol.name;
    let function = lowerer
        .modules
        .get(module_idx)
        .and_then(|module| {
            module
                .typed
                .functions
                .iter()
                .find(|function| function.owner_type.is_none() && function.name == target_name)
        })
        .ok_or_else(|| LowerError::new("generic call target has no typed body"))?;
    let key = MonoCallKey {
        module_idx,
        func_id: function.func,
        subst,
    };
    Ok(lowerer.ensure_mono_lambda(&key)?.plan)
}

fn lower_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    callee: SymId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let callee_name = resolve(lowerer.interner, callee);
    if lowerer.typed.units.contains_key(&callee_name) {
        let Some(arg) = args.first() else {
            return Err(LowerError::new("unit constructor requires an argument"));
        };
        return lower_expr(lowerer, *arg);
    }
    if callee_name == "consume" {
        if let Some(arg) = args.first() {
            let _ = lower_expr(lowerer, *arg)?;
        }
        return void(lowerer);
    }
    if let Some(value) = lower_intrinsic_call(lowerer, expr, &callee_name, args)? {
        return Ok(value);
    }
    let extern_func = lowerer
        .typed
        .externs
        .iter()
        .find(|item| item.name == callee)
        .cloned();
    if let Some(extern_func) = extern_func {
        return lower_extern_call(lowerer, &extern_func, args);
    }
    if let Some(inst_args) = lowerer.typed.instantiated_calls.get(&expr).cloned()
        && !inst_args.is_empty()
    {
        let subst = inst_args
            .iter()
            .map(|arg| mono_arg_of(lowerer, arg))
            .collect::<Vec<_>>();
        let plan = generic_free_plan(lowerer, callee, subst)?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    let plan = lowerer
        .plans
        .get(&(None, callee))
        .cloned()
        .ok_or_else(|| LowerError::new("call target has no KIR lambda"))?;
    emit_plan_call(lowerer, &plan, args, None)
}

fn lower_method_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    receiver: HirExprId,
    method: SymId,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    if let Some((enum_id, variant_index)) = lowerer.typed.variant_calls.get(&expr).copied() {
        return lower_tagged_variant(lowerer, enum_id, variant_index as usize, args);
    }
    let target = strip_move(lowerer, receiver);
    if resolve(lowerer.interner, method) == "truncToI32" {
        let value = lower_expr(lowerer, target)?;
        let i32_ty = lowerer.builder.ty_i32();
        return Ok(lowerer
            .builder
            .emit_op(KirOp::FloatToI32Sat(value), vec![i32_ty])
            .map_err(build_error)?[0]);
    }
    if let Some(dst) = match resolve(lowerer.interner, method).as_str() {
        "toI8" => Some(KirType::I8),
        "toI32" => Some(KirType::I32),
        "toI64" => Some(KirType::I64),
        "toU8" => Some(KirType::U8),
        "toU32" => Some(KirType::U32),
        "toU64" => Some(KirType::U64),
        "toIsize" => Some(KirType::Isize),
        "toUsize" => Some(KirType::Usize),
        _ => None,
    } {
        let value = lower_expr(lowerer, target)?;
        let dst_ty = lowerer.builder.ty(dst);
        return Ok(lowerer
            .builder
            .emit_op(KirOp::IntCast { val: value, dst_ty }, vec![dst_ty])
            .map_err(build_error)?[0]);
    }
    let module_alias = match lowerer.hir.exprs.get(target).map(|expr| &expr.kind) {
        Some(HirExprKind::LocalRef(name)) if lowerer.typed.module_aliases.contains(name) => {
            Some(*name)
        }
        _ => None,
    };
    if let Some(alias) = module_alias {
        let plan = lowerer
            .plans
            .get(&(Some(alias), method))
            .cloned()
            .ok_or_else(|| LowerError::new("module function target has no KIR lambda"))?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    if let Some((type_name, receiver_expr)) = static_type_name(lowerer, receiver) {
        if let Some(subst) = static_generic_args(lowerer, receiver_expr) {
            let plan = generic_static_plan(lowerer, type_name, method, subst)?;
            return emit_plan_call(lowerer, &plan, args, None);
        }
        let plan = lowerer
            .plans
            .get(&(Some(type_name), method))
            .cloned()
            .ok_or_else(|| LowerError::new("static method target has no KIR lambda"))?;
        return emit_plan_call(lowerer, &plan, args, None);
    }
    if let Some(type_name) = plain_type_receiver(lowerer, target)
        && let Some(plan) = lowerer.plans.get(&(Some(type_name), method)).cloned()
    {
        return emit_plan_call(lowerer, &plan, args, None);
    }
    let plan = resolve_value_method_plan(lowerer, target, method)?.ok_or_else(|| {
        LowerError::new(format!(
            "method target has no KIR lambda: `{}` on `{:?}` in `{}`",
            lowerer.interner.resolve(method, str::to_string),
            lowerer.expr_ty(target),
            lowerer.current_function
        ))
    })?;
    let receiver_ptr = if plan.receiver.is_some() {
        let (pointer, _) = lower_place_ptr(lowerer, target)?;
        Some(coerce_move_receiver(
            lowerer,
            pointer,
            plan.this_ty,
            plan.receiver_ty.as_ref(),
        )?)
    } else {
        None
    };
    emit_plan_call(lowerer, &plan, args, receiver_ptr)
}

fn lower_intrinsic_call(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    name: &str,
    args: &[HirExprId],
) -> Result<Option<KirValId>, LowerError> {
    match name {
        "sizeOf" | "alignOf" => {
            let mono = intrinsic_type_mono(lowerer, expr)?;
            let layout = lowerer.arena.layout_of(&mono)?;
            let value = if name == "sizeOf" {
                layout.size
            } else {
                layout.align
            };
            let usize_ty = lowerer.builder.ty(KirType::Usize);
            let value = lowerer
                .builder
                .emit_const_int(usize_ty, i128::from(value))
                .map_err(build_error)?;
            Ok(Some(value))
        }
        "ptrNull" => {
            let mono = intrinsic_type_mono(lowerer, expr)?;
            let pointee =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee,
                mutable: true,
            });
            let value = lowerer
                .builder
                .emit_op(KirOp::PtrNull { ptr_ty }, vec![ptr_ty])
                .map_err(build_error)?[0];
            Ok(Some(value))
        }
        "ptrIsNull" => {
            let Some(arg) = args.first() else {
                return Err(LowerError::new("ptrIsNull expects one argument"));
            };
            let pointer = lower_expr(lowerer, *arg)?;
            let bool_ty = lowerer.builder.ty_bool();
            let value = lowerer
                .builder
                .emit_op(KirOp::PtrIsNull(pointer), vec![bool_ty])
                .map_err(build_error)?[0];
            Ok(Some(value))
        }
        "ptrCast" => {
            let Some(arg) = args.first() else {
                return Err(LowerError::new("ptrCast expects one argument"));
            };
            let pointer = lower_expr(lowerer, *arg)?;
            let mono = intrinsic_type_mono(lowerer, expr)?;
            let pointee =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
            let source_mutable = match lowerer.expr_ty(*arg) {
                MonoTy::Ptr { mutable, .. } => mutable,
                _ => true,
            };
            let dst_ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee,
                mutable: source_mutable,
            });
            let value = lowerer
                .builder
                .emit_op(
                    KirOp::PtrCast {
                        ptr: pointer,
                        dst_ptr_ty,
                    },
                    vec![dst_ptr_ty],
                )
                .map_err(build_error)?[0];
            Ok(Some(value))
        }
        "ptrSlice" => {
            let Some(pointer_expr) = args.first() else {
                return Err(LowerError::new("ptrSlice expects a pointer and a length"));
            };
            let Some(length_expr) = args.get(1) else {
                return Err(LowerError::new("ptrSlice expects a pointer and a length"));
            };
            let pointer = lower_expr(lowerer, *pointer_expr)?;
            let length = lower_expr(lowerer, *length_expr)?;
            let mono = intrinsic_type_mono(lowerer, expr)?;
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
            let slice_ty = lowerer.builder.ty(KirType::Slice {
                elem: elem_kir,
                mutable: false,
            });
            let value = lowerer
                .builder
                .emit_op(
                    KirOp::SliceMake {
                        ptr: pointer,
                        len: length,
                        slice_ty,
                    },
                    vec![slice_ty],
                )
                .map_err(build_error)?[0];
            Ok(Some(value))
        }
        "ptrAdd" => {
            let Some(pointer_expr) = args.first() else {
                return Err(LowerError::new("ptrAdd expects a pointer and an index"));
            };
            let Some(index_expr) = args.get(1) else {
                return Err(LowerError::new("ptrAdd expects a pointer and an index"));
            };
            let (element, mutable) = match lowerer.expr_ty(*pointer_expr) {
                MonoTy::Ptr { inner, mutable } => (*inner, mutable),
                _ => return Err(LowerError::new("ptrAdd pointer type is not a pointer")),
            };
            let pointer = lower_expr(lowerer, *pointer_expr)?;
            let index = lower_expr(lowerer, *index_expr)?;
            let stride = super::types::mono_size_align(lowerer.arena, &element)
                .0
                .max(1);
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &element)?;
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: elem_kir,
                mutable,
            });
            let value = lowerer
                .builder
                .emit_op(
                    KirOp::ElemPtr {
                        base_ptr: pointer,
                        index,
                        elem_stride: stride,
                    },
                    vec![ptr_ty],
                )
                .map_err(build_error)?[0];
            Ok(Some(value))
        }
        "ptrRead" => {
            let Some(pointer_expr) = args.first() else {
                return Err(LowerError::new("ptrRead expects one argument"));
            };
            let value_ty = match lowerer.expr_ty(*pointer_expr) {
                MonoTy::Ptr { inner, .. } => *inner,
                _ => return Err(LowerError::new("ptrRead operand is not a pointer")),
            };
            let pointer = lower_expr(lowerer, *pointer_expr)?;
            if super::types::monoty_is_aggregate_like(lowerer.arena, &value_ty) {
                let inline_ty = super::types::kir_inline_aggregate_from_mono(
                    &mut lowerer.builder,
                    lowerer.arena,
                    lowerer.mono,
                    &value_ty,
                )?;
                let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
                    pointee: inline_ty,
                    mutable: true,
                });
                let dest = lowerer
                    .builder
                    .emit_op(KirOp::StackSlot { elem_ty: inline_ty }, vec![dest_ptr_ty])
                    .map_err(build_error)?[0];
                super::memory::copy_aggregate(lowerer, dest, pointer, &value_ty, true, true)?;
                Ok(Some(dest))
            } else {
                let value = super::memory::load(lowerer, pointer, value_ty)?;
                Ok(Some(value))
            }
        }
        "ptrWrite" => {
            let Some(pointer_expr) = args.first() else {
                return Err(LowerError::new("ptrWrite expects a pointer and a value"));
            };
            let Some(value_expr) = args.get(1) else {
                return Err(LowerError::new("ptrWrite expects a pointer and a value"));
            };
            let pointer = lower_expr(lowerer, *pointer_expr)?;
            let value_ty = lowerer.expr_ty(*value_expr);
            let value = lower_expr(lowerer, *value_expr)?;
            if super::types::monoty_is_aggregate_like(lowerer.arena, &value_ty) {
                let src_mutable = place_mutability(lowerer, *value_expr);
                super::memory::copy_aggregate(
                    lowerer,
                    pointer,
                    value,
                    &value_ty,
                    true,
                    src_mutable,
                )?;
            } else {
                store(lowerer, pointer, value)?;
            }
            Ok(Some(void(lowerer)?))
        }
        _ => Ok(None),
    }
}

fn intrinsic_type_mono(lowerer: &mut Lowerer<'_>, expr: HirExprId) -> Result<MonoTy, LowerError> {
    let Some(arg) = lowerer
        .typed
        .instantiated_calls
        .get(&expr)
        .and_then(|args| args.first())
        .cloned()
    else {
        return Err(LowerError::new("intrinsic type argument is missing"));
    };
    match mono_arg_of(lowerer, &arg) {
        MonoArg::Ty(ty) => Ok(super::mono::substitute_mono_ty(&ty, &lowerer.subst)),
        _ => Err(LowerError::new("intrinsic type argument is not a type")),
    }
}

fn lower_extern_call(
    lowerer: &mut Lowerer<'_>,
    extern_func: &kor_sema::TypedExtern,
    args: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let extern_id = if let Some(id) = lowerer.extern_kir.get(&extern_func.symbol).copied() {
        id
    } else {
        let mut params = Vec::with_capacity(extern_func.signature.params.len() + 1);
        for param in &extern_func.signature.params {
            let mono = lowerer.mono_plain_ty(param);
            params.push(kir_type_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &mono,
            )?);
        }
        params.push(lowerer.state_ty);
        let ret = lowerer.mono_plain_ty(&extern_func.signature.ret);
        let ret_ty = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &ret)?;
        let results = vec![ret_ty, lowerer.state_ty];
        let sig = lowerer.builder.ty_fn_sig(params, results);
        let id = lowerer.builder.declare_extern(
            extern_func.symbol.clone(),
            sig,
            kor_kir::CallingConv::C,
        );
        lowerer.extern_kir.insert(extern_func.symbol.clone(), id);
        id
    };
    let ret = lowerer.mono_plain_ty(&extern_func.signature.ret);
    let ret_ty = kir_type_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &ret)?;
    let mut values = Vec::with_capacity(args.len() + 1);
    for arg in args {
        values.push(lower_expr(lowerer, *arg)?);
    }
    values.push(state_value(lowerer)?);
    let results = lowerer
        .builder
        .emit_op(
            KirOp::ExternCall {
                callee: extern_id,
                args: values,
            },
            vec![ret_ty, lowerer.state_ty],
        )
        .map_err(build_error)?;
    lowerer.state = results.get(1).copied();
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("extern call produced no value"))
}

fn emit_plan_call(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    receiver_ptr: Option<KirValId>,
) -> Result<KirValId, LowerError> {
    let sret_slot = reserve_sret(lowerer, plan)?;
    let mut values = Vec::with_capacity(args.len() + 3);
    if let Some(slot) = sret_slot {
        values.push(slot);
    }
    if let Some(pointer) = receiver_ptr {
        values.push(pointer);
    }
    push_call_args(lowerer, plan, args, &mut values)?;
    values.push(state_value(lowerer)?);
    let results = emit_call(lowerer, plan, values)?;
    call_result(plan, sret_slot, &results)
}

fn reserve_sret(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
) -> Result<Option<KirValId>, LowerError> {
    match &plan.sret {
        Some(sret) => Ok(Some(alloc_kir_slot(lowerer, sret.struct_ty, sret.ptr_ty)?)),
        None => Ok(None),
    }
}

fn push_call_args(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    args: &[HirExprId],
    values: &mut Vec<KirValId>,
) -> Result<(), LowerError> {
    for (index, arg) in args.iter().enumerate() {
        if let Some(slice_ty) = plan.params.get(index).cloned()
            && let MonoTy::Slice { elem, .. } = &slice_ty
        {
            let inner = match lowerer.hir.exprs.get(*arg).map(|expr| &expr.kind) {
                Some(HirExprKind::Inout(inner)) | Some(HirExprKind::Move(inner)) => *inner,
                _ => *arg,
            };
            let actual_ty = lowerer.expr_ty(inner);
            let elem_kir =
                kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, elem)?;
            let usize_ty = lowerer.builder.ty(KirType::Usize);
            let slice_kir = mono_kir(lowerer, &slice_ty)?;
            let (ptr, len) = match &actual_ty {
                MonoTy::Array { len, .. } => {
                    let ptr = lower_expr(lowerer, inner)?;
                    let len = lowerer
                        .builder
                        .emit_const_int(usize_ty, i128::from(mono_len_value(len)))
                        .map_err(build_error)?;
                    (ptr, len)
                }
                MonoTy::Slice {
                    mutable: actual_mutable,
                    ..
                } => {
                    let value = lower_expr(lowerer, inner)?;
                    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                        pointee: elem_kir,
                        mutable: *actual_mutable,
                    });
                    let ptr = lowerer
                        .builder
                        .emit_op(KirOp::SlicePtr(value), vec![ptr_ty])
                        .map_err(build_error)?[0];
                    let len = lowerer
                        .builder
                        .emit_op(KirOp::SliceLen(value), vec![usize_ty])
                        .map_err(build_error)?[0];
                    (ptr, len)
                }
                _ => {
                    return Err(LowerError::new(
                        "slice parameter requires an array or slice argument",
                    ));
                }
            };
            values.push(
                lowerer
                    .builder
                    .emit_op(
                        KirOp::SliceMake {
                            ptr,
                            len,
                            slice_ty: slice_kir,
                        },
                        vec![slice_kir],
                    )
                    .map_err(build_error)?[0],
            );
            continue;
        }
        let mode = plan
            .param_modes
            .get(index)
            .copied()
            .unwrap_or(kor_hir::ParamMode::In);
        if matches!(mode, kor_hir::ParamMode::Inout) {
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
    Ok(())
}

fn emit_call(
    lowerer: &mut Lowerer<'_>,
    plan: &FuncPlan,
    values: Vec<KirValId>,
) -> Result<Vec<KirValId>, LowerError> {
    let ret_ty = match plan.fallible {
        Some(info) => info.result_ty,
        None if plan.option_sret.is_some() => lowerer.builder.ty_bool(),
        None if plan.sret.is_some() => lowerer.void_ty,
        None => mono_kir(lowerer, &plan.ret)?,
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
    Ok(results)
}

fn call_result(
    plan: &FuncPlan,
    sret_slot: Option<KirValId>,
    results: &[KirValId],
) -> Result<KirValId, LowerError> {
    if plan.fallible.is_none()
        && let Some(slot) = sret_slot
    {
        return Ok(slot);
    }
    results
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("call produced no value"))
}

fn lower_switch(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
    expr_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let value_ty = mono_kir(lowerer, expr_ty)?;
    lower_switch_chain(lowerer, scrutinee, arms, value_ty, false)
}

pub(super) fn lower_switch_return(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
) -> Result<KirValId, LowerError> {
    let value_ty = lowerer.function_result_ty;
    lower_switch_chain(lowerer, scrutinee, arms, value_ty, true)
}

fn lower_switch_chain(
    lowerer: &mut Lowerer<'_>,
    scrutinee: HirExprId,
    arms: &[HirSwitchArm],
    value_ty: KirTypeId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    if arms.is_empty() {
        return void(lowerer);
    }
    let scrutinee_value = lower_expr(lowerer, scrutinee)?;
    let scrutinee_ty = lowerer.expr_ty(scrutinee);
    lower_switch_from(
        lowerer,
        scrutinee_value,
        &scrutinee_ty,
        arms,
        0,
        value_ty,
        as_return,
    )
}

#[allow(clippy::too_many_arguments)]
fn lower_switch_from(
    lowerer: &mut Lowerer<'_>,
    scrutinee_value: KirValId,
    scrutinee_ty: &MonoTy,
    arms: &[HirSwitchArm],
    index: usize,
    value_ty: KirTypeId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    let arm = arms
        .get(index)
        .ok_or_else(|| LowerError::new("switch arm index is out of bounds"))?;
    let single = if arm.patterns.len() == 1 {
        arm.patterns.first()
    } else {
        None
    };
    if index + 1 == arms.len() {
        if let Some(HirPattern::Variant {
            variant, bindings, ..
        }) = single
            && !bindings.is_empty()
            && let Some(info) = tagged_enum_info(lowerer.arena, scrutinee_ty).cloned()
            && let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
        {
            bind_variant_fields(lowerer, scrutinee_value, &info, variant_index, bindings)?;
        }
        return lower_arm_value(lowerer, arm.body, as_return);
    }
    if matches!(single, Some(HirPattern::Wildcard(_))) {
        return lower_arm_value(lowerer, arm.body, as_return);
    }
    let condition = arm_condition(lowerer, scrutinee_value, scrutinee_ty, &arm.patterns)?;
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    if let Some(HirPattern::Variant {
        variant, bindings, ..
    }) = single
        && !bindings.is_empty()
        && let Some(info) = tagged_enum_info(lowerer.arena, scrutinee_ty).cloned()
        && let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
    {
        bind_variant_fields(lowerer, scrutinee_value, &info, variant_index, bindings)?;
    }
    let then_value = lower_arm_value(lowerer, arm.body, as_return)?;
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![then_value, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let else_value = lower_switch_from(
        lowerer,
        scrutinee_value,
        scrutinee_ty,
        arms,
        index + 1,
        value_ty,
        as_return,
    )?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![else_value, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        condition,
        branch_state,
        &slots,
        vec![then_region, else_region],
        value_ty,
    )
}

fn tagged_condition(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    info: &super::mono::GlobalEnumInfo,
    variant_index: usize,
) -> Result<KirValId, LowerError> {
    let mutable = match lowerer
        .builder
        .value_type(base)
        .and_then(|id| lowerer.builder.type_at(id))
    {
        Some(KirType::Ptr { mutable, .. }) => *mutable,
        _ => true,
    };
    let tag_ty = kir_scalar_from_mono(&mut lowerer.builder, &info.backing_ty);
    let tag_ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: tag_ty,
        mutable,
    });
    let tag_ptr = lowerer
        .builder
        .emit_op(KirOp::TagPtr { base_ptr: base }, vec![tag_ptr_ty])
        .map_err(build_error)?[0];
    let tag = load(lowerer, tag_ptr, info.backing_ty.clone())?;
    let pattern = lowerer
        .builder
        .emit_const_int(tag_ty, variant_index as i128)
        .map_err(build_error)?;
    let bool_ty = lowerer.builder.ty_bool();
    Ok(lowerer
        .builder
        .emit_op(KirOp::CmpEq(tag, pattern), vec![bool_ty])
        .map_err(build_error)?[0])
}

fn bind_variant_fields(
    lowerer: &mut Lowerer<'_>,
    base: KirValId,
    info: &super::mono::GlobalEnumInfo,
    variant_index: usize,
    bindings: &[Option<SymId>],
) -> Result<(), LowerError> {
    let Some((_, fields)) = info.variants.get(variant_index) else {
        return Err(LowerError::new("unknown enum variant"));
    };
    let offsets = info
        .variant_offsets
        .get(variant_index)
        .cloned()
        .unwrap_or_default();
    for (field_index, binding) in bindings.iter().enumerate() {
        let Some(name) = binding else {
            continue;
        };
        let Some(field_ty) = fields.get(field_index) else {
            return Err(LowerError::new("variant payload arity mismatch"));
        };
        let Some(offset) = offsets.get(field_index).copied() else {
            return Err(LowerError::new("variant field offset is missing"));
        };
        let field_ty = field_ty.clone();
        let field_elem =
            kir_field_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &field_ty)?;
        let mutable = match lowerer
            .builder
            .value_type(base)
            .and_then(|id| lowerer.builder.type_at(id))
        {
            Some(KirType::Ptr { mutable, .. }) => *mutable,
            _ => false,
        };
        let ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable,
        });
        let pointer = lowerer
            .builder
            .emit_op(
                KirOp::VariantFieldPtr {
                    base_ptr: base,
                    variant_index: u32::try_from(variant_index).unwrap_or(u32::MAX),
                    field_index: u32::try_from(field_index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        let slot = if monoty_is_aggregate_like(lowerer.arena, &field_ty) {
            super::LocalSlot {
                ptr: pointer,
                ty: field_ty,
                ptr_ty,
                aggregate: true,
                mutable,
                option: None,
                slice: None,
            }
        } else {
            let value = load(lowerer, pointer, field_ty.clone())?;
            let slot = alloc_slot(lowerer, &field_ty)?;
            store_slot(lowerer, &slot, value)?;
            slot
        };
        lowerer.env.insert(*name, slot);
    }
    Ok(())
}

fn lower_arm_value(
    lowerer: &mut Lowerer<'_>,
    body: HirExprId,
    as_return: bool,
) -> Result<KirValId, LowerError> {
    if as_return {
        lower_arm_return(lowerer, body)
    } else {
        lower_expr(lowerer, body)
    }
}

fn lower_arm_return(lowerer: &mut Lowerer<'_>, body: HirExprId) -> Result<KirValId, LowerError> {
    if lowerer.expr_ty(body) == MonoTy::Never {
        super::flow::lower_throw_expr(lowerer, body)
    } else {
        let value = lower_expr(lowerer, body)?;
        super::flow::finish_return_value(lowerer, value)
    }
}

fn arm_condition(
    lowerer: &mut Lowerer<'_>,
    scrutinee_value: KirValId,
    scrutinee_ty: &MonoTy,
    patterns: &[HirPattern],
) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let mut accumulator: Option<KirValId> = None;
    for pattern in patterns {
        let condition = match pattern {
            HirPattern::Wildcard(_) => {
                lowerer.builder.emit_const_bool(true).map_err(build_error)?
            }
            HirPattern::IntLit(value, _) => {
                let ty_id = kir_scalar_from_mono(&mut lowerer.builder, scrutinee_ty);
                let constant = lowerer
                    .builder
                    .emit_const_int(ty_id, *value)
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::ByteLit(value, _) => {
                let ty_id = lowerer.builder.ty_u8();
                let constant = lowerer
                    .builder
                    .emit_const_int(ty_id, i128::from(*value))
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::BoolLit(value, _) => {
                let constant = lowerer
                    .builder
                    .emit_const_bool(*value)
                    .map_err(build_error)?;
                lowerer
                    .builder
                    .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::StrLit(text, _) => str_eq_lit(lowerer, scrutinee_value, text.as_bytes())?,
            HirPattern::Range {
                start,
                end,
                inclusive,
                is_byte,
                ..
            } => {
                let ty_id = if *is_byte {
                    lowerer.builder.ty_u8()
                } else {
                    kir_scalar_from_mono(&mut lowerer.builder, scrutinee_ty)
                };
                let start_const = lowerer
                    .builder
                    .emit_const_int(ty_id, *start)
                    .map_err(build_error)?;
                let end_const = lowerer
                    .builder
                    .emit_const_int(ty_id, *end)
                    .map_err(build_error)?;
                let ge = lowerer
                    .builder
                    .emit_op(KirOp::CmpSge(scrutinee_value, start_const), vec![bool_ty])
                    .map_err(build_error)?[0];
                let bound = if *inclusive {
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpSle(scrutinee_value, end_const), vec![bool_ty])
                        .map_err(build_error)?[0]
                } else {
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpSlt(scrutinee_value, end_const), vec![bool_ty])
                        .map_err(build_error)?[0]
                };
                lowerer
                    .builder
                    .emit_op(KirOp::BitAnd(ge, bound), vec![bool_ty])
                    .map_err(build_error)?[0]
            }
            HirPattern::Variant { variant, .. } | HirPattern::Ident(variant, _) => {
                let MonoTy::Enum(id) = scrutinee_ty else {
                    return Err(LowerError::new(
                        "tagged union switch requires variant patterns",
                    ));
                };
                let info = lowerer
                    .arena
                    .enum_info(*id)
                    .cloned()
                    .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
                let Some(variant_index) = info.variants.iter().position(|item| item.0 == *variant)
                else {
                    return Err(LowerError::new("unknown enum variant in switch pattern"));
                };
                if info.is_tagged_union {
                    tagged_condition(lowerer, scrutinee_value, &info, variant_index)?
                } else {
                    let ty_id = kir_scalar_from_mono(&mut lowerer.builder, &info.backing_ty);
                    let constant = lowerer
                        .builder
                        .emit_const_int(ty_id, variant_index as i128)
                        .map_err(build_error)?;
                    lowerer
                        .builder
                        .emit_op(KirOp::CmpEq(scrutinee_value, constant), vec![bool_ty])
                        .map_err(build_error)?[0]
                }
            }
        };
        accumulator = Some(match accumulator {
            None => condition,
            Some(previous) => lowerer
                .builder
                .emit_op(KirOp::BitOr(previous, condition), vec![bool_ty])
                .map_err(build_error)?[0],
        });
    }
    match accumulator {
        Some(value) => Ok(value),
        None => lowerer.builder.emit_const_bool(true).map_err(build_error),
    }
}

fn str_eq_lit(
    lowerer: &mut Lowerer<'_>,
    slice_value: KirValId,
    lit: &[u8],
) -> Result<KirValId, LowerError> {
    let bool_ty = lowerer.builder.ty_bool();
    let usize_ty = lowerer.builder.ty(KirType::Usize);
    let length = lowerer
        .builder
        .emit_op(KirOp::SliceLen(slice_value), vec![usize_ty])
        .map_err(build_error)?[0];
    let expected = lowerer
        .builder
        .emit_const_int(usize_ty, lit.len() as i128)
        .map_err(build_error)?;
    let len_ok = lowerer
        .builder
        .emit_op(KirOp::CmpEq(length, expected), vec![bool_ty])
        .map_err(build_error)?[0];
    if lit.is_empty() {
        return Ok(len_ok);
    }
    let elem_ty = lowerer.builder.ty_u8();
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: elem_ty,
        mutable: false,
    });
    let base = lowerer
        .builder
        .emit_op(KirOp::SlicePtr(slice_value), vec![ptr_ty])
        .map_err(build_error)?[0];
    let branch_state = state_value(lowerer)?;
    let slots = capture_slots(lowerer);
    let saved_defers = lowerer.defers.clone();

    let (then_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let mut acc = lowerer.builder.emit_const_bool(true).map_err(build_error)?;
    for (index, byte) in lit.iter().enumerate() {
        let index_value = lowerer
            .builder
            .emit_const_int(usize_ty, index as i128)
            .map_err(build_error)?;
        let pointer = lowerer
            .builder
            .emit_op(
                KirOp::ElemPtr {
                    base_ptr: base,
                    index: index_value,
                    elem_stride: 1,
                },
                vec![ptr_ty],
            )
            .map_err(build_error)?[0];
        let loaded = load(lowerer, pointer, MonoTy::U8)?;
        let expected_byte = lowerer
            .builder
            .emit_const_int(elem_ty, i128::from(*byte))
            .map_err(build_error)?;
        let equal = lowerer
            .builder
            .emit_op(KirOp::CmpEq(loaded, expected_byte), vec![bool_ty])
            .map_err(build_error)?[0];
        acc = lowerer
            .builder
            .emit_op(KirOp::BitAnd(acc, equal), vec![bool_ty])
            .map_err(build_error)?[0];
    }
    let then_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers.clone();
    lowerer
        .builder
        .finish_region(then_region, vec![acc, then_state])
        .map_err(build_error)?;

    let (else_region, _params, saved) = begin_branch(lowerer, &slots)?;
    let miss = lowerer
        .builder
        .emit_const_bool(false)
        .map_err(build_error)?;
    let else_state = state_value(lowerer)?;
    restore_branch(lowerer, saved);
    lowerer.defers = saved_defers;
    lowerer
        .builder
        .finish_region(else_region, vec![miss, else_state])
        .map_err(build_error)?;

    emit_gamma_typed(
        lowerer,
        len_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
        bool_ty,
    )
}
