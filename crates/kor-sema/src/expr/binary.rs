//! Unary, binary, assignment and operator-family checking.

use std::collections::BTreeMap;

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, UnaryOp};

use crate::Checker;
use crate::ownership::LocalInfo;
use crate::ty::Ty;

impl Checker<'_> {
    pub(super) fn check_unary(
        &mut self,
        op: UnaryOp,
        operand: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let operand_ty = self.check_expr(operand, None, locals);
        match op {
            UnaryOp::Neg if matches!(operand_ty, Ty::Unit { .. }) => operand_ty,
            UnaryOp::Neg if matches!(operand_ty, Ty::AffineUnit { .. }) => {
                self.error(
                    DiagCode::InvalidAffineUnitOp,
                    span,
                    "affine units cannot be negated",
                );
                Ty::Error
            }
            UnaryOp::Neg if operand_ty.is_numeric() => operand_ty,
            UnaryOp::Not if operand_ty == Ty::Bool => Ty::Bool,
            UnaryOp::BitNot if operand_ty.is_integer() => operand_ty,
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "unary operator has incompatible operand",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if let Some(ty) = self.check_assign_op(op, lhs, rhs, span, locals) {
            return ty;
        }
        if let Some(ty) = self.check_bitwise_assign_op(op, lhs, rhs, span, locals) {
            return ty;
        }
        if let Some(ty) = self.check_dot_variant_equality(op, lhs, rhs, locals) {
            return ty;
        }
        if let Some(ty) = self.check_null_equality(op, lhs, rhs, locals) {
            return ty;
        }
        if let Some(ty) = self.check_bitwise_op(op, lhs, rhs, span, locals) {
            return ty;
        }
        if let Some(ty) = self.check_shift_op(op, lhs, rhs, span, locals) {
            return ty;
        }
        if let Some(ty) = self.check_checked_arith(op, lhs, rhs, span, locals) {
            return ty;
        }
        if let Some(ty) = self.check_unit_binary(op, lhs, rhs, span, locals) {
            return ty;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        if matches!(op, BinaryOp::Add | BinaryOp::Sub) && matches!(lhs_ty, Ty::Ptr { .. }) {
            return self.check_pointer_arith(lhs_ty, rhs, span, locals);
        }
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        let op_key = format!(
            "{}|{:?}|{}",
            self.operator_type_key(&lhs_ty),
            op,
            self.operator_type_key(&rhs_ty)
        );

        if let Some(reason) = self.reject_operators.get(&op_key).cloned() {
            self.error(DiagCode::TypeMismatch, span, reason);
            return Ty::Error;
        }
        if let Some(func_name) = self.operator_functions.get(&op_key).cloned()
            && let Some(info) = self.functions.get(&func_name).cloned()
        {
            return info.ret;
        }
        self.check_mixed_operands(op, lhs_ty, rhs_ty, rhs, span)
    }

    fn check_pointer_arith(
        &mut self,
        lhs_ty: Ty,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Ty::Ptr {
            inner,
            mutable,
            many,
        } = lhs_ty
        else {
            return Ty::Error;
        };
        let rhs_ty = self.check_expr(rhs, Some(Ty::Usize), locals);
        self.require_type(rhs_ty, Ty::Usize, rhs);
        if !many {
            self.error(
                DiagCode::InvalidPointerOp,
                span,
                "pointer arithmetic requires a multi-element pointer `T[*]`; `T*` is a single-element pointer",
            );
            return Ty::Error;
        }
        if !self.in_raw_context {
            self.error(
                DiagCode::RawOperationRequiresRawContext,
                span,
                "pointer arithmetic is only available inside a raw context",
            );
            return Ty::Error;
        }
        Ty::Ptr {
            inner,
            mutable,
            many: true,
        }
    }

    /// True when the assignment target goes through a raw pointer dereference.
    fn is_pointer_deref_place(&self, expr: HirExprId) -> bool {
        match self.hir.exprs.get(expr).map(|node| &node.kind) {
            Some(HirExprKind::Deref(_)) => true,
            Some(HirExprKind::FieldAccess { base, .. }) => self.is_pointer_deref_place(*base),
            _ => false,
        }
    }

    fn stored_expr_ty(&self, expr: HirExprId) -> Option<&Ty> {
        self.typed_exprs.get(expr.into_usize())
    }

    fn pointer_index_place(&self, expr: HirExprId) -> bool {
        let Some(HirExprKind::Index { base, .. }) = self.hir.exprs.get(expr).map(|node| &node.kind)
        else {
            return false;
        };
        matches!(self.stored_expr_ty(*base), Some(Ty::Ptr { .. }))
    }

    /// Rejects writes through read-only pointers. Mutability of the pointer
    /// value governs pointee writes, not mutability of the binding holding it.
    fn pointer_write_violation(&mut self, expr: HirExprId, span: TextSpan) -> bool {
        match self.hir.exprs.get(expr).map(|node| node.kind.clone()) {
            Some(HirExprKind::Deref(base)) => {
                if matches!(
                    self.stored_expr_ty(base),
                    Some(Ty::Ptr { mutable: false, .. })
                ) {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "cannot write through a read-only pointer",
                    );
                    return true;
                }
                false
            }
            Some(HirExprKind::Index { base, .. }) => {
                if matches!(
                    self.stored_expr_ty(base),
                    Some(Ty::Ptr { mutable: false, .. })
                ) {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "cannot write through a read-only pointer",
                    );
                    return true;
                }
                false
            }
            Some(HirExprKind::FieldAccess { base, .. }) => self.pointer_write_violation(base, span),
            _ => false,
        }
    }

    /// Plain and arithmetic compound assignment; the target must be a place.
    fn check_assign_op(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(
            op,
            BinaryOp::Assign
                | BinaryOp::AddAssign
                | BinaryOp::SubAssign
                | BinaryOp::MulAssign
                | BinaryOp::DivAssign
        ) {
            return None;
        }
        let index_place = matches!(
            self.hir.exprs.get(lhs).map(|expr| &expr.kind),
            Some(HirExprKind::Index { .. })
        );
        if index_place {
            let _ = self.check_expr(lhs, None, locals);
        }
        let pointer_place = self.is_pointer_deref_place(lhs) || self.pointer_index_place(lhs);
        if pointer_place {
            let lhs_ty = if self.is_pointer_deref_place(lhs) {
                self.check_expr(lhs, None, locals)
            } else {
                self.stored_expr_ty(lhs).cloned().unwrap_or(Ty::Error)
            };
            if self.pointer_write_violation(lhs, span) {
                return Some(Ty::Void);
            }
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            self.require_type(rhs_ty, lhs_ty, rhs);
            return Some(Ty::Void);
        }
        let lhs_ty = self.check_assignment_target(lhs, locals);
        if op == BinaryOp::Assign {
            self.check_linear_field_overwrite(lhs, span, locals);
        }
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        self.require_type(rhs_ty, lhs_ty, rhs);
        Some(Ty::Void)
    }

    /// Bitwise and shift compound assignment, which also validates the shift
    /// amount when the operator is a shift.
    fn check_bitwise_assign_op(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(
            op,
            BinaryOp::BitAndAssign
                | BinaryOp::BitOrAssign
                | BinaryOp::BitXorAssign
                | BinaryOp::ShlAssign
                | BinaryOp::ShrAssign
        ) {
            return None;
        }
        let lhs_ty = self.check_assignment_target(lhs, locals);
        let constant = self.const_index(rhs);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
            return Some(Ty::Void);
        }
        if !lhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "bitwise assignment requires an integer target",
            );
            return Some(Ty::Void);
        }
        let shift = matches!(op, BinaryOp::ShlAssign | BinaryOp::ShrAssign);
        if shift {
            if let Some(value) = constant
                && !shift_in_range(&lhs_ty, value)
            {
                self.error(
                    DiagCode::UncheckedShiftAmount,
                    span,
                    "constant shift amount is out of range",
                );
                return Some(Ty::Void);
            }
            if !rhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "shift amount must be an integer",
                );
            } else if constant.is_none() && rhs_ty != lhs_ty && rhs_ty != Ty::U32 {
                self.error(
                    DiagCode::ImplicitNumericConversion,
                    span,
                    "implicit numeric conversion is forbidden",
                );
            }
        } else if !rhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "bitwise operators require integer operands",
            );
        } else if rhs_ty != lhs_ty {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "implicit numeric conversion is forbidden",
            );
        }
        Some(Ty::Void)
    }

    /// `.`-prefixed variant comparison, e.g. `state == .Done`.
    fn check_dot_variant_equality(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            return None;
        }
        let lhs_dot = matches!(
            self.hir.exprs.get(lhs).map(|expr| &expr.kind),
            Some(HirExprKind::DotVariant(_))
        );
        let rhs_dot = matches!(
            self.hir.exprs.get(rhs).map(|expr| &expr.kind),
            Some(HirExprKind::DotVariant(_))
        );
        if !(lhs_dot || rhs_dot) {
            return None;
        }
        let (other, dot) = if lhs_dot { (rhs, lhs) } else { (lhs, rhs) };
        let other_ty = self.check_expr(other, None, locals);
        let dot_ty = self.check_expr(dot, Some(other_ty.clone()), locals);
        if dot_ty != Ty::Error && other_ty != Ty::Error {
            self.require_type(dot_ty, other_ty, dot);
        }
        Some(Ty::Bool)
    }

    /// Null comparison, which gives the null side its optional type.
    fn check_null_equality(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            return None;
        }
        let lhs_null = self.is_null_expr(lhs);
        let rhs_null = self.is_null_expr(rhs);
        if lhs_null == rhs_null {
            return None;
        }
        let other = if lhs_null { rhs } else { lhs };
        let null_expr = if lhs_null { lhs } else { rhs };
        let other_ty = self.check_expr(other, None, locals);
        let _ = self.check_expr(null_expr, Some(other_ty), locals);
        Some(Ty::Bool)
    }

    fn check_bitwise_op(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(op, BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor) {
            return None;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
            return Some(Ty::Error);
        }
        let op_key = format!(
            "{}|{:?}|{}",
            self.operator_type_key(&lhs_ty),
            op,
            self.operator_type_key(&rhs_ty)
        );
        if let Some(reason) = self.reject_operators.get(&op_key).cloned() {
            self.error(DiagCode::TypeMismatch, span, reason);
            return Some(Ty::Error);
        }
        if let Some(func_name) = self.operator_functions.get(&op_key).cloned()
            && let Some(info) = self.functions.get(&func_name).cloned()
        {
            return Some(info.ret);
        }
        if !lhs_ty.is_integer() || !rhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "bitwise operators require integer operands",
            );
            return Some(Ty::Error);
        }
        if lhs_ty != rhs_ty {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "implicit numeric conversion is forbidden",
            );
            return Some(Ty::Error);
        }
        Some(lhs_ty)
    }

    fn check_shift_op(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            return None;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        let constant = self.const_index(rhs);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
            return Some(Ty::Error);
        }
        if !lhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "shift operators require an integer left operand",
            );
            return Some(Ty::Error);
        }
        if let Some(value) = constant
            && !shift_in_range(&lhs_ty, value)
        {
            self.error(
                DiagCode::UncheckedShiftAmount,
                span,
                "constant shift amount is out of range",
            );
            return Some(Ty::Error);
        }
        if !rhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "shift amount must be an integer",
            );
            return Some(Ty::Error);
        }
        if constant.is_none() && rhs_ty != lhs_ty && rhs_ty != Ty::U32 {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "implicit numeric conversion is forbidden",
            );
            return Some(Ty::Error);
        }
        Some(lhs_ty)
    }

    /// Overflow-checked arithmetic, which yields an optional result.
    fn check_checked_arith(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        if !matches!(
            op,
            BinaryOp::AddChecked
                | BinaryOp::SubChecked
                | BinaryOp::MulChecked
                | BinaryOp::DivChecked
        ) {
            return None;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
        if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
            return Some(Ty::Error);
        }
        let op_key = format!(
            "{}|{:?}|{}",
            self.operator_type_key(&lhs_ty),
            op,
            self.operator_type_key(&rhs_ty)
        );
        if let Some(reason) = self.reject_operators.get(&op_key).cloned() {
            self.error(DiagCode::TypeMismatch, span, reason);
            return Some(Ty::Error);
        }
        if let Some(func_name) = self.operator_functions.get(&op_key).cloned()
            && let Some(info) = self.functions.get(&func_name).cloned()
        {
            return Some(info.ret);
        }
        if !lhs_ty.is_integer() || !rhs_ty.is_integer() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "checked arithmetic requires integer operands",
            );
            return Some(Ty::Error);
        }
        if lhs_ty != rhs_ty {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "checked arithmetic operands must share one integer type",
            );
            return Some(Ty::Error);
        }
        Some(Ty::Option(Box::new(lhs_ty)))
    }

    /// Logical, comparison and plain arithmetic operators over checked operands.
    fn check_mixed_operands(
        &mut self,
        op: BinaryOp,
        lhs_ty: Ty,
        rhs_ty: Ty,
        rhs: HirExprId,
        span: TextSpan,
    ) -> Ty {
        match op {
            BinaryOp::And | BinaryOp::Or => {
                if lhs_ty != Ty::Bool || rhs_ty != Ty::Bool {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "logical operators require bool operands",
                    );
                    return Ty::Error;
                }
                Ty::Bool
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                if matches!(lhs_ty, Ty::Option(_)) || matches!(rhs_ty, Ty::Option(_)) {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "optionals can only be compared with null",
                    );
                    return Ty::Error;
                }
                self.require_type(rhs_ty, lhs_ty, rhs);
                Ty::Bool
            }
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::AddWrap
            | BinaryOp::SubWrap
            | BinaryOp::MulWrap
            | BinaryOp::AddSat
            | BinaryOp::SubSat
            | BinaryOp::MulSat => {
                if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                    Ty::Error
                } else if lhs_ty.is_numeric() && rhs_ty.is_numeric() {
                    if lhs_ty != rhs_ty {
                        self.error(
                            DiagCode::ImplicitNumericConversion,
                            span,
                            "implicit numeric conversion is forbidden",
                        );
                        Ty::Error
                    } else {
                        lhs_ty
                    }
                } else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "arithmetic operators require numeric operands",
                    );
                    Ty::Error
                }
            }
            BinaryOp::Other => Ty::Error,
            _ => Ty::Error,
        }
    }

    pub(super) fn is_null_expr(&self, expr: HirExprId) -> bool {
        matches!(
            self.hir.exprs.get(expr).map(|node| &node.kind),
            Some(HirExprKind::Null)
        )
    }

    /// Folds an index expression to a constant when it is a literal, a negated
    /// literal, or a `meta const` reference.
    pub(super) fn const_index(&self, index: HirExprId) -> Option<i128> {
        match self.hir.exprs.get(index).map(|expr| &expr.kind) {
            Some(HirExprKind::IntLit(value)) => Some(*value),
            Some(HirExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            }) => match self.hir.exprs.get(*operand).map(|expr| &expr.kind) {
                Some(HirExprKind::IntLit(value)) => Some(-*value),
                _ => None,
            },
            Some(HirExprKind::LocalRef(name)) => match self.meta_values.get(name) {
                Some(crate::ty::ConstVal::Int(value)) => Some(*value),
                _ => None,
            },
            _ => None,
        }
    }
}

fn shift_bit_width(ty: &Ty) -> Option<i128> {
    match ty {
        Ty::I8 | Ty::U8 => Some(8),
        Ty::I16 | Ty::U16 => Some(16),
        Ty::I32 | Ty::U32 => Some(32),
        Ty::I64 | Ty::U64 | Ty::Isize | Ty::Usize => Some(64),
        Ty::I128 | Ty::U128 => Some(128),
        _ => None,
    }
}

fn shift_in_range(ty: &Ty, amount: i128) -> bool {
    shift_bit_width(ty).is_some_and(|width| amount >= 0 && amount < width)
}
