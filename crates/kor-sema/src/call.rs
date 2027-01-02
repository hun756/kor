//! Call checking: effect rows, error handling, and inout exclusivity.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{
    HirExprId, HirExprKind, HirGenericArg, PROFILE_GPU, ParamMode, ReceiverMode, TypeDeclKind,
};

use crate::Checker;
use crate::ownership::{LocalInfo, OwnershipState, PlaceSegment};
use crate::ty::{FunctionInfo, GenericArgVal, GenericParamInfo, Ty};

/// One call site: the expression it belongs to, its operands, its explicit
/// type arguments, and the span every diagnostic reported at the site uses.
pub(crate) struct CallSite<'a> {
    pub(crate) expr_id: HirExprId,
    pub(crate) span: TextSpan,
    pub(crate) args: &'a [HirExprId],
    pub(crate) arg_names: &'a [Option<SymId>],
    pub(crate) type_args: &'a [HirGenericArg],
}

impl<'a> CallSite<'a> {
    pub(crate) fn new(
        expr_id: HirExprId,
        span: TextSpan,
        args: &'a [HirExprId],
        arg_names: &'a [Option<SymId>],
        type_args: &'a [HirGenericArg],
    ) -> CallSite<'a> {
        CallSite {
            expr_id,
            span,
            args,
            arg_names,
            type_args,
        }
    }

    pub(crate) fn arg_name(&self, index: usize) -> Option<SymId> {
        self.arg_names.get(index).copied().flatten()
    }

    /// Maps source-order arguments to parameter positions, honoring named
    /// arguments. Invalid shapes are diagnosed separately by the checker.
    pub(crate) fn map_to_params(&self, param_names: &[SymId]) -> Vec<Option<HirExprId>> {
        let mut mapped = vec![None; param_names.len()];
        let mut next_positional = 0usize;
        let mut seen_named = false;
        for (index, arg) in self.args.iter().enumerate() {
            match self.arg_name(index) {
                None => {
                    if seen_named {
                        continue;
                    }
                    if let Some(slot) = mapped.get_mut(next_positional) {
                        *slot = Some(*arg);
                    }
                    next_positional += 1;
                }
                Some(name) => {
                    seen_named = true;
                    if let Some(position) =
                        param_names.iter().position(|candidate| *candidate == name)
                        && mapped[position].is_none()
                    {
                        mapped[position] = Some(*arg);
                    }
                }
            }
        }
        mapped
    }
}

impl Checker<'_> {
    pub(crate) fn check_call(
        &mut self,
        callee: SymId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        if let Some(ty) = self.check_intrinsic_call(callee, site, locals) {
            return ty;
        }
        if self.resolve(callee) == "consume" {
            if site.args.len() != 1 {
                self.error(
                    DiagCode::TypeMismatch,
                    site.span,
                    "consume expects exactly one move argument",
                );
                return Ty::Void;
            }
            let arg = site.args[0];
            let is_move = self
                .hir
                .exprs
                .get(arg)
                .is_some_and(|expr| matches!(expr.kind, HirExprKind::Move(_)));
            if !is_move {
                self.error(
                    DiagCode::ImplicitCopyOfMoveOnly,
                    site.span,
                    "consume requires an explicit move",
                );
            }
            let _ = self.check_expr(arg, None, locals);
            return Ty::Void;
        }
        let unit_name = self.resolve(callee);
        if let Some(unit_ty) = self.units.get(&unit_name).cloned() {
            if site.args.len() != 1 {
                self.error(
                    DiagCode::TypeMismatch,
                    site.span,
                    "unit constructor expects exactly one scalar argument",
                );
                return Ty::Error;
            }
            let backing = match &unit_ty {
                Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => (**backing).clone(),
                _ => return Ty::Error,
            };
            let actual = self.check_expr(site.args[0], Some(backing.clone()), locals);
            self.require_type(actual, backing, site.args[0]);
            return unit_ty;
        }
        let Some(info) = self.functions.get(&callee).cloned() else {
            if let Some(type_id) = self.type_ids.get(&callee).copied()
                && let Some(type_info) = self.types.get(type_id).cloned()
                && type_info.kind == TypeDeclKind::Distinct
            {
                if type_info.fields.len() != 1 || self.resolve(type_info.fields[0].0) != "value" {
                    self.error(
                        DiagCode::TypeMismatch,
                        site.span,
                        format!(
                            "distinct struct `{}` has no tuple constructor; use a struct literal",
                            self.resolve(callee)
                        ),
                    );
                    return Ty::Aggregate(type_id);
                }
                if site.args.len() != 1 || site.arg_name(0).is_some() {
                    self.error(
                        DiagCode::TypeMismatch,
                        site.span,
                        format!(
                            "distinct struct constructor `{}` expects one positional base value",
                            self.resolve(callee)
                        ),
                    );
                    for arg in site.args {
                        let _ = self.check_expr(*arg, None, locals);
                    }
                    return Ty::Aggregate(type_id);
                }
                let base_ty = type_info.fields[0].1.clone();
                let actual = self.check_expr(site.args[0], Some(base_ty.clone()), locals);
                self.require_type(actual, base_ty, site.args[0]);
                return Ty::Aggregate(type_id);
            }
            self.error(
                DiagCode::UndefinedSymbol,
                site.span,
                format!("undefined function `{}`", self.resolve(callee)),
            );
            return Ty::Error;
        };
        if self.current_func == Some(callee) && self.profiles.contains(PROFILE_GPU) {
            self.error(
                DiagCode::ProfileConstructForbidden,
                site.span,
                "gpu profile forbids direct recursion",
            );
        }
        if (info.is_extern || info.is_raw) && !self.in_raw_context {
            self.error(
                DiagCode::RawOperationRequiresRawContext,
                site.span,
                format!("calling `{}` requires a raw context", self.resolve(callee)),
            );
        }
        if !info.generic_params.is_empty() {
            let concrete = self.resolve_generic_args(&info, site, locals);
            for (arg, param) in concrete.iter().zip(info.generic_params.iter()) {
                if let (GenericArgVal::Ty(ty), GenericParamInfo::Type { bounds, .. }) = (arg, param)
                {
                    self.check_bounds(ty, bounds, site.span);
                }
            }
            self.instantiated_calls
                .insert(site.expr_id, concrete.clone());
            let substituted = info.substituted(&concrete);
            self.check_signature(&substituted, site, locals);
            return substituted.ret;
        }
        self.check_signature(&info, site, locals);
        info.ret
    }

    fn check_intrinsic_call(
        &mut self,
        callee: SymId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let name = self.resolve(callee);
        let expr_id = site.expr_id;
        let span = site.span;
        let type_args = site.type_args;
        let args = site.args;
        match name.as_str() {
            "sizeOf" | "alignOf" => {
                let Some(inner) = self.intrinsic_type_arg(type_args, span) else {
                    return Some(Ty::Error);
                };
                self.instantiated_calls
                    .insert(expr_id, vec![GenericArgVal::Ty(inner)]);
                Some(Ty::Usize)
            }
            "ptrNull" => {
                self.require_raw_context(span, &name);
                let Some(inner) = self.intrinsic_type_arg(type_args, span) else {
                    return Some(Ty::Error);
                };
                self.instantiated_calls
                    .insert(expr_id, vec![GenericArgVal::Ty(inner.clone())]);
                Some(Ty::Ptr {
                    inner: Box::new(inner),
                    mutable: true,
                    many: false,
                })
            }
            "ptrIsNull" => {
                self.require_raw_context(span, &name);
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let _ = pointer;
                Some(Ty::Bool)
            }
            "ptrCast" => {
                self.require_raw_context(span, &name);
                let Some(target) = self.intrinsic_type_arg(type_args, span) else {
                    return Some(Ty::Error);
                };
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let Ty::Ptr { mutable, many, .. } = pointer else {
                    return Some(Ty::Error);
                };
                self.instantiated_calls
                    .insert(expr_id, vec![GenericArgVal::Ty(target.clone())]);
                Some(Ty::Ptr {
                    inner: Box::new(target),
                    mutable,
                    many,
                })
            }
            "ptrAdd" => {
                self.require_raw_context(span, &name);
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let Ty::Ptr {
                    inner,
                    mutable,
                    many,
                } = pointer
                else {
                    return Some(Ty::Error);
                };
                let Some(index) = args.get(1) else {
                    self.error(DiagCode::TypeMismatch, span, "ptrAdd expects two arguments");
                    return Some(Ty::Error);
                };
                let actual = self.check_expr(*index, Some(Ty::Usize), locals);
                self.require_type(actual, Ty::Usize, *index);
                Some(Ty::Ptr {
                    inner,
                    mutable,
                    many,
                })
            }
            "ptrSlice" => {
                self.require_raw_context(span, &name);
                let Some(inner) = self.intrinsic_type_arg(type_args, span) else {
                    return Some(Ty::Error);
                };
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let Ty::Ptr {
                    inner: pointer_inner,
                    ..
                } = pointer
                else {
                    return Some(Ty::Error);
                };
                if *pointer_inner != inner {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "ptrSlice pointee type does not match the slice element",
                    );
                    return Some(Ty::Error);
                }
                let Some(length) = args.get(1) else {
                    self.error(DiagCode::TypeMismatch, span, "ptrSlice expects a length");
                    return Some(Ty::Error);
                };
                let actual = self.check_expr(*length, Some(Ty::Usize), locals);
                self.require_type(actual, Ty::Usize, *length);
                self.instantiated_calls
                    .insert(expr_id, vec![GenericArgVal::Ty(inner.clone())]);
                Some(Ty::Slice {
                    elem: Box::new(inner),
                    mutable: false,
                })
            }
            "ptrRead" => {
                self.require_raw_context(span, &name);
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let Ty::Ptr { inner, .. } = pointer else {
                    return Some(Ty::Error);
                };
                Some(*inner)
            }
            "ptrWrite" => {
                self.require_raw_context(span, &name);
                let Some(pointer) = self.single_pointer_arg(args, span, &name, locals) else {
                    return Some(Ty::Error);
                };
                let Ty::Ptr { inner, mutable, .. } = pointer else {
                    return Some(Ty::Error);
                };
                if !mutable {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "ptrWrite requires a mutable pointer",
                    );
                    return Some(Ty::Error);
                }
                let Some(value) = args.get(1) else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "ptrWrite expects two arguments",
                    );
                    return Some(Ty::Error);
                };
                let actual = self.check_expr(*value, Some((*inner).clone()), locals);
                self.require_type(actual, *inner, *value);
                Some(Ty::Void)
            }
            _ => None,
        }
    }

    fn intrinsic_type_arg(&mut self, type_args: &[HirGenericArg], span: TextSpan) -> Option<Ty> {
        if type_args.len() != 1 {
            self.error(
                DiagCode::GenericArityMismatch,
                span,
                "intrinsic expects exactly one type argument",
            );
            return None;
        }
        match &type_args[0] {
            HirGenericArg::Type(summary) => Some(self.ty_from_summary(Some(summary))),
            HirGenericArg::Int(_) | HirGenericArg::Bool(_) => {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "intrinsic expects a type argument",
                );
                None
            }
        }
    }

    fn single_pointer_arg(
        &mut self,
        args: &[HirExprId],
        span: TextSpan,
        intrinsic: &str,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let Some(arg) = args.first() else {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!("{intrinsic} expects a pointer argument"),
            );
            return None;
        };
        let ty = self.check_expr(*arg, None, locals);
        if !matches!(ty, Ty::Ptr { .. } | Ty::Error) {
            self.error(
                DiagCode::InvalidPointerOp,
                span,
                format!("{intrinsic} requires a raw pointer operand"),
            );
            return None;
        }
        Some(ty)
    }

    fn require_raw_context(&mut self, span: TextSpan, operation: &str) {
        if !self.in_raw_context {
            self.error(
                DiagCode::RawOperationRequiresRawContext,
                span,
                format!("`{operation}` requires a raw context"),
            );
        }
    }

    pub(crate) fn check_method_call(
        &mut self,
        receiver: HirExprId,
        method: SymId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let span = site.span;
        let hir = self.hir;
        let receiver_expr = hir.exprs.get(receiver);
        let explicit_move =
            receiver_expr.is_some_and(|expr| matches!(expr.kind, HirExprKind::Move(_)));
        let target = match receiver_expr.map(|expr| &expr.kind) {
            Some(HirExprKind::Move(inner)) => *inner,
            _ => receiver,
        };
        let method_name = self.resolve(method);
        if method_name == "fromAddr" && self.is_ptr_module_receiver(target, locals) {
            return self.check_from_addr_method(site, locals);
        }
        if self.resolve(method) == "truncToI32" {
            let receiver_ty = self.check_expr(target, None, locals);
            if receiver_ty == Ty::Error {
                return Ty::Error;
            }
            if !matches!(receiver_ty, Ty::F32 | Ty::F64) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "truncToI32 requires an f32 or f64 receiver",
                );
                return Ty::Error;
            }
            return Ty::I32;
        }
        if let Some(target_ty) = match self.resolve(method).as_str() {
            "toI8" => Some(Ty::I8),
            "toI32" => Some(Ty::I32),
            "toI64" => Some(Ty::I64),
            "toI128" => Some(Ty::I128),
            "toU8" => Some(Ty::U8),
            "toU32" => Some(Ty::U32),
            "toU64" => Some(Ty::U64),
            "toU128" => Some(Ty::U128),
            "toIsize" => Some(Ty::Isize),
            "toUsize" => Some(Ty::Usize),
            _ => None,
        } {
            let receiver_ty = self.check_expr(target, None, locals);
            if receiver_ty == Ty::Error {
                return Ty::Error;
            }
            if !receiver_ty.is_integer() {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "integer conversion requires an integer receiver",
                );
                return Ty::Error;
            }
            return target_ty;
        }
        if !explicit_move
            && let Some(HirExprKind::LocalRef(name)) = receiver_expr.map(|expr| &expr.kind)
            && self.enum_ids.contains_key(name)
            && !locals.contains_key(name)
        {
            return self.check_variant_construct(*name, method, site, locals);
        }
        let static_inst = match receiver_expr.map(|expr| &expr.kind) {
            Some(HirExprKind::TypeInst { base, type_args }) => {
                match self.hir.exprs.get(*base).map(|expr| &expr.kind) {
                    Some(HirExprKind::LocalRef(name)) if self.type_ids.contains_key(name) => {
                        Some((*name, type_args.clone()))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if !explicit_move && let Some((name, inst_args)) = static_inst {
            return self
                .check_static_method_generic(name, &inst_args, method, receiver, site, locals);
        }
        if !explicit_move
            && let Some(HirExprKind::LocalRef(name)) = receiver_expr.map(|expr| &expr.kind)
            && self.module_aliases.contains(name)
        {
            let Some(function) = self.module_functions.get(&(*name, method)).cloned() else {
                self.error(
                    DiagCode::UndefinedSymbol,
                    span,
                    format!(
                        "module `{}` has no exported function `{}`",
                        self.resolve(*name),
                        self.resolve(method)
                    ),
                );
                return Ty::Error;
            };
            let info = self.imported_check_info(&function);
            self.check_signature(&info, site, locals);
            return info.ret;
        }
        if !explicit_move
            && let Some(HirExprKind::LocalRef(name)) = receiver_expr.map(|expr| &expr.kind)
            && self.type_ids.contains_key(name)
            && !locals.contains_key(name)
        {
            return self.check_static_method_call(*name, method, site, locals);
        }

        let receiver_ty = self.check_expr(target, None, locals);
        if matches!(receiver_ty, Ty::Ptr { .. })
            && let Some(ty) =
                self.check_pointer_method(target, &method_name, &receiver_ty, site, locals)
        {
            return ty;
        }
        if let Ty::TypeParam {
            bounds,
            allowed_methods,
            ..
        } = &receiver_ty
        {
            // RFC-0017 Phase 2 POLA: only methods named in the projected
            // capability slice may be invoked on this parameter.
            let denied_slice = allowed_methods.as_ref().and_then(|allowed| {
                if allowed.contains(&method) {
                    return None;
                }
                let interface = bounds
                    .first()
                    .map(|bound| self.resolve(*bound))
                    .unwrap_or_default();
                let methods = allowed
                    .iter()
                    .map(|name| self.resolve(*name))
                    .collect::<Vec<_>>();
                Some(format!("{interface}.{{{}}}", methods.join(", ")))
            });
            if let Some(slice) = denied_slice {
                self.error(
                    DiagCode::UnsatisfiedGenericBound,
                    span,
                    format!(
                        "method `{}` is not in projected capability slice `{slice}`",
                        self.resolve(method)
                    ),
                );
                return Ty::Error;
            }
            let bounds = bounds.clone();
            for bound in &bounds {
                if let Some(interface) = self.interfaces.get(bound).cloned()
                    && let Some(required) = interface.method(method).cloned()
                {
                    let info = FunctionInfo {
                        is_raw: false,
                        is_extern: false,
                        params: required.signature.params.clone(),
                        param_modes: required.signature.param_modes.clone(),
                        param_names: required.signature.param_names.clone(),
                        ret: required.signature.ret.clone(),
                        allowed: required.signature.allowed_effects.clone(),
                        forbidden: required.signature.forbidden_effects.clone(),
                        error_effects: required.signature.error_effects.clone(),
                        error_symbols: BTreeSet::new(),
                        profiles: kor_hir::ProfileSet::default(),
                        receiver_mode: required.receiver_mode.clone(),
                        generic_params: Vec::new(),
                        param_refinements: Vec::new(),
                        portable_where: Vec::new(),
                        where_conds: Vec::new(),
                    };
                    self.check_signature(&info, site, locals);
                    return info.ret;
                }
            }
            self.error(
                DiagCode::UnsatisfiedGenericBound,
                span,
                format!(
                    "method `{}` is not declared by any bound of this type parameter",
                    self.resolve(method)
                ),
            );
            return Ty::Error;
        }
        if let Ty::GenericApp {
            base,
            args: concrete,
        } = &receiver_ty
            && let Some(owner) = self.types.get(*base).map(|info| info.name)
            && let Some(info) = self.methods.get(&(owner, method)).cloned()
        {
            if self.external_private_methods.contains(&(owner, method)) {
                self.error(
                    DiagCode::SymbolNotExported,
                    span,
                    format!(
                        "private method `{}` is not accessible outside its module",
                        self.resolve(method)
                    ),
                );
                return Ty::Error;
            }
            let substituted = info.substituted(concrete);
            let mode = info.receiver_mode.clone().unwrap_or(ReceiverMode::In);
            self.check_receiver_mode(mode, target, explicit_move, site, locals);
            if info.receiver_mode == Some(ReceiverMode::Static) {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "static method cannot be called through a value receiver",
                );
                return Ty::Error;
            }
            self.check_signature(&substituted, site, locals);
            return substituted.ret;
        }
        let Some(owner) = self.type_info(&receiver_ty).map(|info| info.name) else {
            if receiver_ty != Ty::Error {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "method call requires an aggregate receiver",
                );
            }
            return Ty::Error;
        };
        let Some(info) = self.methods.get(&(owner, method)).cloned() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!(
                    "undefined method `{}` on type `{}`",
                    self.resolve(method),
                    self.resolve(owner)
                ),
            );
            return Ty::Error;
        };
        if self.external_private_methods.contains(&(owner, method)) {
            self.error(
                DiagCode::SymbolNotExported,
                span,
                format!(
                    "private method `{}` is not accessible outside its module",
                    self.resolve(method)
                ),
            );
            return Ty::Error;
        }
        let mode = info.receiver_mode.clone().unwrap_or(ReceiverMode::In);
        self.check_receiver_mode(mode, target, explicit_move, site, locals);

        if info.receiver_mode == Some(ReceiverMode::Static) {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "static method cannot be called through a value receiver",
            );
            return Ty::Error;
        }
        self.check_signature(&info, site, locals);
        info.ret
    }

    fn is_ptr_module_receiver(
        &self,
        target: HirExprId,
        locals: &BTreeMap<SymId, LocalInfo>,
    ) -> bool {
        matches!(
            self.hir.exprs.get(target).map(|expr| &expr.kind),
            Some(HirExprKind::LocalRef(name))
                if self.resolve(*name) == "ptr" && !locals.contains_key(name)
        )
    }

    fn simple_local_root(&self, target: HirExprId) -> Option<SymId> {
        let path = self.place_path(target)?;
        path.segments.is_empty().then_some(path.root)
    }

    fn check_from_addr_method(
        &mut self,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let span = site.span;
        self.require_raw_context(span, "ptr.fromAddr");
        let Some(target) = self.intrinsic_type_arg(site.type_args, span) else {
            return Ty::Error;
        };
        if site.args.len() != 1 {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "ptr.fromAddr expects one address argument",
            );
            return Ty::Error;
        }
        let actual = self.check_expr(site.args[0], Some(Ty::Usize), locals);
        self.require_type(actual, Ty::Usize, site.args[0]);
        self.instantiated_calls
            .insert(site.expr_id, vec![GenericArgVal::Ty(target.clone())]);
        Ty::Option(Box::new(Ty::Ptr {
            inner: Box::new(target),
            mutable: true,
            many: false,
        }))
    }

    fn check_pointer_len_arg(
        &mut self,
        site: &CallSite<'_>,
        method: &str,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> bool {
        let Some(length) = site.args.first() else {
            self.error(
                DiagCode::TypeMismatch,
                site.span,
                format!("{method} expects a length argument"),
            );
            return false;
        };
        let actual = self.check_expr(*length, Some(Ty::Usize), locals);
        self.require_type(actual, Ty::Usize, *length);
        site.args.len() == 1
    }

    fn check_pointer_method(
        &mut self,
        target: HirExprId,
        method: &str,
        receiver_ty: &Ty,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Option<Ty> {
        let span = site.span;
        let Ty::Ptr {
            inner,
            mutable,
            many,
        } = receiver_ty.clone()
        else {
            return None;
        };
        let inner = *inner;
        match method {
            "addr" => {
                if !site.args.is_empty() {
                    self.error(DiagCode::TypeMismatch, span, "addr expects no arguments");
                }
                Some(Ty::Usize)
            }
            "withAddr" => {
                if !self.check_pointer_len_arg(site, "withAddr", locals) {
                    return Some(Ty::Error);
                }
                Some(Ty::Option(Box::new(Ty::Ptr {
                    inner: Box::new(inner),
                    mutable,
                    many,
                })))
            }
            "wrappingAdd" => {
                if !many {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "wrappingAdd requires a multi-element pointer `T[*]` or `T ro[*]`; `T*` is a single-element pointer",
                    );
                    return Some(Ty::Error);
                }
                if !self.check_pointer_len_arg(site, "wrappingAdd", locals) {
                    return Some(Ty::Error);
                }
                Some(Ty::Option(Box::new(Ty::Ptr {
                    inner: Box::new(inner),
                    mutable,
                    many: true,
                })))
            }
            "writeInit" => {
                self.require_raw_context(span, "writeInit");
                if !mutable {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "writeInit requires a mutable pointer",
                    );
                    return Some(Ty::Error);
                }
                let Some(arg) = site.args.first() else {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "writeInit expects a value argument",
                    );
                    return Some(Ty::Error);
                };
                let is_move = matches!(
                    self.hir.exprs.get(*arg).map(|expr| &expr.kind),
                    Some(HirExprKind::Move(_))
                );
                if !is_move && self.is_move_only_ty(&inner) {
                    self.error(
                        DiagCode::ImplicitCopyOfMoveOnly,
                        span,
                        "writeInit requires an explicit move for a move-only value",
                    );
                }
                let actual = self.check_expr(*arg, Some(inner.clone()), locals);
                self.require_type(actual, inner, *arg);
                if let Some(root) = self.simple_local_root(target) {
                    self.pointer_consumed.remove(&root);
                }
                Some(Ty::Void)
            }
            "readMove" => {
                self.require_raw_context(span, "readMove");
                if !mutable {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "readMove requires a mutable pointer",
                    );
                    return Some(Ty::Error);
                }
                if !site.args.is_empty() {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "readMove expects no arguments",
                    );
                }
                if let Some(root) = self.simple_local_root(target)
                    && !self.pointer_consumed.insert(root)
                {
                    self.error(
                        DiagCode::UseAfterMove,
                        span,
                        "value behind pointer was already moved or dropped",
                    );
                    return Some(Ty::Error);
                }
                Some(inner)
            }
            "dropInPlace" => {
                self.require_raw_context(span, "dropInPlace");
                if !mutable {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "dropInPlace requires a mutable pointer",
                    );
                    return Some(Ty::Error);
                }
                if !site.args.is_empty() {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "dropInPlace expects no arguments",
                    );
                }
                if let Some(root) = self.simple_local_root(target)
                    && !self.pointer_consumed.insert(root)
                {
                    self.error(
                        DiagCode::UseAfterMove,
                        span,
                        "value behind pointer was already moved or dropped",
                    );
                    return Some(Ty::Error);
                }
                Some(Ty::Void)
            }
            "cast" => {
                self.require_raw_context(span, "cast");
                let Some(target_ty) = self.intrinsic_type_arg(site.type_args, span) else {
                    return Some(Ty::Error);
                };
                if !site.args.is_empty() {
                    self.error(DiagCode::TypeMismatch, span, "cast expects no arguments");
                }
                self.instantiated_calls
                    .insert(site.expr_id, vec![GenericArgVal::Ty(target_ty.clone())]);
                Some(Ty::Ptr {
                    inner: Box::new(target_ty),
                    mutable,
                    many,
                })
            }
            "castMut" => {
                self.require_raw_context(span, "castMut");
                if !site.args.is_empty() {
                    self.error(DiagCode::TypeMismatch, span, "castMut expects no arguments");
                }
                Some(Ty::Ptr {
                    inner: Box::new(inner),
                    mutable: true,
                    many,
                })
            }
            "asSlice" => {
                self.require_raw_context(span, "asSlice");
                if !many {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "asSlice requires a multi-element pointer `T[*]` or `T ro[*]`; `T*` is a single-element pointer",
                    );
                    return Some(Ty::Error);
                }
                if !self.check_pointer_len_arg(site, "asSlice", locals) {
                    return Some(Ty::Error);
                }
                Some(Ty::Slice {
                    elem: Box::new(inner),
                    mutable: false,
                })
            }
            "asMutSlice" => {
                self.require_raw_context(span, "asMutSlice");
                if !(mutable && many) {
                    self.error(
                        DiagCode::InvalidPointerOp,
                        span,
                        "asMutSlice requires a writable multi-element pointer `T[*]`",
                    );
                    return Some(Ty::Error);
                }
                if !self.check_pointer_len_arg(site, "asMutSlice", locals) {
                    return Some(Ty::Error);
                }
                Some(Ty::Slice {
                    elem: Box::new(inner),
                    mutable: true,
                })
            }
            _ => None,
        }
    }

    fn check_receiver_mode(
        &mut self,
        mode: ReceiverMode,
        target: HirExprId,
        explicit_move: bool,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        let args = site.args;
        let span = site.span;
        let receiver_path = self.place_path(target);

        if let Some(path) = &receiver_path {
            if path.segments.is_empty() {
                if let Some(local) = locals.get(&path.root) {
                    if matches!(local.state, OwnershipState::Moved(_)) {
                        self.error(
                            DiagCode::ImplicitCopyOfMoveOnly,
                            span,
                            format!(
                                "`{}` was moved and cannot be used as a receiver",
                                self.resolve(path.root)
                            ),
                        );
                    }
                    if matches!(mode, ReceiverMode::Inout | ReceiverMode::InoutFields(_))
                        && !local.mutable
                    {
                        self.error(
                            DiagCode::AssignToImmutable,
                            span,
                            "method requires a mutable receiver",
                        );
                    }
                }
                if self.this_projection_violation(path) {
                    self.error(
                        DiagCode::FieldProjectionViolation,
                        span,
                        "`this` must not be used as a whole value inside an inout(...) method",
                    );
                }
            } else {
                if matches!(
                    mode,
                    ReceiverMode::Inout | ReceiverMode::InoutFields(_) | ReceiverMode::Move
                ) && let Some(local) = locals.get(&path.root)
                    && !local.mutable
                {
                    self.error(
                        DiagCode::AssignToImmutable,
                        span,
                        format!(
                            "cannot mutate a field of immutable input `{}`",
                            self.resolve(path.root)
                        ),
                    );
                }
                if self.this_projection_violation(path) {
                    self.error(
                        DiagCode::FieldProjectionViolation,
                        span,
                        "field is outside the declared inout(...) projection",
                    );
                }
            }
        }

        if mode == ReceiverMode::Move {
            if !explicit_move {
                self.error(
                    DiagCode::ImplicitCopyOfMoveOnly,
                    span,
                    "move method requires an explicit move receiver",
                );
            }
            self.move_root(target, span, locals);
        }

        if let Some(path) = &receiver_path {
            let mut arg_paths = Vec::new();
            for arg in args {
                if let Some(arg_path) = self.place_path(*arg) {
                    arg_paths.push(arg_path);
                }
            }
            let conflict = match &mode {
                ReceiverMode::Inout => arg_paths
                    .iter()
                    .any(|arg_path| Self::paths_overlap(path, arg_path)),
                ReceiverMode::InoutFields(allowed) => arg_paths.iter().any(|arg_path| {
                    arg_path.root == path.root
                        && arg_path
                            .segments
                            .first()
                            .is_some_and(|segment| match segment {
                                PlaceSegment::Field(field) => allowed.contains(field),
                                PlaceSegment::ConstIndex(_) | PlaceSegment::DynIndex => false,
                            })
                }),
                _ => false,
            };
            if conflict {
                self.error(
                    DiagCode::ExclusivityViolation,
                    span,
                    "overlapping inout receiver and argument paths",
                );
            }
        }
    }

    fn check_variant_construct(
        &mut self,
        enum_name: SymId,
        variant: SymId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let args = site.args;
        let expr_id = site.expr_id;
        let span = site.span;
        let Some(enum_id) = self.enum_ids.get(&enum_name).copied() else {
            return Ty::Error;
        };
        let Some(info) = self.enums.get(enum_id).cloned() else {
            return Ty::Error;
        };
        let Some((index, variant_info)) = info
            .variant(variant)
            .map(|(index, variant)| (index, variant.clone()))
        else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!(
                    "enum `{}` has no variant `{}`",
                    self.resolve(enum_name),
                    self.resolve(variant)
                ),
            );
            return Ty::Error;
        };
        if variant_info.fields.len() != args.len() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                format!(
                    "variant `{}` expects {} field(s), found {}",
                    self.resolve(variant),
                    variant_info.fields.len(),
                    args.len()
                ),
            );
        }
        for (arg, field_ty) in args.iter().zip(&variant_info.fields) {
            let actual = self.check_expr(*arg, Some(field_ty.clone()), locals);
            self.require_type(actual, field_ty.clone(), *arg);
        }
        self.variant_calls.insert(expr_id, (enum_id, index));
        Ty::Enum(enum_id)
    }

    fn check_static_method_generic(
        &mut self,
        type_name: SymId,
        type_args: &[HirGenericArg],
        method: SymId,
        receiver: HirExprId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let span = site.span;
        let Some(type_id) = self.type_ids.get(&type_name).copied() else {
            return Ty::Error;
        };
        let Some(info) = self.types.get(type_id).cloned() else {
            return Ty::Error;
        };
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
        let mut concrete = Vec::with_capacity(type_args.len());
        for (param, arg) in info.generic_params.iter().zip(type_args) {
            let value = self.resolve_explicit_arg(param, arg, span);
            if let (GenericParamInfo::Type { bounds, .. }, GenericArgVal::Ty(ty)) = (param, &value)
            {
                self.check_bounds(ty, bounds, span);
            }
            concrete.push(value);
        }
        self.instantiated_types.insert(receiver, concrete.clone());
        let Some(method_info) = self.methods.get(&(type_name, method)).cloned() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("undefined method `{}`", self.resolve(method)),
            );
            return Ty::Error;
        };
        let substituted = method_info.substituted(&concrete);
        self.check_signature(&substituted, site, locals);
        substituted.ret
    }

    fn check_static_method_call(
        &mut self,
        type_name: SymId,
        method: SymId,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) -> Ty {
        let span = site.span;
        let Some(info) = self.methods.get(&(type_name, method)).cloned() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!(
                    "undefined method `{}` on type `{}`",
                    self.resolve(method),
                    self.resolve(type_name)
                ),
            );
            return Ty::Error;
        };
        if self.external_private_methods.contains(&(type_name, method)) {
            self.error(
                DiagCode::SymbolNotExported,
                span,
                format!(
                    "private method `{}` is not accessible outside its module",
                    self.resolve(method)
                ),
            );
            return Ty::Error;
        }
        if info.receiver_mode != Some(ReceiverMode::Static) {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "non-static method cannot be called through the type name",
            );
            return Ty::Error;
        }
        self.check_signature(&info, site, locals);
        info.ret
    }

    fn validate_call_args(
        &mut self,
        info: &FunctionInfo,
        site: &CallSite<'_>,
    ) -> Vec<Option<HirExprId>> {
        let args = site.args;
        let span = site.span;
        if args.len() != info.params.len() {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "call argument count does not match the callee",
            );
        }
        let mut mapped = vec![None; info.params.len()];
        let mut next_positional = 0usize;
        let mut seen_named = false;
        let mut bad_named = false;
        for (index, arg) in args.iter().enumerate() {
            match site.arg_name(index) {
                None => {
                    if seen_named {
                        self.error(
                            DiagCode::TypeMismatch,
                            span,
                            "positional argument cannot follow a named argument",
                        );
                        bad_named = true;
                        continue;
                    }
                    if let Some(slot) = mapped.get_mut(next_positional) {
                        *slot = Some(*arg);
                    }
                    next_positional += 1;
                }
                Some(name) => {
                    seen_named = true;
                    if let Some(position) = info
                        .param_names
                        .iter()
                        .position(|candidate| *candidate == name)
                    {
                        if mapped[position].is_some() {
                            self.error(
                                DiagCode::TypeMismatch,
                                span,
                                format!(
                                    "duplicate argument for parameter `{}`",
                                    self.resolve(name)
                                ),
                            );
                            bad_named = true;
                        } else {
                            mapped[position] = Some(*arg);
                        }
                    } else {
                        self.error(
                            DiagCode::UndefinedSymbol,
                            span,
                            format!("unknown named argument `{}`", self.resolve(name)),
                        );
                        bad_named = true;
                    }
                }
            }
        }
        if !bad_named && args.len() == info.params.len() && mapped.iter().any(Option::is_none) {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "call is missing a required argument",
            );
        }
        mapped
    }

    fn check_signature(
        &mut self,
        info: &FunctionInfo,
        site: &CallSite<'_>,
        locals: &mut BTreeMap<SymId, LocalInfo>,
    ) {
        let span = site.span;
        if !info.error_effects.is_empty() {
            self.observed_errors
                .extend(info.error_effects.iter().copied());
        }
        let non_error_allowed = info
            .allowed
            .difference(&info.error_symbols)
            .copied()
            .collect::<BTreeSet<_>>();
        self.check_realm_effects(span, &non_error_allowed);
        if self.in_destroy_contract {
            let error_violation = !info.error_effects.is_empty() && self.catch_depth == 0;
            let effect_violation = info.allowed.iter().any(|symbol| {
                let name = self.resolve(*symbol);
                matches!(
                    name.as_str(),
                    "Alloc.Heap"
                        | "Alloc"
                        | "Unbounded"
                        | "Blocking"
                        | "Suspend"
                        | "Spawn"
                        | "Io.Console"
                ) || name.starts_with("Alloc.")
            });
            if error_violation || effect_violation {
                self.error(
                    DiagCode::EffectPropertyForbidden,
                    span,
                    "destroy contract requires `! never` and forbids { Alloc.Heap, Unbounded, Blocking, Suspend, Spawn }",
                );
            }
        } else {
            if !info.error_effects.is_empty() && self.catch_depth == 0 {
                if self.try_depth > 0 {
                    for effect in &info.error_effects {
                        if !self.error_effects.contains(effect) {
                            self.error(
                                DiagCode::UnhandledEffect,
                                span,
                                "callee error effect must be declared by the caller",
                            );
                        }
                    }
                } else {
                    self.error(
                        DiagCode::UnhandledErrorCall,
                        span,
                        "error-returning call must be wrapped in try or catch",
                    );
                }
            }
            if non_error_allowed.difference(&self.allowed).next().is_some() {
                self.error(
                    DiagCode::UnhandledEffect,
                    span,
                    "callee requires an effect not declared by the caller",
                );
            }
            if info.allowed.intersection(&self.forbidden).next().is_some() {
                self.error(
                    DiagCode::EffectCeilingBreach,
                    span,
                    "callee effect violates the caller's negative ceiling",
                );
            }
        }
        let mapped_args = self.validate_call_args(info, site);

        let mut arg_paths = Vec::new();
        for (index, arg) in mapped_args.iter().enumerate() {
            let Some(arg) = *arg else {
                continue;
            };
            let mode = info
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            if let Some(path) = self.place_path(arg) {
                if self.this_projection_violation(&path) {
                    self.error(
                        DiagCode::FieldProjectionViolation,
                        self.hir
                            .exprs
                            .get(arg)
                            .map(|expr| expr.span)
                            .unwrap_or(span),
                        "`this` or a projected field is passed outside the inout(...) list",
                    );
                }
                if matches!(mode, ParamMode::Inout)
                    && let Some(local) = locals.get(&path.root)
                    && !local.mutable
                {
                    self.error(
                        DiagCode::AssignToImmutable,
                        self.hir
                            .exprs
                            .get(arg)
                            .map(|expr| expr.span)
                            .unwrap_or(span),
                        "cannot pass an immutable place by inout/out",
                    );
                }
                arg_paths.push((path, mode));
            }
        }
        for left in 0..arg_paths.len() {
            for right in (left + 1)..arg_paths.len() {
                let (left_path, left_mode) = &arg_paths[left];
                let (right_path, right_mode) = &arg_paths[right];
                if (matches!(left_mode, ParamMode::Inout) || matches!(right_mode, ParamMode::Inout))
                    && Self::paths_overlap(left_path, right_path)
                {
                    self.error(
                        DiagCode::ExclusivityViolation,
                        span,
                        "overlapping inout/out arguments",
                    );
                }
            }
        }

        for (index, arg) in mapped_args.iter().enumerate() {
            let Some(arg) = *arg else {
                continue;
            };
            let Some(expected) = info.params.get(index) else {
                continue;
            };
            let mode = info
                .param_modes
                .get(index)
                .copied()
                .unwrap_or(ParamMode::In);
            let is_move = self
                .hir
                .exprs
                .get(arg)
                .is_some_and(|expr| matches!(expr.kind, HirExprKind::Move(_)));
            if mode == ParamMode::Move && self.is_move_only_ty(expected) && !is_move {
                self.error(
                    DiagCode::ImplicitCopyOfMoveOnly,
                    span,
                    "move-only argument requires an explicit move",
                );
            }
            let actual = self.check_expr(arg, Some(expected.clone()), locals);
            let inout_read_only_slice = matches!(mode, ParamMode::Inout)
                && matches!(actual, Ty::Slice { mutable: false, .. })
                && matches!(expected, Ty::Slice { mutable: true, .. });
            if inout_read_only_slice {
                continue;
            }
            self.require_type(actual, expected.clone(), arg);
            let bounds = info.param_refinements.get(index).cloned().flatten();
            if bounds.is_some() {
                let arg_span = self
                    .hir
                    .exprs
                    .get(arg)
                    .map(|expr| expr.span)
                    .unwrap_or(span);
                self.check_refined_use(bounds.as_ref(), expected, arg, arg_span);
            }
        }
    }
}
