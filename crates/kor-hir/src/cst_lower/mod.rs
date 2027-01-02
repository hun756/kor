//! Lossless CST-to-HIR lowering plus `.kri` interface construction.
//!
//! The lowerer is split by the syntactic category it consumes: [`items`] owns
//! declarations and signatures, [`types`] owns type references, generics and
//! unit expressions, [`stmts`] owns blocks and statements, and [`expr`] owns
//! expression lowering. This module keeps the two crate entry points, the
//! [`HirLowerer`] context, and the span/interner helpers every submodule shares.

mod expr;
mod items;
mod realms;
mod stmts;
mod types;

use std::collections::BTreeSet;

use kor_base::{FileId, Interner, SymId, TextSpan};
use kor_syntax::{AstNode, KorNode, KorToken, NodeOrToken, SyntaxKind, ast};

use crate::hash::{interface_hash, item_tree_hash};
use crate::hir::{
    BinaryOp, HirBlock, HirExpr, HirExprId, HirExprKind, HirIntrinsicAttr, HirModule,
};
use crate::item::{
    ExportFuncSummary, ImportItemSummary, ItemTree, KriInterface, PROFILE_FREESTANDING,
    PROFILE_GPU, PROFILE_NATIVE, PROFILE_WASM, ParamMode, ProfileSet, TypeDeclKind, Visibility,
};

use items::{lower_affine_unit_decl, lower_unit_decl};

pub fn lower_cst_to_hir(
    _file: FileId,
    root: &ast::SourceFile,
    interner: &Interner,
) -> (ItemTree, KriInterface, HirModule) {
    let mut lowerer = HirLowerer {
        interner,
        module: HirModule::default(),
    };

    lowerer.collect_invalid_thread_local_attrs(root);
    lowerer.collect_intrinsic_attrs(root);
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

    let mut realms = Vec::new();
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
        } else if let Some(assert) = item.meta_assert_decl() {
            let lowered = lowerer.lower_meta_assert_decl(&assert);
            lowerer.module.meta_asserts.push(lowered);
        } else if let Some(union) = item.union_decl() {
            lowerer.lower_union_decl(&union);
        } else if let Some(static_decl) = item.static_decl() {
            let lowered = lowerer.lower_static_decl(&static_decl);
            lowerer.module.statics.alloc(lowered);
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
            if realms::is_realm_decl(&alias_decl) {
                realms.push(realms::lower_realm_decl(&alias_decl, interner));
            } else {
                type_aliases.push(lowerer.lower_type_alias(&alias_decl));
            }
        }
    }

    let item_hash = item_tree_hash(
        interner,
        module_path.as_deref(),
        module_profiles,
        &imports,
        &realms,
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
        realms,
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
            realm: function.realm,
            held_realm: function.held_realm,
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
        &item_tree.realms,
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

pub(super) struct HirLowerer<'a> {
    pub(super) interner: &'a Interner,
    pub(super) module: HirModule,
}

impl HirLowerer<'_> {
    /// Interns a declaration name, falling back to the `<missing>` sentinel that
    /// error-recovering parses leave behind.
    pub(super) fn name_of(&self, token: Option<KorToken>) -> SymId {
        intern_name(self.interner, token)
    }

    pub(super) fn lower_missing(&mut self, span: TextSpan) -> HirExprId {
        self.module.exprs.alloc(HirExpr {
            span,
            kind: HirExprKind::Missing,
        })
    }

    /// Records every `@thread_local` attribute whose parent declaration is not
    /// a `static mut` item. Sema turns each span into `E0621`.
    pub(super) fn collect_invalid_thread_local_attrs(&mut self, root: &ast::SourceFile) {
        let mut spans = Vec::new();
        for node in root.syntax().descendants() {
            if node.kind() != SyntaxKind::Attr {
                continue;
            }
            let Some(attr) = ast::Attr::cast(node.clone()) else {
                continue;
            };
            if !attr
                .name()
                .is_some_and(|token| token.text() == "thread_local")
            {
                continue;
            }
            if node
                .parent()
                .is_none_or(|parent| parent.kind() != SyntaxKind::StaticDecl)
            {
                spans.push(span_of(&node));
            }
        }
        self.module.thread_local_invalid_targets.extend(spans);
    }

    /// Records every `@intrinsic` attribute and every bodyless function that
    /// lacks one. Sema turns these into `E0622`.
    pub(super) fn collect_intrinsic_attrs(&mut self, root: &ast::SourceFile) {
        let mut entries = Vec::new();
        for node in root.syntax().descendants() {
            if node.kind() == SyntaxKind::FuncDecl {
                let has_intrinsic = node.children().any(|child| {
                    child.kind() == SyntaxKind::Attr
                        && ast::Attr::cast(child)
                            .and_then(|attr| attr.name())
                            .is_some_and(|token| token.text() == "intrinsic")
                });
                let has_body = node
                    .children()
                    .any(|child| matches!(child.kind(), SyntaxKind::Block | SyntaxKind::ArrowBody));
                if !has_body && !has_intrinsic {
                    entries.push(HirIntrinsicAttr {
                        span: span_of(&node),
                        present: false,
                        name: None,
                        target_is_func: true,
                        target_bodyless: true,
                    });
                }
                continue;
            }
            if node.kind() != SyntaxKind::Attr {
                continue;
            }
            let Some(attr) = ast::Attr::cast(node.clone()) else {
                continue;
            };
            if !attr.name().is_some_and(|token| token.text() == "intrinsic") {
                continue;
            }
            let parent = node.parent();
            let parent_kind = parent.as_ref().map(|parent| parent.kind());
            let target_is_func = matches!(
                parent_kind,
                Some(
                    SyntaxKind::FuncDecl | SyntaxKind::ExternFuncDecl | SyntaxKind::InterfaceMethod
                )
            );
            let target_bodyless = parent_kind == Some(SyntaxKind::FuncDecl)
                && parent.is_some_and(|parent| {
                    !parent.children().any(|child| {
                        matches!(child.kind(), SyntaxKind::Block | SyntaxKind::ArrowBody)
                    })
                });
            entries.push(HirIntrinsicAttr {
                span: span_of(&node),
                present: true,
                name: intrinsic_attr_name(&attr, self.interner),
                target_is_func,
                target_bodyless,
            });
        }
        self.module.intrinsic_attrs.extend(entries);
    }

    /// Lowers an optional sub-expression, allocating a `Missing` node when the
    /// parser produced no operand.
    pub(super) fn expr_or_missing(
        &mut self,
        expression: Option<ast::Expr>,
        span: TextSpan,
    ) -> HirExprId {
        match expression {
            Some(expression) => self.lower_expr(&expression),
            None => self.lower_missing(span),
        }
    }

    /// Lowers an optional block, allocating an empty one when the parser produced
    /// no body.
    pub(super) fn block_or_empty(&mut self, block: Option<ast::Block>, span: TextSpan) -> HirBlock {
        match block {
            Some(block) => self.lower_block(&block),
            None => HirBlock {
                span,
                stmts: Vec::new(),
            },
        }
    }
}

pub(super) fn intern_name(interner: &Interner, token: Option<KorToken>) -> SymId {
    match token {
        Some(token) => interner.intern(token.text()),
        None => interner.intern("<missing>"),
    }
}

/// Extracts `@intrinsic("name")`'s name when the argument is exactly one
/// non-empty string literal; anything else is malformed.
fn intrinsic_attr_name(attr: &ast::Attr, interner: &Interner) -> Option<SymId> {
    let args = attr.attr_args()?;
    let exprs = args.exprs().collect::<Vec<_>>();
    if exprs.len() != 1 {
        return None;
    }
    let text = exprs[0].syntax().text().to_string();
    let bytes = crate::hir::decode_string_literal(text.trim()).ok()?;
    let name = String::from_utf8(bytes).ok()?;
    if name.is_empty() {
        return None;
    }
    Some(interner.intern(&name))
}

pub(super) fn visibility_of(visibility: Option<ast::Visibility>) -> Visibility {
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

pub(super) fn param_mode(param: &ast::Param) -> ParamMode {
    if param.inout().is_some() {
        ParamMode::Inout
    } else if param.move_().is_some() {
        ParamMode::Move
    } else {
        ParamMode::In
    }
}

pub(super) fn profile_of(attrs: impl Iterator<Item = ast::Attr>, base: ProfileSet) -> ProfileSet {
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

pub(super) fn effect_row(
    clause: &ast::EffectClause,
    interner: &Interner,
) -> crate::item::EffectRowSummary {
    let mut row = crate::item::EffectRowSummary::default();
    let mut positive = true;
    for element in clause.syntax().children_with_tokens() {
        match element {
            NodeOrToken::Token(token)
                if matches!(token.kind(), SyntaxKind::Plus | SyntaxKind::Uses) =>
            {
                positive = true;
            }
            NodeOrToken::Token(token)
                if matches!(token.kind(), SyntaxKind::Minus | SyntaxKind::Forbids) =>
            {
                positive = false;
            }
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
            NodeOrToken::Node(node) if node.kind() == SyntaxKind::ConstraintExpr => {
                let Some(constraint) = ast::ConstraintExpr::cast(node) else {
                    continue;
                };
                for atom in constraint.constraint_atoms() {
                    if atom.qual_ident().is_none() {
                        continue;
                    }
                    let text: String = atom
                        .syntax()
                        .text()
                        .to_string()
                        .chars()
                        .filter(|ch| !ch.is_whitespace())
                        .collect();
                    if text.is_empty() {
                        continue;
                    }
                    let symbol = interner.intern(&text);
                    if positive {
                        row.allowed.insert(symbol);
                    } else {
                        row.forbidden.insert(symbol);
                    }
                }
            }
            _ => {}
        }
    }
    row
}

pub(super) fn binary_op(kind: Option<SyntaxKind>) -> BinaryOp {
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

pub(super) fn parse_int(text: &str) -> Option<i128> {
    let text = text.replace('_', "");
    let text = strip_int_suffix(&text);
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

fn strip_int_suffix(text: &str) -> &str {
    for suffix in [
        "isize", "usize", "i128", "u128", "i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8",
    ] {
        if let Some(stripped) = text.strip_suffix(suffix) {
            return stripped;
        }
    }
    text
}

pub(super) fn parse_float(text: &str) -> Option<f64> {
    let text = text.replace('_', "");
    let text = strip_float_suffix(&text);
    text.parse().ok()
}

fn strip_float_suffix(text: &str) -> &str {
    for suffix in ["bf16", "f16", "f32", "f64"] {
        if let Some(stripped) = text.strip_suffix(suffix) {
            return stripped;
        }
    }
    text
}

pub(super) fn parse_byte_literal(text: &str) -> u8 {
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

pub(super) fn span_of(node: &KorNode) -> TextSpan {
    let range = node.text_range();
    TextSpan::new(u32::from(range.start()), u32::from(range.end()))
}
