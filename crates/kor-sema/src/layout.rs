//! Deterministic aggregate layout and cyclic-type detection.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{HirModule, HirTypeDecl, TypeDeclKind, TypeRefSummary};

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
    pub fields: Vec<(SymId, Ty)>,
    pub layout: TypeLayout,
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
            fields: Vec::new(),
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
    );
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
) -> Ty {
    if let Some(primitive) = primitive_type(name) {
        return primitive;
    }
    let symbol = interner.intern(name.trim());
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
            .map(|info| ty_size_align(&info.backing, types, enums))
            .unwrap_or((1, 1)),
        Ty::Option(inner) => {
            let (size, align) = ty_size_align(inner, types, enums);
            (size.saturating_add(1), align)
        }
        Ty::Array { elem, len } => {
            let (size, align) = ty_size_align(elem, types, enums);
            (
                size.saturating_mul(u32::try_from(*len).unwrap_or(u32::MAX)),
                align,
            )
        }
        Ty::Slice { .. } => (16, 8),
        Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
            ty_size_align(backing, types, enums)
        }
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
