//! Interface conformance (E0251) and generic bound validation helpers.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::{SymId, TextSpan};
use kor_diag::DiagCode;
use kor_hir::{HirGenericArg, ItemTree, ReceiverMode, TypeRefSummary};

use crate::Checker;
use crate::ty::{ForwardMethodInfo, FunctionInfo, Ty};

fn summary_has_projection(ty: &TypeRefSummary) -> bool {
    if ty.projected_methods.is_some() && !ty.is_dyn {
        return true;
    }
    if let Some(elements) = &ty.tuple
        && elements.iter().any(summary_has_projection)
    {
        return true;
    }
    ty.type_args.iter().any(|arg| match arg {
        HirGenericArg::Type(inner) => summary_has_projection(inner),
        HirGenericArg::Int(_) | HirGenericArg::Bool(_) => false,
    })
}

fn type_ref_mentions_self(ty: &TypeRefSummary) -> bool {
    if ty.name.trim() == "Self" {
        return true;
    }
    if ty
        .tuple
        .as_ref()
        .is_some_and(|elements| elements.iter().any(type_ref_mentions_self))
    {
        return true;
    }
    ty.type_args.iter().any(|arg| match arg {
        HirGenericArg::Type(inner) => type_ref_mentions_self(inner),
        HirGenericArg::Int(_) | HirGenericArg::Bool(_) => false,
    })
}

impl Checker<'_> {
    pub(crate) fn check_forwards(&mut self, item_tree: &ItemTree) {
        let mut claimed: BTreeMap<SymId, BTreeSet<SymId>> = BTreeMap::new();
        for decl in &item_tree.types {
            let Some(type_id) = self.type_ids.get(&decl.name).copied() else {
                continue;
            };
            let owner = decl.name;
            let own_methods = decl
                .methods
                .iter()
                .map(|method| method.name)
                .collect::<BTreeSet<_>>();
            for field in &decl.fields {
                let Some(targets) = &field.forward else {
                    continue;
                };
                if targets.is_empty() {
                    self.error(
                        DiagCode::ForwardWithoutInterface,
                        decl.span,
                        format!(
                            "field `{}` uses 'forward' without an interface list",
                            self.resolve(field.name)
                        ),
                    );
                    continue;
                }
                let field_ty = self.types.get(type_id).and_then(|info| {
                    info.fields
                        .iter()
                        .find(|(name, _)| *name == field.name)
                        .map(|(_, ty)| ty.clone())
                });
                for target in targets {
                    let iface_text = target.name.trim();
                    let iface_sym = self.interner.intern(iface_text);
                    if !self.interfaces.contains_key(&iface_sym) {
                        self.error(
                            DiagCode::TypeMismatch,
                            decl.span,
                            format!("forward target `{iface_text}` is not an interface"),
                        );
                        continue;
                    }
                    let Some(iface_decl) = item_tree
                        .interfaces
                        .iter()
                        .find(|interface| interface.name == iface_sym)
                        .cloned()
                    else {
                        self.error(
                            DiagCode::TypeMismatch,
                            decl.span,
                            format!("forward target `{iface_text}` is not an interface"),
                        );
                        continue;
                    };
                    let mut rule_error = false;
                    for method in &iface_decl.methods {
                        let mentions_self =
                            method.ret_ty.as_ref().is_some_and(type_ref_mentions_self)
                                || method
                                    .params
                                    .iter()
                                    .any(|param| type_ref_mentions_self(&param.ty));
                        if mentions_self {
                            self.error(
                                DiagCode::ForwardSelfMethod,
                                decl.span,
                                format!(
                                    "forwarded interface method `{}` returns bare `Self` and cannot be forwarded",
                                    self.resolve(method.name)
                                ),
                            );
                            rule_error = true;
                        }
                        if method.receiver_mode == Some(ReceiverMode::Move) {
                            self.error(
                                DiagCode::ForwardMoveThis,
                                decl.span,
                                format!(
                                    "forwarded interface method `{}` uses `move this` and cannot be forwarded",
                                    self.resolve(method.name)
                                ),
                            );
                            rule_error = true;
                        }
                    }
                    if rule_error {
                        continue;
                    }
                    let mut conflict = false;
                    for method in &iface_decl.methods {
                        let already_claimed = claimed
                            .get(&owner)
                            .is_some_and(|names| names.contains(&method.name));
                        if own_methods.contains(&method.name) || already_claimed {
                            self.error(
                                DiagCode::ForwardPartialOverride,
                                decl.span,
                                format!(
                                    "forwarded interface `{}` member `{}` conflicts with a manual or duplicate forward",
                                    self.resolve(iface_sym),
                                    self.resolve(method.name)
                                ),
                            );
                            conflict = true;
                        }
                    }
                    if conflict {
                        continue;
                    }
                    let Some(field_ty) = field_ty.clone() else {
                        self.error(
                            DiagCode::TypeMismatch,
                            decl.span,
                            format!(
                                "forward field `{}` has no resolved type",
                                self.resolve(field.name)
                            ),
                        );
                        continue;
                    };
                    if !self.type_conforms(&field_ty, iface_sym) {
                        self.error(
                            DiagCode::InterfaceMethodMissing,
                            decl.span,
                            format!(
                                "forward field `{}` type does not implement interface `{}`",
                                self.resolve(field.name),
                                self.resolve(iface_sym)
                            ),
                        );
                        continue;
                    }
                    let Some(iface_info) = self.interfaces.get(&iface_sym).cloned() else {
                        continue;
                    };
                    for required in &iface_info.methods {
                        let receiver_mode = match required.receiver_mode.clone() {
                            Some(ReceiverMode::Inout) | Some(ReceiverMode::InoutFields(_)) => {
                                ReceiverMode::InoutFields(vec![field.name])
                            }
                            Some(ReceiverMode::Static) => ReceiverMode::Static,
                            Some(ReceiverMode::Move) => ReceiverMode::Move,
                            _ => ReceiverMode::In,
                        };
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
                            receiver_mode: Some(receiver_mode),
                            generic_params: Vec::new(),
                            param_refinements: Vec::new(),
                            portable_where: Vec::new(),
                            where_conds: Vec::new(),
                        };
                        self.methods.insert((owner, required.name), info);
                        self.forward_methods.insert(
                            (owner, required.name),
                            ForwardMethodInfo {
                                field: field.name,
                                field_ty: field_ty.clone(),
                            },
                        );
                        claimed.entry(owner).or_default().insert(required.name);
                    }
                }
            }
        }
    }

    pub(crate) fn check_conformances(&mut self, item_tree: &ItemTree) {
        for decl in &item_tree.types {
            for bound in &decl.conforms_to {
                let Some(interface) = self.interfaces.get(bound).cloned() else {
                    self.error(
                        DiagCode::UndefinedSymbol,
                        decl.span,
                        format!("unknown interface `{}`", self.resolve(*bound)),
                    );
                    continue;
                };
                if interface.is_sealed && interface.is_external {
                    self.error(
                        DiagCode::SealedInterfaceViolation,
                        decl.span,
                        format!(
                            "type `{}` cannot conform to sealed interface `{}` outside its defining module",
                            self.resolve(decl.name),
                            self.resolve(*bound)
                        ),
                    );
                }
                for required in &interface.methods {
                    let Some(actual) = self.methods.get(&(decl.name, required.name)).cloned()
                    else {
                        self.error(
                            DiagCode::InterfaceMethodMissing,
                            decl.span,
                            format!(
                                "type `{}` does not implement `{}` required by interface `{}`",
                                self.resolve(decl.name),
                                self.resolve(required.name),
                                self.resolve(*bound)
                            ),
                        );
                        continue;
                    };
                    if actual.receiver_mode != required.receiver_mode
                        || actual.params.len() != required.signature.params.len()
                        || !actual
                            .allowed
                            .is_subset(&required.signature.allowed_effects)
                    {
                        self.error(
                            DiagCode::InterfaceMethodMissing,
                            decl.span,
                            format!(
                                "method `{}` does not match interface `{}`",
                                self.resolve(required.name),
                                self.resolve(*bound)
                            ),
                        );
                    }
                }
            }
        }
    }

    /// RFC-0017 Phase 2: validates every `Interface.{m1, ...}` projection on
    /// function and method parameter types against the declared interface.
    pub(crate) fn check_projected_slices(&mut self, item_tree: &ItemTree) {
        let mut signatures = Vec::new();
        for function in &item_tree.functions {
            signatures.push((function.span, function.params.as_slice()));
        }
        for decl in &item_tree.types {
            for method in &decl.methods {
                signatures.push((method.span, method.params.as_slice()));
            }
        }
        for decl in &item_tree.interfaces {
            for method in &decl.methods {
                signatures.push((method.span, method.params.as_slice()));
            }
        }
        for func in &item_tree.extern_funcs {
            signatures.push((func.span, func.params.as_slice()));
        }
        for (span, params) in signatures {
            for param in params {
                let Some(methods) = &param.ty.projected_methods else {
                    continue;
                };
                if param.ty.is_dyn {
                    self.validate_dyn_slice(item_tree, span, &param.ty.name, methods);
                } else {
                    self.validate_projected_slice(span, &param.ty.name, methods);
                }
            }
        }
        // Validate `dyn Iface.{...}` anywhere in storable positions (return
        // types, struct fields, type aliases, generic args such as Own<dyn ...>).
        self.validate_dyn_in_item_tree(item_tree);
        // Projected capability slices are parameter capabilities, not storable
        // value types; reject them in any other type position.
        for function in &item_tree.functions {
            self.reject_non_param_projection(function.ret_ty.as_ref(), function.span);
            if let Some((_, dest)) = &function.dps_dest {
                self.reject_non_param_projection(Some(dest), function.span);
            }
        }
        for decl in &item_tree.types {
            for field in &decl.fields {
                self.reject_non_param_projection(Some(&field.ty), decl.span);
                if let Some(forward) = &field.forward {
                    for ty in forward {
                        self.reject_non_param_projection(Some(ty), decl.span);
                    }
                }
            }
            for method in &decl.methods {
                self.reject_non_param_projection(method.ret_ty.as_ref(), method.span);
            }
        }
        for decl in &item_tree.interfaces {
            for method in &decl.methods {
                self.reject_non_param_projection(method.ret_ty.as_ref(), method.span);
            }
        }
        for decl in &item_tree.enums {
            self.reject_non_param_projection(decl.backing_ty.as_ref(), decl.span);
            for field in &decl.common_fields {
                self.reject_non_param_projection(Some(&field.ty), decl.span);
            }
            for variant in &decl.variants {
                for field in &variant.fields {
                    self.reject_non_param_projection(Some(&field.ty), decl.span);
                }
            }
        }
        for func in &item_tree.extern_funcs {
            self.reject_non_param_projection(func.ret_ty.as_ref(), func.span);
        }
        for alias in &item_tree.type_aliases {
            self.reject_non_param_projection(Some(&alias.target), alias.span);
        }
    }

    fn validate_projected_slice(
        &mut self,
        span: TextSpan,
        interface_name: &str,
        methods: &[String],
    ) {
        let interface_name = interface_name.trim();
        let interface_sym = self.interner.intern(interface_name);
        let Some(interface) = self.interfaces.get(&interface_sym).cloned() else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("unknown interface `{interface_name}` in projected capability slice"),
            );
            return;
        };
        for method in methods {
            let method_sym = self.interner.intern(method.trim());
            if interface.method(method_sym).is_none() {
                self.error(
                    DiagCode::InterfaceMethodMissing,
                    span,
                    format!(
                        "method `{}` is not declared by interface `{interface_name}` in projected capability slice `{interface_name}.{{{}}}`",
                        method.trim(),
                        methods.join(", ")
                    ),
                );
            }
        }
    }

    fn reject_non_param_projection(&mut self, ty: Option<&TypeRefSummary>, span: TextSpan) {
        if ty.is_some_and(summary_has_projection) {
            self.error(
                DiagCode::TypeMismatch,
                span,
                "projected capability slices are only allowed on function parameters",
            );
        }
    }

    /// Computes canonical `.rodata` vtable slot indices for an interface:
    /// every non-generic method receives a fixed declaration-order slot so
    /// narrowing `dyn Store.{read, write}` to `dyn Store.{read}` is a 0-cost
    /// view cast. Generic methods never occupy a vtable slot.
    pub(crate) fn canonical_vtable_slots(
        item_tree: &ItemTree,
        interface_name: SymId,
    ) -> Option<Vec<(SymId, usize)>> {
        let iface = item_tree
            .interfaces
            .iter()
            .find(|decl| decl.name == interface_name)?;
        let mut slots = Vec::new();
        let mut next = 0usize;
        for method in &iface.methods {
            if method.generic_params.is_empty() {
                slots.push((method.name, next));
                next += 1;
            }
        }
        Some(slots)
    }

    fn validate_dyn_in_item_tree(&mut self, item_tree: &ItemTree) {
        for function in &item_tree.functions {
            if let Some(ret) = &function.ret_ty {
                self.validate_dyn_in_summary(item_tree, ret, function.span);
            }
        }
        for decl in &item_tree.types {
            for field in &decl.fields {
                self.validate_dyn_in_summary(item_tree, &field.ty, decl.span);
            }
            for method in &decl.methods {
                if let Some(ret) = &method.ret_ty {
                    self.validate_dyn_in_summary(item_tree, ret, method.span);
                }
            }
        }
        for alias in &item_tree.type_aliases {
            self.validate_dyn_in_summary(item_tree, &alias.target, alias.span);
        }
    }

    fn validate_dyn_in_summary(
        &mut self,
        item_tree: &ItemTree,
        ty: &TypeRefSummary,
        span: TextSpan,
    ) {
        if ty.is_dyn {
            let methods = ty.projected_methods.as_deref().unwrap_or(&[]);
            self.validate_dyn_slice(item_tree, span, &ty.name, methods);
        }
        if let Some(elements) = &ty.tuple {
            for elem in elements {
                self.validate_dyn_in_summary(item_tree, elem, span);
            }
        }
        for arg in &ty.type_args {
            if let HirGenericArg::Type(inner) = arg {
                self.validate_dyn_in_summary(item_tree, inner, span);
            }
        }
    }

    /// RFC-0017 §2.3 slice-level object-safety: a `dyn Store.{read}` slice is
    /// valid even if `Store` also declares generic methods such as `map<U>`.
    /// Only the projected methods themselves must be non-generic.
    fn validate_dyn_slice(
        &mut self,
        item_tree: &ItemTree,
        span: TextSpan,
        interface_name: &str,
        methods: &[String],
    ) {
        let interface_name = interface_name.trim();
        let interface_sym = self.interner.intern(interface_name);
        let Some(interface) = item_tree
            .interfaces
            .iter()
            .find(|decl| decl.name == interface_sym)
        else {
            self.error(
                DiagCode::UndefinedSymbol,
                span,
                format!("unknown interface `{interface_name}` in `dyn` capability slice"),
            );
            return;
        };
        if methods.is_empty() {
            self.error(
                DiagCode::UnsatisfiedGenericBound,
                span,
                format!("empty `dyn` capability slice `{interface_name}.{{}}` is not allowed"),
            );
            return;
        }
        let slots = Self::canonical_vtable_slots(item_tree, interface_sym).unwrap_or_default();
        for method in methods {
            let method_name = method.trim();
            let method_sym = self.interner.intern(method_name);
            let Some(decl) = interface.methods.iter().find(|m| m.name == method_sym) else {
                self.error(
                    DiagCode::InterfaceMethodMissing,
                    span,
                    format!(
                        "method `{method_name}` is not declared by interface `{interface_name}` in `dyn {interface_name}.{{{}}}`",
                        methods.join(", ")
                    ),
                );
                continue;
            };
            if !decl.generic_params.is_empty()
                || !slots.iter().any(|(slot_name, _)| *slot_name == method_sym)
            {
                self.error(
                    DiagCode::UnsatisfiedGenericBound,
                    span,
                    format!(
                        "generic method `{method_name}` is not object-safe in `dyn {interface_name}.{{{}}}`",
                        methods.join(", ")
                    ),
                );
            }
        }
    }

    /// Checks `concrete` against every interface listed in `bounds`.
    pub(crate) fn check_bounds(&mut self, concrete: &Ty, bounds: &[SymId], span: TextSpan) {
        if matches!(concrete, Ty::Error) {
            return;
        }
        for bound in bounds {
            if !self.type_conforms(concrete, *bound) {
                self.error(
                    DiagCode::UnsatisfiedGenericBound,
                    span,
                    format!(
                        "type `{}` does not satisfy bound `{}`",
                        concrete.name(),
                        self.resolve(*bound)
                    ),
                );
            }
        }
    }

    pub(crate) fn type_conforms(&self, concrete: &Ty, interface: SymId) -> bool {
        let Some(info) = self.interfaces.get(&interface) else {
            return false;
        };
        let owner = match concrete {
            Ty::Aggregate(id) => self.types.get(*id).map(|info| info.name),
            Ty::GenericApp { base, .. } => self.types.get(*base).map(|info| info.name),
            _ => None,
        };
        let Some(owner) = owner else {
            return false;
        };
        // A nominal interface bound must be declared on the concrete type.
        // Imported types have no local HIR declaration and keep the structural
        // method check below.
        if let Some((_, decl)) = self.hir.types.iter().find(|(_, decl)| decl.name == owner) {
            let declared = decl
                .conforms_to
                .iter()
                .flatten()
                .any(|bound| *bound == interface);
            if !declared {
                return false;
            }
        }
        info.methods
            .iter()
            .all(|method| self.methods.contains_key(&(owner, method.name)))
    }

    /// Infers or resolves concrete type/const arguments for a generic call.
    pub(crate) fn resolve_generic_args(
        &mut self,
        info: &crate::ty::FunctionInfo,
        site: &crate::call::CallSite<'_>,
        locals: &mut BTreeMap<SymId, crate::ownership::LocalInfo>,
    ) -> Vec<crate::ty::GenericArgVal> {
        let explicit = site.type_args;
        let span = site.span;
        let count = info.generic_params.len();
        if !explicit.is_empty() {
            if explicit.len() != count {
                self.error(
                    DiagCode::GenericArityMismatch,
                    span,
                    format!(
                        "expected {count} generic argument(s), found {}",
                        explicit.len()
                    ),
                );
                return vec![crate::ty::GenericArgVal::Ty(Ty::Error); count];
            }
            let mut concrete = Vec::with_capacity(count);
            for (param, arg) in info.generic_params.iter().zip(explicit) {
                concrete.push(self.resolve_explicit_arg(param, arg, span));
            }
            self.check_where_conds(info, &concrete, span);
            return concrete;
        }
        let mut resolved = BTreeMap::<u32, Ty>::new();
        let mapped = site.map_to_params(&info.param_names);
        for (index, param) in info.params.iter().enumerate() {
            let Some(arg) = mapped.get(index).copied().flatten() else {
                continue;
            };
            let actual = self.check_expr(arg, None, locals);
            let mut conflict = false;
            self.unify_generic(param, &actual, &mut resolved, &mut conflict);
            if conflict {
                self.error(
                    DiagCode::TypeMismatch,
                    span,
                    "conflicting generic type inference",
                );
            }
        }
        let mut concrete = vec![crate::ty::GenericArgVal::Ty(Ty::Error); count];
        for (position, param) in info.generic_params.iter().enumerate() {
            match param {
                crate::ty::GenericParamInfo::Type { name, .. } => {
                    match resolved.get(&(u32::try_from(position).unwrap_or(u32::MAX))) {
                        Some(ty) => concrete[position] = crate::ty::GenericArgVal::Ty(ty.clone()),
                        None => self.error(
                            DiagCode::TypeMismatch,
                            span,
                            format!("cannot infer generic parameter `{}`", self.resolve(*name)),
                        ),
                    }
                }
                crate::ty::GenericParamInfo::MetaConst { name, .. } => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        format!(
                            "cannot infer const generic parameter `{}`",
                            self.resolve(*name)
                        ),
                    );
                }
            }
        }
        self.check_where_conds(info, &concrete, span);
        concrete
    }

    pub(crate) fn resolve_explicit_arg(
        &mut self,
        param: &crate::ty::GenericParamInfo,
        arg: &kor_hir::HirGenericArg,
        span: TextSpan,
    ) -> crate::ty::GenericArgVal {
        match param {
            crate::ty::GenericParamInfo::Type { .. } => match arg {
                kor_hir::HirGenericArg::Type(summary) => {
                    crate::ty::GenericArgVal::Ty(self.ty_from_summary(Some(summary)))
                }
                kor_hir::HirGenericArg::Int(_) | kor_hir::HirGenericArg::Bool(_) => {
                    self.error(
                        DiagCode::TypeMismatch,
                        span,
                        "expected a type argument, found a constant",
                    );
                    crate::ty::GenericArgVal::Ty(Ty::Error)
                }
            },
            crate::ty::GenericParamInfo::MetaConst { ty, name } => {
                match self.const_arg_value(arg) {
                    Some(value) => {
                        let matches = match (&value, ty) {
                            (crate::ty::ConstVal::Int(_), declared) => declared.is_integer(),
                            (crate::ty::ConstVal::Bool(_), declared) => *declared == Ty::Bool,
                            // Enum tags resolve to their declared type only once
                            // enum meta types are in the type table; accept them
                            // for every non-integer declaration meanwhile.
                            (crate::ty::ConstVal::Symbol(_), declared) => !declared.is_integer(),
                            (crate::ty::ConstVal::Param(_), declared) => declared.is_integer(),
                        };
                        if !matches {
                            self.error(
                                DiagCode::TypeMismatch,
                                span,
                                format!(
                                    "const argument for `{}` has the wrong type",
                                    self.resolve(*name)
                                ),
                            );
                        }
                        crate::ty::GenericArgVal::Const(value)
                    }
                    None => {
                        self.error(
                            DiagCode::NonConstantMetaExpr,
                            span,
                            format!(
                                "generic argument for `{}` must be a compile-time constant",
                                self.resolve(*name)
                            ),
                        );
                        crate::ty::GenericArgVal::Const(crate::ty::ConstVal::Int(0))
                    }
                }
            }
        }
    }

    fn const_arg_value(&self, arg: &kor_hir::HirGenericArg) -> Option<crate::ty::ConstVal> {
        match arg {
            kor_hir::HirGenericArg::Int(value) => Some(crate::ty::ConstVal::Int(*value)),
            kor_hir::HirGenericArg::Bool(value) => Some(crate::ty::ConstVal::Bool(*value)),
            kor_hir::HirGenericArg::Type(summary) => {
                let symbol = self.interner.intern(summary.name.trim());
                if let Some(index) = self.const_params.get(&symbol) {
                    return Some(crate::ty::ConstVal::Param(*index));
                }
                self.meta_values.get(&symbol).cloned()
            }
        }
    }

    fn unify_generic(
        &self,
        param: &Ty,
        actual: &Ty,
        resolved: &mut BTreeMap<u32, Ty>,
        conflict: &mut bool,
    ) {
        match (param, actual) {
            (Ty::TypeParam { index, .. }, actual) => match resolved.get(index) {
                Some(bound) if bound != actual => *conflict = true,
                Some(_) => {}
                None => {
                    resolved.insert(*index, actual.clone());
                }
            },
            (
                Ty::GenericApp {
                    base,
                    args: param_args,
                },
                Ty::GenericApp {
                    base: actual_base,
                    args: actual_args,
                },
            ) if base == actual_base => {
                for (param_arg, actual_arg) in param_args.iter().zip(actual_args) {
                    if let (
                        crate::ty::GenericArgVal::Ty(param_ty),
                        crate::ty::GenericArgVal::Ty(actual_ty),
                    ) = (param_arg, actual_arg)
                    {
                        self.unify_generic(param_ty, actual_ty, resolved, conflict);
                    }
                }
            }
            (Ty::Ptr { inner, .. }, Ty::Ptr { inner: other, .. })
            | (Ty::Option(inner), Ty::Option(other)) => {
                self.unify_generic(inner, other, resolved, conflict);
            }
            _ => {}
        }
    }
}
