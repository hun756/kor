//! Lossless CST-to-HIR lowering plus `.kri` interface construction.

use std::collections::BTreeSet;

use kor_base::{FileId, Interner, SymId, TextSpan};
use kor_syntax::{AstNode, NodeOrToken, SyntaxKind, ast};

use crate::hash::{interface_hash, item_tree_hash};
use crate::hir::{
    BinaryOp, DeferKind, HirBlock, HirElse, HirEnumDecl, HirEnumVariant, HirExpr, HirExprId,
    HirExprKind, HirExternFuncDecl, HirFieldDecl, HirFunc, HirFuncId, HirGenericParam,
    HirGenericParamKind, HirInterfaceDecl, HirInterfaceMethod, HirMetaConstDecl, HirModule,
    HirPattern, HirStmt, HirStmtId, HirStmtKind, HirSwitchArm, HirTypeAliasDecl, HirTypeDecl,
    UnaryOp,
};
use crate::item::{
    ArrayLenSummary, EnumDeclSummary, EnumVariantSummary, ExportFuncSummary, ExternFuncItem,
    FieldDeclSummary, FuncSigItem, GenericParamSummary, HirGenericArg, ImportItemSummary,
    InterfaceDeclSummary, ItemTree, KriInterface, MetaConstSummary, PROFILE_FREESTANDING,
    PROFILE_GPU, PROFILE_NATIVE, PROFILE_WASM, ParamMode, ParamSig, ProfileSet, ReceiverMode,
    TypeAliasItem, TypeDeclKind, TypeDeclSummary, TypeRefSummary, UnitDeclSummary, UnitExprSummary,
    Visibility,
};

pub fn lower_cst_to_hir(
    _file: FileId,
    root: &ast::SourceFile,
    interner: &Interner,
) -> (ItemTree, KriInterface, HirModule) {
    let mut lowerer = HirLowerer {
        interner,
        module: HirModule::default(),
    };

    let module_profiles = root
        .module_decl()
        .map(|module| profile_of(module.attrs(), ProfileSet::native()))
        .unwrap_or_else(ProfileSet::native);
    let module_path = root
        .module_decl()
        .and_then(|module| module.path())
        .map(|path| {
            path.syntax()
                .text()
                .to_string()
                .split('.')
                .map(|part| interner.intern(part.trim()))
                .collect::<Vec<_>>()
        });
    let imports = root
        .import_decls()
        .map(|import| ImportItemSummary {
            path: import
                .path()
                .map(|path| path.syntax().text().to_string())
                .unwrap_or_default(),
            alias: import
                .as_()
                .and_then(|_| import.alias())
                .map(|token| token.text().to_string()),
        })
        .collect::<Vec<_>>();

    let mut types = Vec::new();
    let mut interfaces = Vec::new();
    let mut enums = Vec::new();
    let mut meta_consts = Vec::new();
    let mut units = Vec::new();
    let mut functions = Vec::new();
    let mut extern_funcs = Vec::new();
    let mut type_aliases = Vec::new();
    for item in root.items() {
        if let Some(struct_decl) = item.struct_decl() {
            let summary = lowerer.lower_struct_decl(&struct_decl, module_profiles);
            types.push(summary);
        } else if let Some(interface_decl) = item.interface_decl() {
            interfaces.push(lowerer.lower_interface_decl(&interface_decl));
        } else if let Some(class_decl) = item.class_decl() {
            let kind = if class_decl.linears().next().is_some() {
                TypeDeclKind::LinearClass
            } else {
                TypeDeclKind::Class
            };
            let summary = lowerer.lower_class_decl(kind, &class_decl, module_profiles);
            types.push(summary);
        } else if let Some(enum_decl) = item.enum_decl() {
            let summary = lowerer.lower_enum_decl(&enum_decl);
            enums.push(summary);
        } else if let Some(meta) = item.meta_const_decl() {
            meta_consts.push(lowerer.lower_meta_const_decl(&meta));
        } else if let Some(unit_decl) = item.unit_decl() {
            units.push(lower_unit_decl(&unit_decl, interner));
        } else if let Some(affine) = item.affine_unit_decl() {
            units.push(lower_affine_unit_decl(&affine, interner));
        } else if let Some(func) = item.func_decl() {
            let (summary, hir_func) = lowerer.lower_func(&func, module_profiles, None, None);
            functions.push(summary);
            lowerer.module.functions.alloc(hir_func);
        } else if let Some(extern_decl) = item.extern_func_decl() {
            extern_funcs.push(lowerer.lower_extern(&extern_decl));
        } else if let Some(alias_decl) = item.type_alias_decl() {
            type_aliases.push(lowerer.lower_type_alias(&alias_decl));
        }
    }

    let item_hash = item_tree_hash(
        interner,
        module_path.as_deref(),
        module_profiles,
        &imports,
        &types,
        &interfaces,
        &enums,
        &meta_consts,
        &units,
        &functions,
        &extern_funcs,
        &type_aliases,
    );
    let item_tree = ItemTree {
        module_path,
        profiles: module_profiles,
        imports,
        types,
        interfaces,
        enums,
        meta_consts,
        units,
        functions,
        extern_funcs,
        type_aliases,
        hash: item_hash,
    };
    let interface = kri_from_item_tree(&item_tree, interner);
    (item_tree, interface, lowerer.module)
}

pub fn kri_from_item_tree(item_tree: &ItemTree, interner: &Interner) -> KriInterface {
    let mut exported = item_tree
        .functions
        .iter()
        .filter(|function| function.visibility == Visibility::Export)
        .map(|function| ExportFuncSummary {
            name: function.name,
            params: function
                .params
                .iter()
                .map(|param| param.ty.clone())
                .collect(),
            ret_ty: function.ret_ty.clone(),
            effects: function.effects.clone(),
            span: function.span,
        })
        .collect::<Vec<_>>();
    exported.sort_by_key(|function| interner.resolve(function.name, str::to_string));
    let mut exported_types = item_tree
        .types
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .map(|item| {
            let mut summary = item.clone();
            summary
                .methods
                .retain(|method| method.visibility == Visibility::Export);
            summary
        })
        .collect::<Vec<_>>();
    exported_types.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_interfaces = item_tree
        .interfaces
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_interfaces.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_enums = item_tree
        .enums
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_enums.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_meta_consts = item_tree
        .meta_consts
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_meta_consts.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_units = item_tree
        .units
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_units.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_extern_funcs = item_tree
        .extern_funcs
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_extern_funcs.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let mut exported_type_aliases = item_tree
        .type_aliases
        .iter()
        .filter(|item| item.visibility == Visibility::Export)
        .cloned()
        .collect::<Vec<_>>();
    exported_type_aliases.sort_by_key(|item| interner.resolve(item.name, str::to_string));
    let kri_hash = interface_hash(
        interner,
        item_tree.module_path.as_deref(),
        item_tree.profiles,
        &exported,
        &exported_types,
        &exported_interfaces,
        &exported_enums,
        &exported_meta_consts,
        &exported_units,
        &exported_extern_funcs,
        &exported_type_aliases,
    );
    let mut transitive_effects = BTreeSet::new();
    for function in &exported {
        transitive_effects.extend(function.effects.allowed.iter().copied());
    }
    for extern_func in &exported_extern_funcs {
        transitive_effects.extend(extern_func.effects.allowed.iter().copied());
    }
    KriInterface {
        module_path: item_tree.module_path.clone(),
        profiles: item_tree.profiles,
        exported_functions: exported,
        exported_types,
        exported_interfaces,
        exported_enums,
        exported_meta_consts,
        exported_units,
        exported_extern_funcs,
        exported_type_aliases,
        transitive_effects,
        kri_hash,
    }
}

fn lower_unit_decl(decl: &ast::UnitDecl, interner: &Interner) -> UnitDeclSummary {
    let name = decl
        .name()
        .map(|token| interner.intern(token.text()))
        .unwrap_or_else(|| interner.intern("<missing>"));
    let backing = decl.backing().map(|ty| type_ref_summary(Some(&ty)));
    let expr = decl.expr().map(|expr| UnitExprSummary {
        factors: unit_factors(&expr, interner),
    });
    UnitDeclSummary {
        name,
        visibility: visibility_of(decl.visibility()),
        affine: false,
        backing,
        expr,
        delta_unit: None,
        span: span_of(decl.syntax()),
    }
}

fn lower_affine_unit_decl(decl: &ast::AffineUnitDecl, interner: &Interner) -> UnitDeclSummary {
    UnitDeclSummary {
        name: decl
            .name()
            .map(|token| interner.intern(token.text()))
            .unwrap_or_else(|| interner.intern("<missing>")),
        visibility: visibility_of(decl.visibility()),
        affine: true,
        backing: decl.backing().map(|ty| type_ref_summary(Some(&ty))),
        expr: None,
        delta_unit: decl
            .delta_unit()
            .map(|path| path.syntax().text().to_string().trim().to_string()),
        span: span_of(decl.syntax()),
    }
}

fn unit_factors(expr: &ast::UnitExpr, interner: &Interner) -> Vec<(String, i8)> {
    let mut factors = Vec::new();
    let mut sign = 1i8;
    for element in expr.syntax().children_with_tokens() {
        match element {
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Star => sign = 1,
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Slash => sign = -1,
            NodeOrToken::Node(node) => {
                let Some(factor) = ast::UnitFactor::cast(node) else {
                    continue;
                };
                let Some(unit) = factor.unit() else {
                    continue;
                };
                let exponent = factor
                    .exp()
                    .and_then(|token| token.text().parse::<i8>().ok())
                    .unwrap_or(1);
                let exponent = if factor.neg().is_some() {
                    -exponent
                } else {
                    exponent
                };
                factors.push((
                    unit.syntax().text().to_string().trim().to_string(),
                    sign * exponent,
                ));
            }
            _ => {}
        }
    }
    let _ = interner;
    factors
}

struct HirLowerer<'a> {
    interner: &'a Interner,
    module: HirModule,
}

impl HirLowerer<'_> {
    fn lower_struct_decl(
        &mut self,
        decl: &ast::StructDecl,
        module_profiles: ProfileSet,
    ) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(decl.generic_param_list());
        let conforms_to = self.conformance(decl.conformance_list());
        let conform_flat = conforms_to.iter().flatten().copied().collect::<Vec<_>>();
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        let methods = self.lower_methods(decl.func_decls(), name, module_profiles);
        let summary = TypeDeclSummary {
            name,
            kind: TypeDeclKind::Struct,
            visibility,
            generic_params,
            conforms_to: conform_flat,
            fields: fields.iter().map(|(summary, _)| summary.clone()).collect(),
            methods: methods.iter().map(|(summary, _)| summary.clone()).collect(),
            span,
        };
        self.module.types.alloc(HirTypeDecl {
            name,
            kind: TypeDeclKind::Struct,
            visibility,
            generic_params: hir_generic_params,
            conforms_to,
            fields: fields.into_iter().map(|(_, field)| field).collect(),
            methods: methods.into_iter().map(|(_, id)| id).collect(),
            span,
        });
        summary
    }

    fn lower_class_decl(
        &mut self,
        kind: TypeDeclKind,
        decl: &ast::ClassDecl,
        module_profiles: ProfileSet,
    ) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(decl.generic_param_list());
        let conforms_to = self.conformance(decl.conformance_list());
        let conform_flat = conforms_to.iter().flatten().copied().collect::<Vec<_>>();
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        let methods = self.lower_methods(decl.func_decls(), name, module_profiles);
        let summary = TypeDeclSummary {
            name,
            kind,
            visibility,
            generic_params,
            conforms_to: conform_flat,
            fields: fields.iter().map(|(summary, _)| summary.clone()).collect(),
            methods: methods.iter().map(|(summary, _)| summary.clone()).collect(),
            span,
        };
        self.module.types.alloc(HirTypeDecl {
            name,
            kind,
            visibility,
            generic_params: hir_generic_params,
            conforms_to,
            fields: fields.into_iter().map(|(_, field)| field).collect(),
            methods: methods.into_iter().map(|(_, id)| id).collect(),
            span,
        });
        summary
    }

    fn lower_methods(
        &mut self,
        decls: impl Iterator<Item = ast::FuncDecl>,
        owner: SymId,
        module_profiles: ProfileSet,
    ) -> Vec<(FuncSigItem, HirFuncId)> {
        decls
            .map(|func| {
                let receiver_mode = self.receiver_mode_of(&func);
                let (summary, hir) =
                    self.lower_func(&func, module_profiles, Some(owner), Some(receiver_mode));
                let id = self.module.functions.alloc(hir);
                (summary, id)
            })
            .collect()
    }

    fn receiver_mode_of(&self, func: &ast::FuncDecl) -> ReceiverMode {
        if let Some(projection) = func.field_projs().next() {
            let fields = projection
                .idents()
                .map(|token| self.interner.intern(token.text()))
                .collect();
            return ReceiverMode::InoutFields(fields);
        }
        if func.move_s().next().is_some() {
            return ReceiverMode::Move;
        }
        if func.static_s().next().is_some() {
            return ReceiverMode::Static;
        }
        if func.inouts().next().is_some() {
            return ReceiverMode::Inout;
        }
        ReceiverMode::In
    }

    fn generic_params(
        &self,
        list: Option<ast::GenericParamList>,
    ) -> (Vec<GenericParamSummary>, Vec<HirGenericParam>) {
        let Some(list) = list else {
            return (Vec::new(), Vec::new());
        };
        let mut summaries = Vec::new();
        let mut hirs = Vec::new();
        for param in list.generic_params() {
            if let Some(meta) = param.const_generic_param() {
                let Some(token) = meta.name() else {
                    continue;
                };
                let name = self.interner.intern(token.text());
                let meta_ty = type_ref_summary(meta.ty().as_ref());
                summaries.push(GenericParamSummary {
                    name,
                    bounds: Vec::new(),
                    meta_ty: Some(meta_ty.clone()),
                });
                hirs.push(HirGenericParam {
                    name,
                    kind: HirGenericParamKind::MetaConst { ty: meta_ty },
                    span: span_of(param.syntax()),
                });
                continue;
            }
            let Some(plain) = param.type_generic_param() else {
                continue;
            };
            let Some(token) = plain.name() else {
                continue;
            };
            let name = self.interner.intern(token.text());
            let bounds = plain
                .type_bound_list()
                .map(|list| self.bound_list(&list))
                .unwrap_or_default();
            summaries.push(GenericParamSummary {
                name,
                bounds: bounds.clone(),
                meta_ty: None,
            });
            hirs.push(HirGenericParam {
                name,
                kind: HirGenericParamKind::Type {
                    bounds: vec![bounds],
                },
                span: span_of(param.syntax()),
            });
        }
        (summaries, hirs)
    }

    fn bound_list(&self, list: &ast::TypeBoundList) -> Vec<SymId> {
        list.qual_idents()
            .map(|path| {
                self.interner
                    .intern(path.syntax().text().to_string().trim())
            })
            .collect()
    }

    fn conformance(&self, list: Option<ast::ConformanceList>) -> Vec<Vec<SymId>> {
        list.and_then(|list| list.type_bound_list())
            .map(|list| vec![self.bound_list(&list)])
            .unwrap_or_default()
    }

    fn lower_interface_decl(&mut self, decl: &ast::InterfaceDecl) -> InterfaceDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let methods = decl
            .interface_methods()
            .map(|method| self.lower_interface_method(&method))
            .collect::<Vec<_>>();
        self.module.interfaces.alloc(HirInterfaceDecl {
            name,
            visibility,
            methods: methods.iter().map(|(_, hir)| hir.clone()).collect(),
            span,
        });
        InterfaceDeclSummary {
            name,
            visibility,
            methods: methods.into_iter().map(|(summary, _)| summary).collect(),
            span,
        }
    }

    fn lower_interface_method(
        &mut self,
        method: &ast::InterfaceMethod,
    ) -> (FuncSigItem, HirInterfaceMethod) {
        let span = span_of(method.syntax());
        let name = method
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let params = method
            .param_list()
            .map(|list| self.params_of(list))
            .unwrap_or_default();
        let ret_ty = method
            .return_type()
            .and_then(|return_type| return_type.ty())
            .map(|ty| type_ref_summary(Some(&ty)));
        let effects = method
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let receiver_mode = self.interface_receiver_mode(method);
        let summary = FuncSigItem {
            name,
            visibility: Visibility::Internal,
            generic_params: Vec::new(),
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            effects: effects.clone(),
            is_raw: method.raws().next().is_some(),
            profiles: ProfileSet::default(),
            owner_type: None,
            receiver_mode: Some(receiver_mode.clone()),
            span,
        };
        (
            summary,
            HirInterfaceMethod {
                name,
                receiver_mode: Some(receiver_mode),
                params,
                ret_ty,
                effects,
                span,
            },
        )
    }

    fn params_of(&mut self, list: ast::ParamList) -> Vec<ParamSig> {
        list.params()
            .map(|param| ParamSig {
                name: param
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                mode: param_mode(&param),
                ty: self.type_ref(param.ty().as_ref()),
            })
            .collect()
    }

    fn interface_receiver_mode(&self, method: &ast::InterfaceMethod) -> ReceiverMode {
        if let Some(projection) = method.field_projs().next() {
            let fields = projection
                .idents()
                .map(|token| self.interner.intern(token.text()))
                .collect();
            return ReceiverMode::InoutFields(fields);
        }
        if method.move_s().next().is_some() {
            return ReceiverMode::Move;
        }
        if method.static_s().next().is_some() {
            return ReceiverMode::Static;
        }
        if method.inouts().next().is_some() {
            return ReceiverMode::Inout;
        }
        ReceiverMode::In
    }

    fn lower_enum_decl(&mut self, decl: &ast::EnumDecl) -> EnumDeclSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let backing_ty = decl.backing().as_ref().map(|ty| self.type_ref(Some(ty)));
        let mut summaries = Vec::new();
        let mut hirs = Vec::new();
        for variant in decl.enum_variants() {
            let Some(token) = variant.name() else {
                continue;
            };
            let variant_name = self.interner.intern(token.text());
            let fields = variant
                .variant_payload()
                .map(|payload| {
                    payload
                        .type_refs()
                        .map(|ty| self.type_ref(Some(&ty)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            summaries.push(EnumVariantSummary {
                name: variant_name,
                fields: fields.clone(),
            });
            hirs.push(HirEnumVariant {
                name: variant_name,
                fields,
                span: span_of(variant.syntax()),
            });
        }
        self.module.enums.alloc(HirEnumDecl {
            name,
            visibility,
            backing_ty: backing_ty.clone(),
            variants: hirs,
            span,
        });
        EnumDeclSummary {
            name,
            visibility,
            backing_ty,
            variants: summaries,
            span,
        }
    }

    fn lower_meta_const_decl(&mut self, decl: &ast::MetaConstDecl) -> MetaConstSummary {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let ty = self.type_ref(decl.ty().as_ref());
        let value = decl
            .value()
            .map(|expression| self.lower_expr(&expression))
            .unwrap_or_else(|| self.lower_missing(span));
        let value_text = decl
            .value()
            .map(|expression| expression.syntax().text().to_string().trim().to_string())
            .unwrap_or_default();
        self.module.meta_consts.alloc(HirMetaConstDecl {
            name,
            visibility: visibility_of(decl.visibility()),
            ty: ty.clone(),
            value,
            span,
        });
        MetaConstSummary {
            name,
            visibility: visibility_of(decl.visibility()),
            ty,
            value_text,
        }
    }

    fn lower_field_decl(&mut self, field: &ast::FieldDecl) -> (FieldDeclSummary, HirFieldDecl) {
        let visibility = visibility_of(field.visibility());
        let name = field
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let ty = self.type_ref(field.ty().as_ref());
        (
            FieldDeclSummary {
                visibility,
                name,
                ty: ty.clone(),
            },
            HirFieldDecl {
                name,
                ty,
                visibility,
            },
        )
    }

    fn lower_extern(&mut self, decl: &ast::ExternFuncDecl) -> ExternFuncItem {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let abi = decl
            .abi()
            .map(|token| token.text().trim_matches('"').to_string())
            .unwrap_or_default();
        let params = decl
            .param_list()
            .map(|list| self.params_of(list))
            .unwrap_or_default();
        let ret_ty = decl
            .return_type()
            .and_then(|return_type| return_type.ty())
            .map(|ty| self.type_ref(Some(&ty)));
        let effects = decl
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let abi_symbol = self.interner.intern(&abi);
        self.module.extern_funcs.alloc(HirExternFuncDecl {
            name,
            visibility,
            abi: abi_symbol,
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            effects: effects.clone(),
            span,
        });
        ExternFuncItem {
            name,
            visibility,
            abi,
            params,
            ret_ty,
            effects,
            span,
        }
    }

    fn lower_type_alias(&mut self, decl: &ast::TypeAliasDecl) -> TypeAliasItem {
        let span = span_of(decl.syntax());
        let name = decl
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(decl.visibility());
        let target = decl
            .target()
            .map(|ty| self.type_ref(Some(&ty)))
            .unwrap_or_else(|| type_ref_summary(None));
        self.module.type_aliases.alloc(HirTypeAliasDecl {
            name,
            visibility,
            target: target.clone(),
            span,
        });
        TypeAliasItem {
            name,
            visibility,
            target,
            span,
        }
    }

    fn lower_func(
        &mut self,
        func: &ast::FuncDecl,
        module_profiles: ProfileSet,
        owner_type: Option<SymId>,
        receiver_mode: Option<ReceiverMode>,
    ) -> (FuncSigItem, HirFunc) {
        let span = span_of(func.syntax());
        let name = func
            .name()
            .map(|token| self.interner.intern(token.text()))
            .unwrap_or_else(|| self.interner.intern("<missing>"));
        let visibility = visibility_of(func.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(func.generic_param_list());
        let is_raw = func.raws().next().is_some();
        let profiles = profile_of(func.attrs(), module_profiles);
        let params = func
            .param_list()
            .map(|list| {
                list.params()
                    .map(|param| ParamSig {
                        name: param
                            .name()
                            .map(|token| self.interner.intern(token.text()))
                            .unwrap_or_else(|| self.interner.intern("<missing>")),
                        mode: param_mode(&param),
                        ty: self.type_ref(param.ty().as_ref()),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let ret_ty = func
            .return_type()
            .and_then(|return_type| return_type.ty())
            .map(|ty| self.type_ref(Some(&ty)));
        let effects = func
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let body = if let Some(body) = func.body() {
            self.lower_block(&body)
        } else if let Some(arrow) = func.arrow_body() {
            let expression = arrow
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let statement = self.module.stmts.alloc(HirStmt {
                span,
                kind: HirStmtKind::Expr { expr: expression },
            });
            HirBlock {
                span,
                stmts: vec![statement],
            }
        } else {
            HirBlock {
                span,
                stmts: Vec::new(),
            }
        };

        let summary = FuncSigItem {
            name,
            visibility,
            generic_params,
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            effects: effects.clone(),
            is_raw,
            profiles,
            owner_type,
            receiver_mode: receiver_mode.clone(),
            span,
        };
        let hir = HirFunc {
            name,
            generic_params: hir_generic_params,
            params,
            ret_ty,
            effects,
            is_raw,
            visibility,
            profiles,
            owner_type,
            receiver_mode,
            body,
            span,
        };
        (summary, hir)
    }

    fn lower_block(&mut self, block: &ast::Block) -> HirBlock {
        let span = span_of(block.syntax());
        let stmts = block
            .stmts()
            .filter_map(|stmt| self.lower_stmt(&stmt))
            .collect();
        HirBlock { span, stmts }
    }

    fn lower_stmt(&mut self, stmt: &ast::Stmt) -> Option<HirStmtId> {
        let span = span_of(stmt.syntax());
        let kind = if let Some(binding) = stmt.let_stmt() {
            HirStmtKind::Binding {
                is_mut: true,
                name: binding
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                ty: binding.ty().as_ref().map(|ty| self.type_ref(Some(ty))),
                init: binding
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        } else if let Some(binding) = stmt.const_stmt() {
            HirStmtKind::Binding {
                is_mut: false,
                name: binding
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                ty: binding.ty().as_ref().map(|ty| self.type_ref(Some(ty))),
                init: binding
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        } else if let Some(meta) = stmt.meta_const_decl() {
            HirStmtKind::MetaConst {
                name: meta
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                ty: self.type_ref(meta.ty().as_ref()),
                value: meta
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        } else if let Some(return_stmt) = stmt.return_stmt() {
            HirStmtKind::Return {
                value: return_stmt
                    .value()
                    .map(|expression| self.lower_expr(&expression)),
            }
        } else if let Some(guard) = stmt.guard_stmt() {
            if let Some(binding) = guard.if_const_binding() {
                HirStmtKind::GuardConst {
                    name: binding
                        .name()
                        .map(|token| self.interner.intern(token.text()))
                        .unwrap_or_else(|| self.interner.intern("<missing>")),
                    value: binding
                        .value()
                        .map(|expression| self.lower_expr(&expression))
                        .unwrap_or_else(|| self.lower_missing(span)),
                    else_block: guard
                        .else_block()
                        .map(|block| self.lower_block(&block))
                        .unwrap_or(HirBlock {
                            span,
                            stmts: Vec::new(),
                        }),
                    span,
                }
            } else {
                HirStmtKind::Guard {
                    cond: guard
                        .cond()
                        .map(|expression| self.lower_expr(&expression))
                        .unwrap_or_else(|| self.lower_missing(span)),
                    else_block: guard
                        .else_block()
                        .map(|block| self.lower_block(&block))
                        .unwrap_or(HirBlock {
                            span,
                            stmts: Vec::new(),
                        }),
                    span,
                }
            }
        } else if stmt.break_stmt().is_some() {
            HirStmtKind::Break { span }
        } else if stmt.continue_stmt().is_some() {
            HirStmtKind::Continue { span }
        } else if let Some(defer) = stmt.defer_stmt() {
            let kind = match defer.kind().map(|token| token.kind()) {
                Some(SyntaxKind::Errdefer) => DeferKind::Errdefer,
                Some(SyntaxKind::Okdefer) => DeferKind::Okdefer,
                _ => DeferKind::Defer,
            };
            HirStmtKind::Defer {
                kind,
                body: defer
                    .body()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                span,
            }
        } else {
            let expr_stmt = stmt.expr_stmt()?;
            HirStmtKind::Expr {
                expr: expr_stmt
                    .expr()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            }
        };
        Some(self.module.stmts.alloc(HirStmt { span, kind }))
    }

    fn split_type_inst(
        &mut self,
        expression: Option<ast::Expr>,
    ) -> (Option<ast::Expr>, Vec<HirGenericArg>) {
        if let Some(expression) = &expression
            && let Some(inst) = expression.type_inst_expr()
        {
            let type_args = inst
                .type_arg_list()
                .map(|list| self.generic_args(&list))
                .unwrap_or_default();
            return (inst.base(), type_args);
        }
        (expression, Vec::new())
    }

    fn generic_args(&mut self, list: &ast::TypeArgList) -> Vec<HirGenericArg> {
        list.generic_args()
            .map(|arg| {
                if let Some(ty) = arg.type_ref() {
                    HirGenericArg::Type(self.type_ref(Some(&ty)))
                } else if let Some(literal) = arg.literal() {
                    generic_arg_literal(&literal)
                } else {
                    HirGenericArg::Type(type_ref_summary(None))
                }
            })
            .collect()
    }

    fn type_ref(&mut self, ty: Option<&ast::TypeRef>) -> TypeRefSummary {
        let Some(ty) = ty else {
            return type_ref_summary(None);
        };
        let type_args = ty
            .type_arg_list()
            .map(|list| self.generic_args(&list))
            .unwrap_or_default();
        let array_len = ty
            .type_suffixs()
            .find_map(|suffix| suffix.array_suffix())
            .and_then(|array| {
                let len = array.len()?;
                if let Some(literal) = len.literal()
                    && let Some(token) = literal.int_number()
                    && let Ok(value) = token.text().parse::<u64>()
                {
                    return Some(ArrayLenSummary::Literal(value));
                }
                let text = len.syntax().text().to_string().trim().to_string();
                let expr = self.lower_expr(&len);
                Some(ArrayLenSummary::Expr { expr, text })
            });
        TypeRefSummary {
            name: ty
                .qual_ident()
                .map(|path| path.syntax().text().to_string())
                .unwrap_or_else(|| "i32".into()),
            type_args,
            pointer: ty
                .type_suffixs()
                .any(|suffix| suffix.ptr_suffix().is_some()),
            pointer_mutable: ty
                .type_suffixs()
                .find_map(|suffix| suffix.ptr_suffix())
                .is_none_or(|suffix| suffix.ro().is_none()),
            optional: ty
                .type_suffixs()
                .any(|suffix| suffix.opt_suffix().is_some()),
            slice: ty
                .type_suffixs()
                .any(|suffix| suffix.slice_suffix().is_some())
                .then_some(false),
            array_len,
        }
    }

    fn lower_expr(&mut self, expression: &ast::Expr) -> HirExprId {
        let span = span_of(expression.syntax());
        let kind = if let Some(literal) = expression.literal() {
            self.lower_literal(&literal, span)
        } else if let Some(identifier) = expression.ident_ref() {
            HirExprKind::LocalRef(
                identifier
                    .ident()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
            )
        } else if expression.this_expr().is_some() {
            HirExprKind::This
        } else if let Some(switch) = expression.switch_expr() {
            let scrutinee = switch
                .scrutinee()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let arms = switch
                .switch_arms()
                .map(|arm| self.lower_switch_arm(&arm))
                .collect::<Vec<_>>();
            HirExprKind::Switch { scrutinee, arms }
        } else if let Some(binary) = expression.binary_expr() {
            let left = binary
                .left()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let right = binary
                .right()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            if binary.op().map(|token| token.kind()) == Some(SyntaxKind::QuestionQuestion) {
                HirExprKind::Coalesce {
                    lhs: left,
                    rhs: right,
                }
            } else {
                HirExprKind::Binary {
                    op: binary_op(binary.op().map(|token| token.kind())),
                    lhs: left,
                    rhs: right,
                }
            }
        } else if let Some(call) = expression.call_expr() {
            let args = call
                .arg_list()
                .map(|list| {
                    list.exprs()
                        .map(|expression| self.lower_expr(&expression))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let callee = call.callee();
            let (callee, type_args) = self.split_type_inst(callee);
            let simple = callee
                .as_ref()
                .and_then(|callee| callee.ident_ref())
                .and_then(|identifier| identifier.ident())
                .map(|token| self.interner.intern(token.text()));
            if let Some(callee) = simple {
                HirExprKind::Call {
                    callee,
                    type_args,
                    args,
                }
            } else if let Some(field) = callee.as_ref().and_then(|callee| callee.field_expr()) {
                let receiver = field
                    .base()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span));
                let method = field
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>"));
                HirExprKind::MethodCall {
                    receiver,
                    method,
                    type_args,
                    args,
                }
            } else {
                HirExprKind::Missing
            }
        } else if let Some(struct_lit) = expression.struct_lit_expr() {
            let type_name = struct_lit
                .path()
                .map(|path| {
                    self.interner
                        .intern(path.syntax().text().to_string().trim())
                })
                .unwrap_or_else(|| self.interner.intern("<missing>"));
            let fields = struct_lit
                .struct_field_inits()
                .filter_map(|field| {
                    let name = self.interner.intern(field.name()?.text());
                    let value = match field.value() {
                        Some(expression) => self.lower_expr(&expression),
                        None => self.module.exprs.alloc(HirExpr {
                            span,
                            kind: HirExprKind::LocalRef(name),
                        }),
                    };
                    Some((name, value))
                })
                .collect();
            let type_args = struct_lit
                .type_arg_list()
                .map(|list| self.generic_args(&list))
                .unwrap_or_default();
            HirExprKind::StructLit {
                type_name,
                type_args,
                fields,
            }
        } else if let Some(paren) = expression.paren_expr() {
            return paren
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
        } else if let Some(prefix) = expression.prefix_expr() {
            let op = prefix.op().map(|token| token.kind());
            let operand = prefix
                .operand()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            match op {
                Some(SyntaxKind::Minus) => HirExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                },
                Some(SyntaxKind::Bang) => HirExprKind::Unary {
                    op: UnaryOp::Not,
                    operand,
                },
                Some(SyntaxKind::Tilde) => HirExprKind::Unary {
                    op: UnaryOp::BitNot,
                    operand,
                },
                Some(SyntaxKind::Move) => HirExprKind::Move(operand),
                Some(SyntaxKind::Inout) => HirExprKind::Inout(operand),
                Some(SyntaxKind::Try) => HirExprKind::Try(operand),
                _ => HirExprKind::Missing,
            }
        } else if let Some(throw) = expression.throw_expr() {
            HirExprKind::Throw(
                throw
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            )
        } else if let Some(catch) = expression.catch_expr() {
            let expr = catch
                .expr()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let fallback = catch
                .fallback()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            HirExprKind::Catch { expr, fallback }
        } else if let Some(inst) = expression.type_inst_expr() {
            let base = inst
                .base()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let type_args = inst
                .type_arg_list()
                .map(|list| self.generic_args(&list))
                .unwrap_or_default();
            HirExprKind::TypeInst { base, type_args }
        } else if let Some(field) = expression.field_expr() {
            let base = field
                .base()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let name = field
                .name()
                .map(|token| self.interner.intern(token.text()))
                .unwrap_or_else(|| self.interner.intern("<missing>"));
            HirExprKind::FieldAccess { base, field: name }
        } else if let Some(if_expr) = expression.if_expr() {
            self.lower_if_kind(&if_expr)
        } else if let Some(while_expr) = expression.while_expr() {
            HirExprKind::While {
                cond: while_expr
                    .cond()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                body: while_expr
                    .body()
                    .map(|block| self.lower_block(&block))
                    .unwrap_or(HirBlock {
                        span,
                        stmts: Vec::new(),
                    }),
            }
        } else if let Some(loop_expr) = expression.loop_expr() {
            HirExprKind::Loop {
                body: loop_expr
                    .body()
                    .map(|block| self.lower_block(&block))
                    .unwrap_or(HirBlock {
                        span,
                        stmts: Vec::new(),
                    }),
            }
        } else if let Some(for_expr) = expression.for_expr() {
            let binding = for_expr
                .binding()
                .map(|token| self.interner.intern(token.text()))
                .unwrap_or_else(|| self.interner.intern("<missing>"));
            let iterable = for_expr
                .iterable()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            HirExprKind::For {
                binding,
                iterable,
                body: for_expr
                    .body()
                    .map(|block| self.lower_block(&block))
                    .unwrap_or(HirBlock {
                        span,
                        stmts: Vec::new(),
                    }),
                span,
            }
        } else if let Some(array_lit) = expression.array_lit_expr() {
            if array_lit.semicolon().is_some() {
                let count = array_lit
                    .repeat_count()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span));
                HirExprKind::ArrayRepeat {
                    value: array_lit
                        .repeat_value()
                        .map(|expression| self.lower_expr(&expression))
                        .unwrap_or_else(|| self.lower_missing(span)),
                    count,
                }
            } else {
                HirExprKind::ArrayLit(
                    array_lit
                        .exprs()
                        .map(|expression| self.lower_expr(&expression))
                        .collect(),
                )
            }
        } else if let Some(index_expr) = expression.index_expr() {
            let base = index_expr
                .base()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            let index = index_expr
                .index()
                .map(|expression| self.lower_expr(&expression))
                .unwrap_or_else(|| self.lower_missing(span));
            if let Some(range) = index_expr
                .index()
                .and_then(|expression| expression.range_expr())
            {
                let op_start = range.op().map(|token| token.text_range().start());
                let first_start = range
                    .start()
                    .map(|expression| expression.syntax().text_range().start());
                let open_start =
                    matches!((op_start, first_start), (Some(op), Some(first)) if first > op);
                let start_expr = if open_start { None } else { range.start() };
                let end_expr = if open_start {
                    range.start()
                } else {
                    range.end()
                };
                HirExprKind::SubSlice {
                    base,
                    start: start_expr.map(|expression| self.lower_expr(&expression)),
                    end: end_expr.map(|expression| self.lower_expr(&expression)),
                    inclusive: range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq),
                }
            } else {
                HirExprKind::Index { base, index }
            }
        } else if let Some(range) = expression.range_expr() {
            let inclusive = range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq);
            HirExprKind::Range {
                start: range
                    .start()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                end: range
                    .end()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                inclusive,
            }
        } else if let Some(raw) = expression.raw_block_expr() {
            HirExprKind::RawBlock(raw.body().map(|block| self.lower_block(&block)).unwrap_or(
                HirBlock {
                    span,
                    stmts: Vec::new(),
                },
            ))
        } else if let Some(block) = expression.block() {
            HirExprKind::Block(self.lower_block(&block))
        } else if let Some(deref) = expression.postfix_deref_expr() {
            HirExprKind::Deref(
                deref
                    .base()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
            )
        } else if let Some(dot) = expression.dot_variant() {
            HirExprKind::DotVariant(
                dot.name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
            )
        } else {
            HirExprKind::Missing
        };
        self.module.exprs.alloc(HirExpr { span, kind })
    }

    fn lower_if(&mut self, if_expr: &ast::IfExpr) -> HirExprId {
        let span = span_of(if_expr.syntax());
        let id = self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        });
        let kind = self.lower_if_kind(if_expr);
        self.module.exprs[id].kind = kind;
        id
    }

    fn lower_if_kind(&mut self, if_expr: &ast::IfExpr) -> HirExprKind {
        let span = span_of(if_expr.syntax());
        let then_block = if_expr
            .then_branch()
            .map(|block| self.lower_block(&block))
            .unwrap_or(HirBlock {
                span,
                stmts: Vec::new(),
            });
        let else_branch = if_expr.else_branch().map(|branch| {
            if let Some(nested) = branch.if_expr() {
                HirElse::If(self.lower_if(&nested))
            } else {
                HirElse::Block(
                    branch
                        .block()
                        .map(|block| self.lower_block(&block))
                        .unwrap_or(HirBlock {
                            span,
                            stmts: Vec::new(),
                        }),
                )
            }
        });
        if let Some(binding) = if_expr.if_const_binding() {
            HirExprKind::IfConst {
                name: binding
                    .name()
                    .map(|token| self.interner.intern(token.text()))
                    .unwrap_or_else(|| self.interner.intern("<missing>")),
                value: binding
                    .value()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                then_block,
                else_branch,
            }
        } else {
            HirExprKind::If {
                cond: if_expr
                    .cond()
                    .map(|expression| self.lower_expr(&expression))
                    .unwrap_or_else(|| self.lower_missing(span)),
                then_block,
                else_branch,
            }
        }
    }

    fn lower_switch_arm(&mut self, arm: &ast::SwitchArm) -> HirSwitchArm {
        let span = span_of(arm.syntax());
        let patterns = arm
            .patterns()
            .map(|pattern| self.lower_pattern(&pattern))
            .collect::<Vec<_>>();
        let body = arm
            .syntax()
            .children()
            .filter_map(ast::Expr::cast)
            .last()
            .map(|expression| self.lower_expr(&expression))
            .unwrap_or_else(|| self.lower_missing(span));
        HirSwitchArm {
            patterns,
            body,
            span,
        }
    }

    fn lower_pattern(&mut self, pattern: &ast::Pattern) -> HirPattern {
        let span = span_of(pattern.syntax());
        if pattern.wildcard_pattern().is_some() {
            return HirPattern::Wildcard(span);
        }
        if let Some(range) = pattern.range_pattern() {
            let (start, _) = range
                .start()
                .map(|bound| self.pattern_bound_value(&bound))
                .unwrap_or((0, false));
            let (end, end_byte) = range
                .end()
                .map(|bound| self.pattern_bound_value(&bound))
                .unwrap_or((0, false));
            return HirPattern::Range {
                start,
                end,
                inclusive: range.op().map(|token| token.kind()) == Some(SyntaxKind::DotDotEq),
                is_byte: end_byte,
                span,
            };
        }
        if let Some(variant) = pattern.variant_pattern() {
            let bindings = variant
                .pattern_bindings()
                .map(|binding| {
                    let text = binding.name().map(|token| token.text().to_string());
                    match text.as_deref() {
                        Some("_") | None => None,
                        Some(name) => Some(self.interner.intern(name)),
                    }
                })
                .collect::<Vec<_>>();
            let path = variant.path();
            if let Some(dot) = path
                .as_ref()
                .and_then(|path| ast::DotVariant::cast(path.clone()))
                && let Some(name) = dot.name()
            {
                return HirPattern::Variant {
                    enum_name: None,
                    variant: self.interner.intern(name.text()),
                    bindings,
                    span,
                };
            }
            if let Some(qual) = path
                .as_ref()
                .and_then(|path| ast::QualIdent::cast(path.clone()))
            {
                let text = qual.syntax().text().to_string();
                if let Some((enum_name, variant)) = text.split_once('.') {
                    return HirPattern::Variant {
                        enum_name: Some(self.interner.intern(enum_name.trim())),
                        variant: self.interner.intern(variant.trim()),
                        bindings,
                        span,
                    };
                }
            }
            return HirPattern::Wildcard(span);
        }
        if let Some(literal_pattern) = pattern.literal_pattern() {
            if let Some(bound) = literal_pattern
                .syntax()
                .children()
                .find_map(ast::PatternBound::cast)
            {
                let (value, is_byte) = self.pattern_bound_value(&bound);
                return if is_byte {
                    HirPattern::ByteLit(value as u8, span)
                } else {
                    HirPattern::IntLit(value, span)
                };
            }
            if let Some(literal) = literal_pattern.literal() {
                if literal.true_().is_some() {
                    return HirPattern::BoolLit(true, span);
                }
                if literal.false_().is_some() {
                    return HirPattern::BoolLit(false, span);
                }
                if let Some(token) = literal.int_number() {
                    return HirPattern::IntLit(parse_int(token.text()).unwrap_or(0), span);
                }
                if let Some(token) = literal.byte_lit() {
                    return HirPattern::ByteLit(parse_byte_literal(token.text()), span);
                }
                if let Some(token) = literal.string() {
                    let text = token.text();
                    let inner = text
                        .strip_prefix('"')
                        .and_then(|text| text.strip_suffix('"'))
                        .unwrap_or(text);
                    return HirPattern::StrLit(inner.to_string(), span);
                }
            }
            return HirPattern::Wildcard(span);
        }
        if let Some(qual) = pattern.ident_pattern().and_then(|ident| ident.qual_ident()) {
            let text = qual.syntax().text().to_string();
            let parts = text
                .split('.')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>();
            return match parts.as_slice() {
                [name] => HirPattern::Ident(self.interner.intern(name), span),
                [enum_name, variant] => HirPattern::Variant {
                    enum_name: Some(self.interner.intern(enum_name)),
                    variant: self.interner.intern(variant),
                    bindings: Vec::new(),
                    span,
                },
                _ => HirPattern::Wildcard(span),
            };
        }
        HirPattern::Wildcard(span)
    }

    fn pattern_bound_value(&mut self, bound: &ast::PatternBound) -> (i128, bool) {
        let negative = bound.minus().is_some();
        if let Some(token) = bound.int_number() {
            let magnitude = parse_int(token.text()).unwrap_or(0);
            return (if negative { -magnitude } else { magnitude }, false);
        }
        if let Some(token) = bound.byte_lit() {
            let value = i128::from(parse_byte_literal(token.text()));
            return (if negative { -value } else { value }, true);
        }
        (0, false)
    }

    fn lower_literal(&mut self, literal: &ast::Literal, span: TextSpan) -> HirExprKind {
        if let Some(token) = literal.int_number() {
            HirExprKind::IntLit(parse_int(token.text()).unwrap_or(0))
        } else if let Some(token) = literal.byte_lit() {
            HirExprKind::ByteLit(parse_byte_literal(token.text()))
        } else if let Some(token) = literal.float_number() {
            HirExprKind::FloatLit(token.text().parse().unwrap_or(0.0))
        } else if let Some(token) = literal.dec_number() {
            HirExprKind::FloatLit(token.text().parse().unwrap_or(0.0))
        } else if literal.true_().is_some() {
            HirExprKind::BoolLit(true)
        } else if literal.false_().is_some() {
            HirExprKind::BoolLit(false)
        } else if let Some(token) = literal.string() {
            let text = token.text();
            let bytes = crate::hir::decode_string_literal(text)
                .unwrap_or_else(|_| text.trim_matches('"').as_bytes().to_vec());
            HirExprKind::StringLit {
                text: self.interner.intern(text),
                bytes,
            }
        } else if literal.null().is_some() || literal.undefined().is_some() {
            HirExprKind::Null
        } else {
            let _ = span;
            HirExprKind::Missing
        }
    }

    fn lower_missing(&mut self, span: TextSpan) -> HirExprId {
        self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        })
    }
}

fn visibility_of(visibility: Option<ast::Visibility>) -> Visibility {
    let Some(visibility) = visibility else {
        return Visibility::Internal;
    };
    if visibility.export().is_some() {
        Visibility::Export
    } else if visibility.private().is_some() {
        Visibility::Private
    } else {
        Visibility::Internal
    }
}

fn param_mode(param: &ast::Param) -> ParamMode {
    if param.inout().is_some() {
        ParamMode::Inout
    } else if param.move_().is_some() {
        ParamMode::Move
    } else {
        ParamMode::In
    }
}

fn type_ref_summary(ty: Option<&ast::TypeRef>) -> TypeRefSummary {
    let Some(ty) = ty else {
        return TypeRefSummary {
            name: "i32".into(),
            type_args: Vec::new(),
            pointer: false,
            pointer_mutable: true,
            optional: false,
            slice: None,
            array_len: None,
        };
    };
    TypeRefSummary {
        name: ty
            .qual_ident()
            .map(|path| path.syntax().text().to_string())
            .unwrap_or_else(|| "i32".into()),
        type_args: ty
            .type_arg_list()
            .map(|list| {
                list.generic_args()
                    .map(|arg| {
                        if let Some(inner) = arg.type_ref() {
                            HirGenericArg::Type(type_ref_summary(Some(&inner)))
                        } else if let Some(literal) = arg.literal() {
                            generic_arg_literal(&literal)
                        } else {
                            HirGenericArg::Type(type_ref_summary(None))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        pointer: ty
            .type_suffixs()
            .any(|suffix| suffix.ptr_suffix().is_some()),
        pointer_mutable: ty
            .type_suffixs()
            .find_map(|suffix| suffix.ptr_suffix())
            .is_none_or(|suffix| suffix.ro().is_none()),
        optional: ty
            .type_suffixs()
            .any(|suffix| suffix.opt_suffix().is_some()),
        slice: ty
            .type_suffixs()
            .any(|suffix| suffix.slice_suffix().is_some())
            .then_some(false),
        array_len: ty
            .type_suffixs()
            .find_map(|suffix| suffix.array_suffix())
            .and_then(|array| array.len())
            .and_then(|expr| {
                let literal = expr.literal()?;
                let token = literal.int_number()?;
                let value = token.text().parse::<u64>().ok()?;
                Some(ArrayLenSummary::Literal(value))
            }),
    }
}

fn generic_arg_literal(literal: &ast::Literal) -> HirGenericArg {
    if let Some(token) = literal.int_number() {
        HirGenericArg::Int(parse_int(token.text()).unwrap_or(0))
    } else if literal.true_().is_some() {
        HirGenericArg::Bool(true)
    } else if literal.false_().is_some() {
        HirGenericArg::Bool(false)
    } else {
        HirGenericArg::Type(type_ref_summary(None))
    }
}

fn profile_of(attrs: impl Iterator<Item = ast::Attr>, base: ProfileSet) -> ProfileSet {
    let mut profiles = base;
    let mut found = false;
    for attr in attrs {
        if !attr.name().is_some_and(|token| token.text() == "profile") {
            continue;
        }
        found = true;
        if let Some(args) = attr.attr_args() {
            for expression in args.exprs() {
                collect_profile_expr(&expression, &mut profiles);
            }
        }
    }
    if found { profiles } else { base }
}

fn collect_profile_expr(expression: &ast::Expr, profiles: &mut ProfileSet) {
    if let Some(variant) = expression.dot_variant() {
        let Some(name) = variant.name() else {
            return;
        };
        match name.text() {
            "native" => profiles.insert(PROFILE_NATIVE),
            "gpu" => profiles.insert(PROFILE_GPU),
            "wasm" => profiles.insert(PROFILE_WASM),
            "freestanding" => profiles.insert(PROFILE_FREESTANDING),
            _ => {}
        }
    } else if let Some(binary) = expression.binary_expr() {
        if binary.op().map(|token| token.kind()) == Some(SyntaxKind::Pipe) {
            if let Some(left) = binary.left() {
                collect_profile_expr(&left, profiles);
            }
            if let Some(right) = binary.right() {
                collect_profile_expr(&right, profiles);
            }
        }
    } else if let Some(paren) = expression.paren_expr()
        && let Some(inner) = paren.expr()
    {
        collect_profile_expr(&inner, profiles);
    }
}

fn effect_row(clause: &ast::EffectClause, interner: &Interner) -> crate::item::EffectRowSummary {
    let mut row = crate::item::EffectRowSummary::default();
    let mut positive = true;
    for element in clause.syntax().children_with_tokens() {
        match element {
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Plus => positive = true,
            NodeOrToken::Token(token) if token.kind() == SyntaxKind::Minus => positive = false,
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::EffectAtom => {
                let Some(atom) = ast::EffectAtom::cast(node) else {
                    continue;
                };
                let Some(name) = atom.qual_ident() else {
                    continue;
                };
                let symbol = interner.intern(name.syntax().text().to_string().trim());
                if positive {
                    row.allowed.insert(symbol);
                } else {
                    row.forbidden.insert(symbol);
                }
            }
            _ => {}
        }
    }
    row
}

fn binary_op(kind: Option<SyntaxKind>) -> BinaryOp {
    match kind {
        Some(SyntaxKind::Plus) => BinaryOp::Add,
        Some(SyntaxKind::Minus) => BinaryOp::Sub,
        Some(SyntaxKind::Star) => BinaryOp::Mul,
        Some(SyntaxKind::Slash) => BinaryOp::Div,
        Some(SyntaxKind::Percent) => BinaryOp::Rem,
        Some(SyntaxKind::PlusPercent) => BinaryOp::AddWrap,
        Some(SyntaxKind::MinusPercent) => BinaryOp::SubWrap,
        Some(SyntaxKind::StarPercent) => BinaryOp::MulWrap,
        Some(SyntaxKind::PlusPipe) => BinaryOp::AddSat,
        Some(SyntaxKind::MinusPipe) => BinaryOp::SubSat,
        Some(SyntaxKind::StarPipe) => BinaryOp::MulSat,
        Some(SyntaxKind::PlusQuestion) => BinaryOp::AddChecked,
        Some(SyntaxKind::MinusQuestion) => BinaryOp::SubChecked,
        Some(SyntaxKind::StarQuestion) => BinaryOp::MulChecked,
        Some(SyntaxKind::SlashQuestion) => BinaryOp::DivChecked,
        Some(SyntaxKind::EqEq) => BinaryOp::Eq,
        Some(SyntaxKind::BangEq) => BinaryOp::Ne,
        Some(SyntaxKind::Lt) => BinaryOp::Lt,
        Some(SyntaxKind::LtEq) => BinaryOp::Le,
        Some(SyntaxKind::Gt) => BinaryOp::Gt,
        Some(SyntaxKind::GtEq) => BinaryOp::Ge,
        Some(SyntaxKind::AmpAmp) => BinaryOp::And,
        Some(SyntaxKind::PipePipe) => BinaryOp::Or,
        Some(SyntaxKind::Amp) => BinaryOp::BitAnd,
        Some(SyntaxKind::Pipe) => BinaryOp::BitOr,
        Some(SyntaxKind::Caret) => BinaryOp::BitXor,
        Some(SyntaxKind::Shl) => BinaryOp::Shl,
        Some(SyntaxKind::Shr) => BinaryOp::Shr,
        Some(SyntaxKind::Eq) => BinaryOp::Assign,
        Some(SyntaxKind::PlusEq) => BinaryOp::AddAssign,
        Some(SyntaxKind::MinusEq) => BinaryOp::SubAssign,
        Some(SyntaxKind::StarEq) => BinaryOp::MulAssign,
        Some(SyntaxKind::SlashEq) => BinaryOp::DivAssign,
        Some(SyntaxKind::AmpEq) => BinaryOp::BitAndAssign,
        Some(SyntaxKind::PipeEq) => BinaryOp::BitOrAssign,
        Some(SyntaxKind::CaretEq) => BinaryOp::BitXorAssign,
        Some(SyntaxKind::ShlEq) => BinaryOp::ShlAssign,
        Some(SyntaxKind::ShrEq) => BinaryOp::ShrAssign,
        _ => BinaryOp::Other,
    }
}

fn parse_int(text: &str) -> Option<i128> {
    let text = text.replace('_', "");
    if let Some(rest) = text.strip_prefix("0x") {
        i128::from_str_radix(rest, 16).ok()
    } else if let Some(rest) = text.strip_prefix("0b") {
        i128::from_str_radix(rest, 2).ok()
    } else if let Some(rest) = text.strip_prefix("0o") {
        i128::from_str_radix(rest, 8).ok()
    } else {
        text.parse().ok()
    }
}

fn parse_byte_literal(text: &str) -> u8 {
    let Some(content) = text
        .strip_prefix("b'")
        .and_then(|rest| rest.strip_suffix('\''))
    else {
        return 0;
    };
    if let Some(escape) = content.strip_prefix('\\') {
        return match escape {
            "n" => b'\n',
            "r" => b'\r',
            "t" => b'\t',
            "0" => 0,
            "'" => b'\'',
            "\\" => b'\\',
            _ => escape
                .strip_prefix('x')
                .and_then(|digits| u8::from_str_radix(digits, 16).ok())
                .unwrap_or(0),
        };
    }
    content.as_bytes().first().copied().unwrap_or(0)
}

fn span_of(node: &kor_syntax::SyntaxNode<kor_syntax::KorLanguage>) -> TextSpan {
    let range = node.text_range();
    TextSpan::new(u32::from(range.start()), u32::from(range.end()))
}
