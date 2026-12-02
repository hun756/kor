//! KBC2 type encoding and decoding.

use crate::types::{KirType, KirTypeId, KirUnionVariant, StateKind};

use super::KbcError;
use super::codec::{Reader, read_idx, write_string, write_u8, write_u32, write_u64};

pub(super) fn write_type(output: &mut Vec<u8>, ty: &KirType) {
    match ty {
        KirType::Void => write_u8(output, 0),
        KirType::Bool => write_u8(output, 1),
        KirType::I8 => write_u8(output, 2),
        KirType::I16 => write_u8(output, 3),
        KirType::I32 => write_u8(output, 4),
        KirType::I64 => write_u8(output, 5),
        KirType::U8 => write_u8(output, 6),
        KirType::U16 => write_u8(output, 7),
        KirType::U32 => write_u8(output, 8),
        KirType::U64 => write_u8(output, 9),
        KirType::Isize => write_u8(output, 10),
        KirType::Usize => write_u8(output, 11),
        KirType::F32 => write_u8(output, 12),
        KirType::F64 => write_u8(output, 13),
        KirType::Ptr { pointee, mutable } => {
            write_u8(output, 14);
            write_u32(output, pointee.raw_u32());
            write_u8(output, u8::from(*mutable));
        }
        KirType::Linear(inner) => {
            write_u8(output, 15);
            write_u32(output, inner.raw_u32());
        }
        KirType::State(kind) => {
            write_u8(output, 16);
            match kind {
                StateKind::Mem => write_u8(output, 0),
                StateKind::Alloc => write_u8(output, 1),
                StateKind::Atomic => write_u8(output, 2),
                StateKind::Effect(id) => {
                    write_u8(output, 3);
                    write_u32(output, *id);
                }
            }
        }
        KirType::Result { ok, err } => {
            write_u8(output, 17);
            write_u32(output, ok.raw_u32());
            write_u32(output, err.raw_u32());
        }
        KirType::FnSig { params, results } => {
            write_u8(output, 18);
            write_u32(output, params.len() as u32);
            for param in params {
                write_u32(output, param.raw_u32());
            }
            write_u32(output, results.len() as u32);
            for result in results {
                write_u32(output, result.raw_u32());
            }
        }
        KirType::Struct {
            name,
            fields,
            size,
            align,
            offsets,
        } => {
            write_u8(output, 19);
            write_string(output, name);
            write_u32(output, fields.len() as u32);
            for field in fields {
                write_u32(output, field.raw_u32());
            }
            write_u32(output, *size);
            write_u32(output, *align);
            write_u32(output, offsets.len() as u32);
            for offset in offsets {
                write_u32(output, *offset);
            }
        }
        KirType::Option(inner) => {
            write_u8(output, 20);
            write_u32(output, inner.raw_u32());
        }
        KirType::Array {
            elem,
            len,
            stride,
            align,
        } => {
            write_u8(output, 21);
            write_u32(output, elem.raw_u32());
            write_u64(output, *len);
            write_u32(output, *stride);
            write_u32(output, *align);
        }
        KirType::Slice { elem, mutable } => {
            write_u8(output, 22);
            write_u32(output, elem.raw_u32());
            write_u8(output, u8::from(*mutable));
        }
        KirType::TaggedUnion {
            name,
            tag_ty,
            variants,
            size,
            align,
        } => {
            write_u8(output, 23);
            write_string(output, name);
            write_u32(output, tag_ty.raw_u32());
            write_u32(output, variants.len() as u32);
            for variant in variants {
                write_u32(output, variant.fields.len() as u32);
                for field in &variant.fields {
                    write_u32(output, field.raw_u32());
                }
                write_u32(output, variant.field_offsets.len() as u32);
                for offset in &variant.field_offsets {
                    write_u32(output, *offset);
                }
            }
            write_u32(output, *size);
            write_u32(output, *align);
        }
    }
}

pub(super) fn read_type(reader: &mut Reader<'_>) -> Result<KirType, KbcError> {
    Ok(match reader.u8()? {
        0 => KirType::Void,
        1 => KirType::Bool,
        2 => KirType::I8,
        3 => KirType::I16,
        4 => KirType::I32,
        5 => KirType::I64,
        6 => KirType::U8,
        7 => KirType::U16,
        8 => KirType::U32,
        9 => KirType::U64,
        10 => KirType::Isize,
        11 => KirType::Usize,
        12 => KirType::F32,
        13 => KirType::F64,
        14 => KirType::Ptr {
            pointee: read_idx(reader)?,
            mutable: reader.u8()? != 0,
        },
        15 => KirType::Linear(read_idx(reader)?),
        16 => KirType::State(match reader.u8()? {
            0 => StateKind::Mem,
            1 => StateKind::Alloc,
            2 => StateKind::Atomic,
            3 => StateKind::Effect(reader.u32()?),
            _ => return Err(KbcError::MalformedHeader("invalid state kind".into())),
        }),
        17 => KirType::Result {
            ok: read_idx(reader)?,
            err: read_idx(reader)?,
        },
        18 => {
            let params = read_type_ids(reader)?;
            let results = read_type_ids(reader)?;
            KirType::FnSig { params, results }
        }
        19 => {
            let name = reader.string()?;
            let fields = read_type_ids(reader)?;
            let size = reader.u32()?;
            let align = reader.u32()?;
            let count = reader.u32()? as usize;
            let mut offsets = Vec::with_capacity(count);
            for _ in 0..count {
                offsets.push(reader.u32()?);
            }
            KirType::Struct {
                name,
                fields,
                size,
                align,
                offsets,
            }
        }
        20 => KirType::Option(read_idx(reader)?),
        21 => KirType::Array {
            elem: read_idx(reader)?,
            len: reader.u64()?,
            stride: reader.u32()?,
            align: reader.u32()?,
        },
        22 => KirType::Slice {
            elem: read_idx(reader)?,
            mutable: reader.u8()? != 0,
        },
        23 => {
            let name = reader.string()?;
            let tag_ty = read_idx(reader)?;
            let count = reader.u32()? as usize;
            let mut variants = Vec::with_capacity(count);
            for _ in 0..count {
                let fields = read_type_ids(reader)?;
                let offset_count = reader.u32()? as usize;
                let mut field_offsets = Vec::with_capacity(offset_count);
                for _ in 0..offset_count {
                    field_offsets.push(reader.u32()?);
                }
                variants.push(KirUnionVariant {
                    fields,
                    field_offsets,
                });
            }
            let size = reader.u32()?;
            let align = reader.u32()?;
            KirType::TaggedUnion {
                name,
                tag_ty,
                variants,
                size,
                align,
            }
        }
        _ => return Err(KbcError::MalformedHeader("invalid type tag".into())),
    })
}

fn read_type_ids(reader: &mut Reader<'_>) -> Result<Vec<KirTypeId>, KbcError> {
    let count = reader.u32()? as usize;
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        values.push(read_idx(reader)?);
    }
    Ok(values)
}
