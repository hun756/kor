//! Semantic-to-KIR type mapping helpers.

use kor_base::{Arena, Interner};
use kor_kir::{KirBuilder, KirType, KirTypeId};
use kor_sema::layout::TypeInfo;
use kor_sema::{EnumInfo, Ty};

use super::{LowerError, Lowerer};

pub(super) fn erase_enum(ty: &Ty, enums: &Arena<EnumInfo>) -> Ty {
    if let Ty::Enum(id) = ty {
        enums
            .get(*id)
            .map(|info| info.backing.clone())
            .unwrap_or(Ty::U8)
    } else {
        ty.clone()
    }
}

pub(super) fn kir_type(lowerer: &mut Lowerer<'_>, ty: &Ty) -> Result<KirTypeId, LowerError> {
    if let Ty::Aggregate(id) = ty {
        let struct_ty = kir_struct_type(lowerer, *id)?;
        let ptr = KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        };
        return Ok(lowerer.builder.ty(ptr));
    }
    if let Ty::Option(inner) = ty {
        let inner = kir_value_type_of(
            &mut lowerer.builder,
            inner,
            &lowerer.typed.types,
            lowerer.interner,
        );
        return Ok(lowerer.builder.ty(KirType::Option(inner)));
    }
    if let Ty::Enum(id) = ty {
        let backing = lowerer
            .typed
            .enums
            .get(*id)
            .map(|info| info.backing.clone())
            .unwrap_or(Ty::U8);
        return Ok(kir_scalar_type_of(&mut lowerer.builder, &backing));
    }
    if let Ty::Ptr { inner, mutable } = ty {
        let pointee = kir_value_type_of(
            &mut lowerer.builder,
            inner,
            &lowerer.typed.types,
            lowerer.interner,
        );
        return Ok(lowerer.builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        }));
    }
    if matches!(
        ty,
        Ty::Array { .. } | Ty::Slice { .. } | Ty::Unit { .. } | Ty::AffineUnit { .. }
    ) {
        return Ok(kir_value_type_of(
            &mut lowerer.builder,
            ty,
            &lowerer.typed.types,
            lowerer.interner,
        ));
    }
    Ok(kir_scalar_type_of(&mut lowerer.builder, ty))
}

pub(super) fn type_info<'a>(lowerer: &'a Lowerer<'_>, ty: &Ty) -> Option<&'a TypeInfo> {
    if let Ty::Aggregate(id) = ty {
        lowerer.typed.types.get(*id)
    } else {
        None
    }
}

pub(super) fn kir_struct_type(
    lowerer: &mut Lowerer<'_>,
    id: kor_sema::layout::TypeId,
) -> Result<KirTypeId, LowerError> {
    Ok(kir_struct_type_of(
        &mut lowerer.builder,
        id,
        &lowerer.typed.types,
        lowerer.interner,
    ))
}

pub(super) fn kir_field_type(lowerer: &mut Lowerer<'_>, ty: &Ty) -> Result<KirTypeId, LowerError> {
    Ok(kir_field_type_of(
        &mut lowerer.builder,
        ty,
        &lowerer.typed.types,
        lowerer.interner,
    ))
}

pub(super) fn resolve(lowerer: &Lowerer<'_>, symbol: kor_base::SymId) -> String {
    lowerer.interner.resolve(symbol, str::to_string)
}

pub(super) fn ty_from_summary(summary: &kor_hir::TypeRefSummary) -> Ty {
    let base = ty_from_name(&summary.name);
    let mut ty = if let Some(len) = summary.array_len {
        Ty::Array {
            elem: Box::new(base),
            len,
        }
    } else if let Some(mutable) = summary.slice {
        Ty::Slice {
            elem: Box::new(base),
            mutable,
        }
    } else {
        base
    };
    if summary.pointer {
        ty = Ty::Ptr {
            inner: Box::new(ty),
            mutable: true,
        };
    }
    if summary.optional {
        ty = Ty::Option(Box::new(ty));
    }
    ty
}

pub(super) fn binding_ty_from_summary(
    summary: &kor_hir::TypeRefSummary,
    units: &std::collections::BTreeMap<String, Ty>,
) -> Ty {
    if summary.array_len.is_none()
        && summary.slice.is_none()
        && !summary.pointer
        && !summary.optional
        && let Some(unit) = units.get(summary.name.trim())
    {
        return unit.clone();
    }
    ty_from_summary(summary)
}

fn ty_from_name(name: &str) -> Ty {
    match name.trim() {
        "void" => Ty::Void,
        "bool" => Ty::Bool,
        "i8" => Ty::I8,
        "i16" => Ty::I16,
        "i32" => Ty::I32,
        "i64" => Ty::I64,
        "u8" => Ty::U8,
        "u16" => Ty::U16,
        "u32" => Ty::U32,
        "u64" => Ty::U64,
        "isize" => Ty::Isize,
        "usize" => Ty::Usize,
        "f32" => Ty::F32,
        "f64" => Ty::F64,
        _ => Ty::Error,
    }
}

pub(super) fn kir_scalar_type_of(builder: &mut KirBuilder, ty: &Ty) -> KirTypeId {
    let ty = match ty {
        Ty::Void => KirType::Void,
        Ty::Bool => KirType::Bool,
        Ty::I8 => KirType::I8,
        Ty::I16 => KirType::I16,
        Ty::I32 => KirType::I32,
        Ty::I64 => KirType::I64,
        Ty::U8 => KirType::U8,
        Ty::U16 => KirType::U16,
        Ty::U32 => KirType::U32,
        Ty::U64 => KirType::U64,
        Ty::Isize => KirType::Isize,
        Ty::Usize => KirType::Usize,
        Ty::F32 => KirType::F32,
        Ty::F64 => KirType::F64,
        Ty::Ptr { .. } | Ty::Aggregate(_) | Ty::Enum(_) | Ty::Error => KirType::I32,
        Ty::GenericApp { .. } | Ty::TypeParam { .. } => KirType::I32,
        Ty::Array { .. } | Ty::Slice { .. } => KirType::I32,
        Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } => {
            return kir_scalar_type_of(builder, backing);
        }
        Ty::Option(inner) => KirType::Option(kir_scalar_type_of(builder, inner)),
        Ty::Never => KirType::Void,
    };
    builder.ty(ty)
}

pub(super) fn kir_value_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    if let Ty::Aggregate(id) = ty {
        let struct_ty = kir_struct_type_of(builder, *id, types, interner);
        return builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable: true,
        });
    }
    if let Ty::Option(inner) = ty {
        let inner = kir_value_type_of(builder, inner, types, interner);
        return builder.ty(KirType::Option(inner));
    }
    if let Ty::Ptr { inner, mutable } = ty {
        let pointee = kir_value_type_of(builder, inner, types, interner);
        return builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        });
    }
    if let Ty::Array { elem, len } = ty {
        let elem_ty = kir_value_type_of(builder, elem, types, interner);
        let (stride, align) = elem_size_align(elem);
        return builder.ty(KirType::Array {
            elem: elem_ty,
            len: *len,
            stride,
            align,
        });
    }
    if let Ty::Slice { elem, mutable } = ty {
        let elem_ty = kir_value_type_of(builder, elem, types, interner);
        return builder.ty(KirType::Slice {
            elem: elem_ty,
            mutable: *mutable,
        });
    }
    if let Ty::Unit { backing, .. } | Ty::AffineUnit { backing, .. } = ty {
        return kir_value_type_of(builder, backing, types, interner);
    }
    kir_scalar_type_of(builder, ty)
}

fn elem_size_align(ty: &Ty) -> (u32, u32) {
    match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => (1, 1),
        Ty::I16 | Ty::U16 => (2, 2),
        Ty::I32 | Ty::U32 | Ty::F32 => (4, 4),
        Ty::Option(inner) => {
            let (size, align) = elem_size_align(inner);
            (size.saturating_add(1), align)
        }
        _ => (8, 8),
    }
}

pub(super) fn kir_param_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    mode: kor_hir::ParamMode,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    if let Ty::Aggregate(id) = ty {
        let struct_ty = kir_struct_type_of(builder, *id, types, interner);
        let mutable = matches!(mode, kor_hir::ParamMode::Inout | kor_hir::ParamMode::Out);
        return builder.ty(KirType::Ptr {
            pointee: struct_ty,
            mutable,
        });
    }
    let value = kir_value_type_of(builder, ty, types, interner);
    if matches!(mode, kor_hir::ParamMode::Inout | kor_hir::ParamMode::Out)
        && !matches!(ty, Ty::Ptr { .. } | Ty::Slice { .. })
    {
        builder.ty(KirType::Ptr {
            pointee: value,
            mutable: true,
        })
    } else {
        value
    }
}

fn kir_field_type_of(
    builder: &mut KirBuilder,
    ty: &Ty,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    if let Ty::Aggregate(id) = ty {
        kir_struct_type_of(builder, *id, types, interner)
    } else if let Ty::Ptr { inner, mutable } = ty {
        let pointee = kir_value_type_of(builder, inner, types, interner);
        builder.ty(KirType::Ptr {
            pointee,
            mutable: *mutable,
        })
    } else {
        kir_scalar_type_of(builder, ty)
    }
}

pub(super) fn kir_struct_type_of(
    builder: &mut KirBuilder,
    id: kor_sema::layout::TypeId,
    types: &Arena<TypeInfo>,
    interner: &Interner,
) -> KirTypeId {
    let Some(info) = types.get(id) else {
        return builder.ty_i32();
    };
    let fields = info
        .fields
        .iter()
        .map(|(_, ty)| kir_field_type_of(builder, ty, types, interner))
        .collect::<Vec<_>>();
    let name = interner.resolve(info.name, str::to_string);
    builder.ty(KirType::Struct {
        name,
        fields,
        size: info.layout.size,
        align: info.layout.align,
        offsets: info.layout.field_offsets.clone(),
    })
}

pub(super) fn build_error(error: kor_kir::BuildError) -> LowerError {
    LowerError {
        message: format!("KIR builder error: {error:?}"),
    }
}
