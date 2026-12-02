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
    EnumId, EnumInfo, FunctionSignature, ImportedFunction, QualifiedSymbol, Ty, TypedModule,
};
use crate::{Checker, FunctionInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportedKind {
    Function,
    Type,
    Enum,
    Unit,
    Interface,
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
                    ImportedKind::Function => self.merge_function(module, selector, &mut remap),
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
            let info = self.imported_info(
                module,
                &signature,
                function.receiver_mode.clone(),
                &function.generic_params,
            );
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
                    receiver_mode: function.receiver_mode.clone(),
                },
            );
        }
    }

    fn merge_interface(&mut self, module: &ImportedModule, selector: &ImportedSelector) {
        if let Some(info) = module.typed.interfaces.get(&selector.name).cloned() {
            self.interfaces.insert(selector.alias, info);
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
        let info = self.imported_info(
            module,
            &signature,
            function.receiver_mode.clone(),
            &function.generic_params,
        );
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
                receiver_mode: function.receiver_mode.clone(),
            },
        );
    }

    fn merge_module_alias(&mut self, module: &ImportedModule, alias: SymId, remap: &mut Remap) {
        self.module_aliases.insert(alias);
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
                    receiver_mode: function.receiver_mode.clone(),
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
            ret: function.signature.ret.clone(),
            allowed: function.signature.allowed_effects.clone(),
            forbidden: function.signature.forbidden_effects.clone(),
            error_effects: function.signature.error_effects.clone(),
            error_symbols,
            profiles: ProfileSet::default(),
            receiver_mode: function.receiver_mode.clone(),
            generic_params: generic_params_map(&function.generic_params),
        }
    }

    fn imported_info(
        &self,
        module: &ImportedModule,
        signature: &FunctionSignature,
        receiver_mode: Option<ReceiverMode>,
        generic_params: &[(SymId, Vec<SymId>)],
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
            ret: signature.ret.clone(),
            allowed: signature.allowed_effects.clone(),
            forbidden: signature.forbidden_effects.clone(),
            error_effects: signature.error_effects.clone(),
            error_symbols,
            profiles: module.typed.profiles,
            receiver_mode,
            generic_params: generic_params_map(generic_params),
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
            Ty::Ptr { inner, mutable } => Ty::Ptr {
                inner: Box::new(self.import_ty(remap, module, inner)),
                mutable: *mutable,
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
                    .map(|arg| self.import_ty(remap, module, arg))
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
                origin_module: Some(module.typed.module_path.clone().unwrap_or_default()),
                layout: TypeLayout::default(),
            });
        };
        let local = self.types.alloc(TypeInfo {
            name: alias.unwrap_or(info.name),
            kind: info.kind,
            generic_params: info.generic_params.clone(),
            fields: Vec::new(),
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
                variants: Vec::new(),
                span: kor_base::TextSpan::new(0, 0),
                origin_module: Some(module.typed.module_path.clone().unwrap_or_default()),
            });
        };
        let local = self.enums.alloc(EnumInfo {
            name: alias.unwrap_or(info.name),
            visibility: info.visibility,
            backing: Ty::U8,
            variants: info.variants.clone(),
            span: info.span,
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
        ImportedKind::Function => 4,
    }
}

fn generic_params_map(params: &[(SymId, Vec<SymId>)]) -> BTreeMap<SymId, Ty> {
    params
        .iter()
        .enumerate()
        .map(|(index, (name, bounds))| {
            (
                *name,
                Ty::TypeParam {
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    name: *name,
                    bounds: bounds.clone(),
                },
            )
        })
        .collect()
}
