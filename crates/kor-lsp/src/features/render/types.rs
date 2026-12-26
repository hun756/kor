//! Type-expression rendering: HIR types and type refs back to KOR source text.

use std::collections::BTreeMap;

use kor_hir::TypeRefSummary;
use kor_sema::{GenericArgVal, Ty, TypedModule};

use crate::features::{ModuleView, name_of};
use crate::state::WorkspaceEngine;

pub(crate) fn format_ty(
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
        Ty::I128 => "i128".into(),
        Ty::U128 => "u128".into(),
        Ty::Isize => "isize".into(),
        Ty::Usize => "usize".into(),
        Ty::F32 => "f32".into(),
        Ty::F64 => "f64".into(),
        Ty::Ptr {
            inner,
            mutable,
            many,
        } => {
            let suffix = match (*mutable, *many) {
                (true, false) => "*",
                (false, false) => " ro*",
                (true, true) => "[*]",
                (false, true) => " ro[*]",
            };
            format!("{}{suffix}", format_ty(engine, module, typed, inner))
        }
        Ty::Option(inner) => format!("{}?", format_ty(engine, module, typed, inner)),
        Ty::Array { elem, .. } => format!("{}[]", format_ty(engine, module, typed, elem)),
        Ty::Slice { elem, .. } => format!("{}[]", format_ty(engine, module, typed, elem)),
        Ty::Tuple(elements) => format!(
            "({})",
            elements
                .iter()
                .map(|element| format_ty(engine, module, typed, element))
                .collect::<Vec<_>>()
                .join(", ")
        ),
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

pub(crate) fn unit_dims_for_name(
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

pub(crate) fn format_dims(dims: &BTreeMap<String, i8>) -> String {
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

pub(crate) fn format_type_ref(engine: &WorkspaceEngine, ty: &TypeRefSummary) -> String {
    if let Some(elements) = &ty.tuple {
        let inner = elements
            .iter()
            .map(|element| format_type_ref(engine, element))
            .collect::<Vec<_>>()
            .join(", ");
        let mut output = format!("({inner})");
        if ty.optional {
            output.push('?');
        }
        return output;
    }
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
        if !ty.pointer_mutable {
            output.push_str(" ro");
        }
        if ty.pointer_many {
            output.push_str("[*]");
        } else {
            output.push('*');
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
    if let Some(methods) = &ty.projected_methods {
        output.push_str(".{");
        output.push_str(&methods.join(", "));
        output.push('}');
    }
    let _ = engine;
    output
}
