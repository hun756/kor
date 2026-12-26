//! Ownership states, place paths, and linear branch merging.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirExprId, HirExprKind, ReceiverMode, TypeDeclKind};

use crate::Checker;
use crate::layout::{TypeId, TypeInfo};
use crate::ty::Ty;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnershipState {
    Live,
    Moved(TextSpan),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SliceProvenance {
    Static,
    Param,
    Local(BTreeSet<SymId>),
}

#[derive(Debug, Clone)]
pub(crate) struct LocalInfo {
    pub(crate) ty: Ty,
    pub(crate) mutable: bool,
    pub(crate) state: OwnershipState,
    pub(crate) provenance: Option<SliceProvenance>,
    /// Direct fields that were explicitly moved out of this place. Re-assigning
    /// one of them refills the hole instead of leaking a still-live value.
    pub(crate) moved_fields: BTreeSet<SymId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceSegment {
    Field(SymId),
    ConstIndex(u64),
    DynIndex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlacePath {
    pub(crate) root: SymId,
    pub(crate) segments: Vec<PlaceSegment>,
}

impl Checker<'_> {
    pub(crate) fn expr_provenance(&self, expr: HirExprId) -> Option<SliceProvenance> {
        self.expr_provenance
            .get(expr.into_usize())
            .cloned()
            .flatten()
    }

    pub(crate) fn derive_provenance(
        &self,
        expr: HirExprId,
        ty: &Ty,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Option<SliceProvenance> {
        let node = self.hir.exprs.get(expr)?;
        match &node.kind {
            HirExprKind::StringLit { .. } => Some(SliceProvenance::Static),
            HirExprKind::This => Some(SliceProvenance::Param),
            HirExprKind::LocalRef(name) => {
                if let Some(provenance) =
                    locals.get(name).and_then(|local| local.provenance.clone())
                {
                    return Some(provenance);
                }
                match ty {
                    Ty::Slice { .. } | Ty::Array { .. } => {
                        Some(SliceProvenance::Local(BTreeSet::from([*name])))
                    }
                    _ => None,
                }
            }
            HirExprKind::Move(inner)
            | HirExprKind::Inout(inner)
            | HirExprKind::Deref(inner)
            | HirExprKind::TypeInst { base: inner, .. } => self.expr_provenance(*inner),
            HirExprKind::FieldAccess { base, .. } => {
                if matches!(ty, Ty::Slice { .. }) {
                    self.expr_provenance(*base)
                } else {
                    None
                }
            }
            HirExprKind::Index { base, .. } => {
                if matches!(ty, Ty::Slice { .. }) {
                    self.expr_provenance(*base)
                } else {
                    None
                }
            }
            HirExprKind::SubSlice { base, .. } => self.expr_provenance(*base),
            HirExprKind::StructLit { fields, .. } => {
                let mut owners = BTreeSet::new();
                let mut saw_local = false;
                for (_, field) in fields {
                    if let Some(SliceProvenance::Local(set)) = self.expr_provenance(*field) {
                        owners.extend(set);
                        saw_local = true;
                    }
                }
                saw_local.then_some(SliceProvenance::Local(owners))
            }
            HirExprKind::ArrayLit(elems) => {
                let mut owners = BTreeSet::new();
                let mut saw_local = false;
                for elem in elems {
                    if let Some(SliceProvenance::Local(set)) = self.expr_provenance(*elem) {
                        owners.extend(set);
                        saw_local = true;
                    }
                }
                saw_local.then_some(SliceProvenance::Local(owners))
            }
            HirExprKind::MethodCall { receiver, .. } => {
                if !matches!(ty, Ty::Slice { .. }) {
                    return None;
                }
                let path = self.place_path(*receiver)?;
                let this_symbol = self.interner.intern("this");
                if path.root == this_symbol {
                    Some(SliceProvenance::Param)
                } else {
                    Some(SliceProvenance::Local(BTreeSet::from([path.root])))
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if !matches!(ty, Ty::Slice { .. }) {
                    return None;
                }
                if self.resolve(*callee) != "ptrSlice" {
                    return None;
                }
                let pointer = args.first()?;
                let path = self.place_path(*pointer)?;
                let this_symbol = self.interner.intern("this");
                if path.root == this_symbol {
                    Some(SliceProvenance::Param)
                } else {
                    Some(SliceProvenance::Local(BTreeSet::from([path.root])))
                }
            }
            _ => None,
        }
    }

    pub(crate) fn move_root(
        &mut self,
        expr: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        if let Some(path) = self.place_path(expr)
            && let Some(local) = locals.get_mut(&path.root)
        {
            if self.defer_consumed.contains(&path.root)
                || self.errdefer_consumed.contains(&path.root)
                || self.defer_used.contains(&path.root)
            {
                self.error(
                    DiagCode::UseAfterMove,
                    span,
                    format!(
                        "linear value `{}` is already referenced by a live defer/errdefer",
                        self.resolve(path.root)
                    ),
                );
                local.state = OwnershipState::Moved(span);
                return;
            }
            if let Some(PlaceSegment::Field(field)) = path.segments.first() {
                local.moved_fields.insert(*field);
            }
            local.state = OwnershipState::Moved(span);
        }
    }

    pub(crate) fn place_path(&self, expr: HirExprId) -> Option<PlacePath> {
        let expr = self.hir.exprs.get(expr)?;
        match &expr.kind {
            HirExprKind::LocalRef(name) => Some(PlacePath {
                root: *name,
                segments: Vec::new(),
            }),
            HirExprKind::This => Some(PlacePath {
                root: self.interner.intern("this"),
                segments: Vec::new(),
            }),
            HirExprKind::FieldAccess { base, field } => {
                let mut path = self.place_path(*base)?;
                path.segments.push(PlaceSegment::Field(*field));
                Some(path)
            }
            HirExprKind::Index { base, index } => {
                let mut path = self.place_path(*base)?;
                path.segments.push(self.index_segment(*index));
                Some(path)
            }
            HirExprKind::Move(inner) | HirExprKind::Inout(inner) | HirExprKind::Deref(inner) => {
                self.place_path(*inner)
            }
            _ => None,
        }
    }

    pub(crate) fn index_segment(&self, index: HirExprId) -> PlaceSegment {
        match self.hir.exprs.get(index).map(|expr| &expr.kind) {
            Some(HirExprKind::IntLit(value)) if *value >= 0 => {
                PlaceSegment::ConstIndex(u64::try_from(*value).unwrap_or(u64::MAX))
            }
            _ => PlaceSegment::DynIndex,
        }
    }

    pub(crate) fn path_type(
        &self,
        path: &PlacePath,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let mut ty = locals.get(&path.root)?.ty.clone();
        for segment in &path.segments {
            match segment {
                PlaceSegment::Field(field) => {
                    if let Ty::Enum(enum_id) = &ty {
                        let info = self.enums.get(*enum_id)?;
                        ty = info
                            .common_fields
                            .iter()
                            .find(|(name, _)| name == field)
                            .map(|(_, ty)| ty.clone())?;
                        continue;
                    }
                    let info = self.type_info(&ty)?;
                    ty = info
                        .fields
                        .iter()
                        .find(|(name, _)| name == field)
                        .map(|(_, ty)| ty.clone())?;
                }
                PlaceSegment::ConstIndex(index) => match ty {
                    Ty::Array { elem, .. } | Ty::Slice { elem, .. } => ty = *elem,
                    Ty::Tuple(elements) => {
                        let element = usize::try_from(*index).ok()?;
                        ty = elements.get(element)?.clone();
                    }
                    _ => return None,
                },
                PlaceSegment::DynIndex => match ty {
                    Ty::Array { elem, .. } | Ty::Slice { elem, .. } => ty = *elem,
                    _ => return None,
                },
            }
        }
        Some(ty)
    }

    pub(crate) fn paths_overlap(left: &PlacePath, right: &PlacePath) -> bool {
        if left.root != right.root {
            return false;
        }
        let common = left.segments.len().min(right.segments.len());
        for index in 0..common {
            match (&left.segments[index], &right.segments[index]) {
                (PlaceSegment::Field(a), PlaceSegment::Field(b)) if a != b => return false,
                (PlaceSegment::ConstIndex(a), PlaceSegment::ConstIndex(b)) if a != b => {
                    return false;
                }
                _ => {}
            }
        }
        true
    }

    pub(crate) fn this_projection_violation(&self, path: &PlacePath) -> bool {
        let Some(ReceiverMode::InoutFields(allowed)) = &self.current_receiver else {
            return false;
        };
        let this_symbol = self.interner.intern("this");
        if path.root != this_symbol {
            return false;
        }
        match path.segments.first() {
            None => true,
            Some(PlaceSegment::Field(field)) => !allowed.contains(field),
            Some(PlaceSegment::ConstIndex(_) | PlaceSegment::DynIndex) => true,
        }
    }

    pub(crate) fn merge_linear_branches(
        &mut self,
        parent: &mut BTreeMap<SymId, LocalInfo>,
        then_locals: &BTreeMap<SymId, LocalInfo>,
        else_locals: &BTreeMap<SymId, LocalInfo>,
        span: TextSpan,
    ) {
        for (name, local) in parent.iter_mut() {
            // A field only counts as moved once every branch moved it; a
            // conditional move leaves the other path holding a live value.
            if let (Some(then), Some(alt)) = (then_locals.get(name), else_locals.get(name)) {
                local.moved_fields = then
                    .moved_fields
                    .iter()
                    .filter(|field| alt.moved_fields.contains(field))
                    .copied()
                    .collect();
            }
            if !self.is_linear_ty(&local.ty) {
                continue;
            }
            let then_state = then_locals.get(name).map(|local| local.state);
            let else_state = else_locals.get(name).map(|local| local.state);
            match (then_state, else_state) {
                (Some(OwnershipState::Moved(_)), Some(OwnershipState::Moved(_))) => {
                    local.state = OwnershipState::Moved(span);
                }
                (Some(OwnershipState::Moved(_)), Some(OwnershipState::Live))
                | (Some(OwnershipState::Live), Some(OwnershipState::Moved(_))) => {
                    self.error(
                        DiagCode::AsymmetricLinearBranch,
                        span,
                        format!(
                            "linear value `{}` is consumed in only one branch",
                            self.resolve(*name)
                        ),
                    );
                    local.state = OwnershipState::Moved(span);
                }
                _ => {}
            }
        }
    }

    /// Reports or refills `base.field = rhs` where the field holds a linear
    /// value.
    ///
    /// Overwriting a live linear field strands the value it still owns, so the
    /// assignment is only sound once that field has been explicitly moved out
    /// on the current path — the `(move this.buckets).free(); this.buckets =
    /// move next` refill. A refill clears the field back to live.
    pub(crate) fn check_linear_field_overwrite(
        &mut self,
        target: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        let Some(path) = self.place_path(target) else {
            return;
        };
        if path.segments.len() != 1 {
            return;
        }
        let Some(PlaceSegment::Field(field)) = path.segments.first().copied() else {
            return;
        };
        let Some(field_ty) = self.path_type(&path, locals) else {
            return;
        };
        if !self.is_linear_ty(&field_ty) {
            return;
        }
        let root = path.root;
        let Some(local) = locals.get_mut(&root) else {
            return;
        };
        if local.moved_fields.remove(&field) {
            return;
        }
        let name = format!("{}.{}", self.resolve(root), self.resolve(field));
        self.error(
            DiagCode::UnconsumedLinearResource,
            span,
            format!("linear field `{name}` is overwritten while still live"),
        );
    }

    pub(crate) fn type_info(&self, ty: &Ty) -> Option<&TypeInfo> {
        match ty {
            Ty::Aggregate(id) => self.types.get(*id),
            _ => None,
        }
    }

    pub(crate) fn is_move_only_ty(&self, ty: &Ty) -> bool {
        let mut visited_types = BTreeSet::new();
        let mut visited_enums = BTreeSet::new();
        self.type_flag(ty, false, &mut visited_types, &mut visited_enums)
    }

    pub(crate) fn is_linear_ty(&self, ty: &Ty) -> bool {
        let mut visited_types = BTreeSet::new();
        let mut visited_enums = BTreeSet::new();
        self.type_flag(ty, true, &mut visited_types, &mut visited_enums)
    }

    /// True for a plain value struct (`struct` / `distinct`) usable as a
    /// destination-passing operator output.
    pub(crate) fn is_dps_value_type(&self, ty: &Ty) -> bool {
        let id = match ty {
            Ty::Aggregate(id) | Ty::GenericApp { base: id, .. } => *id,
            _ => return false,
        };
        self.types
            .get(id)
            .is_some_and(|info| matches!(info.kind, TypeDeclKind::Struct | TypeDeclKind::Distinct))
    }

    /// Structural `Trivial` guard used by raw pointer dereference/indexing:
    /// values without ownership or drop obligations (primitives, pointers,
    /// structs/arrays of Trivial fields).
    pub(crate) fn is_trivial_ty(&self, ty: &Ty) -> bool {
        !self.is_move_only_ty(ty)
    }

    fn type_flag(
        &self,
        ty: &Ty,
        linear: bool,
        visited: &mut BTreeSet<TypeId>,
        visited_enums: &mut BTreeSet<crate::ty::EnumId>,
    ) -> bool {
        match ty {
            Ty::Array { elem, .. } | Ty::Slice { elem, .. } => {
                return self.type_flag(elem, linear, visited, visited_enums);
            }
            Ty::Option(inner) => return self.type_flag(inner, linear, visited, visited_enums),
            Ty::Tuple(elements) => {
                return elements
                    .iter()
                    .any(|element| self.type_flag(element, linear, visited, visited_enums));
            }
            Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
                return self.type_flag(backing, linear, visited, visited_enums);
            }
            Ty::Enum(id) => {
                if !visited_enums.insert(*id) {
                    return false;
                }
                let Some(info) = self.enums.get(*id) else {
                    return false;
                };
                return info.common_fields.iter().any(|(_, field)| {
                    field != ty && self.type_flag(field, linear, visited, visited_enums)
                }) || info.variants.iter().any(|variant| {
                    variant.fields.iter().any(|field| {
                        field != ty && self.type_flag(field, linear, visited, visited_enums)
                    })
                });
            }
            _ => {}
        }
        let Ty::Aggregate(id) = ty else {
            if let Ty::GenericApp { base, args } = ty {
                if !visited.insert(*base) {
                    return false;
                }
                let Some(info) = self.types.get(*base) else {
                    return false;
                };
                if linear && info.kind == TypeDeclKind::LinearClass {
                    return true;
                }
                if !linear
                    && info.kind != TypeDeclKind::Struct
                    && info.kind != TypeDeclKind::Distinct
                {
                    return true;
                }
                let fields = crate::ty::substitute_fields(&info.fields, args);
                return fields
                    .iter()
                    .any(|(_, field)| self.type_flag(field, linear, visited, visited_enums));
            }
            return false;
        };
        if !visited.insert(*id) {
            return false;
        }
        let Some(info) = self.types.get(*id) else {
            return false;
        };
        if linear && info.kind == TypeDeclKind::LinearClass {
            return true;
        }
        if !linear && info.kind != TypeDeclKind::Struct && info.kind != TypeDeclKind::Distinct {
            return true;
        }
        info.fields
            .iter()
            .any(|(_, field)| self.type_flag(field, linear, visited, visited_enums))
    }
}
