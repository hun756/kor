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

#[derive(Debug, Clone)]
pub(crate) struct LocalInfo {
    pub(crate) ty: Ty,
    pub(crate) mutable: bool,
    pub(crate) state: OwnershipState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlacePath {
    pub(crate) root: SymId,
    pub(crate) fields: Vec<SymId>,
}

impl Checker<'_> {
    pub(crate) fn move_root(
        &mut self,
        expr: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        if let Some(path) = self.place_path(expr)
            && let Some(local) = locals.get_mut(&path.root)
        {
            local.state = OwnershipState::Moved(span);
        }
    }

    pub(crate) fn place_path(&self, expr: HirExprId) -> Option<PlacePath> {
        let expr = self.hir.exprs.get(expr)?;
        match &expr.kind {
            HirExprKind::LocalRef(name) => Some(PlacePath {
                root: *name,
                fields: Vec::new(),
            }),
            HirExprKind::This => Some(PlacePath {
                root: self.interner.intern("this"),
                fields: Vec::new(),
            }),
            HirExprKind::FieldAccess { base, field } => {
                let mut path = self.place_path(*base)?;
                path.fields.push(*field);
                Some(path)
            }
            HirExprKind::Move(inner) | HirExprKind::Inout(inner) | HirExprKind::Deref(inner) => {
                self.place_path(*inner)
            }
            _ => None,
        }
    }

    pub(crate) fn path_type(
        &self,
        path: &PlacePath,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let mut ty = locals.get(&path.root)?.ty.clone();
        for field in &path.fields {
            let info = self.type_info(&ty)?;
            ty = info
                .fields
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ty)| ty.clone())?;
        }
        Some(ty)
    }

    pub(crate) fn paths_overlap(left: &PlacePath, right: &PlacePath) -> bool {
        if left.root != right.root {
            return false;
        }
        let common = left.fields.len().min(right.fields.len());
        left.fields[..common] == right.fields[..common]
    }

    pub(crate) fn this_projection_violation(&self, path: &PlacePath) -> bool {
        let Some(ReceiverMode::InoutFields(allowed)) = &self.current_receiver else {
            return false;
        };
        let this_symbol = self.interner.intern("this");
        if path.root != this_symbol {
            return false;
        }
        match path.fields.first() {
            None => true,
            Some(field) => !allowed.contains(field),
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

    pub(crate) fn type_info(&self, ty: &Ty) -> Option<&TypeInfo> {
        match ty {
            Ty::Aggregate(id) => self.types.get(*id),
            _ => None,
        }
    }

    pub(crate) fn is_move_only_ty(&self, ty: &Ty) -> bool {
        let mut visited = BTreeSet::new();
        self.type_flag(ty, false, &mut visited)
    }

    pub(crate) fn is_linear_ty(&self, ty: &Ty) -> bool {
        let mut visited = BTreeSet::new();
        self.type_flag(ty, true, &mut visited)
    }

    fn type_flag(&self, ty: &Ty, linear: bool, visited: &mut BTreeSet<TypeId>) -> bool {
        let Ty::Aggregate(id) = ty else {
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
        if !linear && info.kind != TypeDeclKind::Struct {
            return true;
        }
        info.fields
            .iter()
            .any(|(_, field)| self.type_flag(field, linear, visited))
    }
}
