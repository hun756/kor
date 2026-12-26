//! Deterministic aggregate layout and cyclic-type detection.

use std::collections::BTreeMap;

use kor_base::{Arena, FileId, Interner, SymId, TextSpan};
use kor_diag::{DiagCode, DiagnosticBag};
use kor_hir::{
    ArrayLenSummary, HirExprKind, HirFieldDecl, HirGenericArg, HirGenericParam,
    HirGenericParamKind, HirModule, HirTypeDecl, HirUnionDecl, TypeDeclKind, TypeRefSummary,
    TypeRefinementSummary,
};

use crate::const_eval::{ConstEnv, TargetDesc, eval_const_expr};
use crate::ty::{
    ArrayLen, ConstVal, GenericArgVal, GenericParamInfo, RefinementBounds, Ty, substitute_fields,
};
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
    /// Constant range refinements of `fields`, parallel to it. Resolved at the
    /// declaration so they survive import unchanged.
    pub field_refinements: Vec<Option<RefinementBounds>>,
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

/// The read-only inputs shared by type-table construction and refresh.
pub(crate) struct LayoutInputs<'a> {
    pub(crate) hir: &'a HirModule,
    pub(crate) ids: &'a BTreeMap<SymId, TypeId>,
    pub(crate) enums: &'a Arena<EnumInfo>,
    pub(crate) enum_ids: &'a BTreeMap<SymId, EnumId>,
    pub(crate) meta: &'a BTreeMap<SymId, ConstVal>,
    pub(crate) interner: &'a Interner,
    pub(crate) file: FileId,
    pub(crate) aliases: &'a BTreeMap<SymId, Ty>,
    /// Range refinements declared on type aliases, keyed by alias name.
    pub(crate) alias_refinements: &'a BTreeMap<SymId, TypeRefinementSummary>,
    pub(crate) target: TargetDesc,
}

/// A nominal container participating in the type table: an ordinary type
/// declaration or an untagged `union`.
#[derive(Clone)]
enum ContainerDecl {
    Type(HirTypeDecl),
    Union(HirUnionDecl),
}

impl ContainerDecl {
    fn generic_params(&self) -> &[HirGenericParam] {
        match self {
            Self::Type(decl) => &decl.generic_params,
            Self::Union(decl) => &decl.generic_params,
        }
    }

    fn fields(&self) -> &[HirFieldDecl] {
        match self {
            Self::Type(decl) => &decl.fields,
            Self::Union(decl) => &decl.fields,
        }
    }

    fn span(&self) -> TextSpan {
        match self {
            Self::Type(decl) => decl.span,
            Self::Union(decl) => decl.span,
        }
    }

    fn is_union(&self) -> bool {
        matches!(self, Self::Union(_))
    }
}

/// Everything the cyclic-type walk reads and writes while resolving a field.
///
/// The walk threads the same values through four mutually recursive helpers;
/// owning them here keeps each helper to the arguments it actually varies.
struct TypeVisitCtx<'a> {
    hir: &'a HirModule,
    decls: &'a BTreeMap<SymId, ContainerDecl>,
    ids: &'a BTreeMap<SymId, TypeId>,
    types: &'a mut Arena<TypeInfo>,
    enums: &'a Arena<EnumInfo>,
    enum_ids: &'a BTreeMap<SymId, EnumId>,
    meta: &'a BTreeMap<SymId, ConstVal>,
    states: &'a mut BTreeMap<SymId, VisitState>,
    interner: &'a Interner,
    file: FileId,
    diagnostics: &'a mut DiagnosticBag,
    aliases: &'a BTreeMap<SymId, Ty>,
    alias_refinements: &'a BTreeMap<SymId, TypeRefinementSummary>,
    target: TargetDesc,
}

impl<'a> TypeVisitCtx<'a> {
    /// Layers the mutable walk state over the shared read-only inputs.
    fn new(
        inputs: &LayoutInputs<'a>,
        decls: &'a BTreeMap<SymId, ContainerDecl>,
        types: &'a mut Arena<TypeInfo>,
        states: &'a mut BTreeMap<SymId, VisitState>,
        diagnostics: &'a mut DiagnosticBag,
    ) -> TypeVisitCtx<'a> {
        TypeVisitCtx {
            hir: inputs.hir,
            decls,
            ids: inputs.ids,
            types,
            enums: inputs.enums,
            enum_ids: inputs.enum_ids,
            meta: inputs.meta,
            states,
            interner: inputs.interner,
            file: inputs.file,
            diagnostics,
            aliases: inputs.aliases,
            alias_refinements: inputs.alias_refinements,
            target: inputs.target,
        }
    }
}

/// Module-scope inputs shared by type-table construction: resolved aliases,
/// their range refinements, and the active target descriptor.
pub(crate) struct TypeScope<'a> {
    pub(crate) aliases: &'a BTreeMap<SymId, Ty>,
    pub(crate) alias_refinements: &'a BTreeMap<SymId, TypeRefinementSummary>,
    pub(crate) target: TargetDesc,
}

pub(crate) fn build_type_table(
    hir: &HirModule,
    enums: &Arena<EnumInfo>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
    file: FileId,
    scope: TypeScope<'_>,
) -> (Arena<TypeInfo>, BTreeMap<SymId, TypeId>, DiagnosticBag) {
    let TypeScope {
        aliases,
        alias_refinements,
        target,
    } = scope;
    let decls = container_decls(hir);
    let mut types = Arena::new();
    let mut ids = BTreeMap::new();
    for (_, decl) in hir.types.iter() {
        let id = types.alloc(TypeInfo {
            name: decl.name,
            kind: decl.kind,
            generic_params: generic_param_infos(&decl.generic_params),
            fields: Vec::new(),
            field_refinements: Vec::new(),
            origin_module: None,
            layout: TypeLayout {
                size: 0,
                align: 1,
                field_offsets: Vec::new(),
            },
        });
        ids.insert(decl.name, id);
    }
    for (_, decl) in hir.unions.iter() {
        let id = types.alloc(TypeInfo {
            name: decl.name,
            // A union shares the value-type treatment of a struct; its
            // overlapping layout is selected by `ContainerDecl::is_union`.
            kind: TypeDeclKind::Struct,
            generic_params: generic_param_infos(&decl.generic_params),
            fields: Vec::new(),
            field_refinements: Vec::new(),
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
    let inputs = LayoutInputs {
        hir,
        ids: &ids,
        enums,
        enum_ids,
        meta,
        interner,
        file,
        aliases,
        alias_refinements,
        target,
    };
    let mut ctx = TypeVisitCtx::new(&inputs, &decls, &mut types, &mut states, &mut diagnostics);
    for (_, decl) in hir.types.iter() {
        visit_type(&mut ctx, decl.name);
    }
    for (_, decl) in hir.unions.iter() {
        visit_type(&mut ctx, decl.name);
    }
    (types, ids, diagnostics)
}

fn container_decls(hir: &HirModule) -> BTreeMap<SymId, ContainerDecl> {
    let mut decls = BTreeMap::new();
    for (_, decl) in hir.types.iter() {
        decls.insert(decl.name, ContainerDecl::Type(decl.clone()));
    }
    for (_, decl) in hir.unions.iter() {
        decls.insert(decl.name, ContainerDecl::Union(decl.clone()));
    }
    decls
}

fn generic_param_infos(params: &[HirGenericParam]) -> Vec<GenericParamInfo> {
    params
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
        .collect()
}

fn visit_type(ctx: &mut TypeVisitCtx<'_>, name: SymId) -> Ty {
    if ctx.states.get(&name) == Some(&VisitState::Done) {
        return ctx
            .ids
            .get(&name)
            .copied()
            .map(Ty::Aggregate)
            .unwrap_or(Ty::Error);
    }
    if ctx.states.get(&name) == Some(&VisitState::Visiting) {
        if let Some(decl) = ctx.decls.get(&name) {
            let span = decl.span();
            ctx.diagnostics.error(
                DiagCode::CyclicDefinition,
                ctx.file,
                span.start,
                span.end,
                "cyclic aggregate value type",
            );
        }
        return Ty::Error;
    }
    ctx.states.insert(name, VisitState::Visiting);
    let Some(decl) = ctx.decls.get(&name).cloned() else {
        ctx.states.insert(name, VisitState::Done);
        return Ty::Error;
    };
    let generic = generic_bindings(decl.generic_params(), ctx.meta);
    let mut fields = Vec::with_capacity(decl.fields().len());
    let mut field_refinements = Vec::with_capacity(decl.fields().len());
    for field in decl.fields() {
        let ty = resolve_field_type(ctx, &field.ty, &generic);
        fields.push((field.name, ty));
        field_refinements.push(resolve_refinement(ctx, &field.ty, &generic));
    }
    let layout = if decl.is_union() {
        layout_union_fields(&fields, ctx.types, ctx.enums)
    } else {
        layout_fields(&fields, ctx.types, ctx.enums)
    };
    if let Some(id) = ctx.ids.get(&name).copied() {
        let slot = &mut ctx.types[id];
        slot.fields = fields;
        slot.field_refinements = field_refinements;
        slot.layout = layout;
    }
    ctx.states.insert(name, VisitState::Done);
    ctx.ids
        .get(&name)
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
                    allowed_methods: Vec::new(),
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

/// Recomputes every local type's fields once imported types are present in
/// `ids`. Field types that name an imported aggregate resolve through the
/// `ids` fallback in `resolve_named_type` instead of degrading to `Ty::Error`.
pub(crate) fn refresh_type_fields(inputs: &LayoutInputs<'_>, types: &mut Arena<TypeInfo>) {
    let decls = container_decls(inputs.hir);
    let mut states = BTreeMap::new();
    let mut diagnostics = DiagnosticBag::default();
    let mut ctx = TypeVisitCtx::new(inputs, &decls, types, &mut states, &mut diagnostics);
    for (_, decl) in inputs.hir.types.iter() {
        visit_type(&mut ctx, decl.name);
    }
    for (_, decl) in inputs.hir.unions.iter() {
        visit_type(&mut ctx, decl.name);
    }
}

fn resolve_field_type(
    ctx: &mut TypeVisitCtx<'_>,
    summary: &TypeRefSummary,
    generic: &BTreeMap<SymId, GenericBinding>,
) -> Ty {
    if let Some(elements) = &summary.tuple {
        let ty = Ty::Tuple(
            elements
                .iter()
                .map(|element| resolve_field_type(ctx, element, generic))
                .collect(),
        );
        return if summary.optional {
            Ty::Option(Box::new(ty))
        } else {
            ty
        };
    }
    let base = ctx
        .aliases
        .get(&ctx.interner.intern(summary.name.trim()))
        .cloned()
        .unwrap_or_else(|| resolve_named_type(ctx, &summary.name, generic));
    if !summary.type_args.is_empty()
        && let Ty::Aggregate(base_id) = base
    {
        let args = summary
            .type_args
            .iter()
            .map(|arg| resolve_generic_arg(ctx, arg, generic))
            .collect::<Vec<_>>();
        return Ty::GenericApp {
            base: base_id,
            args,
        };
    }
    let mut ty = if let Some(len) = &summary.array_len {
        let len = resolve_array_len(len, ctx.hir, generic, ctx.meta);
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
        return Ty::Error;
    }
    ty
}

/// Resolves the constant range bounds attached to a field's type reference,
/// either directly or through a refined type alias. Bounds that depend on
/// generic parameters stay unresolved and are skipped.
fn resolve_refinement(
    ctx: &TypeVisitCtx<'_>,
    summary: &TypeRefSummary,
    generic: &BTreeMap<SymId, GenericBinding>,
) -> Option<RefinementBounds> {
    let refinement = summary.refinement.as_ref().or_else(|| {
        ctx.alias_refinements
            .get(&ctx.interner.intern(summary.name.trim()))
    })?;
    let consts = generic
        .iter()
        .filter_map(|(name, binding)| match binding {
            GenericBinding::Const { index, .. } => Some((*name, *index)),
            GenericBinding::Type(_) => None,
        })
        .collect::<BTreeMap<_, _>>();
    let env = ConstEnv {
        meta: ctx.meta,
        consts: &consts,
        interner: ctx.interner,
        target: ctx.target,
    };
    let bound = |expr: Option<kor_hir::HirExprId>| {
        expr.and_then(|expr| match eval_const_expr(ctx.hir, expr, &env) {
            Ok(ConstVal::Int(value)) => Some(value),
            _ => None,
        })
    };
    let bounds = RefinementBounds {
        lo: bound(refinement.lo),
        hi: bound(refinement.hi),
        inclusive: refinement.inclusive,
    };
    (!bounds.is_empty()).then_some(bounds)
}

fn resolve_generic_arg(
    ctx: &mut TypeVisitCtx<'_>,
    arg: &HirGenericArg,
    generic: &BTreeMap<SymId, GenericBinding>,
) -> GenericArgVal {
    match arg {
        HirGenericArg::Int(value) => GenericArgVal::Const(ConstVal::Int(*value)),
        HirGenericArg::Bool(value) => GenericArgVal::Const(ConstVal::Bool(*value)),
        HirGenericArg::Type(inner) => {
            let symbol = ctx.interner.intern(inner.name.trim());
            if let Some(GenericBinding::Const { index, .. }) = generic.get(&symbol) {
                return GenericArgVal::Const(ConstVal::Param(*index));
            }
            if let Some(value) = ctx.meta.get(&symbol) {
                return GenericArgVal::Const(value.clone());
            }
            GenericArgVal::Ty(resolve_field_type(ctx, inner, generic))
        }
    }
}

fn resolve_named_type(
    ctx: &mut TypeVisitCtx<'_>,
    name: &str,
    generic: &BTreeMap<SymId, GenericBinding>,
) -> Ty {
    if let Some(primitive) = primitive_type(name) {
        return primitive;
    }
    let symbol = ctx.interner.intern(name.trim());
    if let Some(binding) = generic.get(&symbol) {
        return match binding {
            GenericBinding::Type(ty) => ty.clone(),
            GenericBinding::Const { .. } => Ty::Error,
        };
    }
    if ctx.decls.contains_key(&symbol) {
        visit_type(ctx, symbol);
        return ctx
            .ids
            .get(&symbol)
            .copied()
            .map(Ty::Aggregate)
            .unwrap_or(Ty::Error);
    }
    if let Some(imported) = ctx.ids.get(&symbol).copied() {
        return Ty::Aggregate(imported);
    }
    if let Some(enum_id) = ctx.enum_ids.get(&symbol).copied() {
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
                ConstVal::Bool(_) | ConstVal::Symbol(_) | ConstVal::Param(_) => None,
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

/// C-style untagged union layout: every field starts at offset 0, the size is
/// the largest field rounded up to the largest field alignment.
pub(crate) fn layout_union_fields(
    fields: &[(SymId, Ty)],
    types: &Arena<TypeInfo>,
    enums: &Arena<EnumInfo>,
) -> TypeLayout {
    let mut size = 0u32;
    let mut align = 1u32;
    for (_, ty) in fields {
        let (field_size, field_align) = ty_size_align(ty, types, enums);
        size = size.max(field_size);
        align = align.max(field_align);
    }
    TypeLayout {
        size: align_up(size, align),
        align,
        field_offsets: vec![0; fields.len()],
    }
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
        // 128-bit scalars are 16 B / 16 B aligned on every target we lower for;
        // wasm32 has no native 128-bit scalar, so this is a semantic layout
        // promise the backend must honour or reject (never truncate).
        Ty::I128 | Ty::U128 => (16, 16),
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
        Ty::Tuple(elements) => {
            let mut offset = 0u32;
            let mut max_align = 1u32;
            for element in elements {
                let (size, align) = inner(element);
                offset = align_up(offset, align);
                offset = offset.saturating_add(size);
                max_align = max_align.max(align);
            }
            (align_up(offset, max_align), max_align)
        }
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
        "i128" => Some(Ty::I128),
        "u128" => Some(Ty::U128),
        "isize" => Some(Ty::Isize),
        "usize" => Some(Ty::Usize),
        "f32" => Some(Ty::F32),
        "f64" => Some(Ty::F64),
        _ => None,
    }
}
