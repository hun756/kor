//! `textDocument/documentSymbol`: the item tree as a symbol hierarchy.

use std::path::Path;

use kor_base::{SymId, TextSpan};
use kor_hir::{TypeDeclKind, TypeDeclSummary};
use serde_json::{Value, json};

use crate::features::{ModuleView, find_decl_span, modules, name_of, name_span};
use crate::position::range_to_json;
use crate::state::WorkspaceEngine;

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
        let kind = if matches!(ty.kind, TypeDeclKind::Struct | TypeDeclKind::Distinct) {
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
