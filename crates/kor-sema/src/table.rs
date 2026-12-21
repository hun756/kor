//! Enum and type table construction from HIR summaries.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{ArrayLenSummary, HirGenericArg, HirModule, TypeRefSummary};

use crate::layout::{self, GenericBinding, TypeId, align_up};
use crate::ty::{ArrayLen, ConstVal, EnumId, EnumInfo, EnumVariantInfo, GenericArgVal, Ty};

/// An empty type-id table, for resolution passes that predate type construction.
pub(crate) static NO_TYPE_IDS: LazyLock<BTreeMap<SymId, TypeId>> = LazyLock::new(BTreeMap::new);
/// An empty enum-id table, for resolution passes that predate enum construction.
pub(crate) static NO_ENUM_IDS: LazyLock<BTreeMap<SymId, EnumId>> = LazyLock::new(BTreeMap::new);
/// An empty unit table, for resolutions where dimensional units are not in scope.
pub(crate) static NO_UNITS: LazyLock<BTreeMap<String, Ty>> = LazyLock::new(BTreeMap::new);
/// An empty meta-const table.
pub(crate) static NO_META: LazyLock<BTreeMap<SymId, ConstVal>> = LazyLock::new(BTreeMap::new);
/// An empty generic-binding table, i.e. a resolution outside any generic context.
pub(crate) static NO_GENERICS: LazyLock<BTreeMap<SymId, GenericBinding>> =
    LazyLock::new(BTreeMap::new);
/// An empty alias table.
pub(crate) static NO_ALIASES: LazyLock<BTreeMap<SymId, Ty>> = LazyLock::new(BTreeMap::new);
/// An empty imported-alias table.
pub(crate) static NO_MODULE_ALIASES: LazyLock<BTreeMap<(SymId, SymId), Ty>> =
    LazyLock::new(BTreeMap::new);

/// The symbol tables a type reference resolves against.
///
/// Every field is a read-only lookup shared by the whole table-building phase.
/// Bundling them keeps the resolution helpers narrow and makes it impossible to
/// pass the tables in the wrong order.
pub(crate) struct TypeResolveCtx<'a> {
    pub(crate) type_ids: &'a BTreeMap<SymId, TypeId>,
    pub(crate) enum_ids: &'a BTreeMap<SymId, EnumId>,
    pub(crate) interner: &'a Interner,
    pub(crate) units: &'a BTreeMap<String, Ty>,
    pub(crate) meta: &'a BTreeMap<SymId, ConstVal>,
    pub(crate) aliases: &'a BTreeMap<SymId, Ty>,
    pub(crate) module_aliases: &'a BTreeMap<(SymId, SymId), Ty>,
}

impl<'a> TypeResolveCtx<'a> {
    /// A context whose tables are all empty; real fields are layered on with
    /// functional-update syntax at the call site.
    pub(crate) fn bare(interner: &'a Interner) -> TypeResolveCtx<'a> {
        TypeResolveCtx {
            type_ids: &NO_TYPE_IDS,
            enum_ids: &NO_ENUM_IDS,
            interner,
            units: &NO_UNITS,
            meta: &NO_META,
            aliases: &NO_ALIASES,
            module_aliases: &NO_MODULE_ALIASES,
        }
    }

    /// Resolves `summary` with no generic bindings in scope.
    pub(crate) fn resolve(&self, summary: Option<&TypeRefSummary>) -> Ty {
        ty_from_summary(self, summary, &NO_GENERICS)
    }
}

/// Inputs for [`fill_enum_table`]: the declarations plus the tables variant
/// payloads resolve against.
pub(crate) struct EnumTableCtx<'a> {
    pub(crate) hir: &'a HirModule,
    pub(crate) ids: &'a BTreeMap<SymId, EnumId>,
    pub(crate) types: &'a Arena<layout::TypeInfo>,
    pub(crate) resolve: TypeResolveCtx<'a>,
    pub(crate) file: FileId,
}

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
            common_fields: Vec::new(),
            common_offsets: Vec::new(),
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
pub(crate) fn fill_enum_table(
    tables: &EnumTableCtx<'_>,
    enums: &mut Arena<EnumInfo>,
    diagnostics: &mut DiagnosticBag,
) {
    for (_, decl) in tables.hir.enums.iter() {
        let Some(&id) = tables.ids.get(&decl.name) else {
            continue;
        };
        let mut common_fields = Vec::with_capacity(decl.common_fields.len());
        for field in &decl.common_fields {
            let ty = tables.resolve.resolve(Some(&field.ty));
            if ty == Ty::Enum(id) {
                diagnostics.error(
                    DiagCode::CyclicDefinition,
                    tables.file,
                    decl.span.start,
                    decl.span.end,
                    "cyclic enum common payload value type",
                );
                common_fields.push((field.name, Ty::Error));
                continue;
            }
            common_fields.push((field.name, ty));
        }
        let mut variants = Vec::with_capacity(decl.variants.len());
        for variant in &decl.variants {
            let mut fields = Vec::with_capacity(variant.fields.len());
            let mut field_names = Vec::with_capacity(variant.fields.len());
            for summary in &variant.fields {
                let ty = tables.resolve.resolve(Some(&summary.ty));
                if ty == Ty::Enum(id) {
                    diagnostics.error(
                        DiagCode::CyclicDefinition,
                        tables.file,
                        variant.span.start,
                        variant.span.end,
                        "cyclic enum payload value type",
                    );
                    fields.push(Ty::Error);
                    field_names.push(summary.name);
                    continue;
                }
                fields.push(ty);
                field_names.push(summary.name);
            }
            variants.push(EnumVariantInfo {
                name: variant.name,
                fields,
                field_names,
                span: variant.span,
            });
        }
        let backing = enums[id].backing.clone();
        let (tag_size, tag_align) = layout::ty_size_align(&backing, tables.types, enums);
        let common_tys = common_fields
            .iter()
            .map(|(_, ty)| ty.clone())
            .collect::<Vec<_>>();
        let common_layout = layout::layout_ty_list(&common_tys, tables.types, enums);
        let common_offset = align_up(tag_size, common_layout.align);
        let common_offsets = common_layout
            .field_offsets
            .iter()
            .map(|offset| common_offset.saturating_add(*offset))
            .collect::<Vec<_>>();
        let common_end = common_offset.saturating_add(common_layout.size);
        let common_align = common_layout.align.max(1);
        let tagged =
            !common_fields.is_empty() || variants.iter().any(|variant| !variant.fields.is_empty());
        let mut payload_offset = None;
        let mut variant_offsets = Vec::new();
        let (size, align) = if tagged {
            let mut max_align = 1u32;
            let mut max_size = 0u32;
            let mut field_layouts = Vec::with_capacity(variants.len());
            for variant in &variants {
                let layout = layout::layout_ty_list(&variant.fields, tables.types, enums);
                max_align = max_align.max(layout.align);
                max_size = max_size.max(layout.size);
                field_layouts.push(layout);
            }
            let payload_align = max_align.max(1);
            let offset = if max_size == 0 && variants.iter().all(|v| v.fields.is_empty()) {
                common_end
            } else {
                align_up(common_end, payload_align)
            };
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
            let union_align = tag_align.max(common_align).max(payload_align);
            let size = align_up(offset.saturating_add(max_size), union_align);
            (size, union_align)
        } else {
            (tag_size, tag_align)
        };
        let info = &mut enums[id];
        info.common_fields = common_fields;
        info.common_offsets = common_offsets;
        info.variants = variants;
        info.payload_offset = payload_offset;
        info.variant_offsets = variant_offsets;
        info.size = size;
        info.align = align;
    }
}

/// Resolves one type reference summary against the tables in `ctx`.
///
/// `generics` shadows the named tables so a generic parameter wins over a type,
/// enum or unit with the same spelling.
pub(crate) fn ty_from_summary(
    ctx: &TypeResolveCtx<'_>,
    summary: Option<&TypeRefSummary>,
    generics: &BTreeMap<SymId, GenericBinding>,
) -> Ty {
    let Some(summary) = summary else {
        return Ty::Error;
    };
    if let Some(elements) = &summary.tuple {
        let ty = Ty::Tuple(
            elements
                .iter()
                .map(|element| ty_from_summary(ctx, Some(element), generics))
                .collect(),
        );
        return if summary.optional {
            Ty::Option(Box::new(ty))
        } else {
            ty
        };
    }
    let symbol = ctx.interner.intern(summary.name.trim());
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
            && let Some(unit) = ctx.units.get(summary.name.trim())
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
        .or_else(|| alias_target(&summary.name, ctx.aliases, ctx.module_aliases, ctx.interner))
        .unwrap_or_else(|| ty_from_name(&summary.name, ctx.type_ids, ctx.enum_ids, ctx.interner));
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| generic_arg_value(ctx, arg, generics))
            .collect::<Vec<_>>();
        return Ty::GenericApp {
            base: base_id,
            args,
        };
    }
    let mut ty = if let Some(len) = &summary.array_len {
        Ty::Array {
            elem: Box::new(base),
            len: eval_array_len(len, ctx.interner, generics, ctx.meta),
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

fn generic_arg_value(
    ctx: &TypeResolveCtx<'_>,
    arg: &HirGenericArg,
    generics: &BTreeMap<SymId, GenericBinding>,
) -> GenericArgVal {
    match arg {
        HirGenericArg::Int(value) => GenericArgVal::Const(ConstVal::Int(*value)),
        HirGenericArg::Bool(value) => GenericArgVal::Const(ConstVal::Bool(*value)),
        HirGenericArg::Type(inner) => {
            let symbol = ctx.interner.intern(inner.name.trim());
            if let Some(GenericBinding::Const { index, .. }) = generics.get(&symbol) {
                return GenericArgVal::Const(ConstVal::Param(*index));
            }
            if let Some(value) = ctx.meta.get(&symbol) {
                return GenericArgVal::Const(value.clone());
            }
            GenericArgVal::Ty(ty_from_summary(ctx, Some(inner), generics))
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
