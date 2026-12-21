//! Resolving the CST token under the cursor to a declaration `Target`.

use kor_base::{FileId, TextSpan};
use kor_hir::EnumDeclSummary;
use kor_syntax::{KorNode, SyntaxKind, SyntaxToken};

use crate::features::render::{format_func, format_type_ref};
use crate::features::scope::{find_local, local_ty_string};
use crate::features::target::{Target, TargetKind, lookup_top_level, lookup_top_level_in};
use crate::features::{
    ImportSpec, ModuleView, base_type_name, import_specs, modules, name_of, name_span,
};
use crate::state::WorkspaceEngine;

pub(crate) fn resolve_target(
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
                .map(|field| format_type_ref(engine, &field.ty))
                .collect(),
        },
    })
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
