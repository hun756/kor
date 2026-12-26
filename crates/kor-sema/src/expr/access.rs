//! Place, field, index, subslice and assignment-target checking.

use std::collections::BTreeMap;

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::{Ty, substitute_fields};

impl Checker<'_> {
    pub(super) fn check_local_ref(
        &mut self,
        name: SymId,
        expr_id: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        self.check_released_hold_use(name, span);
        if let Some(ty) = self.meta_types.get(&name).cloned() {
            if let Some(value) = self.meta_values.get(&name).cloned() {
                self.meta_refs.insert(expr_id, value);
            }
            ty
        } else if let Some(index) = self.const_params.get(&name).copied() {
            self.const_param_refs.insert(expr_id, index);
            match self.current_generics.get(&name) {
                Some(crate::layout::GenericBinding::Const { ty, .. }) => ty.clone(),
                _ => Ty::Usize,
            }
        } else {
            match locals.get(&name) {
                Some(local) if matches!(local.state, OwnershipState::Moved(_)) => {
                    self.error(
                        DiagCode::ImplicitCopyOfMoveOnly,
                        span,
                        format!("`{}` was moved and cannot be used", self.resolve(name)),
                    );
                    Ty::Error
                }
                Some(local) => {
                    if self.defer_depth > 0
                        && (self.is_linear_ty(&local.ty) || self.is_move_only_ty(&local.ty))
                    {
                        self.defer_referenced.insert(name);
                    }
                    if let Some(crate::ownership::SliceProvenance::Local(owners)) =
                        &local.provenance
                    {
                        for owner in owners {
                            if matches!(
                                locals.get(owner).map(|local| local.state),
                                Some(OwnershipState::Moved(_))
                            ) {
                                self.error(
                                    DiagCode::EscapingLocalSlice,
                                    span,
                                    format!(
                                        "slice borrows `{}` after it was moved or consumed",
                                        self.resolve(*owner)
                                    ),
                                );
                                break;
                            }
                        }
                    }
                    local.ty.clone()
                }
                None => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("undefined symbol `{}`", self.resolve(name)),
                    );
                    Ty::Error
                }
            }
        }
    }

    pub(super) fn check_this(
        &mut self,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let this_symbol = self.interner.intern("this");
        match locals.get(&this_symbol) {
            Some(local) => local.ty.clone(),
            None => {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    "`this` is only available inside methods",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_move_expr(
        &mut self,
        inner: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let ty = self.check_expr(inner, None, locals);
        self.move_root(inner, span, locals);
        ty
    }

    pub(super) fn check_deref(
        &mut self,
        base: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let base_ty = self.check_expr(base, None, locals);
        match base_ty {
            Ty::Ptr { inner, many, .. } => {
                if many {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "`p.*` requires a single-element pointer `T*`; use `p[i]` for `T[*]`",
                    );
                    return Ty::Error;
                }
                if !self.is_trivial_ty(&inner) {
                    self.error(
                        DiagCode::CapabilityMismatch,
                        span,
                        "`p.*` requires a Trivial pointee type; use `readMove`/`writeInit`/`dropInPlace` for non-Trivial values",
                    );
                    return Ty::Error;
                }
                *inner
            }
            Ty::Option(inner) if matches!(inner.as_ref(), Ty::Ptr { .. }) => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "cannot dereference a nullable pointer without narrowing it first",
                );
                Ty::Error
            }
            Ty::Error => Ty::Error,
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "dereference requires a pointer",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_tuple_field(
        &mut self,
        base: HirExprId,
        index: u32,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let base_ty = self.check_expr(base, None, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        if let Ty::Tuple(elements) = base_ty {
            return match elements.get(index as usize) {
                Some(ty) => ty.clone(),
                None => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        format!("tuple has no element `{index}`"),
                    );
                    Ty::Error
                }
            };
        }
        self.error(
            DiagCode::TypeMismatch,
            span,
            "tuple field access requires a tuple value",
        );
        Ty::Error
    }

    pub(super) fn check_field_lens(
        &mut self,
        base: HirExprId,
        field: SymId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let base_ty = self.resolve_lens_base_ty(base, span, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        let Some(info) = self.type_info(&base_ty).cloned() else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "field lens requires an aggregate type",
            );
            return Ty::Error;
        };
        let external = matches!(&base_ty, Ty::Aggregate(id) if self.external_types.contains(id));
        match info
            .fields
            .iter()
            .find(|(field_name, _)| field_name == &field)
        {
            Some((_, ty)) => {
                if external && self.external_private_fields.contains(&(info.name, field)) {
                    self.error(
                        DiagCode::SymbolNotExported,
                        span,
                        format!(
                            "private field `{}` is not accessible outside its module",
                            self.resolve(field)
                        ),
                    );
                    return Ty::Error;
                }
                ty.clone()
            }
            None => {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!(
                        "unknown field `{}` on type `{}`",
                        self.resolve(field),
                        self.resolve(info.name)
                    ),
                );
                Ty::Error
            }
        }
    }

    fn resolve_lens_base_ty(
        &mut self,
        base: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(base_expr) = self.hir.exprs.get(base).cloned() else {
            return Ty::Error;
        };
        match base_expr.kind {
            HirExprKind::LocalRef(name) => {
                if let Some(type_id) = self.type_ids.get(&name).copied() {
                    Ty::Aggregate(type_id)
                } else if let Some(ty) = self.type_aliases.get(&name).cloned() {
                    ty
                } else if matches!(
                    self.resolve(name).as_str(),
                    "i8" | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "f16"
                        | "f32"
                        | "f64"
                        | "bool"
                        | "char"
                        | "str"
                        | "void"
                        | "never"
                ) {
                    self.error(
                        DiagCode::TypeMismatch,
                        base_expr.span,
                        format!(
                            "field lens requires an aggregate type, got `{}`",
                            self.resolve(name)
                        ),
                    );
                    Ty::Error
                } else if locals.contains_key(&name) {
                    self.error(
                        DiagCode::TypeMismatch,
                        base_expr.span,
                        format!(
                            "field lens base `{}` must be a type name, not a value",
                            self.resolve(name)
                        ),
                    );
                    Ty::Error
                } else {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        base_expr.span,
                        format!("unknown type `{}` in field lens", self.resolve(name)),
                    );
                    Ty::Error
                }
            }
            HirExprKind::FieldLens {
                base: inner_base,
                field: inner_field,
            } => self.check_field_lens(inner_base, inner_field, base_expr.span, locals),
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "field lens base must be a type name or another lens",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_field_access(
        &mut self,
        base: HirExprId,
        field: SymId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if let Some(base_expr) = self.hir.exprs.get(base)
            && let HirExprKind::LocalRef(name) = base_expr.kind
            && let Some(meta_kind) = self.meta_for_bindings.get(&name).copied()
        {
            let field_name = self.resolve(field);
            return match (meta_kind, field_name.as_str()) {
                (crate::MetaForKind::Field | crate::MetaForKind::Variant, "name") => Ty::Slice {
                    elem: Box::new(Ty::U8),
                    mutable: false,
                },
                (crate::MetaForKind::Field | crate::MetaForKind::Variant, "index") => Ty::I32,
                (crate::MetaForKind::Field, "isExport") => Ty::Bool,
                _ => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("unknown meta reflection field `{field_name}`"),
                    );
                    Ty::Error
                }
            };
        }
        if let Some(base_expr) = self.hir.exprs.get(base)
            && let HirExprKind::LocalRef(name) = base_expr.kind
            && let Some(enum_id) = self.enum_ids.get(&name).copied()
        {
            let has_variant = self
                .enums
                .get(enum_id)
                .is_some_and(|info| info.variants.iter().any(|variant| variant.name == field));
            if has_variant {
                return Ty::Enum(enum_id);
            }
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("unknown variant `{}`", self.resolve(field)),
            );
            return Ty::Error;
        }
        let base_ty = self.check_expr(base, None, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        if let Ty::Enum(enum_id) = &base_ty {
            let common_ty = self
                .enums
                .get(*enum_id)
                .and_then(|info| info.common_field(field).map(|(_, ty)| ty.clone()));
            return match common_ty {
                Some(ty) => ty,
                None => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("unknown enum common field `{}`", self.resolve(field)),
                    );
                    Ty::Error
                }
            };
        }
        if let Ty::TypeParam { .. } = &base_ty {
            self.error(
                DiagCode::UnsatisfiedGenericBound,
                span,
                "field access requires a concrete type or an interface bound",
            );
            return Ty::Error;
        }
        if matches!(base_ty, Ty::Ptr { .. })
            || matches!(&base_ty, Ty::Option(inner) if matches!(inner.as_ref(), Ty::Ptr { .. }))
        {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "implicit field access on a raw pointer is forbidden; dereference with `p.*.field`",
            );
            return Ty::Error;
        }
        if let Ty::GenericApp { base, args } = &base_ty {
            let Some(info) = self.types.get(*base).cloned() else {
                return Ty::Error;
            };
            let fields = substitute_fields(&info.fields, args);
            match fields.iter().find(|(field_name, _)| field_name == &field) {
                Some((_, ty)) => return ty.clone(),
                None => {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        span,
                        format!("unknown field `{}`", self.resolve(field)),
                    );
                    return Ty::Error;
                }
            }
        }
        if matches!(base_ty, Ty::Array { .. } | Ty::Slice { .. }) && self.resolve(field) == "len" {
            return Ty::Usize;
        }
        if self.resolve(field) == "ptr"
            && let Ty::Slice { elem, mutable } = &base_ty
        {
            if !self.in_raw_context {
                self.error(
                    DiagCode::RawOperationRequiresRawContext,
                    span,
                    "slice `.ptr` is only available inside a raw context",
                );
                return Ty::Error;
            }
            return Ty::Ptr {
                inner: elem.clone(),
                mutable: *mutable,
                many: false,
            };
        }
        if self.resolve(field) == "value" {
            match &base_ty {
                Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
                    return (**backing).clone();
                }
                _ => {}
            }
        }
        if let Some(mut path) = self.place_path(base) {
            path.segments
                .push(crate::ownership::PlaceSegment::Field(field));
            if self.this_projection_violation(&path) {
                self.error(
                    DiagCode::FieldProjectionViolation,
                    span,
                    "field is outside the declared inout(...) projection",
                );
            }
        }
        let Some(info) = self.type_info(&base_ty).cloned() else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "field access requires an aggregate value",
            );
            return Ty::Error;
        };
        let external = matches!(&base_ty, Ty::Aggregate(id) if self.external_types.contains(id));
        match info
            .fields
            .iter()
            .find(|(field_name, _)| field_name == &field)
        {
            Some((_, ty)) => {
                if external && self.external_private_fields.contains(&(info.name, field)) {
                    self.error(
                        DiagCode::SymbolNotExported,
                        span,
                        format!(
                            "private field `{}` is not accessible outside its module",
                            self.resolve(field)
                        ),
                    );
                    return Ty::Error;
                }
                ty.clone()
            }
            None => {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!("unknown field `{}`", self.resolve(field)),
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_index(
        &mut self,
        base: HirExprId,
        index: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let base_ty = self.check_expr(base, None, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        let index_ty = self.check_expr(index, Some(Ty::Usize), locals);
        self.require_type(index_ty, Ty::Usize, index);
        match base_ty {
            Ty::Ptr { inner, many, .. } => {
                if !many {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "indexing requires a multi-element pointer `T[*]`; `T*` is a single-element pointer",
                    );
                    return Ty::Error;
                }
                if !self.in_raw_context {
                    self.error(
                        DiagCode::RawOperationRequiresRawContext,
                        span,
                        "pointer indexing is only available inside a raw context",
                    );
                    return Ty::Error;
                }
                if !self.is_trivial_ty(&inner) {
                    self.error(
                        DiagCode::CapabilityMismatch,
                        span,
                        "pointer indexing requires a Trivial element type; use `readMove`/`writeInit`/`dropInPlace` for non-Trivial values",
                    );
                    return Ty::Error;
                }
                *inner
            }
            Ty::Option(inner) if matches!(inner.as_ref(), Ty::Ptr { .. }) => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "cannot index a nullable pointer without narrowing it first",
                );
                Ty::Error
            }
            Ty::Array { elem, len } => {
                if let (Some(constant), crate::ty::ArrayLen::Concrete(concrete)) =
                    (self.const_index(index), len)
                    && (constant < 0
                        || u64::try_from(constant).map_or(true, |index| index >= concrete))
                {
                    self.error(
                        DiagCode::ArrayIndexOutOfBounds,
                        span,
                        "constant array index is out of bounds",
                    );
                }
                *elem
            }
            Ty::Slice { elem, .. } => *elem,
            _ => {
                self.error(
                    DiagCode::NotIndexable,
                    span,
                    "cannot index a value that is not an array or slice",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_subslice(
        &mut self,
        base: HirExprId,
        start: Option<HirExprId>,
        end: Option<HirExprId>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let base_ty = self.check_expr(base, None, locals);
        if base_ty == Ty::Error {
            return Ty::Error;
        }
        let elem = match base_ty {
            Ty::Array { elem, .. } | Ty::Slice { elem, .. } => *elem,
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "cannot take a subslice of a value that is not an array or slice",
                );
                return Ty::Error;
            }
        };
        if let Some(start) = start {
            let start_ty = self.check_expr(start, Some(Ty::Usize), locals);
            self.require_type(start_ty, Ty::Usize, start);
        }
        if let Some(end) = end {
            let end_ty = self.check_expr(end, Some(Ty::Usize), locals);
            self.require_type(end_ty, Ty::Usize, end);
        }
        Ty::Slice {
            elem: Box::new(elem),
            mutable: false,
        }
    }

    pub(super) fn check_assignment_target(
        &mut self,
        lhs: HirExprId,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let span = self
            .hir
            .exprs
            .get(lhs)
            .map(|expr| expr.span)
            .unwrap_or(TextSpan::new(0, 0));
        let Some(path) = self.place_path(lhs) else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "assignment target must be a place",
            );
            return Ty::Error;
        };
        if self.this_projection_violation(&path) {
            self.error(
                DiagCode::FieldProjectionViolation,
                span,
                "assignment target is outside the declared inout(...) projection",
            );
        }
        let Some(local) = locals.get(&path.root) else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("undefined symbol `{}`", self.resolve(path.root)),
            );
            return Ty::Error;
        };
        if !local.mutable {
            self.error(
                DiagCode::AssignToImmutable,
                span,
                "cannot assign to an immutable binding or input parameter",
            );
        }
        if self.path_is_read_only(&path, locals) {
            self.error(
                DiagCode::AssignToImmutable,
                span,
                "cannot write through a read-only slice or to `.len`",
            );
        }
        self.path_type(&path, locals).unwrap_or(Ty::Error)
    }

    fn path_is_read_only(
        &self,
        path: &crate::ownership::PlacePath,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> bool {
        use crate::ownership::PlaceSegment;
        let Some(local) = locals.get(&path.root) else {
            return false;
        };
        let mut ty = local.ty.clone();
        for segment in &path.segments {
            match segment {
                PlaceSegment::Field(field) => {
                    if matches!(ty, Ty::Array { .. } | Ty::Slice { .. })
                        && self.resolve(*field) == "len"
                    {
                        return true;
                    }
                    let Some(info) = self.type_info(&ty) else {
                        return false;
                    };
                    let Some((_, next)) = info.fields.iter().find(|(name, _)| name == field) else {
                        return false;
                    };
                    ty = next.clone();
                }
                PlaceSegment::ConstIndex(_) | PlaceSegment::DynIndex => match ty {
                    Ty::Slice {
                        elem,
                        mutable: false,
                    } => {
                        let _ = elem;
                        return true;
                    }
                    Ty::Array { elem, .. } | Ty::Slice { elem, .. } => ty = *elem,
                    _ => return false,
                },
            }
        }
        false
    }
}
