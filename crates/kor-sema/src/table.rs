//! Enum and type table construction from HIR summaries.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{HirModule, TypeRefSummary};

use crate::layout::{self, TypeId};
use crate::ty::{EnumId, EnumInfo, Ty};

pub(crate) fn build_enum_table(
    hir: &HirModule,
    interner: &Interner,
    file: FileId,
) -> (Arena<EnumInfo>, BTreeMap<SymId, EnumId>, DiagnosticBag) {
    let mut enums = Arena::new();
    let mut ids = BTreeMap::new();
    let mut diagnostics = DiagnosticBag::default();
    for (_, decl) in hir.enums.iter() {
        let backing = decl
            .backing_ty
            .as_ref()
            .and_then(|summary| match summary.name.trim() {
                "u8" => Some(Ty::U8),
                "u16" => Some(Ty::U16),
                "u32" => Some(Ty::U32),
                "i32" => Some(Ty::I32),
                other => {
                    diagnostics.error(
                        DiagCode::TypeMismatch,
                        file,
                        decl.span.start,
                        decl.span.end,
                        format!("unsupported enum backing type `{other}`"),
                    );
                    None
                }
            })
            .unwrap_or(Ty::U8);
        let _ = interner;
        let id = enums.alloc(EnumInfo {
            name: decl.name,
            visibility: decl.visibility,
            backing,
            variants: decl.variants.clone(),
            span: decl.span,
            origin_module: None,
        });
        ids.insert(decl.name, id);
    }
    (enums, ids, diagnostics)
}

pub(crate) fn ty_from_summary_with(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
) -> Ty {
    ty_from_summary_generics(
        summary,
        type_ids,
        enum_ids,
        interner,
        units,
        &BTreeMap::new(),
    )
}

pub(crate) fn ty_from_summary_generics(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    units: &BTreeMap<String, Ty>,
    generics: &BTreeMap<SymId, Ty>,
) -> Ty {
    let Some(summary) = summary else {
        return Ty::Error;
    };
    if summary.array_len.is_none() && summary.slice.is_none() && !summary.pointer {
        let symbol = interner.intern(summary.name.trim());
        if let Some(param) = generics.get(&symbol) {
            return param.clone();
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
    let base = ty_from_name(&summary.name, type_ids, enum_ids, interner);
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| {
                ty_from_summary_generics(Some(arg), type_ids, enum_ids, interner, units, generics)
            })
            .collect::<Vec<_>>();
        return Ty::GenericApp {
            base: base_id,
            args,
        };
    }
    let mut ty = if let Some(len) = summary.array_len {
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
            mutable: true,
        };
    }
    if summary.optional {
        ty = Ty::Option(Box::new(ty));
    }
    ty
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
