//! The resolved declaration a hover, definition, or completion request points at.

use std::path::PathBuf;

use kor_base::{FileId, TextSpan};
use kor_hir::FuncSigItem;

use crate::features::render::{
    format_alias, format_enum, format_extern, format_func, format_interface, format_meta_const,
    format_type_decl, format_unit,
};
use crate::features::{ImportSpec, ModuleView, find_decl_span, name_of, name_span};
use crate::state::WorkspaceEngine;

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) module_id: FileId,
    pub(crate) path: PathBuf,
    pub(crate) span: TextSpan,
    pub(crate) selection: TextSpan,
    pub(crate) name: String,
    pub(crate) kind: TargetKind,
}

#[derive(Clone)]
pub(crate) enum TargetKind {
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
    pub(crate) fn code(&self, name: &str) -> String {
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

pub(crate) fn target_for_func(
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

pub(crate) fn lookup_top_level(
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

pub(crate) fn lookup_top_level_in(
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
