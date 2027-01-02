//! Symbolic, niche-aware type system and partial-order alias lattice for `KIR-High`.
//!
//! See `docs/contracts/kir.md` (`KIR-TYPE-002`, `KIR-MEM-003`).

use kor_base::Idx;

pub type HighTypeId = Idx<HighType>;

/// Calling convention for `KIR-High` functions and function pointers.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum HighCallingConv {
    Kor,
    Tail,
    C,
    Kernel,
}

/// Ownership affinity of a `class` type.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AffKind {
    Affine,
    Linear,
    Pinned,
    LinearPinned,
}

/// Pointer mutability.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum PtrMut {
    Rw,
    Ro,
}

/// Pointer multiplicity (`*` vs `[*]`).
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum PtrMult {
    Single,
    Multi,
}

/// Pointer address space.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AddrSpace {
    Generic,
    Global,
    Shared,
    Constant,
    Private,
    Mmio,
}

/// Pointer nullability.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Nullability {
    NonNull,
    Nullable,
}

/// SIMD lane specification (`Fixed(W)` or register-kind `Scalable`).
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum SimdLanes {
    Fixed(u16),
    Scalable,
}

/// Hardware memory ordering for atomic operations.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AtomicOrder {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// GPU uniformity tag for `@loop` and `@convergent`.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum LoopUniformity {
    Varying,
    Warp,
    Group,
    Grid,
}

/// Optional structured loop metadata attached to a `KIR-High` loop header block
/// (`@verify`, `@diff`, `@kernel`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LoopHint {
    pub structured: bool,
    pub uniformity: LoopUniformity,
    pub invariant_sym: Option<String>,
    pub decreases_sym: Option<String>,
}

/// Symbolic `KIR-High` type (layout-abstract; concrete `size`/`align`/`byte_offset`
/// and niche encodings are resolved in `KIR-Low-Base`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HighType {
    Void,
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    Isize,
    U8,
    U16,
    U32,
    U64,
    U128,
    Usize,
    F16,
    Bf16,
    F32,
    F64,
    Unit {
        base: HighTypeId,
        dim_tag: u32,
    },
    Ptr {
        pointee: HighTypeId,
        mutability: PtrMut,
        multiplicity: PtrMult,
        space: AddrSpace,
        align: u32,
        nullability: Nullability,
    },
    Slice {
        elem: HighTypeId,
        mutability: PtrMut,
    },
    Array {
        elem: HighTypeId,
        len: u64,
    },
    Struct {
        name: String,
        fields: Vec<HighTypeId>,
        is_pod: bool,
    },
    Class {
        name: String,
        fields: Vec<HighTypeId>,
        aff: AffKind,
    },
    Enum {
        name: String,
        variants: Vec<Vec<HighTypeId>>,
    },
    Option(HighTypeId),
    Result {
        ok: HighTypeId,
        err: HighTypeId,
    },
    Tuple(Vec<HighTypeId>),
    /// Uninitialized destination slot (linear `q = 1`).
    Slot(HighTypeId),
    /// Proof token that a `Slot(T)` has been initialized (linear `q = 1`).
    InitTok(HighTypeId),
    /// 2-phase `hold` / `yield inout` coroutine frame carrying active `forbids_mask`
    /// (linear `q = 1`).
    YieldFrame {
        frame_id: u32,
        forbids_mask: u64,
    },
    DynBox {
        interface_id: u32,
        method_mask: u64,
    },
    ThinPtr {
        class_id: u32,
    },
    FnPtr {
        params: Vec<HighTypeId>,
        results: Vec<HighTypeId>,
        cc: HighCallingConv,
    },
    /// Constant-time protected scalar/aggregate (forbidden in branches, switches, indices).
    Secret(HighTypeId),
    Simd {
        elem: HighTypeId,
        lanes: SimdLanes,
    },
    MmaTile {
        a: HighTypeId,
        b: HighTypeId,
        acc: HighTypeId,
        m: u16,
        n: u16,
        k: u16,
    },
    /// Active lock witness (linear `q = 1`).
    LockTok,
    /// GPU async DMA witness (linear `q = 1`).
    CopyTok(u32),
    /// GPU mbarrier phase witness (linear `q = 1`).
    PhaseTok,
}

impl HighType {
    /// Returns `true` iff values of this type are `q = 1` linear resources.
    ///
    /// Notice: memory/alloc/atomic/effect state tokens are intentionally absent
    /// from `KIR-High`; only genuine linear resources are tracked here.
    pub fn is_linear(&self) -> bool {
        matches!(
            self,
            Self::Class {
                aff: AffKind::Linear | AffKind::LinearPinned,
                ..
            } | Self::Slot(_)
                | Self::InitTok(_)
                | Self::YieldFrame { .. }
                | Self::LockTok
                | Self::CopyTok(_)
                | Self::PhaseTok
        )
    }

    /// Returns `true` iff this type is wrapped in `Secret<T>`.
    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Secret(_))
    }

    /// Returns the active `forbids_mask` carried by a `YieldFrame`, if any.
    pub fn yield_forbids_mask(&self) -> Option<u64> {
        match self {
            Self::YieldFrame { forbids_mask, .. } => Some(*forbids_mask),
            _ => None,
        }
    }
}

/// Partial-order alias domain lattice (`KIR-MEM-003`).
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum AliasDomain {
    Pure,
    LocalSlot(u32),
    DisjointField { type_id: u32, field_mask: u64 },
    SliceDisjoint(u16),
    Global,
    Shared,
    Constant,
    HeapUnknown,
    MmioVolatile,
    RawUnknown,
}

impl AliasDomain {
    /// Conservative alias query over the `AliasDomain` lattice.
    /// Returns `false` only when two accesses are provably disjoint (`NoAlias`).
    pub fn may_alias(self, other: Self) -> bool {
        use AliasDomain::*;
        match (self, other) {
            (Pure, _) | (_, Pure) => false,
            (Constant, Constant) => false,
            (LocalSlot(a), LocalSlot(b)) => a == b,
            // Non-escaped local slots never alias any other domain (including RawUnknown).
            (LocalSlot(_), _) | (_, LocalSlot(_)) => false,
            // RawUnknown is lattice Top for all escaped/raw memory.
            (RawUnknown, _) | (_, RawUnknown) => true,
            // MMIO volatile accesses never alias normal RAM, but always conflict with each other.
            (MmioVolatile, MmioVolatile) => true,
            (MmioVolatile, _) | (_, MmioVolatile) => false,
            (
                DisjointField {
                    type_id: t1,
                    field_mask: m1,
                },
                DisjointField {
                    type_id: t2,
                    field_mask: m2,
                },
            ) => t1 != t2 || (m1 & m2) != 0,
            (SliceDisjoint(a), SliceDisjoint(b)) => a == b,
            (Shared, Global) | (Global, Shared) => false,
            (Shared, HeapUnknown) | (HeapUnknown, Shared) => false,
            (Constant, _) | (_, Constant) => false,
            _ => true,
        }
    }
}

/// Memory effect classification for partial-order MemorySSA.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum MemEffect {
    Pure,
    ReadOnly,
    WriteOnly,
    ReadWrite,
    Atomic(AtomicOrder),
    Volatile,
}

impl MemEffect {
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Pure | Self::ReadOnly)
    }

    pub fn is_ordered_barrier(self) -> bool {
        matches!(self, Self::Atomic(_) | Self::Volatile)
    }
}
