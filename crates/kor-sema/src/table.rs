//! Enum and type table construction from HIR summaries.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{ArrayLenSummary, HirGenericArg, HirModule, TypeRefSummary};

use crate::layout::{self, GenericBinding, TypeId, align_up};
use crate::ty::{ArrayLen, ConstVal, EnumId, EnumInfo, EnumVariantInfo, GenericArgVal, Ty};

/// Creates the enum arena with ids before any type resolution happens.
pub(crate) fn build_enum_ids(hir: &HirModule) -> (Arena<EnumInfo>, BTreeMap<SymId, EnumId>) {
    let mut enums = Arena::new();
    let mut ids = BTreeMap::new();
    for (_, decl) in hir.enums.iter() {
        let backing = decl
            .backing_ty
            .as_ref()
            .and_then(|summary| match summary.name.trim() {
                "u8" => Some(Ty::U8),
                "u16" => Some(Ty::U16),
                "u32" => Some(Ty::U32),
                "i32" => Some(Ty::I32),
                _ => None,
            })
            .unwrap_or(Ty::U8);
        let id = enums.alloc(EnumInfo {
            name: decl.name,
            visibility: decl.visibility,
            backing,
            variants: Vec::new(),
            span: decl.span,
            payload_offset: None,
            variant_offsets: Vec::new(),
            size: 1,
            align: 1,
            origin_module: None,
        });
        ids.insert(decl.name, id);
    }
    (enums, ids)
}

/// Resolves variant payloads and computes scalar or tagged-union layouts.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fill_enum_table(
    hir: &HirModule,
    enums: &mut Arena<EnumInfo>,
    ids: &BTreeMap<SymId, EnumId>,
    types: &Arena<layout::TypeInfo>,
    type_ids: &BTreeMap<SymId, TypeId>,
    units: &BTreeMap<String, Ty>,
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) {
    for (_, decl) in hir.enums.iter() {
        let Some(&id) = ids.get(&decl.name) else {
            continue;
        };
        let generics = BTreeMap::new();
        let mut variants = Vec::with_capacity(decl.variants.len());
        for variant in &decl.variants {
            let mut fields = Vec::with_capacity(variant.fields.len());
            for summary in &variant.fields {
                let ty = ty_from_summary_generics(
                    Some(summary),
                    type_ids,
                    ids,
                    interner,
                    units,
                    meta,
                    &generics,
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                );
                if ty == Ty::Enum(id) {
                    diagnostics.error(
                        DiagCode::CyclicDefinition,
                        file,
                        variant.span.start,
                        variant.span.end,
                        "cyclic enum payload value type",
                    );
                    fields.push(Ty::Error);
                    continue;
                }
                fields.push(ty);
            }
            variants.push(EnumVariantInfo {
                name: variant.name,
                fields,
                span: variant.span,
            });
        }
        let backing = enums[id].backing.clone();
        let (tag_size, tag_align) = layout::ty_size_align(&backing, types, enums);
        let tagged = variants.iter().any(|variant| !variant.fields.is_empty());
        let mut payload_offset = None;
        let mut variant_offsets = Vec::new();
        let (size, align) = if tagged {
            let mut max_align = 1u32;
            let mut max_size = 0u32;
            let mut field_layouts = Vec::with_capacity(variants.len());
            for variant in &variants {
                let layout = layout::layout_ty_list(&variant.fields, types, enums);
                max_align = max_align.max(layout.align);
                max_size = max_size.max(layout.size);
                field_layouts.push(layout);
            }
            let payload_align = max_align.max(1);
            let offset = align_up(tag_size, payload_align);
            for layout in &field_layouts {
                variant_offsets.push(
                    layout
                        .field_offsets
                        .iter()
                        .map(|field| offset.saturating_add(*field))
                        .collect::<Vec<_>>(),
                );
            }
            payload_offset = Some(offset);
            let union_align = tag_align.max(payload_align);
            let size = align_up(offset.saturating_add(max_size), union_align);
            (size, union_align)
        } else {
            (tag_size, tag_align)
        };
        let info = &mut enums[id];
        info.variants = variants;
        info.payload_offset = payload_offset;
        info.variant_offsets = variant_offsets;
        info.size = size;
        info.align = align;
    }
}

pub(crate) fn ty_from_summary_with(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
    meta: &BTreeMap<SymId, ConstVal>,
) -> Ty {
    ty_from_summary_generics(
        summary,
        type_ids,
        enum_ids,
        interner,
        units,
        meta,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &BTreeMap::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ty_from_summary_aliased(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
    meta: &BTreeMap<SymId, ConstVal>,
    generics: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
    module_aliases: &BTreeMap<(SymId, SymId), Ty>,
) -> Ty {
    ty_from_summary_generics(
        summary,
        type_ids,
        enum_ids,
        interner,
        units,
        meta,
        generics,
        aliases,
        module_aliases,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ty_from_summary_generics(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
    meta: &BTreeMap<SymId, ConstVal>,
    generics: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
    module_aliases: &BTreeMap<(SymId, SymId), Ty>,
) -> Ty {
    let Some(summary) = summary else {
        return Ty::Error;
    };
    let symbol = interner.intern(summary.name.trim());
    if summary.array_len.is_none() && summary.slice.is_none() && !summary.pointer {
        if let Some(binding) = generics.get(&symbol) {
            let ty = match binding {
                GenericBinding::Type(ty) => ty.clone(),
                GenericBinding::Const { .. } => Ty::Error,
            };
            return if summary.optional {
                Ty::Option(Box::new(ty))
            } else {
                ty
            };
        }
        if summary.type_args.is_empty()
            && let Some(unit) = units.get(summary.name.trim())
        {
            let mut ty = unit.clone();
            if summary.optional {
                ty = Ty::Option(Box::new(ty));
            }
            return ty;
        }
    }
    let generic_base = generics.get(&symbol).and_then(|binding| match binding {
        GenericBinding::Type(ty) => Some(ty.clone()),
        GenericBinding::Const { .. } => None,
    });
    let base = generic_base
        .or_else(|| alias_target(&summary.name, aliases, module_aliases, interner))
        .unwrap_or_else(|| ty_from_name(&summary.name, type_ids, enum_ids, interner));
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| {
                generic_arg_value(
                    arg,
                    type_ids,
                    enum_ids,
                    interner,
                    units,
                    meta,
                    generics,
                    aliases,
                    module_aliases,
                )
            })
            .collect::<Vec<_>>();
        return Ty::GenericApp {
            base: base_id,
            args,
        };
    }
    let mut ty = if let Some(len) = &summary.array_len {
        Ty::Array {
            elem: Box::new(base),
            len: eval_array_len(len, interner, generics, meta),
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
        };
    }
    if summary.optional {
        ty = Ty::Option(Box::new(ty));
    }
    ty
}

#[allow(clippy::too_many_arguments)]
fn generic_arg_value(
    arg: &HirGenericArg,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
    meta: &BTreeMap<SymId, ConstVal>,
    generics: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
    module_aliases: &BTreeMap<(SymId, SymId), Ty>,
) -> GenericArgVal {
    match arg {
        HirGenericArg::Int(value) => GenericArgVal::Const(ConstVal::Int(*value)),
        HirGenericArg::Bool(value) => GenericArgVal::Const(ConstVal::Bool(*value)),
        HirGenericArg::Type(inner) => {
            let symbol = interner.intern(inner.name.trim());
            if let Some(GenericBinding::Const { index, .. }) = generics.get(&symbol) {
                return GenericArgVal::Const(ConstVal::Param(*index));
            }
            if let Some(value) = meta.get(&symbol) {
                return GenericArgVal::Const(value.clone());
            }
            GenericArgVal::Ty(ty_from_summary_generics(
                Some(inner),
                type_ids,
                enum_ids,
                interner,
                units,
                meta,
                generics,
                aliases,
                module_aliases,
            ))
        }
    }
}

fn alias_target(
    name: &str,
    aliases: &BTreeMap<SymId, Ty>,
    module_aliases: &BTreeMap<(SymId, SymId), Ty>,
    interner: &Interner,
) -> Option<Ty> {
    let trimmed = name.trim();
    if let Some((module, member)) = trimmed.split_once('.') {
        let key = (
            interner.intern(module.trim()),
            interner.intern(member.trim()),
        );
        module_aliases.get(&key).cloned()
    } else {
        aliases.get(&interner.intern(trimmed)).cloned()
    }
}

fn eval_array_len(
    len: &ArrayLenSummary,
    interner: &Interner,
    generics: &BTreeMap<SymId, GenericBinding>,
    meta: &BTreeMap<SymId, ConstVal>,
) -> ArrayLen {
    match len {
        ArrayLenSummary::Literal(value) => ArrayLen::Concrete(*value),
        ArrayLenSummary::Expr { text, .. } => {
            let trimmed = text.trim();
            if let Ok(value) = trimmed.parse::<u64>() {
                return ArrayLen::Concrete(value);
            }
            let symbol = interner.intern(trimmed);
            if let Some(GenericBinding::Const { index, .. }) = generics.get(&symbol) {
                return ArrayLen::Param(*index);
            }
            match meta.get(&symbol) {
                Some(ConstVal::Int(value)) => match u64::try_from(*value) {
                    Ok(value) => ArrayLen::Concrete(value),
                    Err(_) => ArrayLen::Concrete(0),
                },
                _ => ArrayLen::Concrete(0),
            }
        }
    }
}

fn ty_from_name(
    name: &str,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
) -> Ty {
    if let Some(primitive) = layout::primitive_type(name) {
        return primitive;
    }
    let symbol = interner.intern(name.trim());
    type_ids
        .get(&symbol)
        .copied()
        .map(Ty::Aggregate)
        .or_else(|| enum_ids.get(&symbol).copied().map(Ty::Enum))
        .unwrap_or(Ty::Error)
}
