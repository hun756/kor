//! Deterministic aggregate layout and cyclic-type detection.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    ArrayLenSummary, HirExprKind, HirGenericArg, HirGenericParamKind, HirModule, HirTypeDecl,
    TypeDeclKind, TypeRefSummary,
};

use crate::ty::{ArrayLen, ConstVal, GenericArgVal, GenericParamInfo, Ty, substitute_fields};
use crate::{EnumId, EnumInfo};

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
    pub generic_params: Vec<GenericParamInfo>,
    pub fields: Vec<(SymId, Ty)>,
    pub layout: TypeLayout,
    /// Defining module for imported types; `None` for locally declared ones.
    pub origin_module: Option<crate::ty::ModulePath>,
}

/// How a generic parameter name binds while resolving a type reference.
#[derive(Clone)]
pub(crate) enum GenericBinding {
    Type(Ty),
    Const { index: u32, ty: Ty },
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
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
    file: FileId,
    aliases: &BTreeMap<SymId, Ty>,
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
                .map(|param| match &param.kind {
                    HirGenericParamKind::Type { bounds } => GenericParamInfo::Type {
                        name: param.name,
                        bounds: bounds.iter().flatten().copied().collect(),
                    },
                    HirGenericParamKind::MetaConst { ty } => GenericParamInfo::MetaConst {
                        name: param.name,
                        ty: primitive_of_summary(ty),
                    },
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
            hir,
            &ids,
            &mut types,
            enums,
            enum_ids,
            meta,
            &mut states,
            interner,
            file,
            &mut diagnostics,
            aliases,
        );
    }
    (types, ids, diagnostics)
}

#[allow(clippy::too_many_arguments)]
fn visit_type(
    name: SymId,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    hir: &HirModule,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    aliases: &BTreeMap<SymId, Ty>,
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
    let generic = generic_bindings(&decl.generic_params, meta);
    let mut fields = Vec::with_capacity(decl.fields.len());
    for field in &decl.fields {
        let ty = resolve_field_type(
            &field.ty,
            decls,
            hir,
            ids,
            types,
            enums,
            enum_ids,
            meta,
            states,
            interner,
            file,
            diagnostics,
            &generic,
            aliases,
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

pub(crate) fn generic_bindings(
    params: &[kor_hir::HirGenericParam],
    meta: &BTreeMap<SymId, ConstVal>,
) -> BTreeMap<SymId, GenericBinding> {
    let _ = meta;
    let mut generic = BTreeMap::new();
    for (index, param) in params.iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let binding = match &param.kind {
            HirGenericParamKind::Type { bounds } => {
                let bounds = bounds.iter().flatten().copied().collect::<Vec<_>>();
                GenericBinding::Type(Ty::TypeParam {
                    index,
                    name: param.name,
                    bounds,
                })
            }
            HirGenericParamKind::MetaConst { ty } => GenericBinding::Const {
                index,
                ty: primitive_of_summary(ty),
            },
        };
        generic.insert(param.name, binding);
    }
    generic
}

fn primitive_of_summary(summary: &TypeRefSummary) -> Ty {
    primitive_type(&summary.name).unwrap_or(Ty::Error)
}

#[allow(clippy::too_many_arguments)]
/// Recomputes every local type's fields once imported types are present in
/// `ids`. Field types that name an imported aggregate resolve through the
/// `ids` fallback in `resolve_named_type` instead of degrading to `Ty::Error`.
pub(crate) fn refresh_type_fields(
    hir: &HirModule,
    types: &mut Arena<TypeInfo>,
    ids: &BTreeMap<SymId, TypeId>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
    file: FileId,
    aliases: &BTreeMap<SymId, Ty>,
) {
    let decls = hir
        .types
        .iter()
        .map(|(_, decl)| (decl.name, decl.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut states = BTreeMap::new();
    let mut diagnostics = DiagnosticBag::default();
    for (_, decl) in hir.types.iter() {
        visit_type(
            decl.name,
            &decls,
            hir,
            ids,
            types,
            enums,
            enum_ids,
            meta,
            &mut states,
            interner,
            file,
            &mut diagnostics,
            aliases,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_field_type(
    summary: &TypeRefSummary,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    hir: &HirModule,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    generic: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
) -> Ty {
    let base = aliases
        .get(&interner.intern(summary.name.trim()))
        .cloned()
        .unwrap_or_else(|| {
            resolve_named_type(
                &summary.name,
                decls,
                hir,
                ids,
                types,
                enums,
                enum_ids,
                meta,
                states,
                interner,
                file,
                diagnostics,
                generic,
                aliases,
            )
        });
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| {
                resolve_generic_arg(
                    arg,
                    decls,
                    hir,
                    ids,
                    types,
                    enums,
                    enum_ids,
                    meta,
                    states,
                    interner,
                    file,
                    diagnostics,
                    generic,
                    aliases,
                )
            })
            .collect::<Vec<_>>();
        return Ty::GenericApp {
            base: base_id,
            args,
        };
    }
    let mut ty = if let Some(len) = &summary.array_len {
        let len = resolve_array_len(len, hir, generic, meta);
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
        };
    }
    if summary.optional {
        return Ty::Error;
    }
    ty
}

#[allow(clippy::too_many_arguments)]
fn resolve_generic_arg(
    arg: &HirGenericArg,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    hir: &HirModule,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    generic: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
) -> GenericArgVal {
    match arg {
        HirGenericArg::Int(value) => GenericArgVal::Const(ConstVal::Int(*value)),
        HirGenericArg::Bool(value) => GenericArgVal::Const(ConstVal::Bool(*value)),
        HirGenericArg::Type(inner) => {
            let symbol = interner.intern(inner.name.trim());
            if let Some(GenericBinding::Const { index, .. }) = generic.get(&symbol) {
                return GenericArgVal::Const(ConstVal::Param(*index));
            }
            if let Some(value) = meta.get(&symbol) {
                return GenericArgVal::Const(value.clone());
            }
            GenericArgVal::Ty(resolve_field_type(
                inner,
                decls,
                hir,
                ids,
                types,
                enums,
                enum_ids,
                meta,
                states,
                interner,
                file,
                diagnostics,
                generic,
                aliases,
            ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_named_type(
    name: &str,
    decls: &BTreeMap<SymId, HirTypeDecl>,
    hir: &HirModule,
    ids: &BTreeMap<SymId, TypeId>,
    types: &mut Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    states: &mut BTreeMap<SymId, VisitState>,
    interner: &Interner,
    file: FileId,
    diagnostics: &mut DiagnosticBag,
    generic: &BTreeMap<SymId, GenericBinding>,
    aliases: &BTreeMap<SymId, Ty>,
) -> Ty {
    if let Some(primitive) = primitive_type(name) {
        return primitive;
    }
    let symbol = interner.intern(name.trim());
    if let Some(binding) = generic.get(&symbol) {
        return match binding {
            GenericBinding::Type(ty) => ty.clone(),
            GenericBinding::Const { .. } => Ty::Error,
        };
    }
    if decls.contains_key(&symbol) {
        visit_type(
            symbol,
            decls,
            hir,
            ids,
            types,
            enums,
            enum_ids,
            meta,
            states,
            interner,
            file,
            diagnostics,
            aliases,
        );
        return ids
            .get(&symbol)
            .copied()
            .map(Ty::Aggregate)
            .unwrap_or(Ty::Error);
    }
    if let Some(imported) = ids.get(&symbol).copied() {
        return Ty::Aggregate(imported);
    }
    if let Some(enum_id) = enum_ids.get(&symbol).copied() {
        return Ty::Enum(enum_id);
    }
    Ty::Error
}

fn resolve_array_len(
    len: &ArrayLenSummary,
    hir: &HirModule,
    generic: &BTreeMap<SymId, GenericBinding>,
    meta: &BTreeMap<SymId, ConstVal>,
) -> ArrayLen {
    match len {
        ArrayLenSummary::Literal(value) => ArrayLen::Concrete(*value),
        ArrayLenSummary::Expr { expr, .. } => {
            eval_len_expr(hir, *expr, generic, meta).unwrap_or(ArrayLen::Concrete(0))
        }
    }
}

fn eval_len_expr(
    hir: &HirModule,
    expr: kor_hir::HirExprId,
    generic: &BTreeMap<SymId, GenericBinding>,
    meta: &BTreeMap<SymId, ConstVal>,
) -> Option<ArrayLen> {
    let node = hir.exprs.get(expr)?;
    match &node.kind {
        HirExprKind::IntLit(value) => u64::try_from(*value).ok().map(ArrayLen::Concrete),
        HirExprKind::LocalRef(name) => {
            if let Some(GenericBinding::Const { index, .. }) = generic.get(name) {
                return Some(ArrayLen::Param(*index));
            }
            match meta.get(name)? {
                ConstVal::Int(value) => u64::try_from(*value).ok().map(ArrayLen::Concrete),
                ConstVal::Bool(_) | ConstVal::Param(_) => None,
            }
        }
        HirExprKind::Unary {
            op: kor_hir::UnaryOp::Neg,
            operand,
        } => match eval_len_expr(hir, *operand, generic, meta)? {
            ArrayLen::Concrete(value) => Some(ArrayLen::Concrete(0u64.saturating_sub(value))),
            ArrayLen::Param(_) => None,
        },
        HirExprKind::Binary { op, lhs, rhs } => {
            let lhs = eval_len_expr(hir, *lhs, generic, meta)?;
            let rhs = eval_len_expr(hir, *rhs, generic, meta)?;
            let (ArrayLen::Concrete(a), ArrayLen::Concrete(b)) = (lhs, rhs) else {
                return None;
            };
            use kor_hir::BinaryOp;
            let value = match op {
                BinaryOp::Add => a.checked_add(b)?,
                BinaryOp::Sub => a.checked_sub(b)?,
                BinaryOp::Mul => a.checked_mul(b)?,
                BinaryOp::Div => a.checked_div(b)?,
                BinaryOp::Rem => a.checked_rem(b)?,
                _ => return None,
            };
            Some(ArrayLen::Concrete(value))
        }
        _ => None,
    }
}

pub(crate) fn layout_fields(
    fields: &[(SymId, Ty)],
    types: &Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
) -> TypeLayout {
    let tys = fields.iter().map(|(_, ty)| ty.clone()).collect::<Vec<_>>();
    layout_ty_list(&tys, types, enums)
}

pub(crate) fn layout_ty_list(
    fields: &[Ty],
    types: &Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
) -> TypeLayout {
    let mut offsets = Vec::with_capacity(fields.len());
    let mut offset = 0u32;
    let mut max_align = 1u32;
    for ty in fields {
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
            .map(|info| (info.size, info.align))
            .unwrap_or((1, 1)),
        Ty::Option(inner_ty) => {
            let (size, align) = inner(inner_ty);
            (
                align_up(align_up(1, align).saturating_add(size), align),
                align,
            )
        }
        Ty::Array { elem, len } => {
            let (size, align) = inner(elem);
            let count = match len {
                ArrayLen::Concrete(value) => u32::try_from(*value).unwrap_or(u32::MAX),
                ArrayLen::Param(_) => 0,
            };
            (size.saturating_mul(count), align)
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

pub(crate) fn align_up(value: u32, align: u32) -> u32 {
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
