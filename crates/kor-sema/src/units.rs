//! Dimensional unit table construction from item summaries.

use std::collections::BTreeMap;

use kor_base::{Interner, SymId};
use kor_hir::{ItemTree, TypeRefSummary};

use crate::layout::TypeId;
use crate::table::TypeResolveCtx;
use crate::ty::{ConstVal, EnumId, Ty, normalize_dims};

pub(crate) fn build_unit_table(
    item_tree: &ItemTree,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
) -> BTreeMap<String, Ty> {
    let mut units = BTreeMap::new();
    for decl in &item_tree.units {
        let name = interner.resolve(decl.name, str::to_string);
        if decl.affine {
            let backing = backing_ty(decl.backing.as_ref(), type_ids, enum_ids, meta, interner);
            let delta = decl
                .delta_unit
                .as_ref()
                .and_then(|delta| units.get(delta))
                .and_then(|ty| match ty {
                    Ty::Unit { dims, .. } => Some(dims.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            units.insert(
                name.clone(),
                Ty::AffineUnit {
                    name,
                    delta,
                    backing: Box::new(backing),
                },
            );
        } else if let Some(expr) = &decl.expr {
            let mut dims = BTreeMap::new();
            let mut backing = None;
            for (unit_name, exponent) in &expr.factors {
                let Some(unit_ty) = units.get(unit_name) else {
                    continue;
                };
                let Ty::Unit {
                    backing: unit_backing,
                    dims: unit_dims,
                } = unit_ty
                else {
                    continue;
                };
                if backing.is_none() {
                    backing = Some((**unit_backing).clone());
                }
                for (key, value) in unit_dims {
                    *dims.entry(key.clone()).or_insert(0) += value * exponent;
                }
                normalize_dims(&mut dims);
            }
            let backing = backing.unwrap_or(Ty::F64);
            if dims.is_empty() {
                units.insert(name, backing);
            } else {
                units.insert(
                    name,
                    Ty::Unit {
                        backing: Box::new(backing),
                        dims,
                    },
                );
            }
        } else {
            let backing = backing_ty(decl.backing.as_ref(), type_ids, enum_ids, meta, interner);
            units.insert(
                name.clone(),
                Ty::Unit {
                    backing: Box::new(backing),
                    dims: BTreeMap::from([(name, 1)]),
                },
            );
        }
    }
    units
}

fn backing_ty(
    summary: Option<&TypeRefSummary>,
    type_ids: &BTreeMap<SymId, TypeId>,
    enum_ids: &BTreeMap<SymId, EnumId>,
    meta: &BTreeMap<SymId, ConstVal>,
    interner: &Interner,
) -> Ty {
    let ctx = TypeResolveCtx {
        type_ids,
        enum_ids,
        meta,
        ..TypeResolveCtx::bare(interner)
    };
    let ty = ctx.resolve(summary);
    if matches!(ty, Ty::F32 | Ty::F64) {
        ty
    } else {
        Ty::Error
    }
}
