//! Cross-module import environments for the semantic checker.
//!
//! A module is checked on its own HIR and item tree. Everything it needs from
//! other modules arrives through [`ImportedModuleEnv`]: already checked
//! [`TypedModule`]s plus selector/alias information. Imported types and enums
//! are cloned into the importing module's arenas so every `TypeId` and
//! `EnumId` in the resulting [`TypedModule`] stays local to that module.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::SymId;
use kor_hir::{ItemTree, ProfileSet, ReceiverMode, TypeDeclKind, Visibility};

use crate::layout::{TypeId, TypeInfo, TypeLayout};
use crate::ty::{
    EnumId, EnumInfo, EnumVariantInfo, FunctionSignature, GenericArgVal, GenericParamInfo,
    ImportedFunction, MetaConstValue, QualifiedSymbol, Ty, TypedModule,
};
use crate::{Checker, FunctionInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportedKind {
    Function,
    Type,
    Enum,
    Unit,
    Interface,
    MetaConst,
    Extern,
    TypeAlias,
}

#[derive(Debug, Clone)]
pub struct ImportedSelector {
    pub kind: ImportedKind,
    /// Symbol as declared in the defining module.
    pub name: SymId,
    /// Symbol used inside the importing module (alias or original name).
    pub alias: SymId,
}

#[derive(Debug, Clone)]
pub struct ImportedModule {
    pub path: String,
    pub typed: TypedModule,
    pub item_tree: ItemTree,
    pub selectors: Vec<ImportedSelector>,
    /// Alias of `import path as alias`, enabling `alias.func(...)` calls.
    pub module_alias: Option<SymId>,
}

#[derive(Debug, Clone, Default)]
pub struct ImportedModuleEnv {
    pub modules: Vec<ImportedModule>,
}

impl ImportedModuleEnv {
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }
}

#[derive(Default)]
struct Remap {
    types: BTreeMap<TypeId, TypeId>,
    enums: BTreeMap<EnumId, EnumId>,
}

/// One method summary of a type that is only reachable transitively, i.e. a
/// type the importing module can hold a value of but has never named.
struct MethodSummary {
    symbol: QualifiedSymbol,
    owner: Option<SymId>,
    generic_params: Vec<GenericParamInfo>,
    receiver_mode: Option<ReceiverMode>,
    param_refinements: Vec<Option<crate::ty::RefinementBounds>>,
    portable_where: Vec<kor_hir::WhereExpr>,
    is_raw: bool,
    is_extern: bool,
    signature: FunctionSignature,
}

impl Checker<'_> {
    pub(crate) fn merge_imports(&mut self, imports: &ImportedModuleEnv) {
        for module in &imports.modules {
            let mut remap = Remap::default();
            let mut selectors = module.selectors.clone();
            selectors.sort_by_key(|selector| (selector_kind_rank(selector.kind), selector.alias));
            for selector in &selectors {
                match selector.kind {
                    ImportedKind::Unit => self.merge_unit(module, selector),
                    ImportedKind::Enum => self.merge_enum(module, selector, &mut remap),
                    ImportedKind::Type => self.merge_type(module, selector, &mut remap),
                    ImportedKind::Interface => self.merge_interface(module, selector),
                    ImportedKind::MetaConst => self.merge_meta(module, selector),
                    ImportedKind::Function => self.merge_function(module, selector, &mut remap),
                    ImportedKind::Extern => self.merge_extern(module, selector, &mut remap),
                    ImportedKind::TypeAlias => self.merge_type_alias(module, selector, &mut remap),
                }
            }
            if let Some(alias) = module.module_alias {
                self.merge_module_alias(module, alias, &mut remap);
            }
        }
    }

    fn merge_unit(&mut self, module: &ImportedModule, selector: &ImportedSelector) {
        let name = self.resolve(selector.name);
        if let Some(ty) = module.typed.units.get(&name).cloned() {
            let alias_name = self.resolve(selector.alias);
            self.units.insert(alias_name, ty);
        }
    }

    fn merge_enum(
        &mut self,
        module: &ImportedModule,
        selector: &ImportedSelector,
        remap: &mut Remap,
    ) {
        let Some(&target) = module.typed.enum_ids.get(&selector.name) else {
            return;
        };
        let local = self.import_enum(remap, module, target, Some(selector.alias));
        self.enum_ids.insert(selector.alias, local);
    }

    fn merge_type(
        &mut self,
        module: &ImportedModule,
        selector: &ImportedSelector,
        remap: &mut Remap,
    ) {
        let Some((target, _)) = module
            .typed
            .types
            .iter()
            .find(|(_, info)| info.name == selector.name)
        else {
            return;
        };
        let local = self.import_type(remap, module, target, Some(selector.alias));
        self.type_ids.insert(selector.alias, local);
        self.external_types.insert(local);
        for decl in &module.item_tree.types {
            if decl.name != selector.name {
                continue;
            }
            for field in &decl.fields {
                if field.visibility != Visibility::Export {
                    self.external_private_fields
                        .insert((selector.alias, field.name));
                }
            }
            for method in &decl.methods {
                if method.visibility != Visibility::Export {
                    self.external_private_methods
                        .insert((selector.alias, method.name));
                }
            }
        }
        for function in module
            .typed
            .functions
            .iter()
            .filter(|function| function.owner_type == Some(selector.name))
        {
            let signature = self.import_signature(remap, module, &function.signature);
            let mut info = self.imported_info(
                module,
                &signature,
                function.receiver_mode.clone(),
                &function.generic_params,
                function.is_raw,
                function.is_extern,
            );
            info.param_refinements = function.param_refinements.clone();
            info.portable_where = function.portable_where.clone();
            self.methods.insert((selector.alias, function.name), info);
            self.imported_methods.insert(
                (selector.alias, function.name),
                ImportedFunction {
                    symbol: QualifiedSymbol {
                        module: module.path.clone(),
                        name: function.name,
                    },
                    owner: Some(selector.name),
                    generic_params: function.generic_params.clone(),
                    signature,
                    param_refinements: function.param_refinements.clone(),
                    portable_where: function.portable_where.clone(),
                    receiver_mode: function.receiver_mode.clone(),
                    is_raw: function.is_raw,
                    is_extern: function.is_extern,
                },
            );
        }
    }

    fn merge_type_alias(
        &mut self,
        module: &ImportedModule,
        selector: &ImportedSelector,
        remap: &mut Remap,
    ) {
        let Some(alias) = module
            .typed
            .type_aliases
            .iter()
            .find(|alias| alias.name == selector.name && alias.exported)
        else {
            return;
        };
        let target = self.import_ty(remap, module, &alias.target);
        self.type_aliases.insert(selector.alias, target);
    }

    fn merge_interface(&mut self, module: &ImportedModule, selector: &ImportedSelector) {
        if let Some(info) = module.typed.interfaces.get(&selector.name).cloned() {
            let mut info = info;
            info.is_external = true;
            self.interfaces.insert(selector.alias, info);
        }
    }

    fn merge_meta(&mut self, module: &ImportedModule, selector: &ImportedSelector) {
        if let Some(value) = module.typed.meta_consts.get(&selector.name).cloned() {
            self.meta_values.insert(selector.alias, value.value.clone());
            self.meta_types.insert(selector.alias, value.ty.clone());
            self.meta_consts.insert(
                selector.alias,
                MetaConstValue {
                    ty: value.ty,
                    value: value.value,
                    visibility: Visibility::Internal,
                },
            );
        }
    }

    fn merge_function(
        &mut self,
        module: &ImportedModule,
        selector: &ImportedSelector,
        remap: &mut Remap,
    ) {
        let Some(function) = module
            .typed
            .functions
            .iter()
            .find(|function| function.name == selector.name && function.owner_type.is_none())
        else {
            return;
        };
        let signature = self.import_signature(remap, module, &function.signature);
        let mut info = self.imported_info(
            module,
            &signature,
            function.receiver_mode.clone(),
            &function.generic_params,
            function.is_raw,
            function.is_extern,
        );
        info.param_refinements = function.param_refinements.clone();
        info.portable_where = function.portable_where.clone();
        self.functions.insert(selector.alias, info);
        self.imported_functions.insert(
            selector.alias,
            ImportedFunction {
                symbol: QualifiedSymbol {
                    module: module.path.clone(),
                    name: selector.name,
                },
                owner: None,
                generic_params: function.generic_params.clone(),
                signature,
                param_refinements: function.param_refinements.clone(),
                portable_where: function.portable_where.clone(),
                receiver_mode: function.receiver_mode.clone(),
                is_raw: function.is_raw,
                is_extern: function.is_extern,
            },
        );
    }

    fn merge_extern(
        &mut self,
        module: &ImportedModule,
        selector: &ImportedSelector,
        remap: &mut Remap,
    ) {
        let Some(extern_func) = module
            .typed
            .externs
            .iter()
            .find(|item| item.name == selector.name)
        else {
            return;
        };
        let signature = self.import_signature(remap, module, &extern_func.signature);
        let mut info = self.imported_info(module, &signature, None, &[], false, true);
        info.is_extern = true;
        info.is_raw = false;
        self.functions.insert(selector.alias, info);
        self.externs.insert(
            selector.alias,
            crate::ty::TypedExtern {
                name: selector.alias,
                symbol: extern_func.symbol.clone(),
                abi: extern_func.abi.clone(),
                signature,
            },
        );
    }

    fn merge_module_alias(&mut self, module: &ImportedModule, alias: SymId, remap: &mut Remap) {
        self.module_aliases.insert(alias);
        for alias_item in &module.typed.type_aliases {
            if alias_item.exported {
                let target = self.import_ty(remap, module, &alias_item.target);
                self.module_type_aliases
                    .insert((alias, alias_item.name), target);
            }
        }
        for decl in &module.item_tree.functions {
            if decl.visibility != Visibility::Export || decl.owner_type.is_some() {
                continue;
            }
            let Some(function) = module
                .typed
                .functions
                .iter()
                .find(|function| function.name == decl.name && function.owner_type.is_none())
            else {
                continue;
            };
            let signature = self.import_signature(remap, module, &function.signature);
            self.module_functions.insert(
                (alias, decl.name),
                ImportedFunction {
                    symbol: QualifiedSymbol {
                        module: module.path.clone(),
                        name: decl.name,
                    },
                    owner: None,
                    generic_params: function.generic_params.clone(),
                    signature,
                    param_refinements: function.param_refinements.clone(),
                    portable_where: function.portable_where.clone(),
                    receiver_mode: function.receiver_mode.clone(),
                    is_raw: function.is_raw,
                    is_extern: function.is_extern,
                },
            );
        }
    }

    pub(crate) fn imported_check_info(&self, function: &ImportedFunction) -> FunctionInfo {
        let error_symbols = function
            .signature
            .allowed_effects
            .iter()
            .filter(|symbol| self.enums.iter().any(|(_, info)| info.name == **symbol))
            .copied()
            .collect::<BTreeSet<_>>();
        FunctionInfo {
            params: function.signature.params.clone(),
            param_modes: function.signature.param_modes.clone(),
            param_names: function.signature.param_names.clone(),
            ret: function.signature.ret.clone(),
            allowed: function.signature.allowed_effects.clone(),
            forbidden: function.signature.forbidden_effects.clone(),
            error_effects: function.signature.error_effects.clone(),
            error_symbols,
            profiles: ProfileSet::default(),
            receiver_mode: function.receiver_mode.clone(),
            generic_params: function.generic_params.clone(),
            param_refinements: function.param_refinements.clone(),
            portable_where: function.portable_where.clone(),
            where_conds: Vec::new(),
            is_raw: function.is_raw,
            is_extern: function.is_extern,
        }
    }

    fn imported_info(
        &self,
        module: &ImportedModule,
        signature: &FunctionSignature,
        receiver_mode: Option<ReceiverMode>,
        generic_params: &[GenericParamInfo],
        is_raw: bool,
        is_extern: bool,
    ) -> FunctionInfo {
        let enum_names = module
            .typed
            .enums
            .iter()
            .map(|(_, info)| info.name)
            .collect::<BTreeSet<_>>();
        let error_symbols = signature
            .allowed_effects
            .iter()
            .filter(|symbol| enum_names.contains(symbol))
            .copied()
            .collect::<BTreeSet<_>>();
        FunctionInfo {
            params: signature.params.clone(),
            param_modes: signature.param_modes.clone(),
            param_names: signature.param_names.clone(),
            ret: signature.ret.clone(),
            allowed: signature.allowed_effects.clone(),
            forbidden: signature.forbidden_effects.clone(),
            error_effects: signature.error_effects.clone(),
            error_symbols,
            profiles: module.typed.profiles,
            receiver_mode,
            generic_params: generic_params.to_vec(),
            param_refinements: Vec::new(),
            portable_where: Vec::new(),
            where_conds: Vec::new(),
            is_raw,
            is_extern,
        }
    }

    fn import_signature(
        &mut self,
        remap: &mut Remap,
        module: &ImportedModule,
        signature: &FunctionSignature,
    ) -> FunctionSignature {
        FunctionSignature {
            params: signature
                .params
                .iter()
                .map(|ty| self.import_ty(remap, module, ty))
                .collect(),
            param_modes: signature.param_modes.clone(),
            param_names: signature.param_names.clone(),
            ret: self.import_ty(remap, module, &signature.ret),
            allowed_effects: signature.allowed_effects.clone(),
            forbidden_effects: signature.forbidden_effects.clone(),
            error_effects: signature
                .error_effects
                .iter()
                .map(|id| self.import_enum(remap, module, *id, None))
                .collect(),
        }
    }

    fn import_ty(&mut self, remap: &mut Remap, module: &ImportedModule, ty: &Ty) -> Ty {
        match ty {
            Ty::Ptr {
                inner,
                mutable,
                many,
            } => Ty::Ptr {
                inner: Box::new(self.import_ty(remap, module, inner)),
                mutable: *mutable,
                many: *many,
            },
            Ty::Option(inner) => Ty::Option(Box::new(self.import_ty(remap, module, inner))),
            Ty::Array { elem, len } => Ty::Array {
                elem: Box::new(self.import_ty(remap, module, elem)),
                len: *len,
            },
            Ty::Slice { elem, mutable } => Ty::Slice {
                elem: Box::new(self.import_ty(remap, module, elem)),
                mutable: *mutable,
            },
            Ty::Tuple(elements) => Ty::Tuple(
                elements
                    .iter()
                    .map(|element| self.import_ty(remap, module, element))
                    .collect(),
            ),
            Ty::Unit { backing, dims } => Ty::Unit {
                backing: Box::new(self.import_ty(remap, module, backing)),
                dims: dims.clone(),
            },
            Ty::AffineUnit {
                name,
                delta,
                backing,
            } => Ty::AffineUnit {
                name: name.clone(),
                delta: delta.clone(),
                backing: Box::new(self.import_ty(remap, module, backing)),
            },
            Ty::Aggregate(id) => Ty::Aggregate(self.import_type(remap, module, *id, None)),
            Ty::GenericApp { base, args } => Ty::GenericApp {
                base: self.import_type(remap, module, *base, None),
                args: args
                    .iter()
                    .map(|arg| match arg {
                        GenericArgVal::Ty(inner) => {
                            GenericArgVal::Ty(self.import_ty(remap, module, inner))
                        }
                        GenericArgVal::Const(value) => GenericArgVal::Const(value.clone()),
                    })
                    .collect(),
            },
            Ty::Enum(id) => Ty::Enum(self.import_enum(remap, module, *id, None)),
            _ => ty.clone(),
        }
    }

    fn import_type(
        &mut self,
        remap: &mut Remap,
        module: &ImportedModule,
        target: TypeId,
        alias: Option<SymId>,
    ) -> TypeId {
        if let Some(&local) = remap.types.get(&target) {
            return local;
        }
        let Some(info) = module.typed.types.get(target).cloned() else {
            return self.types.alloc(TypeInfo {
                name: alias.unwrap_or_else(|| self.interner.intern("<error>")),
                kind: TypeDeclKind::Struct,
                generic_params: Vec::new(),
                fields: Vec::new(),
                field_refinements: Vec::new(),
                origin_module: Some(module.typed.module_path.clone().unwrap_or_default()),
                layout: TypeLayout::default(),
            });
        };
        let origin_module = info
            .origin_module
            .clone()
            .unwrap_or_else(|| module.typed.module_path.clone().unwrap_or_default());
        let local = if let Some((existing, _)) = self.types.iter().find(|(_, candidate)| {
            candidate.name == info.name
                && candidate.kind == info.kind
                && candidate.origin_module.as_ref() == Some(&origin_module)
        }) {
            remap.types.insert(target, existing);
            existing
        } else {
            let local = self.types.alloc(TypeInfo {
                name: alias.unwrap_or(info.name),
                kind: info.kind,
                generic_params: info.generic_params.clone(),
                fields: Vec::new(),
                field_refinements: info.field_refinements.clone(),
                origin_module: Some(
                    info.origin_module
                        .clone()
                        .unwrap_or_else(|| module.typed.module_path.clone().unwrap_or_default()),
                ),
                layout: info.layout.clone(),
            });
            remap.types.insert(target, local);
            let fields = info
                .fields
                .iter()
                .map(|(name, ty)| (*name, self.import_ty(remap, module, ty)))
                .collect::<Vec<_>>();
            self.types[local].fields = fields;
            local
        };
        self.register_foreign_methods(module, &info, local, remap);
        local
    }

    /// Makes a transitively imported type callable without naming it.
    ///
    /// `import_type` clones a foreign [`TypeInfo`] whenever it appears in an
    /// imported signature or in another type's fields, which gives the caller a
    /// value it can hold but not a single method it can invoke. The type's
    /// method summaries are registered here under the clone's own name; the
    /// name is deliberately kept out of [`Checker::type_ids`] so writing the
    /// type name in the importing module still requires an explicit import.
    fn register_foreign_methods(
        &mut self,
        module: &ImportedModule,
        info: &TypeInfo,
        local: TypeId,
        remap: &mut Remap,
    ) {
        let Some(owner) = self.types.get(local).map(|entry| entry.name) else {
            return;
        };
        // A locally declared or explicitly imported type already owns this
        // name; its methods were registered with the caller's own visibility.
        if self.type_ids.contains_key(&owner) {
            return;
        }
        self.external_types.insert(local);
        for decl in &module.item_tree.types {
            if decl.name != info.name {
                continue;
            }
            for field in &decl.fields {
                if field.visibility != Visibility::Export {
                    self.external_private_fields.insert((owner, field.name));
                }
            }
            for method in &decl.methods {
                if method.visibility != Visibility::Export {
                    self.external_private_methods.insert((owner, method.name));
                }
            }
        }
        let mut candidates = Vec::new();
        for function in module
            .typed
            .functions
            .iter()
            .filter(|function| function.owner_type == Some(info.name))
        {
            candidates.push(MethodSummary {
                symbol: QualifiedSymbol {
                    module: module.path.clone(),
                    name: function.name,
                },
                owner: Some(info.name),
                generic_params: function.generic_params.clone(),
                receiver_mode: function.receiver_mode.clone(),
                param_refinements: function.param_refinements.clone(),
                portable_where: function.portable_where.clone(),
                is_raw: function.is_raw,
                is_extern: function.is_extern,
                signature: function.signature.clone(),
            });
        }
        for (_, function) in module
            .typed
            .imported_methods
            .iter()
            .filter(|((method_owner, _), _)| *method_owner == info.name)
        {
            candidates.push(MethodSummary {
                symbol: function.symbol.clone(),
                owner: function.owner,
                generic_params: function.generic_params.clone(),
                receiver_mode: function.receiver_mode.clone(),
                param_refinements: function.param_refinements.clone(),
                portable_where: function.portable_where.clone(),
                is_raw: function.is_raw,
                is_extern: function.is_extern,
                signature: function.signature.clone(),
            });
        }
        candidates.sort_by_key(|summary| summary.symbol.name);
        for summary in candidates {
            let name = summary.symbol.name;
            let signature = self.import_signature(remap, module, &summary.signature);
            let mut method_info = self.imported_info(
                module,
                &signature,
                summary.receiver_mode.clone(),
                &summary.generic_params,
                summary.is_raw,
                summary.is_extern,
            );
            method_info.param_refinements = summary.param_refinements.clone();
            method_info.portable_where = summary.portable_where.clone();
            self.methods.insert((owner, name), method_info);
            self.imported_methods.insert(
                (owner, name),
                ImportedFunction {
                    symbol: summary.symbol,
                    owner: summary.owner,
                    generic_params: summary.generic_params,
                    signature,
                    param_refinements: summary.param_refinements,
                    portable_where: summary.portable_where,
                    receiver_mode: summary.receiver_mode,
                    is_raw: summary.is_raw,
                    is_extern: summary.is_extern,
                },
            );
        }
    }

    fn import_enum(
        &mut self,
        remap: &mut Remap,
        module: &ImportedModule,
        target: EnumId,
        alias: Option<SymId>,
    ) -> EnumId {
        if let Some(&local) = remap.enums.get(&target) {
            return local;
        }
        let Some(info) = module.typed.enums.get(target).cloned() else {
            return self.enums.alloc(EnumInfo {
                name: alias.unwrap_or_else(|| self.interner.intern("<error>")),
                visibility: Visibility::Private,
                backing: Ty::U8,
                common_fields: Vec::new(),
                common_offsets: Vec::new(),
                variants: Vec::new(),
                span: kor_base::TextSpan::new(0, 0),
                payload_offset: None,
                variant_offsets: Vec::new(),
                size: 1,
                align: 1,
                origin_module: Some(module.typed.module_path.clone().unwrap_or_default()),
            });
        };
        let origin_module = info
            .origin_module
            .clone()
            .unwrap_or_else(|| module.typed.module_path.clone().unwrap_or_default());
        if let Some((existing, _)) = self.enums.iter().find(|(_, candidate)| {
            candidate.name == info.name && candidate.origin_module.as_ref() == Some(&origin_module)
        }) {
            remap.enums.insert(target, existing);
            return existing;
        }
        let common_fields = info
            .common_fields
            .iter()
            .map(|(name, ty)| (*name, self.import_ty(remap, module, ty)))
            .collect();
        let variants = info
            .variants
            .iter()
            .map(|variant| EnumVariantInfo {
                name: variant.name,
                fields: variant
                    .fields
                    .iter()
                    .map(|ty| self.import_ty(remap, module, ty))
                    .collect(),
                field_names: variant.field_names.clone(),
                span: variant.span,
            })
            .collect();
        let local = self.enums.alloc(EnumInfo {
            name: alias.unwrap_or(info.name),
            visibility: info.visibility,
            backing: Ty::U8,
            common_fields,
            common_offsets: info.common_offsets.clone(),
            variants,
            span: info.span,
            payload_offset: info.payload_offset,
            variant_offsets: info.variant_offsets.clone(),
            size: info.size,
            align: info.align,
            origin_module: Some(
                info.origin_module
                    .clone()
                    .unwrap_or_else(|| module.typed.module_path.clone().unwrap_or_default()),
            ),
        });
        remap.enums.insert(target, local);
        let backing = self.import_ty(remap, module, &info.backing);
        self.enums[local].backing = backing;
        local
    }
}

fn selector_kind_rank(kind: ImportedKind) -> u8 {
    match kind {
        ImportedKind::Unit => 0,
        ImportedKind::Enum => 1,
        ImportedKind::Type => 2,
        ImportedKind::Interface => 3,
        ImportedKind::MetaConst => 4,
        ImportedKind::Function => 5,
        ImportedKind::Extern => 6,
        ImportedKind::TypeAlias => 7,
    }
}
