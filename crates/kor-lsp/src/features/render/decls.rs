//! Declaration rendering: signatures, aggregates, and item-level declarations.

use std::collections::BTreeMap;

use kor_hir::{
    EffectRowSummary, EnumDeclSummary, FuncSigItem, ParamMode, TypeAliasItem, TypeDeclKind,
    TypeDeclSummary, UnitDeclSummary, Visibility,
};

use crate::features::render::types::{format_dims, format_type_ref};
use crate::features::{ModuleView, name_of};
use crate::state::WorkspaceEngine;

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

pub(crate) fn format_func(
    engine: &WorkspaceEngine,
    function: &FuncSigItem,
    is_extern: bool,
) -> String {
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

pub(crate) fn format_extern(
    engine: &WorkspaceEngine,
    external: &kor_hir::ExternFuncItem,
) -> String {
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

pub(crate) fn format_type_decl(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    ty: &TypeDeclSummary,
) -> String {
    let keyword = match ty.kind {
        TypeDeclKind::Struct => "struct",
        TypeDeclKind::Class => "class",
        TypeDeclKind::LinearClass => "linear class",
        TypeDeclKind::Distinct => "distinct struct",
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

pub(crate) fn format_enum(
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
    if !enumeration.common_fields.is_empty() {
        output.push_str("    common {\n");
        for field in &enumeration.common_fields {
            output.push_str("        ");
            output.push_str(&name_of(engine, field.name));
            output.push_str(": ");
            output.push_str(&format_type_ref(engine, &field.ty));
            output.push('\n');
        }
        output.push_str("    }\n");
    }
    for variant in &enumeration.variants {
        output.push_str("    ");
        output.push_str(&name_of(engine, variant.name));
        if !variant.fields.is_empty() {
            let named = variant.fields.iter().any(|field| field.name.is_some());
            output.push(if named { '{' } else { '(' });
            output.push_str(
                &variant
                    .fields
                    .iter()
                    .map(|field| match field.name {
                        Some(name) => format!(
                            "{}: {}",
                            name_of(engine, name),
                            format_type_ref(engine, &field.ty)
                        ),
                        None => format_type_ref(engine, &field.ty),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            output.push(if named { '}' } else { ')' });
        }
        output.push('\n');
    }
    output.push('}');
    let _ = module;
    output
}

pub(crate) fn format_interface(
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

pub(crate) fn format_unit(
    engine: &WorkspaceEngine,
    module: &ModuleView,
    unit: &UnitDeclSummary,
) -> String {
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

pub(crate) fn format_meta_const(
    engine: &WorkspaceEngine,
    meta: &kor_hir::MetaConstSummary,
) -> String {
    format!(
        "{}meta const {}: {} = {}",
        visibility_prefix(meta.visibility),
        name_of(engine, meta.name),
        format_type_ref(engine, &meta.ty),
        meta.value_text
    )
}

pub(crate) fn format_alias(engine: &WorkspaceEngine, alias: &TypeAliasItem) -> String {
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
