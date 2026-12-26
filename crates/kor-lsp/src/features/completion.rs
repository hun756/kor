//! `textDocument/completion`: scope locals, top-level names, imports, keywords,
//! and member suggestions after a dot.

use std::collections::BTreeSet;
use std::path::Path;

use kor_hir::{HirBlock, HirExprKind, HirModule, HirStmtKind, Visibility};
use serde_json::{Value, json};

use crate::features::scope::{find_local, local_ty_string};
use crate::features::{ModuleView, base_type_name, import_specs, is_ident_char, modules, name_of};
use crate::position::{LspPosition, lsp_pos_to_byte_offset};
use crate::state::WorkspaceEngine;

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
            HirStmtKind::Hold {
                bindings, value, ..
            } => {
                for binding in bindings {
                    out.insert(name_of(engine, binding.name));
                }
                collect_expr_locals(engine, hir, *value, offset, out);
            }
            HirStmtKind::Release { .. } => {}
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
        | HirExprKind::MetaFor { body, .. }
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
