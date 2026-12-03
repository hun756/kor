//! Expression, aggregate literal, field access, and assignment checking.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{BinaryOp, HirExprId, HirExprKind, UnaryOp};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState};
use crate::ty::{Ty, substitute_fields};

impl Checker<'_> {
    pub(crate) fn check_expr(
        &mut self,
        expr_id: HirExprId,
        expected: Option<Ty>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let hir = self.hir;
        let Some(expr) = hir.exprs.get(expr_id) else {
            return Ty::Error;
        };
        let expected_ctx = expected.clone();
        let ty = match &expr.kind {
            HirExprKind::IntLit(value) => {
                let ty = expected
                    .as_ref()
                    .and_then(|ty| match ty {
                        Ty::Option(inner) if inner.is_integer() => Some((**inner).clone()),
                        ty if ty.is_integer() => Some(ty.clone()),
                        _ => None,
                    })
                    .unwrap_or(Ty::I32);
                if let Ty::I32 | Ty::I64 | Ty::U32 | Ty::U64 | Ty::Isize | Ty::Usize = ty {
                    let _ = value;
                    ty
                } else {
                    ty
                }
            }
            HirExprKind::ByteLit(_) => Ty::U8,
            HirExprKind::BoolLit(_) => Ty::Bool,
            HirExprKind::DotVariant(name) => {
                if expected_ctx.is_none()
                    && let Some((enum_id, _)) = self.variant_calls.get(&expr_id).copied()
                {
                    return Ty::Enum(enum_id);
                }
                let Some(Ty::Enum(enum_id)) = expected_ctx.as_ref() else {
                    self.error(
                        DiagCode::TypeMismatch,
                        expr.span,
                        format!(
                            "dot variant requires an expected enum type, found {expected_ctx:?}"
                        ),
                    );
                    return Ty::Error;
                };
                let Some(info) = self.enums.get(*enum_id).cloned() else {
                    return Ty::Error;
                };
                let Some(index) = info
                    .variants
                    .iter()
                    .position(|variant| variant.name == *name)
                else {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        expr.span,
                        format!(
                            "enum `{}` has no variant `{}`",
                            self.resolve(info.name),
                            self.resolve(*name)
                        ),
                    );
                    return Ty::Error;
                };
                self.variant_calls.insert(
                    expr_id,
                    (*enum_id, u32::try_from(index).unwrap_or(u32::MAX)),
                );
                Ty::Enum(*enum_id)
            }
            HirExprKind::FloatLit(_) => expected
                .as_ref()
                .and_then(|ty| match ty {
                    Ty::Option(inner) if inner.is_float() => Some((**inner).clone()),
                    ty if ty.is_float() => Some(ty.clone()),
                    _ => None,
                })
                .unwrap_or(Ty::F64),
            HirExprKind::StringLit { .. } => Ty::Slice {
                elem: Box::new(Ty::U8),
                mutable: false,
            },
            HirExprKind::Null => match &expected_ctx {
                Some(Ty::Option(_)) => expected_ctx.clone().unwrap_or(Ty::Error),
                _ => {
                    self.error(
                        DiagCode::TypeMismatch,
                        expr.span,
                        "null requires an optional type",
                    );
                    Ty::Error
                }
            },
            HirExprKind::LocalRef(name) => {
                if let Some(ty) = self.meta_types.get(name).cloned() {
                    if let Some(value) = self.meta_values.get(name).cloned() {
                        self.meta_refs.insert(expr_id, value);
                    }
                    ty
                } else if let Some(index) = self.const_params.get(name).copied() {
                    self.const_param_refs.insert(expr_id, index);
                    match self.current_generics.get(name) {
                        Some(crate::layout::GenericBinding::Const { ty, .. }) => ty.clone(),
                        _ => Ty::Usize,
                    }
                } else {
                    match locals.get(name) {
                        Some(local) if matches!(local.state, OwnershipState::Moved(_)) => {
                            self.error(
                                DiagCode::ImplicitCopyOfMoveOnly,
                                expr.span,
                                format!("`{}` was moved and cannot be used", self.resolve(*name)),
                            );
                            Ty::Error
                        }
                        Some(local) => {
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
                                            expr.span,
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
                                expr.span,
                                format!("undefined symbol `{}`", self.resolve(*name)),
                            );
                            Ty::Error
                        }
                    }
                }
            }
            HirExprKind::Unary { op, operand } => {
                let operand_ty = self.check_expr(*operand, None, locals);
                match op {
                    UnaryOp::Neg if matches!(operand_ty, Ty::Unit { .. }) => operand_ty,
                    UnaryOp::Neg if matches!(operand_ty, Ty::AffineUnit { .. }) => {
                        self.error(
                            DiagCode::InvalidAffineUnitOp,
                            expr.span,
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
                            expr.span,
                            "unary operator has incompatible operand",
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                self.check_binary(*op, *lhs, *rhs, expr.span, locals)
            }
            HirExprKind::Call {
                callee,
                type_args,
                args,
            } => self.check_call(*callee, type_args, args, expr_id, expr.span, locals),
            HirExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
            } => self.check_method_call(
                *receiver, *method, type_args, args, expr_id, expr.span, locals,
            ),
            HirExprKind::This => {
                let this_symbol = self.interner.intern("this");
                match locals.get(&this_symbol) {
                    Some(local) => local.ty.clone(),
                    None => {
                        self.error(
                            DiagCode::UndefinedSymbol,
                            expr.span,
                            "`this` is only available inside methods",
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Switch { scrutinee, arms } => {
                self.check_switch(*scrutinee, arms, expr.span, locals)
            }
            HirExprKind::Move(inner) => {
                let ty = self.check_expr(*inner, None, locals);
                self.move_root(*inner, expr.span, locals);
                ty
            }
            HirExprKind::Inout(inner) => self.check_expr(*inner, None, locals),
            HirExprKind::Try(inner) => {
                let saved = std::mem::take(&mut self.observed_errors);
                self.try_depth += 1;
                let ty = self.check_expr(*inner, None, locals);
                self.try_depth -= 1;
                let observed = std::mem::replace(&mut self.observed_errors, saved);
                if observed.is_empty() && ty != Ty::Error {
                    self.error(
                        DiagCode::RedundantTry,
                        expr.span,
                        "try applied to an expression that cannot fail",
                    );
                }
                ty
            }
            HirExprKind::Throw(value) => {
                if self.defer_depth > 0 {
                    self.error(
                        DiagCode::ControlFlowEscapesDefer,
                        expr.span,
                        "throw is forbidden inside defer/errdefer/okdefer",
                    );
                }
                let err_ty = self.check_expr(*value, None, locals);
                match err_ty {
                    Ty::Enum(id) => {
                        if !self.error_effects.contains(&id) {
                            self.error(
                                DiagCode::UnhandledEffect,
                                expr.span,
                                "thrown error effect is not declared by the caller",
                            );
                        }
                    }
                    Ty::Error => {}
                    _ => {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "throw requires an enum error value",
                        );
                    }
                }
                Ty::Never
            }
            HirExprKind::Catch {
                expr: inner,
                fallback,
            } => {
                self.catch_depth += 1;
                let ty = self.check_expr(*inner, expected.clone(), locals);
                self.catch_depth -= 1;
                let fallback_ty = self.check_expr(*fallback, Some(ty.clone()), locals);
                self.unify_branches(ty, fallback_ty, expr.span)
            }
            HirExprKind::StructLit {
                type_name,
                type_args,
                fields,
            } => self.check_struct_lit(*type_name, type_args, fields, expr_id, expr.span, locals),
            HirExprKind::FieldAccess { base, field } => {
                self.check_field_access(*base, *field, expr.span, locals)
            }
            HirExprKind::Deref(base) => {
                let base_ty = self.check_expr(*base, None, locals);
                match base_ty {
                    Ty::Ptr { inner, .. } => *inner,
                    Ty::Error => Ty::Error,
                    _ => {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "dereference requires a pointer",
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                let cond_ty = self.check_expr(*cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        expr.span,
                        "if condition must be bool",
                    );
                }
                let mut then_locals = locals.clone();
                let then_ty = self.check_block(then_block, expected.clone(), &mut then_locals);
                let (else_ty, else_locals) = match else_branch {
                    Some(kor_hir::HirElse::Block(block)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_block(block, expected.clone(), &mut else_locals);
                        (else_ty, else_locals)
                    }
                    Some(kor_hir::HirElse::If(if_expr)) => {
                        let mut else_locals = locals.clone();
                        let else_ty = self.check_expr(*if_expr, expected.clone(), &mut else_locals);
                        (else_ty, else_locals)
                    }
                    None => (Ty::Void, locals.clone()),
                };
                self.merge_linear_branches(locals, &then_locals, &else_locals, expr.span);
                self.unify_branches(then_ty, else_ty, expr.span)
            }
            HirExprKind::While { cond, body } => {
                let cond_ty = self.check_expr(*cond, Some(Ty::Bool), locals);
                if cond_ty != Ty::Bool && cond_ty != Ty::Error {
                    self.error(
                        DiagCode::NonBoolCondition,
                        expr.span,
                        "while condition must be bool",
                    );
                }
                let mut body_locals = locals.clone();
                self.loop_depth += 1;
                self.check_block(body, None, &mut body_locals);
                self.loop_depth -= 1;
                Ty::Void
            }
            HirExprKind::Loop { body } => {
                let mut body_locals = locals.clone();
                self.loop_depth += 1;
                self.check_block(body, None, &mut body_locals);
                self.loop_depth -= 1;
                Ty::Void
            }
            HirExprKind::ArrayLit(elems) => {
                self.check_array_lit(elems, &expected_ctx, expr.span, locals)
            }
            HirExprKind::ArrayRepeat { value, count } => {
                self.check_array_repeat(*value, *count, &expected_ctx, expr.span, locals)
            }
            HirExprKind::Index { base, index } => {
                self.check_index(*base, *index, expr.span, locals)
            }
            HirExprKind::SubSlice {
                base,
                start,
                end,
                inclusive: _,
            } => self.check_subslice(*base, *start, *end, expr.span, locals),
            HirExprKind::Range { .. } => {
                self.error(
                    DiagCode::TypeMismatch,
                    expr.span,
                    "range expressions are only allowed as `for` iterables",
                );
                Ty::Error
            }
            HirExprKind::For {
                binding,
                iterable,
                body,
                ..
            } => self.check_for(*binding, *iterable, body, expr.span, locals),
            HirExprKind::IfConst {
                name,
                value,
                then_block,
                else_branch,
            } => {
                let value_ty = self.check_expr(*value, None, locals);
                if let Some(inner) = value_ty.option_inner().cloned() {
                    let mut then_locals = locals.clone();
                    then_locals.insert(
                        *name,
                        LocalInfo {
                            ty: inner.clone(),
                            mutable: false,
                            state: OwnershipState::Live,
                            provenance: None,
                        },
                    );
                    let then_ty =
                        self.check_block(then_block, expected_ctx.clone(), &mut then_locals);
                    let (else_ty, else_locals) = match else_branch {
                        Some(kor_hir::HirElse::Block(block)) => {
                            let mut else_locals = locals.clone();
                            let else_ty =
                                self.check_block(block, expected_ctx.clone(), &mut else_locals);
                            (else_ty, else_locals)
                        }
                        Some(kor_hir::HirElse::If(if_expr)) => {
                            let mut else_locals = locals.clone();
                            let else_ty =
                                self.check_expr(*if_expr, expected_ctx.clone(), &mut else_locals);
                            (else_ty, else_locals)
                        }
                        None => (Ty::Void, locals.clone()),
                    };
                    self.merge_linear_branches(locals, &then_locals, &else_locals, expr.span);
                    self.unify_branches(then_ty, else_ty, expr.span)
                } else {
                    self.error(
                        DiagCode::ExpectedOptionalType,
                        expr.span,
                        "'if const' requires an optional value",
                    );
                    Ty::Error
                }
            }
            HirExprKind::Coalesce { lhs, rhs } => {
                let lhs_ty = self.check_expr(*lhs, None, locals);
                if let Some(inner) = lhs_ty.option_inner().cloned() {
                    let rhs_ty = self.check_expr(*rhs, Some(inner.clone()), locals);
                    if rhs_ty == Ty::Never || rhs_ty == inner {
                        inner
                    } else if rhs_ty == Ty::Option(Box::new(inner.clone())) {
                        Ty::Option(Box::new(inner))
                    } else {
                        self.error(
                            DiagCode::TypeMismatch,
                            expr.span,
                            "'??' operands have incompatible types",
                        );
                        Ty::Error
                    }
                } else {
                    let _ = self.check_expr(*rhs, None, locals);
                    self.error(
                        DiagCode::ExpectedOptionalType,
                        expr.span,
                        "left side of '??' must be optional",
                    );
                    Ty::Error
                }
            }
            HirExprKind::RawBlock(block) => {
                let saved = self.in_raw_context;
                self.in_raw_context = true;
                let value = self.check_block(block, expected, locals);
                self.in_raw_context = saved;
                value
            }
            HirExprKind::Block(block) => self.check_block(block, expected, locals),
            HirExprKind::TypeInst { base, type_args: _ } => self.check_expr(*base, None, locals),
            HirExprKind::Missing => Ty::Error,
        };
        let ty = if matches!(ty, Ty::Error | Ty::Never) {
            ty
        } else if let Some(Ty::Option(expected_inner)) = &expected_ctx {
            if **expected_inner == ty {
                Ty::Option(expected_inner.clone())
            } else {
                ty
            }
        } else if let Some(expected) = &expected_ctx {
            if let (
                Ty::Slice {
                    elem: actual_elem,
                    mutable: true,
                },
                Ty::Slice {
                    elem: expected_elem,
                    mutable: false,
                },
            ) = (&ty, expected)
                && actual_elem == expected_elem
            {
                expected.clone()
            } else {
                ty
            }
        } else {
            ty
        };
        if let Some(slot) = self.typed_exprs.get_mut(expr_id.into_usize()) {
            *slot = ty.clone();
        }
        let provenance = self.derive_provenance(expr_id, &ty, locals);
        if let Some(slot) = self.expr_provenance.get_mut(expr_id.into_usize()) {
            *slot = provenance;
        }
        ty
    }

    fn check_struct_lit(
        &mut self,
        type_name: SymId,
        type_args: &[kor_hir::HirGenericArg],
        fields: &[(SymId, HirExprId)],
        expr_id: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(type_id) = self.type_ids.get(&type_name).copied() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("undefined type `{}`", self.resolve(type_name)),
            );
            return Ty::Error;
        };
        let Some(info) = self.types.get(type_id).cloned() else {
            return Ty::Error;
        };
        let concrete = if info.generic_params.is_empty() {
            if !type_args.is_empty() {
                self.error(
                    DiagCode::GenericArityMismatch,
                    span,
                    format!(
                        "type `{}` does not take generic arguments",
                        self.resolve(type_name)
                    ),
                );
            }
            None
        } else {
            if type_args.len() != info.generic_params.len() {
                self.error(
                    DiagCode::GenericArityMismatch,
                    span,
                    format!(
                        "type `{}` expects {} generic argument(s), found {}",
                        self.resolve(type_name),
                        info.generic_params.len(),
                        type_args.len()
                    ),
                );
                return Ty::Error;
            }
            let mut args = Vec::with_capacity(type_args.len());
            for (param, arg) in info.generic_params.iter().zip(type_args) {
                let value = self.resolve_explicit_arg(param, arg, span);
                if let (
                    crate::ty::GenericParamInfo::Type { bounds, .. },
                    crate::ty::GenericArgVal::Ty(ty),
                ) = (param, &value)
                {
                    self.check_bounds(ty, bounds, span);
                }
                args.push(value);
            }
            self.instantiated_types.insert(expr_id, args.clone());
            Some(args)
        };
        let expected_fields = match &concrete {
            Some(args) => substitute_fields(&info.fields, args),
            None => info.fields.clone(),
        };
        let mut seen = BTreeSet::new();
        for (name, value) in fields {
            if !seen.insert(*name) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    format!("duplicate field `{}`", self.resolve(*name)),
                );
                continue;
            }
            let Some((_, field_ty)) = expected_fields
                .iter()
                .find(|(field_name, _)| field_name == name)
            else {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!("unknown field `{}`", self.resolve(*name)),
                );
                continue;
            };
            let actual = self.check_expr(*value, Some(field_ty.clone()), locals);
            self.require_type(actual, field_ty.clone(), *value);
        }
        for (field_name, _) in &expected_fields {
            if !seen.contains(field_name) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    format!("missing field `{}`", self.resolve(*field_name)),
                );
            }
        }
        match concrete {
            Some(args) => Ty::GenericApp {
                base: type_id,
                args,
            },
            None => Ty::Aggregate(type_id),
        }
    }

    fn check_field_access(
        &mut self,
        base: HirExprId,
        field: SymId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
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
        if let Ty::TypeParam { .. } = &base_ty {
            self.error(
                DiagCode::UnsatisfiedGenericBound,
                span,
                "field access requires a concrete type or an interface bound",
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

    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if matches!(
            op,
            BinaryOp::Assign
                | BinaryOp::AddAssign
                | BinaryOp::SubAssign
                | BinaryOp::MulAssign
                | BinaryOp::DivAssign
        ) {
            if matches!(
                self.hir.exprs.get(lhs).map(|expr| &expr.kind),
                Some(HirExprKind::Index { .. })
            ) {
                let _ = self.check_expr(lhs, None, locals);
            }
            let lhs_ty = self.check_assignment_target(lhs, locals);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            self.require_type(rhs_ty, lhs_ty, rhs);
            return Ty::Void;
        }
        if matches!(
            op,
            BinaryOp::BitAndAssign
                | BinaryOp::BitOrAssign
                | BinaryOp::BitXorAssign
                | BinaryOp::ShlAssign
                | BinaryOp::ShrAssign
        ) {
            let lhs_ty = self.check_assignment_target(lhs, locals);
            let constant = self.const_index(rhs);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                return Ty::Void;
            }
            if !lhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "bitwise assignment requires an integer target",
                );
                return Ty::Void;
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
                    return Ty::Void;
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
            return Ty::Void;
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            let lhs_dot = matches!(
                self.hir.exprs.get(lhs).map(|expr| &expr.kind),
                Some(HirExprKind::DotVariant(_))
            );
            let rhs_dot = matches!(
                self.hir.exprs.get(rhs).map(|expr| &expr.kind),
                Some(HirExprKind::DotVariant(_))
            );
            if lhs_dot || rhs_dot {
                let (other, dot) = if lhs_dot { (rhs, lhs) } else { (lhs, rhs) };
                let other_ty = self.check_expr(other, None, locals);
                let dot_ty = self.check_expr(dot, Some(other_ty.clone()), locals);
                if dot_ty != Ty::Error && other_ty != Ty::Error {
                    self.require_type(dot_ty, other_ty, dot);
                }
                return Ty::Bool;
            }
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
            let lhs_null = self.is_null_expr(lhs);
            let rhs_null = self.is_null_expr(rhs);
            if lhs_null != rhs_null {
                let other = if lhs_null { rhs } else { lhs };
                let null_expr = if lhs_null { lhs } else { rhs };
                let other_ty = self.check_expr(other, None, locals);
                let _ = self.check_expr(null_expr, Some(other_ty), locals);
                return Ty::Bool;
            }
        }
        if matches!(op, BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor) {
            let lhs_ty = self.check_expr(lhs, None, locals);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                return Ty::Error;
            }
            if !lhs_ty.is_integer() || !rhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "bitwise operators require integer operands",
                );
                return Ty::Error;
            }
            if lhs_ty != rhs_ty {
                self.error(
                    DiagCode::ImplicitNumericConversion,
                    span,
                    "implicit numeric conversion is forbidden",
                );
                return Ty::Error;
            }
            return lhs_ty;
        }
        if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            let lhs_ty = self.check_expr(lhs, None, locals);
            let constant = self.const_index(rhs);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                return Ty::Error;
            }
            if !lhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "shift operators require an integer left operand",
                );
                return Ty::Error;
            }
            if let Some(value) = constant
                && !shift_in_range(&lhs_ty, value)
            {
                self.error(
                    DiagCode::UncheckedShiftAmount,
                    span,
                    "constant shift amount is out of range",
                );
                return Ty::Error;
            }
            if !rhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "shift amount must be an integer",
                );
                return Ty::Error;
            }
            if constant.is_none() && rhs_ty != lhs_ty && rhs_ty != Ty::U32 {
                self.error(
                    DiagCode::ImplicitNumericConversion,
                    span,
                    "implicit numeric conversion is forbidden",
                );
                return Ty::Error;
            }
            return lhs_ty;
        }
        if matches!(
            op,
            BinaryOp::AddChecked
                | BinaryOp::SubChecked
                | BinaryOp::MulChecked
                | BinaryOp::DivChecked
        ) {
            let lhs_ty = self.check_expr(lhs, None, locals);
            let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
            if lhs_ty == Ty::Error || rhs_ty == Ty::Error {
                return Ty::Error;
            }
            if !lhs_ty.is_integer() || !rhs_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "checked arithmetic requires integer operands",
                );
                return Ty::Error;
            }
            if lhs_ty != rhs_ty {
                self.error(
                    DiagCode::ImplicitNumericConversion,
                    span,
                    "checked arithmetic operands must share one integer type",
                );
                return Ty::Error;
            }
            return Ty::Option(Box::new(lhs_ty));
        }
        if let Some(ty) = self.check_unit_binary(op, lhs, rhs, span, locals) {
            return ty;
        }
        let lhs_ty = self.check_expr(lhs, None, locals);
        let rhs_ty = self.check_expr(rhs, Some(lhs_ty.clone()), locals);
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

    fn check_unit_binary(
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
        let lhs_parts = unit_parts(&lhs_ty);
        let rhs_parts = unit_parts(&rhs_ty);
        match op {
            BinaryOp::Add => match (lhs_parts, rhs_parts) {
                (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                    if l.backing == r.backing && l.dims == r.dims =>
                {
                    Some(lhs_ty)
                }
                (Some(UnitParts::Affine(l)), Some(UnitParts::Unit(r)))
                    if l.backing == r.backing && l.delta == r.dims =>
                {
                    Some(lhs_ty)
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Affine(r)))
                    if l.backing == r.backing && l.dims == r.delta =>
                {
                    Some(rhs_ty)
                }
                (Some(UnitParts::Affine(_)), Some(UnitParts::Affine(_))) => {
                    self.error(
                        DiagCode::InvalidAffineUnitOp,
                        span,
                        "cannot add two affine points",
                    );
                    Some(Ty::Error)
                }
                _ => {
                    self.error(
                        DiagCode::IncompatibleUnitDimensions,
                        span,
                        "incompatible unit dimensions for addition",
                    );
                    Some(Ty::Error)
                }
            },
            BinaryOp::Sub => match (lhs_parts, rhs_parts) {
                (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                    if l.backing == r.backing && l.dims == r.dims =>
                {
                    Some(lhs_ty)
                }
                (Some(UnitParts::Affine(l)), Some(UnitParts::Affine(r)))
                    if l.backing == r.backing && l.name == r.name && l.delta == r.delta =>
                {
                    Some(Ty::Unit {
                        backing: Box::new(l.backing),
                        dims: l.delta,
                    })
                }
                (Some(UnitParts::Affine(l)), Some(UnitParts::Unit(r)))
                    if l.backing == r.backing && l.delta == r.dims =>
                {
                    Some(lhs_ty)
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Affine(r)))
                    if l.backing == r.backing && l.dims == r.delta =>
                {
                    Some(rhs_ty)
                }
                _ => {
                    self.error(
                        DiagCode::IncompatibleUnitDimensions,
                        span,
                        "incompatible unit dimensions for subtraction",
                    );
                    Some(Ty::Error)
                }
            },
            BinaryOp::Mul => match (lhs_parts, rhs_parts) {
                (Some(UnitParts::Affine(_)), _) | (_, Some(UnitParts::Affine(_))) => {
                    self.error(
                        DiagCode::InvalidAffineUnitOp,
                        span,
                        "affine units cannot be multiplied",
                    );
                    Some(Ty::Error)
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r))) if l.backing == r.backing => {
                    let dims = crate::ty::combine_dims(&l.dims, &r.dims, 1);
                    if dims.is_empty() {
                        Some(l.backing)
                    } else {
                        Some(Ty::Unit {
                            backing: Box::new(l.backing),
                            dims,
                        })
                    }
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Scalar(r))) if l.backing == r => {
                    Some(lhs_ty)
                }
                (Some(UnitParts::Scalar(l)), Some(UnitParts::Unit(r))) if l == r.backing => {
                    Some(rhs_ty)
                }
                _ => {
                    self.error(
                        DiagCode::IncompatibleUnitDimensions,
                        span,
                        "incompatible unit dimensions for multiplication",
                    );
                    Some(Ty::Error)
                }
            },
            BinaryOp::Div => match (lhs_parts, rhs_parts) {
                (Some(UnitParts::Affine(_)), _) | (_, Some(UnitParts::Affine(_))) => {
                    self.error(
                        DiagCode::InvalidAffineUnitOp,
                        span,
                        "affine units cannot be divided",
                    );
                    Some(Ty::Error)
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r))) if l.backing == r.backing => {
                    let dims = crate::ty::combine_dims(&l.dims, &r.dims, -1);
                    if dims.is_empty() {
                        Some(l.backing)
                    } else {
                        Some(Ty::Unit {
                            backing: Box::new(l.backing),
                            dims,
                        })
                    }
                }
                (Some(UnitParts::Unit(l)), Some(UnitParts::Scalar(r))) if l.backing == r => {
                    Some(lhs_ty)
                }
                _ => {
                    self.error(
                        DiagCode::IncompatibleUnitDimensions,
                        span,
                        "incompatible unit dimensions for division",
                    );
                    Some(Ty::Error)
                }
            },
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => match (lhs_parts, rhs_parts) {
                (Some(UnitParts::Unit(l)), Some(UnitParts::Unit(r)))
                    if l.backing == r.backing && l.dims == r.dims =>
                {
                    Some(Ty::Bool)
                }
                (Some(UnitParts::Affine(l)), Some(UnitParts::Affine(r)))
                    if l.backing == r.backing && l.name == r.name =>
                {
                    Some(Ty::Bool)
                }
                _ => {
                    self.error(
                        DiagCode::IncompatibleUnitDimensions,
                        span,
                        "incompatible unit dimensions for comparison",
                    );
                    Some(Ty::Error)
                }
            },
            _ => None,
        }
    }

    fn is_null_expr(&self, expr: HirExprId) -> bool {
        matches!(
            self.hir.exprs.get(expr).map(|node| &node.kind),
            Some(HirExprKind::Null)
        )
    }

    fn check_assignment_target(
        &mut self,
        lhs: HirExprId,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(path) = self.place_path(lhs) else {
            self.error(
                DiagCode::TypeMismatch,
                self.hir
                    .exprs
                    .get(lhs)
                    .map(|expr| expr.span)
                    .unwrap_or(TextSpan::new(0, 0)),
                "assignment target must be a place",
            );
            return Ty::Error;
        };
        if self.this_projection_violation(&path) {
            self.error(
                DiagCode::FieldProjectionViolation,
                self.hir
                    .exprs
                    .get(lhs)
                    .map(|expr| expr.span)
                    .unwrap_or(TextSpan::new(0, 0)),
                "assignment target is outside the declared inout(...) projection",
            );
        }
        let Some(local) = locals.get(&path.root) else {
            self.error(
                DiagCode::UndefinedSymbol,
                self.hir
                    .exprs
                    .get(lhs)
                    .map(|expr| expr.span)
                    .unwrap_or(TextSpan::new(0, 0)),
                format!("undefined symbol `{}`", self.resolve(path.root)),
            );
            return Ty::Error;
        };
        if !local.mutable {
            let span = self
                .hir
                .exprs
                .get(lhs)
                .map(|expr| expr.span)
                .unwrap_or(TextSpan::new(0, 0));
            self.error(
                DiagCode::AssignToImmutable,
                span,
                "cannot assign to an immutable binding or input parameter",
            );
        }
        if self.path_is_read_only(&path, locals) {
            let span = self
                .hir
                .exprs
                .get(lhs)
                .map(|expr| expr.span)
                .unwrap_or(TextSpan::new(0, 0));
            self.error(
                DiagCode::AssignToImmutable,
                span,
                "cannot write through a read-only slice or to `.len`",
            );
        }
        self.path_type(&path, locals).unwrap_or(Ty::Error)
    }

    fn check_array_lit(
        &mut self,
        elems: &[HirExprId],
        expected: &Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let expected_array = match expected {
            Some(Ty::Array { elem, len }) => Some(((**elem).clone(), *len)),
            _ => None,
        };
        let Some((elem_ty, len)) = expected_array else {
            if expected.is_some() {
                self.error(
                    DiagCode::ArrayLengthMismatch,
                    span,
                    "array literal requires an array type annotation",
                );
                return Ty::Error;
            }
            if elems.is_empty() {
                self.error(
                    DiagCode::ArrayLengthMismatch,
                    span,
                    "cannot infer the length of an empty array literal",
                );
                return Ty::Error;
            }
            let elem_ty = self.check_expr(elems[0], None, locals);
            for element in &elems[1..] {
                let actual = self.check_expr(*element, Some(elem_ty.clone()), locals);
                self.require_type(actual, elem_ty.clone(), *element);
            }
            return Ty::Array {
                elem: Box::new(elem_ty),
                len: crate::ty::ArrayLen::Concrete(elems.len() as u64),
            };
        };
        if let crate::ty::ArrayLen::Concrete(concrete) = len
            && elems.len() as u64 != concrete
        {
            self.error(
                DiagCode::ArrayLengthMismatch,
                span,
                format!("expected {concrete} elements, found {}", elems.len()),
            );
        }
        for element in elems {
            let actual = self.check_expr(*element, Some(elem_ty.clone()), locals);
            self.require_type(actual, elem_ty.clone(), *element);
        }
        Ty::Array {
            elem: Box::new(elem_ty),
            len,
        }
    }

    fn check_array_repeat(
        &mut self,
        value: HirExprId,
        count: HirExprId,
        expected: &Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let value_ty = self.check_expr(value, None, locals);
        let count_len = match crate::const_eval::eval_const_expr(
            self.hir,
            count,
            &crate::const_eval::ConstEnv {
                meta: &self.meta_values,
                consts: &self.const_params,
            },
        ) {
            Ok(crate::ty::ConstVal::Int(value)) => {
                if value < 0 {
                    self.error(
                        DiagCode::MetaConstEvalError,
                        span,
                        "array repeat count must not be negative",
                    );
                    return Ty::Error;
                }
                match u64::try_from(value) {
                    Ok(value) => Some(crate::ty::ArrayLen::Concrete(value)),
                    Err(_) => {
                        self.error(
                            DiagCode::MetaConstEvalError,
                            span,
                            "array repeat count is out of range",
                        );
                        return Ty::Error;
                    }
                }
            }
            Ok(crate::ty::ConstVal::Param(index)) => Some(crate::ty::ArrayLen::Param(index)),
            Ok(crate::ty::ConstVal::Bool(_)) => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "array repeat count must be an integer",
                );
                return Ty::Error;
            }
            Err(code) => {
                self.error(
                    code,
                    span,
                    "array repeat count must be a compile-time constant",
                );
                return Ty::Error;
            }
        };
        let count_len = count_len.unwrap_or(crate::ty::ArrayLen::Concrete(0));
        if matches!(count_len, crate::ty::ArrayLen::Concrete(0)) {
            self.error(
                DiagCode::ArrayLengthMismatch,
                span,
                "array repeat count must be greater than zero",
            );
            return Ty::Error;
        }
        if let crate::ty::ArrayLen::Concrete(count) = count_len
            && count > 1
            && self.is_move_only_ty(&value_ty)
        {
            self.error(
                DiagCode::ImplicitCopyOfMoveOnly,
                span,
                "array repeat would copy a move-only value",
            );
            return Ty::Error;
        }
        if let Some(Ty::Array { elem, len }) = expected {
            if let (
                crate::ty::ArrayLen::Concrete(expected_len),
                crate::ty::ArrayLen::Concrete(count),
            ) = (*len, count_len)
                && expected_len != count
            {
                self.error(
                    DiagCode::ArrayLengthMismatch,
                    span,
                    format!("expected {expected_len} elements, found {count}"),
                );
            }
            self.require_type(value_ty.clone(), (**elem).clone(), value);
        }
        Ty::Array {
            elem: Box::new(value_ty),
            len: count_len,
        }
    }

    fn check_subslice(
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

    fn check_index(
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

    fn const_index(&self, index: HirExprId) -> Option<i128> {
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

    fn check_for(
        &mut self,
        binding: SymId,
        iterable: HirExprId,
        body: &kor_hir::HirBlock,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let range = self.hir.exprs.get(iterable).map(|expr| expr.kind.clone());
        let Some(HirExprKind::Range { start, end, .. }) = range else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "`for` iterable must be an integer range",
            );
            return Ty::Error;
        };
        let end_ty = self.check_expr(end, None, locals);
        let start_expected = end_ty.is_integer().then(|| end_ty.clone());
        let start_ty = self.check_expr(start, start_expected, locals);
        let loop_ty = if start_ty == Ty::Error || end_ty == Ty::Error {
            Ty::Error
        } else if start_ty == end_ty && start_ty.is_integer() {
            start_ty
        } else {
            self.error(
                DiagCode::ImplicitNumericConversion,
                span,
                "`for` range bounds must share one integer type",
            );
            Ty::Error
        };
        let mut body_locals = locals.clone();
        body_locals.insert(
            binding,
            LocalInfo {
                ty: loop_ty,
                mutable: false,
                state: OwnershipState::Live,
                provenance: None,
            },
        );
        self.loop_depth += 1;
        self.check_block(body, None, &mut body_locals);
        self.loop_depth -= 1;
        Ty::Void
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

enum UnitParts {
    Unit(UnitDim),
    Affine(AffineDim),
    Scalar(Ty),
}

struct UnitDim {
    backing: Ty,
    dims: std::collections::BTreeMap<String, i8>,
}

struct AffineDim {
    name: String,
    delta: std::collections::BTreeMap<String, i8>,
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

fn shift_bit_width(ty: &Ty) -> Option<i128> {
    match ty {
        Ty::I8 | Ty::U8 => Some(8),
        Ty::I16 | Ty::U16 => Some(16),
        Ty::I32 | Ty::U32 => Some(32),
        Ty::I64 | Ty::U64 | Ty::Isize | Ty::Usize => Some(64),
        _ => None,
    }
}

fn shift_in_range(ty: &Ty, amount: i128) -> bool {
    shift_bit_width(ty).is_some_and(|width| amount >= 0 && amount < width)
}
