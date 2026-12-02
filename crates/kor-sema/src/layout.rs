//! Deterministic aggregate layout and cyclic-type detection.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{HirModule, HirTypeDecl, TypeDeclKind, TypeRefSummary};

use crate::ty::substitute_fields;
use crate::{EnumId, EnumInfo, Ty};

pub type TypeId = kor_base::Idx<TypeInfo>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TypeLayout {
    pub size: u32,
    pub align: u32,
    pub field_offsets: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInfo {
    pub name: SymId,
    pub kind: TypeDeclKind,
    pub generic_params: Vec<(SymId, Vec<SymId>)>,
    pub fields: Vec<(SymId, Ty)>,
    pub layout: TypeLayout,
    /// Defining module for imported types; `None` for locally declared ones.
    pub origin_module: Option<crate::ty::ModulePath>,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Done,
}

pub fn build_type_table(
    hir: &HirModule,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    interner: &Interner,
    file: FileId,
) -> (Arena<TypeInfo>, BTreeMap<SymId, TypeId>, DiagnosticBag) {
    let decls = hir
        .types
        .iter()
        .map(|(_, decl)| (decl.name, decl.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut types = Arena::new();
    let mut ids = BTreeMap::new();
    for (_, decl) in hir.types.iter() {
        let id = types.alloc(TypeInfo {
            name: decl.name,
            kind: decl.kind,
            generic_params: decl
                .generic_params
                .iter()
                .map(|param| {
                    let bounds = param.bounds.iter().flatten().copied().collect::<Vec<_>>();
                    (param.name, bounds)
                })
                .collect(),
            fields: Vec::new(),
            origin_module: None,
            layout: TypeLayout {
                size: 0,
                align: 1,
                field_offsets: Vec::new(),
            },
        });
        ids.insert(decl.name, id);
    }

    let mut states = BTreeMap::new();
    let mut diagnostics = DiagnosticBag::default();
    for (_, decl) in hir.types.iter() {
        visit_type(
            decl.name,
            &decls,
            &ids,
            &mut types,
            enums,
            enum_ids,
            &mut states,
            interner,
            file,
            &mut diagnostics,
        );
    }
    (types, ids, diagnostics)
}

#[allow(clippy::too_many_arguments)]
fn visit_type(
    name: SymId,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
) -> Ty {
    if states.get(&name) == Some(&VisitState::Done) {
        return ids
            .get(&name)
            .copied()
            .map(Ty::Aggregate)
            .unwrap_or(Ty::Error);
    }
    if states.get(&name) == Some(&VisitState::Visiting) {
        if let Some(decl) = decls.get(&name) {
            diagnostics.error(
                DiagCode::CyclicDefinition,
                file,
                decl.span.start,
                decl.span.end,
                "cyclic aggregate value type",
            );
        }
        return Ty::Error;
    }
    states.insert(name, VisitState::Visiting);
    let Some(decl) = decls.get(&name).cloned() else {
        states.insert(name, VisitState::Done);
        return Ty::Error;
    };
    let generic = decl
        .generic_params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            let bounds = param.bounds.iter().flatten().copied().collect::<Vec<_>>();
            (
                param.name,
                (u32::try_from(index).unwrap_or(u32::MAX), bounds),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut fields = Vec::with_capacity(decl.fields.len());
    for field in &decl.fields {
        let ty = resolve_field_type(
            &field.ty,
            decls,
            ids,
            types,
            enums,
            enum_ids,
            states,
            interner,
            file,
            diagnostics,
            &generic,
        );
        fields.push((field.name, ty));
    }
    let layout = layout_fields(&fields, types, enums);
    if let Some(id) = ids.get(&name).copied() {
        let slot = &mut types[id];
        slot.fields = fields;
        slot.layout = layout;
    }
    states.insert(name, VisitState::Done);
    ids.get(&name)
        .copied()
        .map(Ty::Aggregate)
        .unwrap_or(Ty::Error)
}

#[allow(clippy::too_many_arguments)]
fn resolve_field_type(
    summary: &TypeRefSummary,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    generic: &BTreeMap<SymId, (u32, Vec<SymId>)>,
) -> Ty {
    let base = resolve_named_type(
        &summary.name,
        decls,
        ids,
        types,
        enums,
        enum_ids,
        states,
        interner,
        file,
        diagnostics,
        generic,
    );
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| {
                resolve_field_type(
                    arg,
                    decls,
                    ids,
                    types,
                    enums,
                    enum_ids,
                    states,
                    interner,
                    file,
                    diagnostics,
                    generic,
                )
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
        return Ty::Error;
    }
    ty
}

#[allow(clippy::too_many_arguments)]
fn resolve_named_type(
    name: &str,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    generic: &BTreeMap<SymId, (u32, Vec<SymId>)>,
) -> Ty {
    if let Some(primitive) = primitive_type(name) {
        return primitive;
    }
    let symbol = interner.intern(name.trim());
    if let Some((index, bounds)) = generic.get(&symbol) {
        return Ty::TypeParam {
            index: *index,
            name: symbol,
            bounds: bounds.clone(),
        };
    }
    if decls.contains_key(&symbol) {
        visit_type(
            symbol,
            decls,
            ids,
            types,
            enums,
            enum_ids,
            states,
            interner,
            file,
            diagnostics,
        );
        return ids
            .get(&symbol)
            .copied()
            .map(Ty::Aggregate)
            .unwrap_or(Ty::Error);
    }
    if let Some(enum_id) = enum_ids.get(&symbol).copied() {
        return Ty::Enum(enum_id);
    }
    Ty::Error
}

fn layout_fields(
    fields: &[(SymId, Ty)],
    types: &Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
) -> TypeLayout {
    let mut offsets = Vec::with_capacity(fields.len());
    let mut offset = 0u32;
    let mut max_align = 1u32;
    for (_, ty) in fields {
        let (size, align) = ty_size_align(ty, types, enums);
        offset = align_up(offset, align);
        offsets.push(offset);
        offset = offset.saturating_add(size);
        max_align = max_align.max(align);
    }
    let size = align_up(offset, max_align);
    TypeLayout {
        size,
        align: max_align,
        field_offsets: offsets,
    }
}

pub fn ty_size_align(ty: &Ty, types: &Arena<TypeInfo>, enums: &Arena<EnumInfo>) -> (u32, u32) {
    ty_size_align_depth(ty, types, enums, 0)
}

fn ty_size_align_depth(
    ty: &Ty,
    types: &Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    depth: u32,
) -> (u32, u32) {
    if depth > 32 {
        return (0, 1);
    }
    let inner = |ty: &Ty| ty_size_align_depth(ty, types, enums, depth + 1);
    match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => (1, 1),
        Ty::I16 | Ty::U16 => (2, 2),
        Ty::I32 | Ty::U32 | Ty::F32 => (4, 4),
        Ty::I64 | Ty::U64 | Ty::F64 | Ty::Isize | Ty::Usize | Ty::Ptr { .. } => (8, 8),
        Ty::Aggregate(id) => types
            .get(*id)
            .map(|info| (info.layout.size, info.layout.align))
            .unwrap_or((0, 1)),
        Ty::Enum(id) => enums
            .get(*id)
            .map(|info| inner(&info.backing))
            .unwrap_or((1, 1)),
        Ty::Option(inner_ty) => {
            let (size, align) = inner(inner_ty);
            (size.saturating_add(1), align)
        }
        Ty::Array { elem, len } => {
            let (size, align) = inner(elem);
            (
                size.saturating_mul(u32::try_from(*len).unwrap_or(u32::MAX)),
                align,
            )
        }
        Ty::Slice { .. } => (16, 8),
        Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => inner(backing),
        Ty::TypeParam { .. } => (0, 1),
        Ty::GenericApp { base, args } => types
            .get(*base)
            .map(|info| {
                let fields = substitute_fields(&info.fields, args);
                let mut offset = 0u32;
                let mut max_align = 1u32;
                for (_, field_ty) in &fields {
                    let (size, align) = inner(field_ty);
                    offset = align_up(offset, align);
                    offset = offset.saturating_add(size);
                    max_align = max_align.max(align);
                }
                (align_up(offset, max_align), max_align)
            })
            .unwrap_or((0, 1)),
        Ty::Void | Ty::Never | Ty::Error => (0, 1),
    }
}

fn align_up(value: u32, align: u32) -> u32 {
    let align = align.max(1);
    value.saturating_add(align - 1) / align * align
}

pub fn primitive_type(name: &str) -> Option<Ty> {
    match name.trim() {
        "void" => Some(Ty::Void),
        "bool" => Some(Ty::Bool),
        "i8" => Some(Ty::I8),
        "i16" => Some(Ty::I16),
        "i32" => Some(Ty::I32),
        "i64" => Some(Ty::I64),
        "u8" => Some(Ty::U8),
        "u16" => Some(Ty::U16),
        "u32" => Some(Ty::U32),
        "u64" => Some(Ty::U64),
        "isize" => Some(Ty::Isize),
        "usize" => Some(Ty::Usize),
        "f32" => Some(Ty::F32),
        "f64" => Some(Ty::F64),
        _ => None,
    }
}
