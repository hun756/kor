//! Deterministic early-cut barrier hashes for item trees and `.kri` interfaces.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use kor_base::{ContentHash, Interner, SymId};

use crate::item::{
    ArrayLenSummary, EnumDeclSummary, ExportFuncSummary, ExternFuncItem, FuncSigItem,
    GenericParamSummary, HirGenericArg, ImportItemSummary, InterfaceDeclSummary, MetaConstSummary,
    ProfileSet, RealmDeclItem, RealmExpr, ReceiverMode, TypeAliasItem, TypeDeclSummary,
    TypeRefSummary, UnitDeclSummary,
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn item_tree_hash(
    interner: &Interner,
    module_path: Option<&[SymId]>,
    profiles: ProfileSet,
    imports: &[ImportItemSummary],
    realms: &[RealmDeclItem],
    types: &[TypeDeclSummary],
    interfaces: &[InterfaceDeclSummary],
    enums: &[EnumDeclSummary],
    meta_consts: &[MetaConstSummary],
    units: &[UnitDeclSummary],
    functions: &[FuncSigItem],
    extern_funcs: &[ExternFuncItem],
    type_aliases: &[TypeAliasItem],
) -> ContentHash {
    let mut canonical = String::new();
    write_path(&mut canonical, module_path, interner);
    let _ = writeln!(canonical, "profiles={:x}", profiles.0);
    for import in imports {
        let _ = writeln!(canonical, "import={} as {:?}", import.path, import.alias);
    }
    for realm in realms {
        write_realm_sig(&mut canonical, realm, interner);
    }
    for item in types {
        write_type_sig(&mut canonical, item, interner);
    }
    for item in interfaces {
        write_interface_sig(&mut canonical, item, interner);
    }
    for item in enums {
        write_enum_sig(&mut canonical, item, interner);
    }
    for meta in meta_consts {
        write_meta_const_sig(&mut canonical, meta, interner);
    }
    for unit in units {
        write_unit_sig(&mut canonical, unit, interner);
    }
    for function in functions {
        write_func_sig(&mut canonical, function, interner);
    }
    for extern_func in extern_funcs {
        write_extern_sig(&mut canonical, extern_func, interner);
    }
    for alias in type_aliases {
        write_alias_sig(&mut canonical, alias, interner);
    }
    ContentHash::of_bytes(canonical.as_bytes())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn interface_hash(
    interner: &Interner,
    module_path: Option<&[SymId]>,
    profiles: ProfileSet,
    functions: &[ExportFuncSummary],
    types: &[TypeDeclSummary],
    interfaces: &[InterfaceDeclSummary],
    enums: &[EnumDeclSummary],
    meta_consts: &[MetaConstSummary],
    units: &[UnitDeclSummary],
    extern_funcs: &[ExternFuncItem],
    type_aliases: &[TypeAliasItem],
    realms: &[RealmDeclItem],
) -> ContentHash {
    let mut canonical = String::new();
    write_path(&mut canonical, module_path, interner);
    let _ = writeln!(canonical, "profiles={:x}", profiles.0);
    let mut sorted_realms = BTreeMap::new();
    for realm in realms {
        sorted_realms.insert(interner.resolve(realm.name, str::to_string), realm);
    }
    for (_, realm) in sorted_realms {
        write_realm_sig(&mut canonical, realm, interner);
    }
    let mut sorted = functions
        .iter()
        .map(|function| (interner.resolve(function.name, str::to_string), function))
        .collect::<Vec<_>>();
    sorted.sort_by(|(a, _), (b, _)| a.cmp(b));
    for (name, function) in sorted {
        let _ = write!(canonical, "export {name}(");
        for param in &function.params {
            let _ = write!(canonical, "{},", type_summary_text(param));
        }
        let _ = writeln!(
            canonical,
            ") -> {} effects={} - {} realm={} held={}",
            function
                .ret_ty
                .as_ref()
                .map(type_summary_text)
                .unwrap_or_else(|| "void".into()),
            sym_set_text(interner, &function.effects.allowed),
            sym_set_text(interner, &function.effects.forbidden),
            function
                .realm
                .map(|name| interner.resolve(name, str::to_string))
                .unwrap_or_default(),
            function
                .held_realm
                .map(|name| interner.resolve(name, str::to_string))
                .unwrap_or_default()
        );
    }
    let mut sorted_types = BTreeMap::new();
    for item in types {
        sorted_types.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_types {
        write_type_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-type {name}");
    }
    let mut sorted_interfaces = BTreeMap::new();
    for item in interfaces {
        sorted_interfaces.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_interfaces {
        write_interface_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-interface {name}");
    }
    let mut sorted_enums = BTreeMap::new();
    for item in enums {
        sorted_enums.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_enums {
        write_enum_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-enum {name}");
    }
    let mut sorted_meta = BTreeMap::new();
    for item in meta_consts {
        sorted_meta.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_meta {
        write_meta_const_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-meta {name}");
    }
    let mut sorted_units = BTreeMap::new();
    for unit in units {
        sorted_units.insert(interner.resolve(unit.name, str::to_string), unit);
    }
    for (name, unit) in sorted_units {
        write_unit_sig(&mut canonical, unit, interner);
        let _ = writeln!(canonical, "export-unit {name}");
    }
    let mut sorted_externs = BTreeMap::new();
    for item in extern_funcs {
        sorted_externs.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_externs {
        write_extern_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-extern {name}");
    }
    let mut sorted_aliases = BTreeMap::new();
    for item in type_aliases {
        sorted_aliases.insert(interner.resolve(item.name, str::to_string), item);
    }
    for (name, item) in sorted_aliases {
        write_alias_sig(&mut canonical, item, interner);
        let _ = writeln!(canonical, "export-type-alias {name}");
    }
    ContentHash::of_bytes(canonical.as_bytes())
}

fn write_meta_const_sig(output: &mut String, item: &MetaConstSummary, interner: &Interner) {
    let _ = writeln!(
        output,
        "meta {:?} {}:{} = {}",
        item.visibility,
        interner.resolve(item.name, str::to_string),
        type_summary_text(&item.ty),
        item.value_text
    );
}

fn write_unit_sig(output: &mut String, unit: &UnitDeclSummary, interner: &Interner) {
    let name = interner.resolve(unit.name, str::to_string);
    if unit.affine {
        let _ = writeln!(
            output,
            "affine-unit {name} delta={} : {:?}",
            unit.delta_unit.clone().unwrap_or_default(),
            unit.backing.as_ref().map(type_summary_text)
        );
        return;
    }
    if let Some(backing) = &unit.backing {
        let _ = writeln!(output, "unit {name} : {}", type_summary_text(backing));
    } else if let Some(expr) = &unit.expr {
        let _ = writeln!(output, "unit {name} = {:?}", expr.factors);
    } else {
        let _ = writeln!(output, "unit {name}");
    }
}

fn write_path(output: &mut String, path: Option<&[SymId]>, interner: &Interner) {
    if let Some(path) = path {
        let _ = write!(output, "module ");
        for (index, symbol) in path.iter().enumerate() {
            if index != 0 {
                output.push('.');
            }
            output.push_str(&interner.resolve(*symbol, str::to_string));
        }
        output.push('\n');
    }
}

fn write_type_sig(output: &mut String, item: &TypeDeclSummary, interner: &Interner) {
    let _ = write!(
        output,
        "type {:?} {:?} {}",
        item.kind,
        item.visibility,
        interner.resolve(item.name, str::to_string)
    );
    write_generic_params(output, &item.generic_params, interner);
    if !item.conforms_to.is_empty() {
        let _ = write!(
            output,
            " : {}",
            item.conforms_to
                .iter()
                .map(|bound| interner.resolve(*bound, str::to_string))
                .collect::<Vec<_>>()
                .join("+")
        );
    }
    let _ = write!(output, " {{");
    for field in &item.fields {
        let _ = write!(
            output,
            " {:?} {}:{}",
            field.visibility,
            interner.resolve(field.name, str::to_string),
            type_summary_text(&field.ty)
        );
        if let Some(forward) = &field.forward {
            let _ = write!(
                output,
                " forward {}",
                forward
                    .iter()
                    .map(type_summary_text)
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        output.push(',');
    }
    for method in &item.methods {
        write_func_sig(output, method, interner);
    }
    let _ = writeln!(output, " }}");
}

fn write_interface_sig(output: &mut String, item: &InterfaceDeclSummary, interner: &Interner) {
    let _ = writeln!(
        output,
        "interface {:?} sealed={} {} {{",
        item.visibility,
        item.is_sealed,
        interner.resolve(item.name, str::to_string)
    );
    for method in &item.methods {
        write_func_sig(output, method, interner);
    }
    let _ = writeln!(output, "}}");
}

fn write_generic_params(output: &mut String, params: &[GenericParamSummary], interner: &Interner) {
    if params.is_empty() {
        return;
    }
    let _ = write!(output, "<");
    for (index, param) in params.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push_str(&interner.resolve(param.name, str::to_string));
        if let Some(meta_ty) = &param.meta_ty {
            let _ = write!(output, ":meta:{}", type_summary_text(meta_ty));
        }
        if !param.bounds.is_empty() {
            let _ = write!(
                output,
                ":{}",
                param
                    .bounds
                    .iter()
                    .map(|bound| interner.resolve(*bound, str::to_string))
                    .collect::<Vec<_>>()
                    .join("+")
            );
        }
    }
    let _ = write!(output, ">");
}

fn write_enum_sig(output: &mut String, item: &EnumDeclSummary, interner: &Interner) {
    let _ = write!(
        output,
        "enum {:?} {}",
        item.visibility,
        interner.resolve(item.name, str::to_string)
    );
    if let Some(backing) = &item.backing_ty {
        let _ = write!(output, ":{}", type_summary_text(backing));
    }
    output.push_str(" {");
    if !item.common_fields.is_empty() {
        output.push_str(" common {");
        for field in &item.common_fields {
            let _ = write!(
                output,
                " {}:{},",
                interner.resolve(field.name, str::to_string),
                type_summary_text(&field.ty)
            );
        }
        output.push_str(" }");
    }
    for variant in &item.variants {
        let _ = write!(
            output,
            " {}",
            interner.resolve(variant.name, str::to_string)
        );
        if !variant.fields.is_empty() {
            let named = variant.fields.iter().any(|field| field.name.is_some());
            output.push(if named { '{' } else { '(' });
            let _ = write!(
                output,
                "{}",
                variant
                    .fields
                    .iter()
                    .map(|field| {
                        let ty = type_summary_text(&field.ty);
                        match field.name {
                            Some(name) => {
                                format!("{}:{ty}", interner.resolve(name, str::to_string))
                            }
                            None => ty,
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            );
            output.push(if named { '}' } else { ')' });
        }
        output.push(',');
    }
    let _ = writeln!(output, " }}");
}

fn write_extern_sig(output: &mut String, item: &ExternFuncItem, interner: &Interner) {
    let _ = write!(
        output,
        "{:?} raw-extern {} abi={} (",
        item.visibility,
        interner.resolve(item.name, str::to_string),
        item.abi
    );
    for param in &item.params {
        let _ = write!(
            output,
            "{:?} {}:{},",
            param.mode,
            interner.resolve(param.name, str::to_string),
            type_summary_text(&param.ty)
        );
    }
    let _ = writeln!(
        output,
        ") -> {} effects={} - {}",
        item.ret_ty
            .as_ref()
            .map(type_summary_text)
            .unwrap_or_else(|| "void".into()),
        sym_set_text(interner, &item.effects.allowed),
        sym_set_text(interner, &item.effects.forbidden)
    );
}

fn write_alias_sig(output: &mut String, item: &TypeAliasItem, interner: &Interner) {
    let _ = writeln!(
        output,
        "{:?} type-alias {} = {}",
        item.visibility,
        interner.resolve(item.name, str::to_string),
        type_summary_text(&item.target)
    );
}

fn write_func_sig(output: &mut String, function: &FuncSigItem, interner: &Interner) {
    let _ = write!(
        output,
        "{:?} {}",
        function.visibility,
        interner.resolve(function.name, str::to_string)
    );
    write_generic_params(output, &function.generic_params, interner);
    let _ = write!(output, "(");
    for param in &function.params {
        let _ = write!(
            output,
            "{:?} {}:{},",
            param.mode,
            interner.resolve(param.name, str::to_string),
            type_summary_text(&param.ty)
        );
    }
    let _ = writeln!(
        output,
        ") -> {} raw={} profiles={:x} recv={} op={:?}/{:?}/sym={}/comm={} verify={} reject={:?} dps={:?} effects={} - {} realm={} held={}",
        function
            .ret_ty
            .as_ref()
            .map(type_summary_text)
            .unwrap_or_else(|| "void".into()),
        function.is_raw,
        function.profiles.0,
        receiver_text(&function.receiver_mode, interner),
        function.is_operator,
        function.operator,
        function.is_symmetric,
        function.is_commutative,
        function.is_verify,
        function.reject_reason,
        function.dps_dest.as_ref().map(|(name, ty)| (
            interner.resolve(*name, str::to_string),
            type_summary_text(ty)
        )),
        sym_set_text(interner, &function.effects.allowed),
        sym_set_text(interner, &function.effects.forbidden),
        function
            .realm
            .map(|name| interner.resolve(name, str::to_string))
            .unwrap_or_default(),
        function
            .held_realm
            .map(|name| interner.resolve(name, str::to_string))
            .unwrap_or_default()
    );
}

fn write_realm_sig(output: &mut String, item: &RealmDeclItem, interner: &Interner) {
    fn expr_text(expr: &RealmExpr, interner: &Interner) -> String {
        match expr {
            RealmExpr::Allow(effects) => format!("allow {{{}}}", sym_set_text(interner, effects)),
            RealmExpr::Ref(name) => interner.resolve(*name, str::to_string),
            RealmExpr::Complement(inner) => format!("~{}", expr_text(inner, interner)),
            RealmExpr::Intersect(lhs, rhs) => {
                format!(
                    "({} & {})",
                    expr_text(lhs, interner),
                    expr_text(rhs, interner)
                )
            }
            RealmExpr::Union(lhs, rhs) => {
                format!(
                    "({} | {})",
                    expr_text(lhs, interner),
                    expr_text(rhs, interner)
                )
            }
        }
    }
    let _ = writeln!(
        output,
        "realm {:?} {} = {}",
        item.visibility,
        interner.resolve(item.name, str::to_string),
        expr_text(&item.expr, interner)
    );
}

fn receiver_text(mode: &Option<ReceiverMode>, interner: &Interner) -> String {
    match mode {
        None => "free".into(),
        Some(ReceiverMode::Static) => "static".into(),
        Some(ReceiverMode::In) => "in".into(),
        Some(ReceiverMode::Inout) => "inout".into(),
        Some(ReceiverMode::InoutFields(fields)) => {
            let mut names = fields
                .iter()
                .map(|field| interner.resolve(*field, str::to_string))
                .collect::<Vec<_>>();
            names.sort();
            format!("inout({})", names.join(","))
        }
        Some(ReceiverMode::Move) => "move".into(),
    }
}

fn type_summary_text(ty: &TypeRefSummary) -> String {
    if let Some(elements) = &ty.tuple {
        let inner = elements
            .iter()
            .map(type_summary_text)
            .collect::<Vec<_>>()
            .join(",");
        let mut text = format!("({inner})");
        if ty.optional {
            text.push('?');
        }
        return text;
    }
    let mut text = ty.name.clone();
    if !ty.type_args.is_empty() {
        text.push('<');
        text.push_str(
            &ty.type_args
                .iter()
                .map(generic_arg_text)
                .collect::<Vec<_>>()
                .join(","),
        );
        text.push('>');
    }
    if let Some(len) = &ty.array_len {
        match len {
            ArrayLenSummary::Literal(value) => text.push_str(&format!("[{value}]")),
            ArrayLenSummary::Expr { text: src, .. } => text.push_str(&format!("[{src}]")),
        }
    }
    if ty.slice.is_some() {
        text.push_str("[]");
    }
    if ty.pointer {
        if !ty.pointer_mutable {
            text.push_str(" ro");
        }
        if ty.pointer_many {
            text.push_str("[*]");
        } else {
            text.push('*');
        }
    }
    if ty.is_dyn {
        text.push_str("dyn ");
    }
    if let Some(methods) = &ty.projected_methods {
        text.push_str(".{");
        text.push_str(&methods.join(","));
        text.push('}');
    }
    if let Some(refinement) = &ty.refinement {
        text.push_str(&format!(
            " refine({:?},{:?},{})",
            refinement.lo, refinement.hi, refinement.inclusive
        ));
    }
    if ty.optional {
        text.push('?');
    }
    text
}

fn generic_arg_text(arg: &HirGenericArg) -> String {
    match arg {
        HirGenericArg::Type(ty) => type_summary_text(ty),
        HirGenericArg::Int(value) => value.to_string(),
        HirGenericArg::Bool(value) => value.to_string(),
    }
}

fn sym_set_text(interner: &Interner, symbols: &BTreeSet<SymId>) -> String {
    let mut names = symbols
        .iter()
        .map(|symbol| interner.resolve(*symbol, str::to_string))
        .collect::<Vec<_>>();
    names.sort();
    names.join(",")
}
