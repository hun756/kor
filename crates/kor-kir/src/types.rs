//! KOR-0 type system for the universal RVSDG representation.

use kor_base::Idx;

pub type KirTypeId = Idx<KirType>;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum StateKind {
    Mem,
    Alloc,
    Atomic,
    Effect(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KirUnionVariant {
    pub fields: Vec<KirTypeId>,
    pub field_offsets: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KirType {
    Void,
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    /// 128-bit signed scalar (KBC tag 25, size 16, align 16).
    I128,
    /// 128-bit unsigned scalar (KBC tag 26, size 16, align 16).
    U128,
    Isize,
    Usize,
    F32,
    F64,
    Ptr {
        pointee: KirTypeId,
        mutable: bool,
    },
    Option(KirTypeId),
    Array {
        elem: KirTypeId,
        len: u64,
        stride: u32,
        align: u32,
    },
    Slice {
        elem: KirTypeId,
        mutable: bool,
    },
    Struct {
        name: String,
        fields: Vec<KirTypeId>,
        size: u32,
        align: u32,
        offsets: Vec<u32>,
    },
    TaggedUnion {
        name: String,
        tag_ty: KirTypeId,
        variants: Vec<KirUnionVariant>,
        size: u32,
        align: u32,
    },
    Linear(KirTypeId),
    State(StateKind),
    Result {
        ok: KirTypeId,
        err: KirTypeId,
    },
    FnSig {
        params: Vec<KirTypeId>,
        results: Vec<KirTypeId>,
    },
    /// Fixed-width 128-bit SIMD vector (Sprint 34, tag 24). Valid
    /// KOR-1 combinations are exactly the 16-byte pairings enforced
    /// by the verifier: (I8|U8, 16), (I16|U16, 8), (I32|U32|F32, 4),
    /// (I64|U64|F64, 2).
    Simd {
        elem: KirTypeId,
        lanes: u8,
    },
    /// `InteriorMut` pointer capability (KBC tag 27). Wraps exactly one
    /// read-only pointer type, `InteriorMut<ptr.ro<T>>`, and is the only
    /// sanctioned source for projecting `ptr.ro<T>` to `ptr<T>`: the
    /// projection must keep the pointee identical and `PtrCast` can never
    /// manufacture the capability. It is a runtime pointer with the wrapped
    /// type's representation, produced by the frontend for `@interior_mut`
    /// owners (an ownership fact L3 cannot verify).
    InteriorMut(KirTypeId),
}

impl KirType {
    pub fn is_linear(&self) -> bool {
        matches!(self, Self::Linear(_) | Self::State(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linearity_is_exactly_linear_and_state() {
        let mut types = kor_base::Arena::new();
        let i32_ty = types.alloc(KirType::I32);
        assert!(!types[i32_ty].is_linear());
        assert!(KirType::Linear(i32_ty).is_linear());
        assert!(KirType::State(StateKind::Mem).is_linear());
    }
}
