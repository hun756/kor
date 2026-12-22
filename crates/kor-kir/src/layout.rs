//! Byte size and alignment of KIR types. The numbering of an aggregate's
//! fields and variants is the producer's business (its own layout table fills
//! `Struct::offsets`), so this walk only needs to agree with it on the scalar,
//! pointer, option, result, array and slice rules - and it reads `size`/`align`
//! straight from the aggregate records for the rest.

use crate::ir::Omega;
use crate::types::{KirType, KirTypeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KirLayout {
    pub size: u32,
    pub align: u32,
}

impl KirLayout {
    pub const ZERO: Self = Self { size: 0, align: 1 };

    pub fn is_zero_sized(&self) -> bool {
        self.size == 0 && self.align == 1
    }
}

const DEPTH_LIMIT: u32 = 32;

pub fn layout_of(omega: &Omega, ty: KirTypeId) -> KirLayout {
    layout_at(omega, ty, 0)
}

fn layout_at(omega: &Omega, ty: KirTypeId, depth: u32) -> KirLayout {
    if depth > DEPTH_LIMIT {
        return KirLayout::ZERO;
    }
    let Some(t) = omega.types.get(ty) else {
        return KirLayout::ZERO;
    };
    match t {
        KirType::Void | KirType::State(_) | KirType::FnSig { .. } => KirLayout::ZERO,
        KirType::Bool | KirType::I8 | KirType::U8 => KirLayout { size: 1, align: 1 },
        KirType::I16 | KirType::U16 => KirLayout { size: 2, align: 2 },
        KirType::I32 | KirType::U32 | KirType::F32 => KirLayout { size: 4, align: 4 },
        KirType::I64 | KirType::U64 | KirType::Isize | KirType::Usize | KirType::F64 => {
            KirLayout { size: 8, align: 8 }
        }
        KirType::Simd { .. } | KirType::I128 | KirType::U128 => KirLayout {
            size: 16,
            align: 16,
        },
        KirType::Ptr { .. } => KirLayout { size: 8, align: 8 },
        KirType::Slice { .. } => KirLayout { size: 16, align: 8 },
        KirType::Array {
            elem, len, stride, ..
        } => {
            let elem_layout = layout_at(omega, *elem, depth + 1);
            let count = u32::try_from(*len).unwrap_or(u32::MAX);
            KirLayout {
                size: stride.saturating_mul(count),
                align: elem_layout.align.max(1),
            }
        }
        KirType::Struct { size, align, .. } | KirType::TaggedUnion { size, align, .. } => {
            KirLayout {
                size: *size,
                align: (*align).max(1),
            }
        }
        KirType::Linear(inner) | KirType::InteriorMut(inner) => layout_at(omega, *inner, depth + 1),
        KirType::Option(inner) => {
            let inner_layout = layout_at(omega, *inner, depth + 1);
            let align = inner_layout.align.max(1);
            let payload = align_up(1, align);
            KirLayout {
                size: align_up(payload.saturating_add(inner_layout.size), align),
                align,
            }
        }
        KirType::Result { ok, err } => {
            let ok_layout = layout_at(omega, *ok, depth + 1);
            let err_layout = layout_at(omega, *err, depth + 1);
            let mut offset: u32 = 1;
            let mut max_align: u32 = 1;
            if !ok_layout.is_zero_sized() {
                offset = align_up(offset, ok_layout.align);
                offset = offset.saturating_add(ok_layout.size);
                max_align = max_align.max(ok_layout.align);
            }
            offset = align_up(offset, err_layout.align);
            offset = offset.saturating_add(err_layout.size);
            max_align = max_align.max(err_layout.align);
            KirLayout {
                size: align_up(offset, max_align),
                align: max_align,
            }
        }
    }
}

fn align_up(value: u32, align: u32) -> u32 {
    let align = align.max(1);
    value
        .saturating_add(align - 1)
        .wrapping_div(align)
        .saturating_mul(align)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_and_pointers() {
        let mut omega = Omega::new("layout");
        let i32_ty = omega.types.alloc(KirType::I32);
        let ptr = omega.types.alloc(KirType::Ptr {
            pointee: i32_ty,
            mutable: true,
        });
        assert_eq!(layout_of(&omega, i32_ty), KirLayout { size: 4, align: 4 });
        assert_eq!(layout_of(&omega, ptr), KirLayout { size: 8, align: 8 });
    }

    #[test]
    fn option_packs_tag_then_payload() {
        let mut omega = Omega::new("layout");
        let i32_ty = omega.types.alloc(KirType::I32);
        let opt = omega.types.alloc(KirType::Option(i32_ty));
        assert_eq!(layout_of(&omega, opt), KirLayout { size: 8, align: 4 });
    }

    #[test]
    fn struct_uses_its_recorded_size() {
        let mut omega = Omega::new("layout");
        let i32_ty = omega.types.alloc(KirType::I32);
        let st = omega.types.alloc(KirType::Struct {
            name: "S".into(),
            fields: vec![i32_ty, i32_ty],
            size: 8,
            align: 4,
            offsets: vec![0, 4],
        });
        assert_eq!(layout_of(&omega, st), KirLayout { size: 8, align: 4 });
    }

    #[test]
    fn array_uses_stride_times_len() {
        let mut omega = Omega::new("layout");
        let i32_ty = omega.types.alloc(KirType::I32);
        let arr = omega.types.alloc(KirType::Array {
            elem: i32_ty,
            len: 4,
            stride: 4,
            align: 4,
        });
        assert_eq!(layout_of(&omega, arr), KirLayout { size: 16, align: 4 });
    }
}
