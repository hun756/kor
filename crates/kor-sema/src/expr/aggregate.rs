//! Literal, enum-variant and aggregate-value checking, including the optional
//! lifting applied to literals whose type is only known from the expectation.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::HirExprId;

use crate::Checker;
use crate::ownership::LocalInfo;
use crate::ty::{Ty, substitute_fields};

/// An integer literal takes the integer type the expectation asks for.
pub(super) fn check_int_lit(expected: &Option<Ty>) -> Ty {
    expected
        .as_ref()
        .and_then(|ty| match ty {
            Ty::Option(inner) if inner.is_integer() => Some((**inner).clone()),
            ty if ty.is_integer() => Some(ty.clone()),
            _ => None,
        })
        .unwrap_or(Ty::I32)
}

/// A float literal takes the float type the expectation asks for.
pub(super) fn check_float_lit(expected: &Option<Ty>) -> Ty {
    expected
        .as_ref()
        .and_then(|ty| match ty {
            Ty::Option(inner) if inner.is_float() => Some((**inner).clone()),
            ty if ty.is_float() => Some(ty.clone()),
            _ => None,
        })
        .unwrap_or(Ty::F64)
}

impl Checker<'_> {
    pub(super) fn check_null(&mut self, expected: &Option<Ty>, span: TextSpan) -> Ty {
        match expected {
            Some(Ty::Option(_)) => expected.clone().unwrap_or(Ty::Error),
            _ => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "null requires an optional type",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn check_dot_variant(
        &mut self,
        name: SymId,
        expected: &Option<Ty>,
        expr_id: HirExprId,
        span: TextSpan,
    ) -> Ty {
        if expected.is_none()
            && let Some((enum_id, _)) = self.variant_calls.get(&expr_id).copied()
        {
            return Ty::Enum(enum_id);
        }
        let Some(Ty::Enum(enum_id)) = expected.as_ref() else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!("dot variant requires an expected enum type, found {expected:?}"),
            );
            return Ty::Error;
        };
        let Some(info) = self.enums.get(*enum_id).cloned() else {
            return Ty::Error;
        };
        let Some(index) = info
            .variants
            .iter()
            .position(|variant| variant.name == name)
        else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!(
                    "enum `{}` has no variant `{}`",
                    self.resolve(info.name),
                    self.resolve(name)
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

    pub(super) fn check_struct_lit(
        &mut self,
        type_name: SymId,
        type_args: &[kor_hir::HirGenericArg],
        fields: &[(SymId, HirExprId)],
        expr_id: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let Some(type_id) = self.type_ids.get(&type_name).copied() else {
            if let Some(ty) = self.check_enum_variant_lit(type_name, fields, expr_id, span, locals)
            {
                return ty;
            }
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
            let bounds = info
                .fields
                .iter()
                .position(|(field_name, _)| field_name == name)
                .and_then(|index| info.field_refinements.get(index).cloned().flatten());
            if bounds.is_some() {
                let value_span = self
                    .hir
                    .exprs
                    .get(*value)
                    .map(|expr| expr.span)
                    .unwrap_or(span);
                self.check_refined_use(bounds.as_ref(), field_ty, *value, value_span);
            }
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

    fn check_enum_variant_lit(
        &mut self,
        type_name: SymId,
        fields: &[(SymId, HirExprId)],
        expr_id: HirExprId,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let text = self.resolve(type_name);
        let (enum_text, variant_text) = text.rsplit_once('.')?;
        let enum_sym = self.interner.intern(enum_text.trim());
        let variant_sym = self.interner.intern(variant_text.trim());
        let enum_id = self.enum_ids.get(&enum_sym).copied()?;
        let info = self.enums.get(enum_id)?.clone();
        let (variant_index, variant) = match info.variant(variant_sym) {
            Some((index, variant)) => (index, variant.clone()),
            None => {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!(
                        "enum `{}` has no variant `{}`",
                        self.resolve(info.name),
                        self.resolve(variant_sym)
                    ),
                );
                return Some(Ty::Error);
            }
        };
        let mut expected_fields = info.common_fields.clone();
        let mut has_unnamed = false;
        for (index, field_ty) in variant.fields.iter().enumerate() {
            match variant.field_names.get(index).copied().flatten() {
                Some(name) => expected_fields.push((name, field_ty.clone())),
                None => has_unnamed = true,
            }
        }
        if has_unnamed {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!(
                    "variant `{}` has positional fields and cannot use brace construction",
                    self.resolve(variant.name)
                ),
            );
            return Some(Ty::Error);
        }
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
        self.variant_calls.insert(expr_id, (enum_id, variant_index));
        Some(Ty::Enum(enum_id))
    }

    pub(super) fn check_tuple_lit(
        &mut self,
        elems: &[HirExprId],
        expected: &Option<Ty>,
        span: TextSpan,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let expected_elems = match expected {
            Some(Ty::Tuple(items)) => Some(items.clone()),
            _ => None,
        };
        if let Some(ty) = expected
            && *ty != Ty::Error
            && !matches!(ty, Ty::Tuple(_))
        {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "tuple literal requires a tuple type annotation",
            );
        }
        if let Some(items) = &expected_elems
            && items.len() != elems.len()
        {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!(
                    "expected tuple of {} element(s), found {}",
                    items.len(),
                    elems.len()
                ),
            );
        }
        let mut tys = Vec::with_capacity(elems.len());
        for (index, element) in elems.iter().enumerate() {
            let expected_elem = expected_elems
                .as_ref()
                .and_then(|items| items.get(index))
                .cloned();
            let actual = self.check_expr(*element, expected_elem.clone(), locals);
            if let Some(want) = expected_elem {
                self.require_type(actual.clone(), want, *element);
            }
            tys.push(actual);
        }
        Ty::Tuple(tys)
    }

    pub(super) fn check_array_lit(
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

    pub(super) fn check_array_repeat(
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
                interner: self.interner,
                target: self.target,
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
            Ok(crate::ty::ConstVal::Bool(_) | crate::ty::ConstVal::Symbol(_)) => {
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
}
