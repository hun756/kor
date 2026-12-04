//! Rendering of HIR summaries back into KOR source text for editor display.

mod decls;
mod types;

pub(crate) use decls::{
    format_alias, format_enum, format_extern, format_func, format_interface, format_meta_const,
    format_type_decl, format_unit,
};
pub(crate) use types::{format_ty, format_type_ref, unit_dims_for_name};
