//! Semantic-to-KIR type mapping helpers over the global [`MonoTy`] view.

use kor_base::{Interner, SymId};
use kor_kir::{KirBuilder, KirType, KirTypeId};
use kor_sema::Ty;

use super::LowerError;
use super::mono::{GlobalTypeArena, MonoArrayLen, MonoRuntime, MonoTy, mangle_mono_ty};

pub(super) fn resolve(interner: &Interner, symbol: SymId) -> String {
    interner.resolve(symbol, str::to_string)
}

pub(super) fn build_error(error: kor_kir::BuildError) -> LowerError {
    LowerError::new(format!("{error:?}"))
}

/// Maps a local semantic type onto the global monomorphization view.
pub(super) fn mono_of(arena: &GlobalTypeArena, module_idx: usize, ty: &Ty) -> MonoTy {
    arena.mono_of(module_idx, ty)
}

/// Global view of `ty` with the active generic substitution applied.
pub(super) fn mono_substituted(
    arena: &GlobalTypeArena,
    module_idx: usize,
    subst: &[super::mono::MonoArg],
    ty: &Ty,
) -> MonoTy {
    let base = arena.mono_of(module_idx, ty);
    if !subst.is_empty()
        && let MonoTy::Aggregate(gid) = base
        && arena
            .type_info(gid)
            .is_some_and(|info| info.generic_param_count > 0)
    {
        return MonoTy::GenericApp {
            base: gid,
            args: subst.to_vec(),
        };
    }
    super::mono::substitute_mono_ty(&base, subst)
}

pub(super) fn ty_from_summary(
    summary: &kor_hir::TypeRefSummary,
    typed: &kor_sema::TypedModule,
    interner: &kor_base::Interner,
) -> Ty {
    if let Some(elements) = &summary.tuple {
        let ty = Ty::Tuple(
            elements
                .iter()
                .map(|element| ty_from_summary(element, typed, interner))
                .collect(),
        );
        return if summary.optional {
            Ty::Option(Box::new(ty))
        } else {
            ty
        };
    }
    let base = alias_target(typed, interner, summary.name.trim())
        .or_else(|| resolve_named_ty(typed, interner, summary.name.trim()))
        .unwrap_or_else(|| ty_from_name(&summary.name));
    let mut ty = if let Some(len) = &summary.array_len {
        let len = match len {
            kor_hir::ArrayLenSummary::Literal(value) => kor_sema::ArrayLen::Concrete(*value),
            kor_hir::ArrayLenSummary::Expr { .. } => kor_sema::ArrayLen::Concrete(0),
        };
        Ty::Array {
            elem: Box::new(base),
            len,
        }
    } else if let Some(mutable) = summary.slice {
        Ty::Slice {
            elem: Box::new(base),
            mutable,
        }
    } else {
        base
    };
    if summary.pointer {
        ty = Ty::Ptr {
            inner: Box::new(ty),
            mutable: summary.pointer_mutable,
            many: summary.pointer_many,
        };
    }
    if summary.optional {
        ty = Ty::Option(Box::new(ty));
    }
    ty
}

pub(super) fn binding_ty_from_summary(
    summary: &kor_hir::TypeRefSummary,
    units: &std::collections::BTreeMap<String, Ty>,
    typed: &kor_sema::TypedModule,
    interner: &kor_base::Interner,
) -> Ty {
    if summary.array_len.is_none()
        && summary.slice.is_none()
        && !summary.pointer
        && !summary.optional
        && let Some(unit) = units.get(summary.name.trim())
    {
        return unit.clone();
    }
    ty_from_summary(summary, typed, interner)
}

fn alias_target(
    typed: &kor_sema::TypedModule,
    interner: &kor_base::Interner,
    name: &str,
) -> Option<Ty> {
    if let Some((module, member)) = name.split_once('.') {
        let key = (
            interner.intern(module.trim()),
            interner.intern(member.trim()),
        );
        typed.module_type_aliases.get(&key).cloned()
    } else {
        typed
            .type_aliases
            .iter()
            .find(|alias| interner.resolve(alias.name, str::to_string) == name)
            .map(|alias| alias.target.clone())
    }
}

fn resolve_named_ty(
    typed: &kor_sema::TypedModule,
    interner: &kor_base::Interner,
    name: &str,
) -> Option<Ty> {
    if let Some((slot, _)) = typed
        .types
        .iter()
        .find(|(_, info)| interner.resolve(info.name, str::to_string) == name)
    {
        return kor_base::Idx::from_usize(slot.into_usize()).map(Ty::Aggregate);
    }
    if let Some((id, _)) = typed
        .enums
        .iter()
        .find(|(_, info)| interner.resolve(info.name, str::to_string) == name)
    {
        return kor_base::Idx::from_usize(id.into_usize()).map(Ty::Enum);
    }
    None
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
        "i128" => Ty::I128,
        "u128" => Ty::U128,
        "isize" => Ty::Isize,
        "usize" => Ty::Usize,
        "f32" => Ty::F32,
        "f64" => Ty::F64,
        _ => Ty::Error,
    }
}

pub(super) fn monoty_is_aggregate(ty: &MonoTy) -> bool {
    matches!(
        ty,
        MonoTy::Aggregate(_) | MonoTy::GenericApp { .. } | MonoTy::Tuple(_)
    )
}

/// Tagged-union metadata for an enum value type.
pub(super) fn tagged_enum_info<'a>(
    arena: &'a GlobalTypeArena,
    ty: &MonoTy,
) -> Option<&'a super::mono::GlobalEnumInfo> {
    let MonoTy::Enum(id) = ty else {
        return None;
    };
    arena.enum_info(*id).filter(|info| info.is_tagged_union)
}

/// Aggregate-like values are passed and copied by pointer.
pub(super) fn monoty_is_aggregate_like(arena: &GlobalTypeArena, ty: &MonoTy) -> bool {
    monoty_is_aggregate(ty) || tagged_enum_info(arena, ty).is_some()
}

/// Values represented as pointers to inline storage (aggregates and arrays).
pub(super) fn monoty_is_place_value(arena: &GlobalTypeArena, ty: &MonoTy) -> bool {
    monoty_is_aggregate_like(arena, ty) || matches!(ty, MonoTy::Array { .. })
}

/// Maps a mono scalar onto its KIR type.
///
/// 128-bit scalars are carried as their own `I128`/`U128` KIR types (16-byte
/// values, KBC tags 25/26); no path truncates them to 64 bits.
pub(super) fn kir_scalar_from_mono(
    builder: &mut KirBuilder,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    let ty = match ty {
        MonoTy::Void | MonoTy::Never => KirType::Void,
        MonoTy::Bool => KirType::Bool,
        MonoTy::I8 => KirType::I8,
        MonoTy::I16 => KirType::I16,
        MonoTy::I32 | MonoTy::TypeParam(_) => KirType::I32,
        MonoTy::I64 => KirType::I64,
        MonoTy::U8 => KirType::U8,
        MonoTy::U16 => KirType::U16,
        MonoTy::U32 => KirType::U32,
        MonoTy::U64 => KirType::U64,
        MonoTy::I128 => KirType::I128,
        MonoTy::U128 => KirType::U128,
        MonoTy::Isize => KirType::Isize,
        MonoTy::Usize => KirType::Usize,
        MonoTy::F32 => KirType::F32,
        MonoTy::F64 => KirType::F64,
        MonoTy::Ptr { .. } | MonoTy::Aggregate(_) | MonoTy::Enum(_) => KirType::U8,
        MonoTy::GenericApp { .. } | MonoTy::Tuple(_) => KirType::I32,
        MonoTy::Array { .. } | MonoTy::Slice { .. } => KirType::I32,
        MonoTy::Option(inner) => KirType::Option(kir_scalar_from_mono(builder, inner)?),
    };
    Ok(builder.ty(ty))
}

/// Value representation of a type (aggregates become pointers).
pub(super) fn kir_type_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    if monoty_is_aggregate(ty) {
        let struct_ty = kir_struct_from_mono(builder, arena, mono, ty)?;
        return Ok(builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        }));
    }
    if let MonoTy::Option(inner) = ty {
        let inner = kir_type_from_mono(builder, arena, mono, inner)?;
        return Ok(builder.ty(KirType::Option(inner)));
    }
    if let MonoTy::Ptr { inner, mutable, .. } = ty {
        let pointee = kir_field_from_mono(builder, arena, mono, inner)?;
        return Ok(builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        }));
    }
    if let MonoTy::Array { elem, len } = ty {
        let elem_ty = kir_field_from_mono(builder, arena, mono, elem)?;
        let (stride, align) = mono_size_align(arena, elem);
        let len = match len {
            MonoArrayLen::Concrete(value) => *value,
            MonoArrayLen::Param(_) => 0,
        };
        return Ok(builder.ty(KirType::Array {
            elem: elem_ty,
            len,
            stride,
            align,
        }));
    }
    if let MonoTy::Slice { elem, mutable } = ty {
        let elem_ty = kir_field_from_mono(builder, arena, mono, elem)?;
        return Ok(builder.ty(KirType::Slice {
            elem: elem_ty,
            mutable: *mutable,
        }));
    }
    if let MonoTy::Enum(id) = ty {
        let Some(info) = arena.enum_info(*id) else {
            return kir_scalar_from_mono(builder, &MonoTy::U8);
        };
        if info.is_tagged_union {
            let union_ty = kir_union_from_mono(builder, arena, mono, ty)?;
            return Ok(builder.ty(KirType::Ptr {
                pointee: union_ty,
                mutable: true,
            }));
        }
        return kir_scalar_from_mono(builder, &info.backing_ty);
    }
    kir_scalar_from_mono(builder, ty)
}

/// Parameter representation; `in` aggregates pass by read-only pointer.
pub(super) fn kir_param_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
    mode: kor_hir::ParamMode,
) -> Result<KirTypeId, LowerError> {
    let mutable = matches!(mode, kor_hir::ParamMode::Inout);
    if monoty_is_aggregate(ty) {
        let struct_ty = kir_struct_from_mono(builder, arena, mono, ty)?;
        return Ok(builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable,
        }));
    }
    if let MonoTy::Enum(id) = ty
        && let Some(info) = arena.enum_info(*id)
        && info.is_tagged_union
    {
        let union_ty = kir_union_from_mono(builder, arena, mono, ty)?;
        return Ok(builder.ty(KirType::Ptr {
            pointee: union_ty,
            mutable,
        }));
    }
    let value = kir_type_from_mono(builder, arena, mono, ty)?;
    if mutable && !matches!(ty, MonoTy::Ptr { .. } | MonoTy::Slice { .. }) {
        return Ok(builder.ty(KirType::Ptr {
            pointee: value,
            mutable: true,
        }));
    }
    Ok(value)
}

/// Field representation; aggregates are stored inline.
pub(super) fn kir_field_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    if monoty_is_aggregate(ty) {
        return kir_struct_from_mono(builder, arena, mono, ty);
    }
    if let MonoTy::Enum(id) = ty
        && let Some(info) = arena.enum_info(*id)
        && info.is_tagged_union
    {
        return kir_union_from_mono(builder, arena, mono, ty);
    }
    if let MonoTy::Enum(id) = ty
        && let Some(info) = arena.enum_info(*id)
    {
        return kir_scalar_from_mono(builder, &info.backing_ty);
    }
    if let MonoTy::Slice { elem, mutable } = ty {
        let elem_ty = kir_field_from_mono(builder, arena, mono, elem)?;
        return Ok(builder.ty(KirType::Slice {
            elem: elem_ty,
            mutable: *mutable,
        }));
    }
    if let MonoTy::Array { elem, len } = ty {
        let elem_ty = kir_field_from_mono(builder, arena, mono, elem)?;
        let (stride, align) = mono_size_align(arena, elem);
        let len = match len {
            MonoArrayLen::Concrete(value) => *value,
            MonoArrayLen::Param(_) => 0,
        };
        return Ok(builder.ty(KirType::Array {
            elem: elem_ty,
            len,
            stride,
            align,
        }));
    }
    if let MonoTy::Ptr { inner, mutable, .. } = ty {
        let pointee = kir_field_from_mono(builder, arena, mono, inner)?;
        return Ok(builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        }));
    }
    kir_scalar_from_mono(builder, ty)
}

/// Builds (and caches) the `KirType::Struct` for a mono aggregate type.
pub(super) fn kir_struct_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    let key = mangle_mono_ty(ty, arena);
    if let Some(cached) = mono.kir_structs.get(&key).copied() {
        return Ok(cached);
    }
    let layout = arena.layout_of(ty)?;
    let mut field_tys = Vec::new();
    if let MonoTy::Tuple(elements) = ty {
        for element in elements {
            field_tys.push(kir_field_from_mono(builder, arena, mono, element)?);
        }
    } else {
        let fields = arena.concrete_fields(ty).ok_or_else(|| {
            LowerError::new(format!("aggregate type has no field layout: {ty:?}"))
        })?;
        for (_, field) in &fields {
            field_tys.push(kir_field_from_mono(builder, arena, mono, field)?);
        }
    }
    let id = builder.ty(KirType::Struct {
        name: key.clone(),
        fields: field_tys,
        size: layout.size,
        align: layout.align,
        offsets: layout.field_offsets,
    });
    mono.kir_structs.insert(key, id);
    Ok(id)
}

/// Builds (and caches) the inline `KirType::TaggedUnion` for an enum type.
pub(super) fn kir_union_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    let key = mangle_mono_ty(ty, arena);
    if let Some(cached) = mono.kir_unions.get(&key).copied() {
        return Ok(cached);
    }
    let MonoTy::Enum(id) = ty else {
        return Err(LowerError::new("tagged union type is not an enum"));
    };
    let info = arena
        .enum_info(*id)
        .cloned()
        .ok_or_else(|| LowerError::new("enum declaration is missing"))?;
    let tag_ty = kir_scalar_from_mono(builder, &info.backing_ty)?;
    let mut variants = Vec::with_capacity(info.variants.len());
    for (index, (_, fields)) in info.variants.iter().enumerate() {
        let mut field_tys = Vec::with_capacity(fields.len());
        for field in fields {
            field_tys.push(kir_field_from_mono(builder, arena, mono, field)?);
        }
        variants.push(kor_kir::KirUnionVariant {
            fields: field_tys,
            field_offsets: info.variant_offsets.get(index).cloned().unwrap_or_default(),
        });
    }
    let id = builder.ty(KirType::TaggedUnion {
        name: key.clone(),
        tag_ty,
        variants,
        size: info.size,
        align: info.align,
    });
    mono.kir_unions.insert(key, id);
    Ok(id)
}

/// Inline KIR type for an aggregate-like value (struct or tagged union).
pub(super) fn kir_inline_aggregate_from_mono(
    builder: &mut KirBuilder,
    arena: &GlobalTypeArena,
    mono: &mut MonoRuntime,
    ty: &MonoTy,
) -> Result<KirTypeId, LowerError> {
    if tagged_enum_info(arena, ty).is_some() {
        kir_union_from_mono(builder, arena, mono, ty)
    } else {
        kir_struct_from_mono(builder, arena, mono, ty)
    }
}

/// Byte stride and alignment of a mono type.
pub(super) fn mono_size_align(arena: &GlobalTypeArena, ty: &MonoTy) -> (u32, u32) {
    match ty {
        MonoTy::Bool | MonoTy::I8 | MonoTy::U8 => (1, 1),
        MonoTy::I16 | MonoTy::U16 => (2, 2),
        MonoTy::I32 | MonoTy::U32 | MonoTy::F32 => (4, 4),
        MonoTy::I64 | MonoTy::U64 | MonoTy::F64 | MonoTy::Isize | MonoTy::Usize => (8, 8),
        MonoTy::I128 | MonoTy::U128 => (16, 16),
        MonoTy::Ptr { .. } => (8, 8),
        MonoTy::Option(inner) => {
            let (size, align) = mono_size_align(arena, inner);
            (
                align_up_u32(align_up_u32(1, align).saturating_add(size), align),
                align,
            )
        }
        MonoTy::Array { elem, len } => {
            let (size, align) = mono_size_align(arena, elem);
            let count = match len {
                MonoArrayLen::Concrete(value) => u32::try_from(*value).unwrap_or(u32::MAX),
                MonoArrayLen::Param(_) => 0,
            };
            (size.saturating_mul(count), align)
        }
        MonoTy::Slice { .. } => (16, 8),
        MonoTy::Tuple(_) => arena
            .layout_of(ty)
            .map(|layout| (layout.size, layout.align))
            .unwrap_or((0, 1)),
        MonoTy::Aggregate(_) | MonoTy::GenericApp { .. } => arena
            .layout_of(ty)
            .map(|layout| (layout.size, layout.align))
            .unwrap_or((0, 1)),
        MonoTy::Enum(id) => arena
            .enum_info(*id)
            .map(|info| {
                if info.is_tagged_union {
                    (info.size, info.align)
                } else {
                    mono_size_align(arena, &info.backing_ty)
                }
            })
            .unwrap_or((1, 1)),
        MonoTy::TypeParam(_) | MonoTy::Void | MonoTy::Never => (0, 1),
    }
}

fn align_up_u32(value: u32, align: u32) -> u32 {
    let align = align.max(1);
    value.saturating_add(align - 1) / align * align
}

#[cfg(test)]
mod tests {
    use super::*;
    use kor_kir::KirType;

    #[test]
    fn wide_scalar_annotations_map_to_wide_kir_types() {
        assert_eq!(ty_from_name("i128"), Ty::I128);
        assert_eq!(ty_from_name("u128"), Ty::U128);
        let mut builder = kor_kir::KirBuilder::new("wide");
        let Ok(signed) = kir_scalar_from_mono(&mut builder, &MonoTy::I128) else {
            panic!("i128 has a KIR scalar type");
        };
        let Ok(unsigned) = kir_scalar_from_mono(&mut builder, &MonoTy::U128) else {
            panic!("u128 has a KIR scalar type");
        };
        assert_eq!(builder.type_at(signed), Some(&KirType::I128));
        assert_eq!(builder.type_at(unsigned), Some(&KirType::U128));
    }
}
