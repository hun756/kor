//! Top-level declaration lowering: structs, classes, enums, interfaces,
//! functions, externs, aliases, units and their signatures.

use kor_base::{Interner, SymId};
use kor_syntax::{AstNode, SyntaxKind, ast};

use crate::hir::{
    HirBlock, HirEnumDecl, HirEnumVariant, HirExprId, HirExternFuncDecl, HirFieldDecl, HirFunc,
    HirFuncId, HirInterfaceDecl, HirInterfaceMethod, HirMetaAssert, HirMetaConstDecl,
    HirStaticDecl, HirStmt, HirStmtKind, HirTypeAliasDecl, HirTypeDecl, HirUnionDecl,
    HirWhereClause,
};
use crate::item::{
    EnumDeclSummary, EnumVariantSummary, ExternFuncItem, FieldDeclSummary, FuncSigItem,
    InterfaceDeclSummary, MetaConstSummary, ParamSig, ProfileSet, ReceiverMode, TypeAliasItem,
    TypeDeclKind, TypeDeclSummary, UnitDeclSummary, UnitExprSummary, VariantFieldSummary,
    Visibility,
};

use super::types::{type_ref_summary, unit_factors};
use super::{
    HirLowerer, effect_row, intern_name, param_mode, profile_of, realms, span_of, visibility_of,
};

pub(super) fn lower_unit_decl(decl: &ast::UnitDecl, interner: &Interner) -> UnitDeclSummary {
    let name = intern_name(interner, decl.name());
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

pub(super) fn lower_affine_unit_decl(
    decl: &ast::AffineUnitDecl,
    interner: &Interner,
) -> UnitDeclSummary {
    UnitDeclSummary {
        name: intern_name(interner, decl.name()),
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

impl HirLowerer<'_> {
    pub(super) fn lower_struct_decl(
        &mut self,
        decl: &ast::StructDecl,
        module_profiles: ProfileSet,
    ) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(decl.generic_param_list());
        let conforms_to = self.conformance(decl.conformance_list());
        let conform_flat = conforms_to.iter().flatten().copied().collect::<Vec<_>>();
        let distinct = decl.distinct().is_some();
        let mut fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        if distinct && let Some(base) = decl.base() {
            let ty = self.type_ref(Some(&base));
            let value_name = self.interner.intern("value");
            fields.push((
                FieldDeclSummary {
                    visibility: Visibility::Export,
                    name: value_name,
                    ty: ty.clone(),
                    forward: None,
                },
                HirFieldDecl {
                    name: value_name,
                    ty,
                    visibility: Visibility::Export,
                    forward: None,
                },
            ));
        }
        let methods = self.lower_methods(decl.func_decls(), name, module_profiles);
        let destroy = self.lower_destroy_decl(decl.destroy_decls().next(), name, module_profiles);
        let kind = if distinct {
            TypeDeclKind::Distinct
        } else {
            TypeDeclKind::Struct
        };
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
            destroy,
            span,
        });
        summary
    }

    pub(super) fn lower_class_decl(
        &mut self,
        kind: TypeDeclKind,
        decl: &ast::ClassDecl,
        module_profiles: ProfileSet,
    ) -> TypeDeclSummary {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(decl.generic_param_list());
        let conforms_to = self.conformance(decl.conformance_list());
        let conform_flat = conforms_to.iter().flatten().copied().collect::<Vec<_>>();
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field))
            .collect::<Vec<_>>();
        let methods = self.lower_methods(decl.func_decls(), name, module_profiles);
        let destroy = self.lower_destroy_decl(decl.destroy_decls().next(), name, module_profiles);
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
            destroy,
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

    fn lower_destroy_decl(
        &mut self,
        decl: Option<ast::DestroyDecl>,
        owner: SymId,
        module_profiles: ProfileSet,
    ) -> Option<HirFuncId> {
        let decl = decl?;
        let span = span_of(decl.syntax());
        let body = self.block_or_empty(decl.body(), span);
        let name = self.interner.intern("destroy");
        Some(self.module.functions.alloc(HirFunc {
            name,
            is_operator: false,
            operator: None,
            is_symmetric: false,
            is_commutative: false,
            is_verify: false,
            reject_reason: None,
            generic_params: Vec::new(),
            params: Vec::new(),
            ret_ty: None,
            dps_dest: None,
            effects: crate::item::EffectRowSummary::default(),
            realm: None,
            held_realm: None,
            is_raw: false,
            is_destroy: true,
            visibility: Visibility::Private,
            profiles: module_profiles,
            owner_type: Some(owner),
            receiver_mode: Some(ReceiverMode::Inout),
            body,
            span,
        }))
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

    pub(super) fn lower_interface_decl(
        &mut self,
        decl: &ast::InterfaceDecl,
    ) -> InterfaceDeclSummary {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let is_sealed = decl.sealed().is_some();
        let methods = decl
            .interface_members()
            .filter_map(|member| member.interface_method())
            .map(|method| self.lower_interface_method(&method))
            .collect::<Vec<_>>();
        self.module.interfaces.alloc(HirInterfaceDecl {
            name,
            visibility,
            is_sealed,
            methods: methods.iter().map(|(_, hir)| hir.clone()).collect(),
            span,
        });
        InterfaceDeclSummary {
            name,
            visibility,
            is_sealed,
            methods: methods.into_iter().map(|(summary, _)| summary).collect(),
            span,
        }
    }

    fn lower_interface_method(
        &mut self,
        method: &ast::InterfaceMethod,
    ) -> (FuncSigItem, HirInterfaceMethod) {
        let span = span_of(method.syntax());
        let name = self.name_of(method.name());
        let params = method
            .param_list()
            .map(|list| self.params_of(list))
            .unwrap_or_default();
        let ret_ty = method
            .return_type()
            .and_then(|return_type| return_type.ty())
            .map(|ty| self.type_ref(Some(&ty)));
        let effects = method
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let receiver_mode = self.interface_receiver_mode(method);
        let where_conds = match method.where_clause() {
            Some(where_clause) => vec![self.lower_where_clause(&where_clause, name, None)],
            None => Vec::new(),
        };
        let (generic_params, _) = self.generic_params(
            method
                .syntax()
                .children()
                .find_map(ast::GenericParamList::cast),
        );
        let summary = FuncSigItem {
            name,
            is_operator: false,
            operator: None,
            is_symmetric: false,
            is_commutative: false,
            is_verify: false,
            reject_reason: None,
            visibility: Visibility::Internal,
            generic_params,
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            dps_dest: None,
            effects: effects.clone(),
            realm: None,
            held_realm: None,
            is_raw: method.raws().next().is_some(),
            profiles: ProfileSet::default(),
            owner_type: None,
            receiver_mode: Some(receiver_mode.clone()),
            where_conds,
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

    pub(super) fn params_of(&mut self, list: ast::ParamList) -> Vec<ParamSig> {
        list.params()
            .enumerate()
            .map(|(index, param)| {
                let name = if param.colon().is_some() {
                    self.name_of(param.name())
                } else {
                    self.interner.intern(if index == 0 { "a" } else { "b" })
                };
                ParamSig {
                    name,
                    mode: param_mode(&param),
                    ty: self.type_ref(param.ty().as_ref()),
                }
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

    pub(super) fn lower_enum_decl(&mut self, decl: &ast::EnumDecl) -> EnumDeclSummary {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let backing_ty = decl.backing().as_ref().map(|ty| self.type_ref(Some(ty)));
        let mut common_fields = Vec::new();
        for common in decl.enum_commons() {
            for field in common.field_decls() {
                common_fields.push(self.lower_field_decl(&field));
            }
        }
        let mut summaries = Vec::new();
        let mut hirs = Vec::new();
        for variant in decl.enum_variants() {
            let Some(token) = variant.name() else {
                continue;
            };
            let variant_name = self.interner.intern(token.text());
            let mut fields = Vec::new();
            if let Some(payload) = variant.variant_payload() {
                for ty in payload.type_refs() {
                    fields.push(VariantFieldSummary {
                        name: None,
                        ty: self.type_ref(Some(&ty)),
                    });
                }
            } else if let Some(named) = variant.enum_variant_fields() {
                for field in named.field_decls() {
                    let (summary, _) = self.lower_field_decl(&field);
                    fields.push(VariantFieldSummary {
                        name: Some(summary.name),
                        ty: summary.ty,
                    });
                }
            }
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
            common_fields: common_fields.iter().map(|(_, hir)| hir.clone()).collect(),
            variants: hirs,
            span,
        });
        EnumDeclSummary {
            name,
            visibility,
            backing_ty,
            common_fields: common_fields
                .into_iter()
                .map(|(summary, _)| summary)
                .collect(),
            variants: summaries,
            span,
        }
    }

    pub(super) fn lower_static_decl(&mut self, decl: &ast::StaticDecl) -> HirStaticDecl {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let ty_node = decl.ty();
        let ty = ty_node.as_ref().map(|ty| self.type_ref(Some(ty)));
        let ty_span = ty_node.as_ref().map(|ty| span_of(ty.syntax()));
        let value_node = decl.value();
        let init_span = value_node.as_ref().map(|value| span_of(value.syntax()));
        let init = value_node.map(|value| self.lower_expr(&value));
        let mut thread_local_count = 0u32;
        let mut thread_local_args = false;
        let mut thread_local_span = None;
        for attr in decl.attrs() {
            if !attr
                .name()
                .is_some_and(|token| token.text() == "thread_local")
            {
                continue;
            }
            thread_local_count = thread_local_count.saturating_add(1);
            if thread_local_span.is_none() {
                thread_local_span = Some(span_of(attr.syntax()));
            }
            if attr.attr_args().is_some() {
                thread_local_args = true;
            }
        }
        HirStaticDecl {
            name,
            visibility,
            ty,
            ty_span,
            init,
            init_span,
            thread_local_count,
            thread_local_args,
            thread_local_span,
            span,
        }
    }

    pub(super) fn lower_meta_const_decl(&mut self, decl: &ast::MetaConstDecl) -> MetaConstSummary {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let ty = self.type_ref(decl.ty().as_ref());
        let value = self.expr_or_missing(decl.value(), span);
        let value_text = decl
            .value()
            .map(|expression| expression.syntax().text().to_string().trim().to_string())
            .unwrap_or_default();
        self.module.meta_consts.alloc(HirMetaConstDecl {
            name,
            visibility,
            ty: ty.clone(),
            value,
            span,
        });
        MetaConstSummary {
            name,
            visibility,
            ty,
            value_text,
        }
    }

    fn lower_field_decl(&mut self, field: &ast::FieldDecl) -> (FieldDeclSummary, HirFieldDecl) {
        let visibility = visibility_of(field.visibility());
        let name = self.name_of(field.name());
        let ty = self.type_ref(field.ty().as_ref());
        let forward = field.forward_clause().map(|clause| {
            clause
                .type_refs()
                .map(|target| self.type_ref(Some(&target)))
                .collect::<Vec<_>>()
        });
        (
            FieldDeclSummary {
                visibility,
                name,
                ty: ty.clone(),
                forward: forward.clone(),
            },
            HirFieldDecl {
                name,
                ty,
                visibility,
                forward,
            },
        )
    }

    pub(super) fn lower_extern(&mut self, decl: &ast::ExternFuncDecl) -> ExternFuncItem {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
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

    pub(super) fn lower_type_alias(&mut self, decl: &ast::TypeAliasDecl) -> TypeAliasItem {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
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

    /// Records a `where` condition so sema can evaluate it once bindings are known.
    fn lower_where_clause(
        &mut self,
        clause: &ast::WhereClause,
        owner: SymId,
        owner_type: Option<SymId>,
    ) -> HirExprId {
        let span = span_of(clause.syntax());
        let cond = self.expr_or_missing(clause.expr(), span);
        self.module.where_clauses.push(HirWhereClause {
            owner,
            owner_type,
            cond,
            span,
        });
        cond
    }

    pub(super) fn lower_meta_assert_decl(&mut self, decl: &ast::MetaAssertDecl) -> HirMetaAssert {
        let span = span_of(decl.syntax());
        let cond = self.expr_or_missing(decl.cond(), span);
        HirMetaAssert { cond, span }
    }

    pub(super) fn lower_union_decl(&mut self, decl: &ast::UnionDecl) {
        let span = span_of(decl.syntax());
        let name = self.name_of(decl.name());
        let visibility = visibility_of(decl.visibility());
        let (_, generic_params) = self.generic_params(decl.generic_param_list());
        let conforms_to = self.conformance(decl.conformance_list());
        let fields = decl
            .field_decls()
            .map(|field| self.lower_field_decl(&field).1)
            .collect::<Vec<_>>();
        self.module.unions.alloc(HirUnionDecl {
            name,
            visibility,
            generic_params,
            conforms_to,
            fields,
            span,
        });
    }

    pub(super) fn lower_func(
        &mut self,
        func: &ast::FuncDecl,
        module_profiles: ProfileSet,
        owner_type: Option<SymId>,
        receiver_mode: Option<ReceiverMode>,
    ) -> (FuncSigItem, HirFunc) {
        let span = span_of(func.syntax());
        let attrs = func.attrs().collect::<Vec<_>>();
        let param_lists: Vec<_> = func
            .syntax()
            .children()
            .filter_map(ast::ParamList::cast)
            .collect();

        let is_operator = param_lists.len() >= 2;
        // Third `ParamList` on an operator is the `-> (dst: Out)` DPS destination.
        let dps_dest = if is_operator {
            param_lists.get(2).and_then(|list| {
                let mut dest = self.params_of(list.clone());
                if dest.len() == 1 {
                    let param = dest.remove(0);
                    Some((param.name, param.ty))
                } else {
                    None
                }
            })
        } else {
            None
        };

        let operator_token = if is_operator {
            // The token between the two parameter lists.
            let mut found = None;
            let mut seen_first = false;
            for element in func.syntax().children_with_tokens() {
                if let Some(node) = element.as_node()
                    && ast::ParamList::can_cast(node.kind())
                {
                    if seen_first {
                        break;
                    }
                    seen_first = true;
                    continue;
                }
                if seen_first
                    && let Some(token) = element.as_token()
                    && matches!(
                        token.kind(),
                        SyntaxKind::Plus
                            | SyntaxKind::Minus
                            | SyntaxKind::Star
                            | SyntaxKind::Slash
                            | SyntaxKind::Percent
                            | SyntaxKind::PlusPercent
                            | SyntaxKind::MinusPercent
                            | SyntaxKind::StarPercent
                            | SyntaxKind::PlusPipe
                            | SyntaxKind::MinusPipe
                            | SyntaxKind::StarPipe
                            | SyntaxKind::PlusQuestion
                            | SyntaxKind::MinusQuestion
                            | SyntaxKind::StarQuestion
                            | SyntaxKind::SlashQuestion
                            | SyntaxKind::Amp
                            | SyntaxKind::Pipe
                            | SyntaxKind::Caret
                            | SyntaxKind::EqEq
                    )
                {
                    found = Some(token.kind());
                    break;
                }
            }
            found
        } else {
            None
        };
        let operator = operator_token.map(|k| super::binary_op(Some(k)));
        let is_symmetric = attrs.iter().any(|attr| {
            attr.name()
                .map(|n| n.text() == "symmetric")
                .unwrap_or(false)
        });
        let is_commutative = attrs.iter().any(|attr| {
            attr.name()
                .map(|n| n.text() == "commutative")
                .unwrap_or(false)
        });
        let is_verify = attrs
            .iter()
            .any(|attr| attr.name().map(|n| n.text() == "verify").unwrap_or(false));
        // For reject attrs, capture the first quoted string from the attribute text.
        let reject_reason = attrs.iter().find_map(|attr| {
            if attr.name()?.text() == "reject" {
                let text = attr.syntax().text().to_string();
                let start = text.find('"')?;
                let rest = &text[start + 1..];
                let end = rest.find('"')?;
                Some(rest[..end].to_string())
            } else {
                None
            }
        });
        let name = if is_operator {
            // Synthetic unique name.
            let lhs_ty = param_lists
                .first()
                .and_then(|pl| pl.params().next())
                .and_then(|p| p.ty())
                .map(|ty| ty.syntax().text().to_string().replace(' ', ""))
                .unwrap_or_else(|| "L".to_string());
            let rhs_ty = param_lists
                .get(1)
                .and_then(|pl| pl.params().next())
                .and_then(|p| p.ty())
                .map(|ty| ty.syntax().text().to_string().replace(' ', ""))
                .unwrap_or_else(|| "R".to_string());
            let op_text = operator_token
                .map(|k| format!("{:?}", k))
                .unwrap_or_else(|| "op".to_string());
            self.interner
                .intern(&format!("__op_{}_{}_{}", op_text, lhs_ty, rhs_ty))
        } else {
            self.name_of(func.name())
        };
        let visibility = visibility_of(func.visibility());
        let (generic_params, hir_generic_params) = self.generic_params(func.generic_param_list());
        let is_raw = func.raws().next().is_some();
        let profiles = profile_of(func.attrs(), module_profiles);
        let params = if is_operator {
            let mut all = Vec::new();
            for pl in param_lists.iter().take(2) {
                let ps = self.params_of(pl.clone());
                all.extend(ps);
            }
            all
        } else {
            func.param_list()
                .map(|list| self.params_of(list))
                .unwrap_or_default()
        };

        let ret_ty = if let Some((_, dest_ty)) = &dps_dest {
            Some(dest_ty.clone())
        } else {
            func.return_type()
                .and_then(|return_type| return_type.ty())
                .map(|ty| self.type_ref(Some(&ty)))
        };
        let effects = func
            .effect_clause()
            .map(|clause| effect_row(&clause, self.interner))
            .unwrap_or_default();
        let realm = realms::realm_ceiling(func, self.interner);
        let held_realm = realms::held_realm(func, self.interner);
        let where_conds = match func.where_clause() {
            Some(where_clause) => vec![self.lower_where_clause(&where_clause, name, owner_type)],
            None => Vec::new(),
        };
        let body = if let Some(body) = func.body() {
            self.lower_block(&body)
        } else if let Some(arrow) = func.arrow_body() {
            let expression = self.expr_or_missing(arrow.expr(), span);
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
            is_operator,
            operator,
            is_symmetric,
            is_commutative,
            is_verify,
            reject_reason: reject_reason.clone(),
            visibility,
            generic_params,
            params: params.clone(),
            ret_ty: ret_ty.clone(),
            dps_dest: dps_dest.clone(),
            effects: effects.clone(),
            is_raw,
            profiles,
            owner_type,
            receiver_mode: receiver_mode.clone(),
            where_conds,
            realm,
            held_realm,
            span,
        };
        let hir = HirFunc {
            name,
            is_operator,
            operator,
            is_symmetric,
            is_commutative,
            is_verify,
            reject_reason,
            generic_params: hir_generic_params,
            params,
            ret_ty,
            dps_dest,
            effects,
            is_raw,
            is_destroy: false,
            visibility,
            profiles,
            owner_type,
            receiver_mode,
            body,
            realm,
            held_realm,
            span,
        };
        (summary, hir)
    }
}
