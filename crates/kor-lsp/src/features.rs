//! LSP queries over `QueryDb`, the CST, and item trees.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kor_base::{FileId, SymId, TextSpan};
use kor_hir::{
    EffectRowSummary, EnumDeclSummary, FuncSigItem, HirBlock, HirExprKind, HirModule, HirStmt,
    HirStmtKind, ParamMode, TypeAliasItem, TypeDeclKind, TypeDeclSummary, TypeRefSummary,
    UnitDeclSummary, Visibility,
};
use kor_sema::{GenericArgVal, Ty, TypedModule};
use kor_syntax::{AstNode, KorNode, SyntaxKind, SyntaxToken, ast};
use serde_json::{Value, json};

use crate::position::{LspPosition, lsp_pos_to_byte_offset, range_to_json};
use crate::state::WorkspaceEngine;
use crate::uri::path_to_file_uri;

#[derive(Clone)]
struct ModuleView {
    id: FileId,
    path: PathBuf,
    source: String,
    items: kor_hir::ItemTree,
    module: String,
}

#[derive(Clone)]
struct ImportSpec {
    path: String,
    alias: Option<String>,
    items: Vec<(String, Option<String>)>,
}

#[derive(Clone)]
struct Target {
    module_id: FileId,
    path: PathBuf,
    span: TextSpan,
    selection: TextSpan,
    name: String,
    kind: TargetKind,
}

#[derive(Clone)]
enum TargetKind {
    Local { ty: String },
    Function { signature: String },
    Type { declaration: String },
    Enum { declaration: String },
    Interface { declaration: String },
    Unit { declaration: String },
    Meta { declaration: String },
    Alias { declaration: String },
    Field { ty: String },
    Variant { owner: String, fields: Vec<String> },
    Module { path: String },
}

impl TargetKind {
    fn code(&self, name: &str) -> String {
        match self {
            Self::Local { ty } => format!("const {name}: {ty}"),
            Self::Function { signature } => signature.clone(),
            Self::Type { declaration }
            | Self::Enum { declaration }
            | Self::Interface { declaration }
            | Self::Unit { declaration }
            | Self::Meta { declaration }
            | Self::Alias { declaration } => declaration.clone(),
            Self::Field { ty } => format!("{name}: {ty}"),
            Self::Variant { owner, fields } => {
                if fields.is_empty() {
                    format!("{owner}.{name}")
                } else {
                    format!("{owner}.{name}({})", fields.join(", "))
                }
            }
            Self::Module { path } => format!("module {path}"),
        }
    }
}

#[derive(Clone)]
enum LocalTy {
    Summary(TypeRefSummary),
    Semantic(Ty),
}

#[derive(Clone)]
struct LocalHit {
    ty: LocalTy,
    span: TextSpan,
}

pub fn hover(engine: &mut WorkspaceEngine, path: &Path, position: LspPosition) -> Option<Value> {
    let id = engine.file_id(path)?;
    let source = engine.source(id)?.to_string();
    let offset = lsp_pos_to_byte_offset(&source, position);
    let target = resolve_target(engine, id, &source, offset)?;
    let module = modules(engine)
        .into_iter()
        .find(|module| module.id == target.module_id)?;
    let mut value = format!("```kor\n{}\n```", target.kind.code(&target.name));
    if let Some(doc) = doc_for(&module.source, target.span.start) {
        value.push_str("\n\n");
        value.push_str(&doc);
    }
    Some(json!({
        "contents": { "kind": "markdown", "value": value },
        "range": range_to_json(&module.source, target.selection.start, target.selection.end)
    }))
}

pub fn definition(
    engine: &mut WorkspaceEngine,
    path: &Path,
    position: LspPosition,
) -> Option<Value> {
    let id = engine.file_id(path)?;
    let source = engine.source(id)?.to_string();
    let offset = lsp_pos_to_byte_offset(&source, position);
    let target = resolve_target(engine, id, &source, offset)?;
    let target_source = engine.source(target.module_id).unwrap_or("");
    Some(json!({
        "uri": path_to_file_uri(&target.path),
        "range": range_to_json(target_source, target.selection.start, target.selection.end)
    }))
}

pub fn formatting(engine: &mut WorkspaceEngine, path: &Path) -> Value {
    let Some(id) = engine.file_id(path) else {
        return json!([]);
    };
    let source = engine.source(id).unwrap_or("").to_string();
    let Ok(formatted) = kor_fmt::format_source(&source, &kor_fmt::FormatOptions::default()) else {
        return json!([]);
    };
    if formatted == source {
        return json!([]);
    }
    json!([{
        "range": range_to_json(&source, 0, u32::try_from(source.len()).unwrap_or(u32::MAX)),
        "newText": formatted
    }])
}

pub fn document_symbols(engine: &mut WorkspaceEngine, path: &Path) -> Value {
    let Some(id) = engine.file_id(path) else {
        return json!([]);
    };
    let module = match modules(engine).into_iter().find(|module| module.id == id) {
        Some(module) => module,
        None => return json!([]),
    };
    let mut symbols = Vec::new();
    for function in &module.items.functions {
        if function.owner_type.is_some() {
            continue;
        }
        symbols.push(symbol_value(
            engine,
            &module,
            function.name,
            function.span,
            12,
            None,
        ));
    }
    for ty in &module.items.types {
        let children = type_children(engine, &module, ty);
        let kind = if ty.kind == TypeDeclKind::Struct {
            23
        } else {
            5
        };
        symbols.push(symbol_value(
            engine,
            &module,
            ty.name,
            ty.span,
            kind,
            Some(children),
        ));
    }
    for interface in &module.items.interfaces {
        let children = interface
            .methods
            .iter()
            .map(|method| symbol_value(engine, &module, method.name, method.span, 6, None))
            .collect::<Vec<_>>();
        symbols.push(symbol_value(
            engine,
            &module,
            interface.name,
            interface.span,
            11,
            Some(children),
        ));
    }
    for enumeration in &module.items.enums {
        let children = enumeration
            .variants
            .iter()
            .filter_map(|variant| {
                let name = name_of(engine, variant.name);
                let span = name_span(&module.source, enumeration.span, &name)?;
                Some(symbol_value_at(
                    engine,
                    &module,
                    &name,
                    enumeration.span,
                    span,
                    22,
                    None,
                ))
            })
            .collect::<Vec<_>>();
        symbols.push(symbol_value(
            engine,
            &module,
            enumeration.name,
            enumeration.span,
            10,
            Some(children),
        ));
    }
    for unit in &module.items.units {
        symbols.push(symbol_value(
            engine, &module, unit.name, unit.span, 11, None,
        ));
    }
    for meta in &module.items.meta_consts {
        let name = name_of(engine, meta.name);
        let span =
            find_decl_span(&module.source, "meta const ", &name).unwrap_or(TextSpan::new(0, 1));
        symbols.push(symbol_value(engine, &module, meta.name, span, 14, None));
    }
    for alias in &module.items.type_aliases {
        symbols.push(symbol_value(
            engine, &module, alias.name, alias.span, 26, None,
        ));
    }
    for external in &module.items.extern_funcs {
        symbols.push(symbol_value(
            engine,
            &module,
            external.name,
            external.span,
            12,
            None,
        ));
    }
    Value::Array(symbols)
}

pub fn completion(engine: &mut WorkspaceEngine, path: &Path, position: LspPosition) -> Value {
    let Some(id) = engine.file_id(path) else {
        return json!({ "isIncomplete": false, "items": [] });
    };
    let source = engine.source(id).unwrap_or("").to_string();
    let offset = lsp_pos_to_byte_offset(&source, position);
    let modules = modules(engine);
    let Some(current) = modules.iter().find(|module| module.id == id) else {
        return json!({ "isIncomplete": false, "items": [] });
    };
    let mut labels = BTreeSet::new();
    if let Some(receiver) = receiver_before_dot(&source, offset) {
        dot_completions(engine, &modules, current, &receiver, offset, &mut labels);
    } else {
        if let Some(hir) = engine.hir(id)
            && let Some((_, function)) = hir
                .functions
                .iter()
                .find(|(_, function)| function.span.start <= offset && offset <= function.span.end)
        {
            for param in &function.params {
                labels.insert(name_of(engine, param.name));
            }
            collect_block_locals(engine, &hir, &function.body, offset, &mut labels);
        }
        for name in top_level_names(engine, &current.items) {
            labels.insert(name);
        }
        for import in import_specs(&engine.root_node(id)) {
            if let Some(alias) = &import.alias {
                labels.insert(alias.clone());
            }
            for (name, alias) in import.items {
                labels.insert(alias.unwrap_or(name));
            }
        }
        for keyword in [
            "func",
            "let",
            "const",
            "if",
            "else",
            "guard",
            "while",
            "loop",
            "for",
            "in",
            "return",
            "defer",
            "errdefer",
            "okdefer",
            "switch",
            "raw",
            "struct",
            "class",
            "enum",
            "interface",
            "unit",
            "affine",
            "meta",
            "import",
            "module",
            "export",
            "private",
            "internal",
            "true",
            "false",
            "null",
        ] {
            labels.insert(keyword.to_string());
        }
    }
    let items = labels
        .into_iter()
        .map(|label| json!({ "label": label, "kind": 14 }))
        .collect::<Vec<_>>();
    json!({ "isIncomplete": false, "items": items })
}

fn resolve_target(
    engine: &mut WorkspaceEngine,
    id: FileId,
    _source: &str,
    offset: u32,
) -> Option<Target> {
    let root = engine.root_node(id);
    let (token, token_offset) = token_at(&root, offset)?;
    if !matches!(token.kind(), SyntaxKind::Ident | SyntaxKind::This) {
        return None;
    }
    let name = token.text().to_string();
    let modules = modules(engine);
    let current = modules.iter().find(|module| module.id == id)?;
    let imports = import_specs(&root);
    let segments = qualified_segments(&token);

    if in_kind(&token, SyntaxKind::ImportItem)
        && let Some(target) = resolve_import_item(engine, &modules, current, &imports, &name)
    {
        return Some(target);
    }
    if segments.len() >= 2
        && let Some(target) =
            resolve_qualified(engine, &modules, current, &imports, &segments, token_offset)
    {
        return Some(target);
    }
    if let Some(local) = find_local(engine, id, offset, &name) {
        let module = current;
        let typed = engine.typed(id);
        let ty = local_ty_string(engine, module, &typed, &local.ty);
        let selection = name_span(&module.source, local.span, &name)
            .unwrap_or_else(|| TextSpan::new(local.span.start, local.span.start));
        return Some(Target {
            module_id: id,
            path: module.path.clone(),
            span: local.span,
            selection,
            name,
            kind: TargetKind::Local { ty },
        });
    }
    if let Some(target) = lookup_top_level(engine, &modules, current, &imports, &name) {
        return Some(target);
    }
    if let Some(import) = imports
        .iter()
        .find(|import| import.alias.as_deref() == Some(name.as_str()))
    {
        let module = modules.iter().find(|module| module.module == import.path)?;
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: TextSpan::new(0, 0),
            selection: TextSpan::new(0, 0),
            name: name.clone(),
            kind: TargetKind::Module {
                path: import.path.clone(),
            },
        });
    }
    let variant_owner = token
        .prev_token()
        .filter(|previous| previous.kind() == SyntaxKind::Dot)
        .and_then(|_| token.prev_token())
        .and_then(|previous| previous.prev_token())
        .map(|previous| previous.text().to_string());
    if let Some(owner) = variant_owner {
        for module in &modules {
            if let Some(enumeration) = module
                .items
                .enums
                .iter()
                .find(|enumeration| name_of(engine, enumeration.name) == owner)
            {
                return variant_target(engine, module, enumeration, &name);
            }
        }
    }
    None
}

fn resolve_import_item(
    engine: &WorkspaceEngine,
    modules: &[ModuleView],
    current: &ModuleView,
    imports: &[ImportSpec],
    name: &str,
) -> Option<Target> {
    for import in imports {
        for (item, alias) in &import.items {
            let visible = alias.as_deref().unwrap_or(item);
            if visible == name {
                let module = modules.iter().find(|module| module.module == import.path)?;
                if let Some(target) = lookup_top_level_in(engine, modules, module, item, current) {
                    return Some(target);
                }
            }
        }
    }
    None
}

fn resolve_qualified(
    engine: &mut WorkspaceEngine,
    modules: &[ModuleView],
    current: &ModuleView,
    imports: &[ImportSpec],
    segments: &[String],
    offset: u32,
) -> Option<Target> {
    let head = segments.first()?;
    let tail = segments.get(1)?;
    if let Some(import) = imports
        .iter()
        .find(|import| import.alias.as_deref() == Some(head.as_str()))
        && let Some(module) = modules.iter().find(|module| module.module == import.path)
    {
        return lookup_top_level_in(engine, modules, module, tail, current);
    }
    if head == "this"
        && let Some(hir) = engine.hir(current.id)
        && let Some((_, function)) = hir
            .functions
            .iter()
            .find(|(_, function)| function.span.start <= offset && offset <= function.span.end)
        && let Some(owner) = function.owner_type
        && let Some(target) = member_target(
            engine,
            modules,
            current,
            imports,
            &name_of(engine, owner),
            tail,
        )
    {
        return Some(target);
    }
    if let Some(local) = find_local(engine, current.id, offset, head) {
        let typed = engine.typed(current.id);
        let ty = local_ty_string(engine, current, &typed, &local.ty);
        if let Some(type_name) = base_type_name(&ty)
            && let Some(target) = member_target(engine, modules, current, imports, &type_name, tail)
        {
            return Some(target);
        }
    }
    for module in modules {
        if let Some(enumeration) = module
            .items
            .enums
            .iter()
            .find(|enumeration| name_of(engine, enumeration.name) == *head)
        {
            return variant_target(engine, module, enumeration, tail);
        }
        if module
            .items
            .types
            .iter()
            .any(|ty| name_of(engine, ty.name) == *head)
            && let Some(target) = member_target(engine, modules, module, &[], head, tail)
        {
            return Some(target);
        }
    }
    member_target(engine, modules, current, imports, head, tail)
}

fn member_target(
    engine: &WorkspaceEngine,
    modules: &[ModuleView],
    _current: &ModuleView,
    imports: &[ImportSpec],
    type_name: &str,
    member: &str,
) -> Option<Target> {
    for module in modules {
        if let Some(ty) = module
            .items
            .types
            .iter()
            .find(|ty| name_of(engine, ty.name) == type_name)
        {
            if let Some(field) = ty
                .fields
                .iter()
                .find(|field| name_of(engine, field.name) == member)
            {
                let source = &module.source;
                return Some(Target {
                    module_id: module.id,
                    path: module.path.clone(),
                    span: ty.span,
                    selection: name_span(source, ty.span, member)?,
                    name: member.to_string(),
                    kind: TargetKind::Field {
                        ty: format_type_ref(engine, &field.ty),
                    },
                });
            }
            if let Some(method) = ty
                .methods
                .iter()
                .find(|method| name_of(engine, method.name) == member)
            {
                return Some(Target {
                    module_id: module.id,
                    path: module.path.clone(),
                    span: method.span,
                    selection: name_span(&module.source, method.span, member)?,
                    name: member.to_string(),
                    kind: TargetKind::Function {
                        signature: format_func(engine, method, false),
                    },
                });
            }
        }
        if let Some(enumeration) = module
            .items
            .enums
            .iter()
            .find(|enumeration| name_of(engine, enumeration.name) == type_name)
            && let Some(target) = variant_target(engine, module, enumeration, member)
        {
            return Some(target);
        }
    }
    if !imports.is_empty() {
        for import in imports {
            if import.items.iter().any(|(name, _)| name == type_name) {
                let module = modules.iter().find(|module| module.module == import.path)?;
                return member_target(
                    engine,
                    std::slice::from_ref(module),
                    _current,
                    &[],
                    type_name,
                    member,
                );
            }
        }
    }
    None
}

fn variant_target(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    enumeration: &EnumDeclSummary,
    variant: &str,
) -> Option<Target> {
    let found = enumeration
        .variants
        .iter()
        .find(|candidate| name_of(engine, candidate.name) == variant)?;
    Some(Target {
        module_id: module.id,
        path: module.path.clone(),
        span: enumeration.span,
        selection: name_span(&module.source, enumeration.span, variant)?,
        name: variant.to_string(),
        kind: TargetKind::Variant {
            owner: name_of(engine, enumeration.name),
            fields: found
                .fields
                .iter()
                .map(|field| format_type_ref(engine, field))
                .collect(),
        },
    })
}

fn lookup_top_level(
    engine: &WorkspaceEngine,
    modules: &[ModuleView],
    current: &ModuleView,
    imports: &[ImportSpec],
    name: &str,
) -> Option<Target> {
    if let Some(target) = lookup_top_level_in(engine, modules, current, name, current) {
        return Some(target);
    }
    for import in imports {
        for (item, alias) in &import.items {
            let visible = alias.as_deref().unwrap_or(item);
            if visible == name
                && let Some(module) = modules.iter().find(|module| module.module == import.path)
            {
                return lookup_top_level_in(engine, modules, module, item, current);
            }
        }
    }
    None
}

fn lookup_top_level_in(
    engine: &WorkspaceEngine,
    modules: &[ModuleView],
    module: &ModuleView,
    name: &str,
    _current: &ModuleView,
) -> Option<Target> {
    let items = &module.items;
    if let Some(function) = items
        .functions
        .iter()
        .find(|function| function.owner_type.is_none() && name_of(engine, function.name) == name)
    {
        return Some(target_for_func(engine, module, function, false));
    }
    if let Some(external) = items
        .extern_funcs
        .iter()
        .find(|external| name_of(engine, external.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: external.span,
            selection: name_span(&module.source, external.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Function {
                signature: format_extern(engine, external),
            },
        });
    }
    if let Some(ty) = items
        .types
        .iter()
        .find(|ty| name_of(engine, ty.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: ty.span,
            selection: name_span(&module.source, ty.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Type {
                declaration: format_type_decl(engine, module, ty),
            },
        });
    }
    if let Some(interface) = items
        .interfaces
        .iter()
        .find(|interface| name_of(engine, interface.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: interface.span,
            selection: name_span(&module.source, interface.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Interface {
                declaration: format_interface(engine, module, interface),
            },
        });
    }
    if let Some(enumeration) = items
        .enums
        .iter()
        .find(|enumeration| name_of(engine, enumeration.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: enumeration.span,
            selection: name_span(&module.source, enumeration.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Enum {
                declaration: format_enum(engine, module, enumeration),
            },
        });
    }
    if let Some(unit) = items
        .units
        .iter()
        .find(|unit| name_of(engine, unit.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: unit.span,
            selection: name_span(&module.source, unit.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Unit {
                declaration: format_unit(engine, module, unit),
            },
        });
    }
    if let Some(meta) = items
        .meta_consts
        .iter()
        .find(|meta| name_of(engine, meta.name) == name)
    {
        let span =
            find_decl_span(&module.source, "meta const ", name).unwrap_or(TextSpan::new(0, 0));
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span,
            selection: name_span(&module.source, span, name).unwrap_or(span),
            name: name.to_string(),
            kind: TargetKind::Meta {
                declaration: format_meta_const(engine, meta),
            },
        });
    }
    if let Some(alias) = items
        .type_aliases
        .iter()
        .find(|alias| name_of(engine, alias.name) == name)
    {
        return Some(Target {
            module_id: module.id,
            path: module.path.clone(),
            span: alias.span,
            selection: name_span(&module.source, alias.span, name)?,
            name: name.to_string(),
            kind: TargetKind::Alias {
                declaration: format_alias(engine, alias),
            },
        });
    }
    let _ = modules;
    None
}

fn target_for_func(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    function: &FuncSigItem,
    is_extern: bool,
) -> Target {
    Target {
        module_id: module.id,
        path: module.path.clone(),
        span: function.span,
        selection: name_span(
            &module.source,
            function.span,
            &name_of(engine, function.name),
        )
        .unwrap_or(function.span),
        name: name_of(engine, function.name),
        kind: TargetKind::Function {
            signature: format_func(engine, function, is_extern),
        },
    }
}

fn token_at(root: &KorNode, offset: u32) -> Option<(SyntaxToken<kor_syntax::KorLanguage>, u32)> {
    let mut fallback = None;
    for element in root.descendants_with_tokens() {
        let Some(token) = element.into_token() else {
            continue;
        };
        if token.kind() == SyntaxKind::Whitespace {
            continue;
        }
        let range = token.text_range();
        let start: u32 = range.start().into();
        let end: u32 = range.end().into();
        if start <= offset && offset <= end {
            if matches!(token.kind(), SyntaxKind::Ident | SyntaxKind::This) {
                return Some((token, start));
            }
            fallback = Some((token, start));
        }
        if start > offset {
            break;
        }
    }
    fallback
}

fn qualified_segments(token: &SyntaxToken<kor_syntax::KorLanguage>) -> Vec<String> {
    let mut segments = vec![token.text().to_string()];
    let mut cursor = token.prev_token();
    loop {
        let Some(dot) = cursor else {
            break;
        };
        if dot.kind() != SyntaxKind::Dot {
            break;
        }
        let mut prior = dot.prev_token();
        let mut ident = None;
        while let Some(candidate) = prior {
            if candidate.kind() == SyntaxKind::Whitespace
                || matches!(
                    candidate.kind(),
                    SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment
                )
            {
                prior = candidate.prev_token();
                continue;
            }
            if candidate.kind() == SyntaxKind::Ident {
                ident = Some(candidate.clone());
            }
            break;
        }
        let Some(ident) = ident else {
            break;
        };
        segments.push(ident.text().to_string());
        cursor = ident.prev_token();
    }
    segments.reverse();
    segments
}

fn in_kind(token: &SyntaxToken<kor_syntax::KorLanguage>, kind: SyntaxKind) -> bool {
    token.parent_ancestors().any(|node| node.kind() == kind)
}

fn modules(engine: &mut WorkspaceEngine) -> Vec<ModuleView> {
    let paths = engine.paths().map(Path::to_path_buf).collect::<Vec<_>>();
    let mut modules = Vec::new();
    for path in paths {
        let Some(id) = engine.file_id(&path) else {
            continue;
        };
        let Some(source) = engine.source(id).map(str::to_string) else {
            continue;
        };
        let items = engine.item_tree(id);
        let module = engine.module_path(id).unwrap_or_default();
        modules.push(ModuleView {
            id,
            path,
            source,
            items,
            module,
        });
    }
    modules
}

fn import_specs(root: &KorNode) -> Vec<ImportSpec> {
    let Some(source_file) = ast::SourceFile::cast(root.clone()) else {
        return Vec::new();
    };
    source_file
        .import_decls()
        .filter_map(|import| {
            let path = import
                .path()?
                .syntax()
                .text()
                .to_string()
                .trim()
                .to_string();
            let alias = import.alias().map(|token| token.text().to_string());
            let items = import
                .import_list()
                .map(|list| {
                    list.import_items()
                        .filter_map(|item| {
                            let name = item.name()?.text().to_string();
                            let alias = item.alias().map(|token| token.text().to_string());
                            Some((name, alias))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            Some(ImportSpec { path, alias, items })
        })
        .collect()
}

fn name_of(engine: &WorkspaceEngine, symbol: SymId) -> String {
    engine.interner().resolve(symbol, str::to_string)
}

fn name_span(source: &str, span: TextSpan, name: &str) -> Option<TextSpan> {
    let start = usize::try_from(span.start).ok()?;
    let end = usize::try_from(span.end).ok()?.min(source.len());
    let text = source.get(start..end)?;
    let mut search = 0;
    while let Some(relative) = text[search..].find(name) {
        let index = search + relative;
        let before_ok = index == 0 || !text[..index].chars().next_back().is_some_and(is_ident_char);
        let after = index + name.len();
        let after_ok =
            after >= text.len() || !text[after..].chars().next().is_some_and(is_ident_char);
        if before_ok && after_ok {
            return Some(TextSpan::new(
                span.start + u32::try_from(index).unwrap_or(0),
                span.start + u32::try_from(after).unwrap_or(0),
            ));
        }
        search = after;
    }
    None
}

fn find_decl_span(source: &str, prefix: &str, name: &str) -> Option<TextSpan> {
    let needle = format!("{prefix}{name}");
    let start = source.find(&needle)?;
    let end = source[start..]
        .find(['\n', ';'])
        .map_or(source.len(), |length| start + length);
    Some(TextSpan::new(
        u32::try_from(start).ok()?,
        u32::try_from(end).ok()?,
    ))
}

fn is_ident_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn symbol_value(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    name: SymId,
    span: TextSpan,
    kind: u32,
    children: Option<Vec<Value>>,
) -> Value {
    let name = name_of(engine, name);
    let selection = name_span(&module.source, span, &name).unwrap_or(span);
    symbol_value_at(engine, module, &name, span, selection, kind, children)
}

fn symbol_value_at(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    name: &str,
    span: TextSpan,
    selection: TextSpan,
    kind: u32,
    children: Option<Vec<Value>>,
) -> Value {
    let _ = engine;
    let mut value = json!({
        "name": name,
        "kind": kind,
        "range": range_to_json(&module.source, span.start, span.end),
        "selectionRange": range_to_json(&module.source, selection.start, selection.end)
    });
    if let Some(children) = children {
        value["children"] = Value::Array(children);
    }
    value
}

fn type_children(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    ty: &TypeDeclSummary,
) -> Vec<Value> {
    let mut children = Vec::new();
    for field in &ty.fields {
        let name = name_of(engine, field.name);
        if let Some(selection) = name_span(&module.source, ty.span, &name) {
            children.push(symbol_value_at(
                engine, module, &name, selection, selection, 8, None,
            ));
        }
    }
    for method in &ty.methods {
        children.push(symbol_value(
            engine,
            module,
            method.name,
            method.span,
            6,
            None,
        ));
    }
    children
}

fn collect_block_locals(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    block: &HirBlock,
    offset: u32,
    out: &mut BTreeSet<String>,
) {
    for statement in &block.stmts {
        let statement = &hir.stmts[*statement];
        if statement.span.start > offset {
            continue;
        }
        match &statement.kind {
            HirStmtKind::Binding { name, init, .. } => {
                out.insert(name_of(engine, *name));
                collect_expr_locals(engine, hir, *init, offset, out);
            }
            HirStmtKind::GuardConst { name, value, .. } => {
                out.insert(name_of(engine, *name));
                collect_expr_locals(engine, hir, *value, offset, out);
            }
            HirStmtKind::Guard {
                cond, else_block, ..
            } => {
                collect_expr_locals(engine, hir, *cond, offset, out);
                collect_block_locals(engine, hir, else_block, offset, out);
            }
            HirStmtKind::Expr { expr } | HirStmtKind::Defer { body: expr, .. } => {
                collect_expr_locals(engine, hir, *expr, offset, out);
            }
            HirStmtKind::Return { value } => {
                if let Some(value) = value {
                    collect_expr_locals(engine, hir, *value, offset, out);
                }
            }
            HirStmtKind::MetaConst { value, .. } => {
                collect_expr_locals(engine, hir, *value, offset, out);
            }
            HirStmtKind::Break { .. } | HirStmtKind::Continue { .. } => {}
        }
    }
}

fn collect_expr_locals(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    expr: kor_hir::HirExprId,
    offset: u32,
    out: &mut BTreeSet<String>,
) {
    let expression = &hir.exprs[expr];
    if expression.span.start > offset {
        return;
    }
    match &expression.kind {
        HirExprKind::If {
            then_block,
            else_branch,
            ..
        }
        | HirExprKind::IfConst {
            then_block,
            else_branch,
            ..
        } => {
            collect_block_locals(engine, hir, then_block, offset, out);
            if let Some(kor_hir::HirElse::Block(block)) = else_branch {
                collect_block_locals(engine, hir, block, offset, out);
            }
        }
        HirExprKind::While { body, .. }
        | HirExprKind::Loop { body }
        | HirExprKind::For { body, .. }
        | HirExprKind::RawBlock(body)
        | HirExprKind::Block(body) => collect_block_locals(engine, hir, body, offset, out),
        HirExprKind::Switch { arms, .. } => {
            for arm in arms {
                collect_expr_locals(engine, hir, arm.body, offset, out);
            }
        }
        _ => {}
    }
}

fn receiver_before_dot(source: &str, offset: u32) -> Option<String> {
    let offset = usize::try_from(offset).ok()?.min(source.len());
    let before = source.get(..offset)?;
    let trimmed = before.trim_end();
    if !trimmed.ends_with('.') {
        return None;
    }
    let receiver = trimmed[..trimmed.len() - 1].trim_end();
    let start = receiver
        .char_indices()
        .rev()
        .take_while(|(_, character)| is_ident_char(*character))
        .last()
        .map(|(index, _)| index)?;
    let value = &receiver[start..];
    (!value.is_empty()).then(|| value.to_string())
}

fn dot_completions(
    engine: &mut WorkspaceEngine,
    modules: &[ModuleView],
    current: &ModuleView,
    receiver: &str,
    offset: u32,
    labels: &mut BTreeSet<String>,
) {
    let root = engine.root_node(current.id);
    let imports = import_specs(&root);
    if let Some(import) = imports
        .iter()
        .find(|import| import.alias.as_deref() == Some(receiver))
        && let Some(module) = modules.iter().find(|module| module.module == import.path)
    {
        for name in exported_names(engine, &module.items) {
            labels.insert(name);
        }
        return;
    }
    for module in modules {
        if let Some(enumeration) = module
            .items
            .enums
            .iter()
            .find(|enumeration| name_of(engine, enumeration.name) == receiver)
        {
            for variant in &enumeration.variants {
                labels.insert(name_of(engine, variant.name));
            }
            return;
        }
    }
    if let Some(local) = find_local(engine, current.id, offset, receiver) {
        let typed = engine.typed(current.id);
        let ty = local_ty_string(engine, current, &typed, &local.ty);
        if ty.contains("[]") {
            labels.insert("len".into());
            labels.insert("ptr".into());
            return;
        }
        if let Some(type_name) = base_type_name(&ty) {
            if let Some(enumeration) = modules.iter().find_map(|module| {
                module
                    .items
                    .enums
                    .iter()
                    .find(|enumeration| name_of(engine, enumeration.name) == type_name)
            }) {
                for variant in &enumeration.variants {
                    labels.insert(name_of(engine, variant.name));
                }
                return;
            }
            if modules.iter().any(|module| {
                module
                    .items
                    .units
                    .iter()
                    .any(|unit| name_of(engine, unit.name) == type_name)
            }) {
                labels.insert("value".into());
                return;
            }
            add_type_members(engine, modules, current, &type_name, &mut |name| {
                labels.insert(name);
            });
        }
        return;
    }
    if receiver == "this"
        && let Some(hir) = engine.hir(current.id)
        && let Some((_, function)) = hir
            .functions
            .iter()
            .find(|(_, function)| function.span.start <= offset && offset <= function.span.end)
        && let Some(owner) = function.owner_type
    {
        let owner = name_of(engine, owner);
        add_type_members(engine, modules, current, &owner, &mut |name| {
            labels.insert(name);
        });
    }
    if let Some(ty) = current
        .items
        .types
        .iter()
        .find(|ty| name_of(engine, ty.name) == receiver)
    {
        for field in &ty.fields {
            labels.insert(name_of(engine, field.name));
        }
        for method in &ty.methods {
            labels.insert(name_of(engine, method.name));
        }
    }
    labels.insert("len".into());
    labels.insert("value".into());
}

fn add_type_members(
    engine: &WorkspaceEngine,
    modules: &[ModuleView],
    current: &ModuleView,
    type_name: &str,
    add: &mut impl FnMut(String),
) {
    for module in modules {
        if let Some(ty) = module
            .items
            .types
            .iter()
            .find(|ty| name_of(engine, ty.name) == type_name)
        {
            let same_module = module.id == current.id;
            for field in &ty.fields {
                if same_module || field.visibility == Visibility::Export {
                    add(name_of(engine, field.name));
                }
            }
            for method in &ty.methods {
                if same_module || method.visibility == Visibility::Export {
                    add(name_of(engine, method.name));
                }
            }
        }
    }
}

fn exported_names(engine: &WorkspaceEngine, items: &kor_hir::ItemTree) -> Vec<String> {
    let mut out = Vec::new();
    for function in &items.functions {
        if function.owner_type.is_none() && function.visibility == Visibility::Export {
            out.push(name_of(engine, function.name));
        }
    }
    for ty in &items.types {
        if ty.visibility == Visibility::Export {
            out.push(name_of(engine, ty.name));
        }
    }
    for enumeration in &items.enums {
        if enumeration.visibility == Visibility::Export {
            out.push(name_of(engine, enumeration.name));
            for variant in &enumeration.variants {
                out.push(name_of(engine, variant.name));
            }
        }
    }
    for unit in &items.units {
        if unit.visibility == Visibility::Export {
            out.push(name_of(engine, unit.name));
        }
    }
    for interface in &items.interfaces {
        if interface.visibility == Visibility::Export {
            out.push(name_of(engine, interface.name));
        }
    }
    for alias in &items.type_aliases {
        if alias.visibility == Visibility::Export {
            out.push(name_of(engine, alias.name));
        }
    }
    for meta in &items.meta_consts {
        if meta.visibility == Visibility::Export {
            out.push(name_of(engine, meta.name));
        }
    }
    out
}

fn top_level_names(engine: &WorkspaceEngine, items: &kor_hir::ItemTree) -> Vec<String> {
    let mut out = Vec::new();
    for function in &items.functions {
        if function.owner_type.is_none() {
            out.push(name_of(engine, function.name));
        }
    }
    for ty in &items.types {
        out.push(name_of(engine, ty.name));
    }
    for enumeration in &items.enums {
        out.push(name_of(engine, enumeration.name));
    }
    for interface in &items.interfaces {
        out.push(name_of(engine, interface.name));
    }
    for unit in &items.units {
        out.push(name_of(engine, unit.name));
    }
    for meta in &items.meta_consts {
        out.push(name_of(engine, meta.name));
    }
    for alias in &items.type_aliases {
        out.push(name_of(engine, alias.name));
    }
    out
}

fn base_type_name(ty: &str) -> Option<String> {
    let base = ty.split(['<', '[', '?', ' ', '(']).next()?.trim();
    (!base.is_empty() && base != "const").then(|| base.to_string())
}

fn find_local(
    engine: &mut WorkspaceEngine,
    id: FileId,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let hir = engine.hir(id)?;
    let typed = engine.typed(id);
    let function = hir
        .functions
        .iter()
        .find(|(_, function)| function.span.start <= offset && offset <= function.span.end)?;
    let function = function.1;
    for param in &function.params {
        if name_of(engine, param.name) == name {
            return Some(LocalHit {
                ty: LocalTy::Summary(param.ty.clone()),
                span: function.span,
            });
        }
    }
    find_local_in_block(engine, &hir, &typed, &function.body, offset, name)
}

fn find_local_in_block(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    block: &HirBlock,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    for statement in &block.stmts {
        let statement = &hir.stmts[*statement];
        if statement.span.start > offset {
            continue;
        }
        match &statement.kind {
            HirStmtKind::Binding {
                name: symbol,
                ty,
                init,
                ..
            } if name_of(engine, *symbol) == name => {
                let ty = ty
                    .clone()
                    .map(LocalTy::Summary)
                    .unwrap_or_else(|| LocalTy::Semantic(typed.expr_ty(*init).clone()));
                return Some(LocalHit {
                    ty,
                    span: statement.span,
                });
            }
            HirStmtKind::GuardConst {
                name: symbol,
                value,
                ..
            } if name_of(engine, *symbol) == name => {
                return Some(LocalHit {
                    ty: LocalTy::Semantic(typed.expr_ty(*value).clone()),
                    span: statement.span,
                });
            }
            _ => {}
        }
        if statement.span.start <= offset
            && offset <= statement.span.end
            && let Some(found) =
                find_local_in_statement(engine, hir, typed, statement, offset, name)
        {
            return Some(found);
        }
    }
    None
}

fn find_local_in_statement(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    statement: &HirStmt,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let mut exprs = Vec::new();
    match &statement.kind {
        HirStmtKind::Binding { init, .. } => exprs.push(*init),
        HirStmtKind::MetaConst { value, .. } => exprs.push(*value),
        HirStmtKind::Return { value } => exprs.extend(*value),
        HirStmtKind::Defer { body, .. } => exprs.push(*body),
        HirStmtKind::Expr { expr } => exprs.push(*expr),
        HirStmtKind::Guard {
            cond, else_block, ..
        } => {
            exprs.push(*cond);
            if let Some(found) = find_local_in_block(engine, hir, typed, else_block, offset, name) {
                return Some(found);
            }
        }
        HirStmtKind::GuardConst {
            value, else_block, ..
        } => {
            exprs.push(*value);
            if let Some(found) = find_local_in_block(engine, hir, typed, else_block, offset, name) {
                return Some(found);
            }
        }
        HirStmtKind::Break { .. } | HirStmtKind::Continue { .. } => {}
    }
    for expr in exprs {
        if let Some(found) = find_local_in_expr(engine, hir, typed, expr, offset, name) {
            return Some(found);
        }
    }
    None
}

fn find_local_in_expr(
    engine: &WorkspaceEngine,
    hir: &HirModule,
    typed: &TypedModule,
    expr: kor_hir::HirExprId,
    offset: u32,
    name: &str,
) -> Option<LocalHit> {
    let expression = &hir.exprs[expr];
    if expression.span.start > offset || offset > expression.span.end {
        return None;
    }
    match &expression.kind {
        HirExprKind::If {
            then_block,
            else_branch,
            ..
        }
        | HirExprKind::IfConst {
            then_block,
            else_branch,
            ..
        } => {
            if let Some(found) = find_local_in_block(engine, hir, typed, then_block, offset, name) {
                return Some(found);
            }
            if let Some(kor_hir::HirElse::Block(block)) = else_branch
                && let Some(found) = find_local_in_block(engine, hir, typed, block, offset, name)
            {
                return Some(found);
            }
        }
        HirExprKind::While { body, .. }
        | HirExprKind::Loop { body }
        | HirExprKind::For { body, .. }
        | HirExprKind::RawBlock(body)
        | HirExprKind::Block(body) => {
            if let Some(found) = find_local_in_block(engine, hir, typed, body, offset, name) {
                return Some(found);
            }
        }
        HirExprKind::Switch { arms, .. } => {
            for arm in arms {
                if let Some(found) = find_local_in_expr(engine, hir, typed, arm.body, offset, name)
                {
                    return Some(found);
                }
            }
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            for child in [*lhs, *rhs] {
                if let Some(found) = find_local_in_expr(engine, hir, typed, child, offset, name) {
                    return Some(found);
                }
            }
        }
        HirExprKind::Unary { operand, .. }
        | HirExprKind::Deref(operand)
        | HirExprKind::Move(operand)
        | HirExprKind::Inout(operand)
        | HirExprKind::Try(operand)
        | HirExprKind::Throw(operand) => {
            return find_local_in_expr(engine, hir, typed, *operand, offset, name);
        }
        _ => {}
    }
    None
}

fn local_ty_string(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    typed: &TypedModule,
    ty: &LocalTy,
) -> String {
    match ty {
        LocalTy::Summary(summary) => {
            let base = format_type_ref(engine, summary);
            if let Some(dims) = unit_dims_for_name(engine, &module.items, &summary.name) {
                format!("{base} ({dims})")
            } else {
                base
            }
        }
        LocalTy::Semantic(ty) => format_ty(engine, module, typed, ty),
    }
}

fn format_ty(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    typed: &TypedModule,
    ty: &Ty,
) -> String {
    match ty {
        Ty::Void => "void".into(),
        Ty::Bool => "bool".into(),
        Ty::I8 => "i8".into(),
        Ty::I16 => "i16".into(),
        Ty::I32 => "i32".into(),
        Ty::I64 => "i64".into(),
        Ty::U8 => "u8".into(),
        Ty::U16 => "u16".into(),
        Ty::U32 => "u32".into(),
        Ty::U64 => "u64".into(),
        Ty::Isize => "isize".into(),
        Ty::Usize => "usize".into(),
        Ty::F32 => "f32".into(),
        Ty::F64 => "f64".into(),
        Ty::Ptr { inner, mutable } => {
            let suffix = if *mutable { "*" } else { " ro*" };
            format!("{}{suffix}", format_ty(engine, module, typed, inner))
        }
        Ty::Option(inner) => format!("{}?", format_ty(engine, module, typed, inner)),
        Ty::Array { elem, .. } => format!("{}[]", format_ty(engine, module, typed, elem)),
        Ty::Slice { elem, .. } => format!("{}[]", format_ty(engine, module, typed, elem)),
        Ty::Unit { dims, .. } => {
            let name = typed
                .units
                .iter()
                .find(|(_, candidate)| matches!(candidate, Ty::Unit { dims: candidate_dims, .. } if candidate_dims == dims))
                .map(|(name, _)| name.clone())
                .or_else(|| unit_name_for_dims(engine, &module.items, dims))
                .unwrap_or_else(|| "unit".into());
            format!("{name} ({})", format_dims(dims))
        }
        Ty::AffineUnit { name, delta, .. } => {
            format!("{name} ({})", format_dims(delta))
        }
        Ty::TypeParam { name, .. } => name_of(engine, *name),
        Ty::GenericApp { base, args } => {
            let base = name_of(engine, typed.types[*base].name);
            let args = args
                .iter()
                .map(|arg| match arg {
                    GenericArgVal::Ty(ty) => format_ty(engine, module, typed, ty),
                    GenericArgVal::Const(value) => format!("{value:?}"),
                })
                .collect::<Vec<_>>();
            format!("{base}<{}>", args.join(", "))
        }
        Ty::Aggregate(id) => name_of(engine, typed.types[*id].name),
        Ty::Enum(id) => name_of(engine, typed.enums[*id].name),
        Ty::Never => "never".into(),
        Ty::Error => "<error>".into(),
    }
}

fn unit_name_for_dims(
    engine: &WorkspaceEngine,
    items: &kor_hir::ItemTree,
    dims: &BTreeMap<String, i8>,
) -> Option<String> {
    items.units.iter().find_map(|unit| {
        let factors = unit
            .expr
            .as_ref()?
            .factors
            .iter()
            .cloned()
            .collect::<BTreeMap<_, _>>();
        (factors == *dims).then(|| name_of(engine, unit.name))
    })
}

fn unit_dims_for_name(
    engine: &WorkspaceEngine,
    items: &kor_hir::ItemTree,
    name: &str,
) -> Option<String> {
    items
        .units
        .iter()
        .find(|unit| name_of(engine, unit.name) == name)
        .and_then(|unit| unit.expr.as_ref())
        .map(|expr| {
            let dims = expr.factors.iter().cloned().collect::<BTreeMap<_, _>>();
            format_dims(&dims)
        })
}

fn format_dims(dims: &BTreeMap<String, i8>) -> String {
    let mut positive = Vec::new();
    let mut negative = Vec::new();
    for (name, exponent) in dims {
        if *exponent >= 0 {
            positive.push(if *exponent == 1 {
                name.clone()
            } else {
                format!("{name}^{exponent}")
            });
        } else {
            negative.push(if *exponent == -1 {
                name.clone()
            } else {
                format!("{name}^{}", -exponent)
            });
        }
    }
    let mut output = if positive.is_empty() {
        "1".into()
    } else {
        positive.join(" * ")
    };
    for item in negative {
        output.push_str(" / ");
        output.push_str(&item);
    }
    output
}

fn format_type_ref(engine: &WorkspaceEngine, ty: &TypeRefSummary) -> String {
    let mut output = ty.name.clone();
    if !ty.type_args.is_empty() {
        output.push('<');
        output.push_str(
            &ty.type_args
                .iter()
                .map(|arg| match arg {
                    kor_hir::HirGenericArg::Type(ty) => format_type_ref(engine, ty),
                    kor_hir::HirGenericArg::Int(value) => value.to_string(),
                    kor_hir::HirGenericArg::Bool(value) => value.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", "),
        );
        output.push('>');
    }
    if ty.pointer {
        if ty.pointer_mutable {
            output.push('*');
        } else {
            output.push_str(" ro*");
        }
    }
    if ty.optional {
        output.push('?');
    }
    if ty.slice.is_some() {
        output.push_str("[]");
    }
    if let Some(len) = &ty.array_len {
        match len {
            kor_hir::ArrayLenSummary::Literal(value) => output.push_str(&format!("[{value}]")),
            kor_hir::ArrayLenSummary::Expr { text, .. } => output.push_str(&format!("[{text}]")),
        }
    }
    let _ = engine;
    output
}

fn format_generic_params(engine: &WorkspaceEngine, function: &FuncSigItem) -> String {
    if function.generic_params.is_empty() {
        return String::new();
    }
    let params = function
        .generic_params
        .iter()
        .map(|param| {
            if let Some(ty) = &param.meta_ty {
                format!(
                    "meta const {}: {}",
                    name_of(engine, param.name),
                    format_type_ref(engine, ty)
                )
            } else {
                let name = name_of(engine, param.name);
                if param.bounds.is_empty() {
                    name
                } else {
                    format!(
                        "{name}: {}",
                        param
                            .bounds
                            .iter()
                            .map(|bound| name_of(engine, *bound))
                            .collect::<Vec<_>>()
                            .join(" + ")
                    )
                }
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{params}>")
}

fn format_effects(engine: &WorkspaceEngine, effects: &EffectRowSummary) -> String {
    if effects.allowed.is_empty() && effects.forbidden.is_empty() {
        return String::new();
    }
    let allowed = effects
        .allowed
        .iter()
        .map(|effect| name_of(engine, *effect))
        .collect::<Vec<_>>();
    let forbidden = effects
        .forbidden
        .iter()
        .map(|effect| format!("-{}", name_of(engine, *effect)))
        .collect::<Vec<_>>();
    let all = allowed.into_iter().chain(forbidden).collect::<Vec<_>>();
    format!(" ! {}", all.join(" + "))
}

fn format_func(engine: &WorkspaceEngine, function: &FuncSigItem, is_extern: bool) -> String {
    let params = function
        .params
        .iter()
        .map(|param| {
            let mode = match param.mode {
                ParamMode::In => "",
                ParamMode::Inout => "inout ",
                ParamMode::Move => "move ",
            };
            format!(
                "{mode}{}: {}",
                name_of(engine, param.name),
                format_type_ref(engine, &param.ty)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let visibility = visibility_prefix(function.visibility);
    let raw = if is_extern { "raw " } else { "" };
    let ret = function
        .ret_ty
        .as_ref()
        .map(|ty| format!(": {}", format_type_ref(engine, ty)))
        .unwrap_or_default();
    format!(
        "{visibility}{raw}func {}{}({params}){ret}{}",
        name_of(engine, function.name),
        format_generic_params(engine, function),
        format_effects(engine, &function.effects)
    )
}

fn format_extern(engine: &WorkspaceEngine, external: &kor_hir::ExternFuncItem) -> String {
    let params = external
        .params
        .iter()
        .map(|param| {
            format!(
                "{}: {}",
                name_of(engine, param.name),
                format_type_ref(engine, &param.ty)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let ret = external
        .ret_ty
        .as_ref()
        .map(|ty| format!(": {}", format_type_ref(engine, ty)))
        .unwrap_or_default();
    format!(
        "{}raw extern \"{}\" func {}({params}){ret}{}",
        visibility_prefix(external.visibility),
        external.abi,
        name_of(engine, external.name),
        format_effects(engine, &external.effects)
    )
}

fn format_type_decl(engine: &WorkspaceEngine, module: &ModuleView, ty: &TypeDeclSummary) -> String {
    let keyword = match ty.kind {
        TypeDeclKind::Struct => "struct",
        TypeDeclKind::Class => "class",
        TypeDeclKind::LinearClass => "linear class",
    };
    let mut output = format!(
        "{}{keyword} {}",
        visibility_prefix(ty.visibility),
        name_of(engine, ty.name)
    );
    if !ty.conforms_to.is_empty() {
        output.push_str(": ");
        output.push_str(
            &ty.conforms_to
                .iter()
                .map(|bound| name_of(engine, *bound))
                .collect::<Vec<_>>()
                .join(" + "),
        );
    }
    output.push_str(" {\n");
    for field in &ty.fields {
        output.push_str(&format!(
            "    {}{}: {}\n",
            visibility_prefix(field.visibility),
            name_of(engine, field.name),
            format_type_ref(engine, &field.ty)
        ));
    }
    for method in &ty.methods {
        output.push_str(&format!("    {}\n", format_func(engine, method, false)));
    }
    output.push('}');
    let _ = module;
    output
}

fn format_enum(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    enumeration: &EnumDeclSummary,
) -> String {
    let mut output = format!(
        "{}enum {}",
        visibility_prefix(enumeration.visibility),
        name_of(engine, enumeration.name)
    );
    if let Some(backing) = &enumeration.backing_ty {
        output.push_str(": ");
        output.push_str(&format_type_ref(engine, backing));
    }
    output.push_str(" {\n");
    for variant in &enumeration.variants {
        output.push_str("    ");
        output.push_str(&name_of(engine, variant.name));
        if !variant.fields.is_empty() {
            output.push('(');
            output.push_str(
                &variant
                    .fields
                    .iter()
                    .map(|field| format_type_ref(engine, field))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            output.push(')');
        }
        output.push('\n');
    }
    output.push('}');
    let _ = module;
    output
}

fn format_interface(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    interface: &kor_hir::InterfaceDeclSummary,
) -> String {
    let mut output = format!(
        "{}interface {} {{\n",
        visibility_prefix(interface.visibility),
        name_of(engine, interface.name)
    );
    for method in &interface.methods {
        output.push_str(&format!("    {}\n", format_func(engine, method, false)));
    }
    output.push('}');
    let _ = module;
    output
}

fn format_unit(engine: &WorkspaceEngine, module: &ModuleView, unit: &UnitDeclSummary) -> String {
    let mut output = visibility_prefix(unit.visibility).to_string();
    if unit.affine {
        output.push_str("affine unit ");
        output.push_str(&name_of(engine, unit.name));
        if let Some(delta) = &unit.delta_unit {
            output.push_str(&format!(" delta {delta}"));
        }
        if let Some(backing) = &unit.backing {
            output.push_str(&format!(": {}", format_type_ref(engine, backing)));
        }
    } else {
        output.push_str("unit ");
        output.push_str(&name_of(engine, unit.name));
        if let Some(backing) = &unit.backing {
            output.push_str(&format!(": {}", format_type_ref(engine, backing)));
        } else if let Some(expr) = &unit.expr {
            let dims = expr.factors.iter().cloned().collect::<BTreeMap<_, _>>();
            output.push_str(&format!(" = {}", format_dims(&dims)));
        }
    }
    let _ = module;
    output
}

fn format_meta_const(engine: &WorkspaceEngine, meta: &kor_hir::MetaConstSummary) -> String {
    format!(
        "{}meta const {}: {} = {}",
        visibility_prefix(meta.visibility),
        name_of(engine, meta.name),
        format_type_ref(engine, &meta.ty),
        meta.value_text
    )
}

fn format_alias(engine: &WorkspaceEngine, alias: &TypeAliasItem) -> String {
    format!(
        "{}type {} = {}",
        visibility_prefix(alias.visibility),
        name_of(engine, alias.name),
        format_type_ref(engine, &alias.target)
    )
}

fn visibility_prefix(visibility: Visibility) -> &'static str {
    match visibility {
        Visibility::Export => "export ",
        Visibility::Internal => "internal ",
        Visibility::Private => "private ",
    }
}

fn doc_for(source: &str, start: u32) -> Option<String> {
    let start = usize::try_from(start).ok()?.min(source.len());
    let before = source.get(..start)?;
    let mut lines = before.lines().rev().map(str::trim).peekable();
    while lines.peek().is_some_and(|line| line.is_empty()) {
        lines.next();
    }
    let mut docs = Vec::new();
    for line in lines {
        if let Some(text) = line.strip_prefix("///") {
            docs.push(text.trim().to_string());
        } else {
            break;
        }
    }
    if docs.is_empty() {
        None
    } else {
        docs.reverse();
        Some(docs.join("\n"))
    }
}
