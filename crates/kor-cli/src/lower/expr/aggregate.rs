//! Aggregate, enum and place lowering.

use super::calls::mono_arg_of;
use super::literal::lower_const_value;
use super::slices::{lower_index_ptr, mono_len_value};
use super::{lower_expr, mono_kir};
use crate::lower::control::{begin_branch, capture_slots, restore_branch};
use crate::lower::memory::{copy_aggregate, load, load_slot, state_value, store};
use crate::lower::mono::MonoTy;
use crate::lower::types::{
    build_error, kir_field_from_mono, kir_scalar_from_mono, kir_struct_from_mono,
    kir_type_from_mono, kir_union_from_mono, monoty_is_aggregate_like, resolve,
};
use crate::lower::{LowerError, Lowerer};
use kor_base::SymId;
use kor_hir::{HirExprId, HirExprKind};
use kor_kir::{KirOp, KirType, KirTypeId, KirValId};
use std::collections::BTreeMap;

pub(super) fn lower_catch_value(
    lowerer: &mut Lowerer<'_>,
    inner: HirExprId,
    fallback: HirExprId,
) -> Result<KirValId, LowerError> {
    let info = crate::lower::flow::result_info(lowerer, inner)?;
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

    crate::lower::control::emit_gamma_typed(
        lowerer,
        is_ok,
        branch_state,
        &slots,
        vec![then_region, else_region],
        info.ok_ty,
    )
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

pub(super) fn lower_struct_lit(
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

pub(super) fn lower_tuple_lit(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
    elems: &[HirExprId],
) -> Result<KirValId, LowerError> {
    let mono = lowerer.expr_ty(expr);
    let struct_ty = kir_struct_from_mono(&mut lowerer.builder, lowerer.arena, lowerer.mono, &mono)?;
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: struct_ty,
        mutable: true,
    });
    let base = lowerer
        .builder
        .emit_op(KirOp::StackSlot { elem_ty: struct_ty }, vec![ptr_ty])
        .map_err(build_error)?[0];
    let layout = lowerer.arena.layout_of(&mono)?;
    let elements = match &mono {
        MonoTy::Tuple(elements) => elements.clone(),
        _ => return Err(LowerError::new("tuple literal has no tuple type")),
    };
    for (index, element) in elems.iter().enumerate() {
        let Some(element_ty) = elements.get(index).cloned() else {
            return Err(LowerError::new("tuple element index is out of range"));
        };
        let value = lower_expr(lowerer, *element)?;
        let offset = layout.field_offsets.get(index).copied().unwrap_or(0);
        let field_elem = kir_field_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            &element_ty,
        )?;
        let field_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: field_elem,
            mutable: true,
        });
        let pointer = lowerer
            .builder
            .emit_op(
                KirOp::FieldPtr {
                    base_ptr: base,
                    field_index: u32::try_from(index).unwrap_or(u32::MAX),
                    byte_offset: offset,
                },
                vec![field_ptr_ty],
            )
            .map_err(build_error)?[0];
        if crate::lower::types::monoty_is_place_value(lowerer.arena, &element_ty) {
            let src_mutable = place_mutability(lowerer, *element);
            copy_aggregate(lowerer, pointer, value, &element_ty, true, src_mutable)?;
        } else {
            store(lowerer, pointer, value)?;
        }
    }
    Ok(base)
}

pub(super) fn lower_tuple_field(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    index: u32,
) -> Result<KirValId, LowerError> {
    let base_ty = lowerer.expr_ty(base);
    let MonoTy::Tuple(elements) = &base_ty else {
        return Err(LowerError::new("tuple field access requires a tuple value"));
    };
    let Some(element_ty) = elements.get(index as usize).cloned() else {
        return Err(LowerError::new("tuple field index is out of range"));
    };
    let layout = lowerer.arena.layout_of(&base_ty)?;
    let offset = layout
        .field_offsets
        .get(index as usize)
        .copied()
        .unwrap_or(0);
    let base_ptr = lower_expr(lowerer, base)?;
    let field_elem = kir_field_from_mono(
        &mut lowerer.builder,
        lowerer.arena,
        lowerer.mono,
        &element_ty,
    )?;
    let mutable = place_mutability(lowerer, base);
    let ptr_ty = lowerer.builder.ty(KirType::Ptr {
        pointee: field_elem,
        mutable,
    });
    let pointer = lowerer
        .builder
        .emit_op(
            KirOp::FieldPtr {
                base_ptr,
                field_index: index,
                byte_offset: offset,
            },
            vec![ptr_ty],
        )
        .map_err(build_error)?
        .first()
        .copied()
        .ok_or_else(|| LowerError::new("tuple field access produced no pointer"))?;
    if crate::lower::types::monoty_is_place_value(lowerer.arena, &element_ty) {
        Ok(pointer)
    } else {
        load(lowerer, pointer, element_ty)
    }
}

pub(super) fn lower_dot_variant(
    lowerer: &mut Lowerer<'_>,
    expr: HirExprId,
) -> Result<KirValId, LowerError> {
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

pub(super) fn lower_tagged_variant(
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
    let tag_ty = kir_scalar_from_mono(&mut lowerer.builder, &backing)?;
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
            crate::lower::memory::copy_aggregate(
                lowerer,
                field_ptr,
                value,
                &field_ty,
                true,
                src_mutable,
            )?;
        } else {
            store(lowerer, field_ptr, value)?;
        }
    }
    Ok(base)
}

pub(crate) fn lower_struct_into_sret(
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

pub(super) fn fill_struct_fields(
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
        if crate::lower::types::monoty_is_place_value(lowerer.arena, field_ty) {
            let src_mutable = place_mutability(lowerer, value_id);
            crate::lower::memory::copy_aggregate(
                lowerer,
                pointer,
                value,
                field_ty,
                true,
                src_mutable,
            )?;
        } else {
            store(lowerer, pointer, value)?;
        }
    }
    Ok(())
}

pub(super) fn lower_field_access(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
    let (pointer, field_ty) = lower_field_ptr(lowerer, base, field)?;
    if crate::lower::types::monoty_is_place_value(lowerer.arena, &field_ty) {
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
        HirExprKind::TupleField { base, index } => {
            let base_ty = place_expr_type(lowerer, *base)?;
            match base_ty {
                MonoTy::Tuple(elements) => elements.get(*index as usize).cloned(),
                _ => None,
            }
        }
        HirExprKind::Move(inner) | HirExprKind::Inout(inner) => place_expr_type(lowerer, *inner),
        _ => None,
    }
}

pub(super) fn lower_field_ptr(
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

pub(super) fn place_mutability(lowerer: &Lowerer<'_>, expr: HirExprId) -> bool {
    match lowerer.hir.exprs.get(expr).map(|node| &node.kind) {
        Some(HirExprKind::This) => lowerer.this_mutable,
        Some(HirExprKind::LocalRef(name)) => lowerer
            .env
            .get(name)
            .map(|slot| slot.mutable)
            .unwrap_or(true),
        Some(
            HirExprKind::FieldAccess { base, .. }
            | HirExprKind::TupleField { base, .. }
            | HirExprKind::Inout(base)
            | HirExprKind::Move(base),
        ) => place_mutability(lowerer, *base),
        Some(HirExprKind::Deref(base)) => match lowerer.expr_ty(*base) {
            MonoTy::Ptr { mutable, .. } => mutable,
            _ => true,
        },
        _ => true,
    }
}

/// A move/inout receiver owns its value: when the caller only has a
/// read-only pointer to an owned aggregate (e.g. a by-value parameter),
/// copy it into a fresh mutable slot so the ownership transfer checks out.
pub(super) fn coerce_move_receiver(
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

pub(crate) fn lower_place_ptr(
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
        HirExprKind::TupleField { base, index } => {
            let base_ty = place_expr_type(lowerer, base).unwrap_or_else(|| lowerer.expr_ty(base));
            let MonoTy::Tuple(elements) = &base_ty else {
                return Err(LowerError::new("tuple field access requires a tuple place"));
            };
            let element_ty = elements
                .get(index as usize)
                .cloned()
                .ok_or_else(|| LowerError::new("tuple field index is out of range"))?;
            let layout = lowerer.arena.layout_of(&base_ty)?;
            let offset = layout
                .field_offsets
                .get(index as usize)
                .copied()
                .unwrap_or(0);
            let (base_ptr, _) = lower_place_ptr(lowerer, base)?;
            let field_elem = kir_field_from_mono(
                &mut lowerer.builder,
                lowerer.arena,
                lowerer.mono,
                &element_ty,
            )?;
            let mutable = place_mutability(lowerer, base);
            let ptr_ty = lowerer.builder.ty(KirType::Ptr {
                pointee: field_elem,
                mutable,
            });
            let pointer = lowerer
                .builder
                .emit_op(
                    KirOp::FieldPtr {
                        base_ptr,
                        field_index: index,
                        byte_offset: offset,
                    },
                    vec![ptr_ty],
                )
                .map_err(build_error)?
                .first()
                .copied()
                .ok_or_else(|| LowerError::new("tuple field pointer was not produced"))?;
            Ok((pointer, element_ty))
        }
        HirExprKind::Index { base, index } => lower_index_ptr(lowerer, base, index),
        HirExprKind::Deref(inner) => {
            let pointer = lower_expr(lowerer, inner)?;
            let pointee = lowerer.expr_ty(expr);
            Ok((pointer, pointee))
        }
        HirExprKind::Inout(inner) | HirExprKind::Move(inner) => lower_place_ptr(lowerer, inner),
        _ => Err(LowerError::new(format!(
            "expression is not an addressable place: {:?} in `{}`",
            node.kind, lowerer.current_function
        ))),
    }
}

pub(crate) fn lower_local_ref(
    lowerer: &mut Lowerer<'_>,
    name: SymId,
    expr: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if !lowerer.env.contains_key(&name) {
        let meta_value = lowerer.typed.meta_refs.get(&expr).cloned();
        if let Some(value) = meta_value {
            return lower_const_value(lowerer, ty, value);
        }
        if let Some(index) = lowerer.typed.const_param_refs.get(&expr).copied() {
            let value = match lowerer.subst.get(index as usize) {
                Some(crate::lower::mono::MonoArg::ConstInt(value)) => Some(*value),
                _ => None,
            };
            let Some(value) = value else {
                return Err(LowerError::new(
                    "const generic parameter is not resolved at runtime",
                ));
            };
            let ty_id = mono_kir(lowerer, ty)?;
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
    if let Some(option) = &slot.option
        && !matches!(ty, MonoTy::Option(_))
    {
        // The checker narrowed an optional local (e.g. after `if p == null`
        // diverged); read the payload slot directly.
        return load(lowerer, option.val_ptr, option.inner_ty.clone());
    }
    if slot.aggregate {
        Ok(slot.ptr)
    } else {
        load_slot(lowerer, &slot)
    }
}

pub(crate) fn lower_field_access_expr(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    field: SymId,
) -> Result<KirValId, LowerError> {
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
        let ty_id = kir_scalar_from_mono(&mut lowerer.builder, &backing)?;
        return lowerer
            .builder
            .emit_const_int(ty_id, index as i128)
            .map_err(build_error);
    }
    lower_field_access(lowerer, base, field)
}

pub(crate) fn lower_deref(
    lowerer: &mut Lowerer<'_>,
    base: HirExprId,
    ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    let pointer = lower_expr(lowerer, base)?;
    if monoty_is_aggregate_like(lowerer.arena, ty) || matches!(ty, MonoTy::Array { .. }) {
        // Aggregates and arrays are represented as pointers to inline storage:
        // dereferencing yields the original place pointer.
        return Ok(pointer);
    }
    let result_ty = mono_kir(lowerer, ty)?;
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

/// Reads the pointee at `pointer`, copying aggregate-like values into a fresh
/// stack slot so the result can own its storage (`ptrRead` / `readMove`).
pub(crate) fn read_pointee(
    lowerer: &mut Lowerer<'_>,
    pointer: KirValId,
    value_ty: &MonoTy,
) -> Result<KirValId, LowerError> {
    if monoty_is_aggregate_like(lowerer.arena, value_ty) {
        let inline_ty = crate::lower::types::kir_inline_aggregate_from_mono(
            &mut lowerer.builder,
            lowerer.arena,
            lowerer.mono,
            value_ty,
        )?;
        let dest_ptr_ty = lowerer.builder.ty(KirType::Ptr {
            pointee: inline_ty,
            mutable: true,
        });
        let dest = lowerer
            .builder
            .emit_op(KirOp::StackSlot { elem_ty: inline_ty }, vec![dest_ptr_ty])
            .map_err(build_error)?[0];
        copy_aggregate(lowerer, dest, pointer, value_ty, true, true)?;
        Ok(dest)
    } else {
        load(lowerer, pointer, value_ty.clone())
    }
}
