//! Dimensional `unit` and affine `unit` operator checking.

use std::collections::BTreeMap;

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{BinaryOp, HirExprId};

use crate::Checker;
use crate::ownership::LocalInfo;
use crate::ty::Ty;

/// The operand types of a dimensional binary, decomposed into unit parts.
struct UnitOperands {
    lhs_ty: Ty,
    rhs_ty: Ty,
    lhs_parts: Option<UnitParts>,
    rhs_parts: Option<UnitParts>,
    span: TextSpan,
}

enum UnitParts {
    Unit(UnitDim),
    Affine(AffineDim),
    Scalar(Ty),
}

struct UnitDim {
    backing: Ty,
    dims: BTreeMap<String, i8>,
}

struct AffineDim {
    name: String,
    delta: BTreeMap<String, i8>,
    backing: Ty,
}

fn unit_parts(ty: &Ty) -> Option<UnitParts> {
    match ty {
        Ty::F32 | Ty::F64 => Some(UnitParts::Scalar(ty.clone())),
        Ty::Unit { backing, dims } => Some(UnitParts::Unit(UnitDim {
            backing: (**backing).clone(),
            dims: dims.clone(),
        })),
        Ty::AffineUnit {
            name,
            delta,
            backing,
        } => Some(UnitParts::Affine(AffineDim {
            name: name.clone(),
            delta: delta.clone(),
            backing: (**backing).clone(),
        })),
        _ => None,
    }
}

impl Checker<'_> {
    /// Checks a binary whose operands are dimensional units. Returns `None`
    /// when neither operand is a unit, leaving the operator to the plain
    /// numeric path.
    pub(super) fn check_unit_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let lhs_ty = self.check_expr(lhs, None, locals);
        let rhs_ty = if matches!(lhs_ty, Ty::Unit { .. } | Ty::AffineUnit { .. }) {
            self.check_expr(rhs, None, locals)
        } else {
            let rhs_ty = self.check_expr(rhs, None, locals);
            if !matches!(rhs_ty, Ty::Unit { .. } | Ty::AffineUnit { .. }) {
                return None;
            }
            rhs_ty
        };
        let operands = UnitOperands {
            lhs_parts: unit_parts(&lhs_ty),
            rhs_parts: unit_parts(&rhs_ty),
            lhs_ty,
            rhs_ty,
            span,
        };
        match op {
            BinaryOp::Add => Some(self.unit_add(&operands)),
            BinaryOp::Sub => Some(self.unit_sub(&operands)),
            BinaryOp::Mul => Some(self.unit_mul(&operands)),
            BinaryOp::Div => Some(self.unit_div(&operands)),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => Some(self.unit_compare(&operands)),
            _ => None,
        }
    }

    fn unit_add(&mut self, operands: &UnitOperands) -> Ty {
        match (&operands.lhs_parts, &operands.rhs_parts) {
            (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                if l.backing == r.backing && l.dims == r.dims =>
            {
                operands.lhs_ty.clone()
            }
            (Some(UnitParts::Affine(l)), Some(UnitParts::Unit(r)))
                if l.backing == r.backing && l.delta == r.dims =>
            {
                operands.lhs_ty.clone()
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Affine(r)))
                if l.backing == r.backing && l.dims == r.delta =>
            {
                operands.rhs_ty.clone()
            }
            (Some(UnitParts::Affine(_)), Some(UnitParts::Affine(_))) => {
                self.error(
                    DiagCode::InvalidAffineUnitOp,
                    operands.span,
                    "cannot add two affine points",
                );
                Ty::Error
            }
            _ => {
                self.error(
                    DiagCode::IncompatibleUnitDimensions,
                    operands.span,
                    "incompatible unit dimensions for addition",
                );
                Ty::Error
            }
        }
    }

    fn unit_sub(&mut self, operands: &UnitOperands) -> Ty {
        match (&operands.lhs_parts, &operands.rhs_parts) {
            (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                if l.backing == r.backing && l.dims == r.dims =>
            {
                operands.lhs_ty.clone()
            }
            (Some(UnitParts::Affine(l)), Some(UnitParts::Affine(r)))
                if l.backing == r.backing && l.name == r.name && l.delta == r.delta =>
            {
                Ty::Unit {
                    backing: Box::new(l.backing.clone()),
                    dims: l.delta.clone(),
                }
            }
            (Some(UnitParts::Affine(l)), Some(UnitParts::Unit(r)))
                if l.backing == r.backing && l.delta == r.dims =>
            {
                operands.lhs_ty.clone()
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Affine(r)))
                if l.backing == r.backing && l.dims == r.delta =>
            {
                operands.rhs_ty.clone()
            }
            _ => {
                self.error(
                    DiagCode::IncompatibleUnitDimensions,
                    operands.span,
                    "incompatible unit dimensions for subtraction",
                );
                Ty::Error
            }
        }
    }

    fn unit_mul(&mut self, operands: &UnitOperands) -> Ty {
        match (&operands.lhs_parts, &operands.rhs_parts) {
            (Some(UnitParts::Affine(_)), _) | (_, Some(UnitParts::Affine(_))) => {
                self.error(
                    DiagCode::InvalidAffineUnitOp,
                    operands.span,
                    "affine units cannot be multiplied",
                );
                Ty::Error
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r))) if l.backing == r.backing => {
                let dims = crate::ty::combine_dims(&l.dims, &r.dims, 1);
                if dims.is_empty() {
                    l.backing.clone()
                } else {
                    Ty::Unit {
                        backing: Box::new(l.backing.clone()),
                        dims,
                    }
                }
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Scalar(r))) if l.backing == *r => {
                operands.lhs_ty.clone()
            }
            (Some(UnitParts::Scalar(l)), Some(UnitParts::Unit(r))) if *l == r.backing => {
                operands.rhs_ty.clone()
            }
            _ => {
                self.error(
                    DiagCode::IncompatibleUnitDimensions,
                    operands.span,
                    "incompatible unit dimensions for multiplication",
                );
                Ty::Error
            }
        }
    }

    fn unit_div(&mut self, operands: &UnitOperands) -> Ty {
        match (&operands.lhs_parts, &operands.rhs_parts) {
            (Some(UnitParts::Affine(_)), _) | (_, Some(UnitParts::Affine(_))) => {
                self.error(
                    DiagCode::InvalidAffineUnitOp,
                    operands.span,
                    "affine units cannot be divided",
                );
                Ty::Error
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r))) if l.backing == r.backing => {
                let dims = crate::ty::combine_dims(&l.dims, &r.dims, -1);
                if dims.is_empty() {
                    l.backing.clone()
                } else {
                    Ty::Unit {
                        backing: Box::new(l.backing.clone()),
                        dims,
                    }
                }
            }
            (Some(UnitParts::Unit(l)), Some(UnitParts::Scalar(r))) if l.backing == *r => {
                operands.lhs_ty.clone()
            }
            _ => {
                self.error(
                    DiagCode::IncompatibleUnitDimensions,
                    operands.span,
                    "incompatible unit dimensions for division",
                );
                Ty::Error
            }
        }
    }

    fn unit_compare(&mut self, operands: &UnitOperands) -> Ty {
        match (&operands.lhs_parts, &operands.rhs_parts) {
            (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                if l.backing == r.backing && l.dims == r.dims =>
            {
                Ty::Bool
            }
            (Some(UnitParts::Affine(l)), Some(UnitParts::Affine(r)))
                if l.backing == r.backing && l.name == r.name =>
            {
                Ty::Bool
            }
            _ => {
                self.error(
                    DiagCode::IncompatibleUnitDimensions,
                    operands.span,
                    "incompatible unit dimensions for comparison",
                );
                Ty::Error
            }
        }
    }
}
