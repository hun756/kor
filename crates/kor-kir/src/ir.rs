//! Structural RVSDG graph model. No basic blocks, phi nodes, or gotos exist.

use kor_base::{Arena, Idx};

use crate::types::{KirType, KirTypeId};

pub type KirValId = Idx<KirValue>;
pub type KirNodeId = Idx<KirNode>;
pub type KirRegionId = Idx<KirRegion>;
pub type KirLambdaId = Idx<KirLambda>;
pub type KirExternId = Idx<KirExternFunc>;
pub type KirDeltaId = Idx<KirDelta>;

pub const PROFILE_NATIVE: u32 = 1 << 0;
pub const PROFILE_GPU: u32 = 1 << 1;
pub const PROFILE_WASM: u32 = 1 << 2;
pub const PROFILE_FREESTANDING: u32 = 1 << 3;

pub const DIALECT_CORE: u32 = 1 << 0;
pub const DIALECT_MEM: u32 = 1 << 1;
pub const DIALECT_SYNC: u32 = 1 << 2;
pub const DIALECT_GPU: u32 = 1 << 3;
pub const DIALECT_SIMD: u32 = 1 << 4;
pub const DIALECT_AD: u32 = 1 << 5;
pub const DIALECT_MANAGED: u32 = 1 << 6;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum CallingConv {
    Kor,
    C,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirValue {
    pub ty: KirTypeId,
    pub producer: Option<KirNodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirNode {
    pub op: KirOp,
    pub results: Vec<KirValId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirRegion {
    pub params: Vec<KirValId>,
    pub nodes: Vec<KirNodeId>,
    pub results: Vec<KirValId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirLambda {
    pub name: String,
    pub sig: KirTypeId,
    pub calling_conv: CallingConv,
    pub root_region: KirRegionId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirDelta {
    pub name: String,
    pub bytes: Vec<u8>,
    /// Required alignment of the data object in bytes (1 = default).
    pub align: u32,
    /// Writable data object (`.data`/`.bss` static storage) instead of
    /// read-only rodata. `GlobalDataAddr` must then yield a mutable
    /// `ptr<u8>` and backends declare the object writable.
    pub writable: bool,
    /// `(byte_offset, lambda)` relocations: a function address is written at
    /// `byte_offset` — the vtable shape consumed by `GlobalDataAddr` readers.
    pub relocs: Vec<(u32, KirLambdaId)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KirExternFunc {
    pub name: String,
    pub sig: KirTypeId,
    pub calling_conv: CallingConv,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KirOp {
    ConstInt {
        ty: KirTypeId,
        value: i128,
    },
    ConstBool(bool),
    ConstFloat {
        ty: KirTypeId,
        bits: u64,
    },
    AddExact(KirValId, KirValId),
    SubExact(KirValId, KirValId),
    MulExact(KirValId, KirValId),
    DivExact(KirValId, KirValId),
    RemExact(KirValId, KirValId),
    AddWrap(KirValId, KirValId),
    SubWrap(KirValId, KirValId),
    MulWrap(KirValId, KirValId),
    AddSat(KirValId, KirValId),
    SubSat(KirValId, KirValId),
    MulSat(KirValId, KirValId),
    BitAnd(KirValId, KirValId),
    BitOr(KirValId, KirValId),
    BitXor(KirValId, KirValId),
    BitNot(KirValId),
    ShlExact(KirValId, KirValId),
    ShrExact(KirValId, KirValId),
    CmpEq(KirValId, KirValId),
    CmpNe(KirValId, KirValId),
    CmpSlt(KirValId, KirValId),
    CmpSle(KirValId, KirValId),
    CmpSgt(KirValId, KirValId),
    CmpSge(KirValId, KirValId),
    Gamma {
        cond: KirValId,
        inputs: Vec<KirValId>,
        branches: Vec<KirRegionId>,
    },
    Theta {
        init_args: Vec<KirValId>,
        body: KirRegionId,
        continue_cond_idx: usize,
    },
    Call {
        callee: KirLambdaId,
        args: Vec<KirValId>,
    },
    StackSlot {
        elem_ty: KirTypeId,
    },
    FieldPtr {
        base_ptr: KirValId,
        field_index: u32,
        byte_offset: u32,
    },
    TagPtr {
        base_ptr: KirValId,
    },
    VariantFieldPtr {
        base_ptr: KirValId,
        variant_index: u32,
        field_index: u32,
        byte_offset: u32,
    },
    ExternCall {
        callee: KirExternId,
        args: Vec<KirValId>,
    },
    GlobalDataAddr {
        delta: KirDeltaId,
    },
    PtrNull {
        ptr_ty: KirTypeId,
    },
    PtrIsNull(KirValId),
    PtrCast {
        ptr: KirValId,
        dst_ptr_ty: KirTypeId,
    },
    IntCast {
        val: KirValId,
        dst_ty: KirTypeId,
    },
    MemLoad {
        mem: KirValId,
        ptr: KirValId,
    },
    MemStore {
        mem: KirValId,
        ptr: KirValId,
        value: KirValId,
    },
    /// Like `MemLoad`, but the pointer may be under-aligned (packed fields):
    /// lowered without an alignment assumption.
    MemLoadUnaligned {
        mem: KirValId,
        ptr: KirValId,
    },
    /// Like `MemStore`, but the pointer may be under-aligned.
    MemStoreUnaligned {
        mem: KirValId,
        ptr: KirValId,
        value: KirValId,
    },
    /// Address of a static lambda as a pointer value.
    FuncAddr {
        callee: KirLambdaId,
    },
    /// Call through a function pointer under an explicit signature type.
    /// `args` follows the direct-`Call` convention (signature params,
    /// state token included where the signature declares it).
    CallIndirect {
        sig: KirTypeId,
        fn_ptr: KirValId,
        args: Vec<KirValId>,
    },
    /// Guaranteed tail call: the callee's results are the enclosing lambda's
    /// results. The node declares the callee's full result row (dead at
    /// runtime — the call never returns) so the linear state chain stays
    /// single-use through the enclosing region's yield. Both sides must use
    /// the tail calling convention (enforced again by the Cranelift
    /// verifier).
    TailCall {
        callee: KirLambdaId,
        args: Vec<KirValId>,
    },
    /// Hardware atomic load (Sprint 33, tags 81..85, `DIALECT_SYNC`).
    /// `state` threads the memory-state chain in and out; results are
    /// `[loaded value, next state]`. `ordering`: 0 Relaxed, 1 Acquire,
    /// 2 Release, 3 AcqRel, 4 SeqCst (Release/AcqRel rejected on load).
    AtomicLoad {
        state: KirValId,
        ptr: KirValId,
        ordering: u8,
    },
    /// Hardware atomic store; Acquire/AcqRel rejected. Results: `[next state]`.
    AtomicStore {
        state: KirValId,
        ptr: KirValId,
        value: KirValId,
        ordering: u8,
    },
    /// Atomic read-modify-write; results `[old value, next state]`.
    /// `op`: 0 Add, 1 Sub, 2 And, 3 Or, 4 Xor, 5 Xchg, 6 Nand, 7 Min,
    /// 8 Max. Min/Max are signed or unsigned according to the pointee
    /// type; every other op is bit-width only.
    AtomicRmw {
        state: KirValId,
        ptr: KirValId,
        value: KirValId,
        op: u8,
        ordering: u8,
    },
    /// Atomic compare-exchange; results `[old value, next state]`.
    AtomicCas {
        state: KirValId,
        ptr: KirValId,
        expected: KirValId,
        desired: KirValId,
        ordering: u8,
    },
    /// Hardware fence; results `[next state]`.
    AtomicFence {
        state: KirValId,
        ordering: u8,
    },
    /// Weak atomic compare-exchange (WP10, tag 99). Identical operand,
    /// result and ordering contract to `AtomicCas`; the weak form is
    /// allowed to fail spuriously, so callers must retry in a loop.
    /// Results `[old value, next state]`.
    AtomicCasWeak {
        state: KirValId,
        ptr: KirValId,
        expected: KirValId,
        desired: KirValId,
        ordering: u8,
    },
    /// Spin-loop hint (WP10, tag 100). No value operands; results
    /// `[next state]`. Purely advisory throughput/power aid — it is never
    /// a memory-ordering operation and does not relax the state chain.
    CpuPause {
        state: KirValId,
    },
    /// Yield the calling thread's remaining slice (WP10, tag 101). No
    /// value operands; results `[next state]`.
    ThreadYield {
        state: KirValId,
    },
    /// Compiler reordering barrier only (WP10, tag 102). Results
    /// `[next state]`. The state chain already forbids the backend from
    /// moving memory operations across it, so no hardware fence is emitted.
    AtomicCompilerFence {
        state: KirValId,
    },
    /// 128-bit SIMD ops (Sprint 34, tags 86..98, `DIALECT_SIMD`).
    /// `simd_ty` results/operands are `KirType::Simd` values (16 bytes,
    /// align 16); all vector ops produce exactly one vector result
    /// except where noted. Operand immediates mirror the wire layout
    /// shared with kor1 (`v1..v4` + `imm1`/`imm2` in KirNodeRec terms).
    SimdSplat {
        simd_ty: KirTypeId,
        val: KirValId,
    },
    SimdLoad {
        state: KirValId,
        ptr: KirValId,
        simd_ty: KirTypeId,
        aligned: bool,
    },
    SimdStore {
        state: KirValId,
        ptr: KirValId,
        vec: KirValId,
        aligned: bool,
    },
    /// `op`: 0 Neg, 1 Abs, 2 Sqrt, 3 BitNot.
    SimdUnary {
        vec: KirValId,
        op: u8,
    },
    /// `op`: 0 Add, 1 Sub, 2 Mul, 3 Div, 4 Min, 5 Max, 6 BitAnd,
    /// 7 BitOr, 8 BitXor, 9 Shl, 10 ShrU.
    SimdBinary {
        lhs: KirValId,
        rhs: KirValId,
        op: u8,
    },
    /// `a * b + c` on float vectors. Results `[vec]`.
    SimdFma {
        a: KirValId,
        b: KirValId,
        c: KirValId,
    },
    /// `op`: 0 Eq, 1 Ne, 2 Lt, 3 Le, 4 Gt, 5 Ge. Result is the
    /// unsigned-integer mask vector of the same lane width.
    SimdCmp {
        lhs: KirValId,
        rhs: KirValId,
        op: u8,
    },
    SimdSelect {
        mask: KirValId,
        on_true: KirValId,
        on_false: KirValId,
    },
    SimdExtract {
        vec: KirValId,
        lane: u8,
    },
    SimdReplace {
        vec: KirValId,
        val: KirValId,
        lane: u8,
    },
    /// Byte-lane shuffle over two vectors; `mask_lo`/`mask_hi` carry
    /// lane indices 0..31 for byte positions 0..8 and 8..16.
    SimdShuffle {
        lhs: KirValId,
        rhs: KirValId,
        mask_lo: u64,
        mask_hi: u64,
    },
    /// High bits of each lane packed into a `u32` scalar.
    SimdBitmask {
        vec: KirValId,
    },
    /// `op`: 0 Sum, 1 Min, 2 Max. Result is the scalar element type.
    SimdReduce {
        vec: KirValId,
        op: u8,
    },
    // Copies the pointee of `src` into `dst`. `dst` must be an exclusive
    // pointer; `src` may be read-only. Yields the next memory state.
    MemCopy {
        mem: KirValId,
        dst: KirValId,
        src: KirValId,
    },
    Consume(KirValId),
    OpaqueBarrier(KirValId),
    ResultOk {
        ok_val: Option<KirValId>,
        result_ty: KirTypeId,
    },
    ResultErr {
        err_val: KirValId,
        result_ty: KirTypeId,
    },
    ResultIsOk(KirValId),
    ResultUnwrapOk(KirValId),
    ResultUnwrapErr(KirValId),
    OptionSome {
        val: KirValId,
        opt_ty: KirTypeId,
    },
    OptionNone {
        opt_ty: KirTypeId,
    },
    OptionIsSome(KirValId),
    OptionUnwrap(KirValId),
    AddChecked(KirValId, KirValId),
    SubChecked(KirValId, KirValId),
    MulChecked(KirValId, KirValId),
    DivChecked(KirValId, KirValId),
    ElemPtr {
        base_ptr: KirValId,
        index: KirValId,
        elem_stride: u32,
    },
    BoundsCheck {
        index: KirValId,
        len: KirValId,
    },
    SliceBoundsCheck {
        start: KirValId,
        end: KirValId,
        len: KirValId,
        inclusive: bool,
        state: KirValId,
    },
    SliceMake {
        ptr: KirValId,
        len: KirValId,
        slice_ty: KirTypeId,
    },
    SlicePtr(KirValId),
    SliceLen(KirValId),
    FAdd(KirValId, KirValId),
    FSub(KirValId, KirValId),
    FMul(KirValId, KirValId),
    FDiv(KirValId, KirValId),
    FNeg(KirValId),
    FCmpEq(KirValId, KirValId),
    FCmpNe(KirValId, KirValId),
    FCmpLt(KirValId, KirValId),
    FCmpLe(KirValId, KirValId),
    FCmpGt(KirValId, KirValId),
    FCmpGe(KirValId, KirValId),
    FloatToI32Sat(KirValId),
    Trap {
        code: u16,
    },
}

impl KirOp {
    /// Visits every operand [`KirValId`] in deterministic opcode order without
    /// heap allocation.
    pub fn for_each_operand(&self, mut f: impl FnMut(KirValId)) {
        match self {
            Self::ConstInt { .. }
            | Self::ConstBool(_)
            | Self::ConstFloat { .. }
            | Self::StackSlot { .. }
            | Self::Trap { .. }
            | Self::FuncAddr { .. }
            | Self::GlobalDataAddr { .. }
            | Self::PtrNull { .. }
            | Self::OptionNone { .. } => {}
            Self::AddExact(a, b)
            | Self::SubExact(a, b)
            | Self::MulExact(a, b)
            | Self::DivExact(a, b)
            | Self::RemExact(a, b)
            | Self::AddWrap(a, b)
            | Self::SubWrap(a, b)
            | Self::MulWrap(a, b)
            | Self::AddSat(a, b)
            | Self::SubSat(a, b)
            | Self::MulSat(a, b)
            | Self::BitAnd(a, b)
            | Self::BitOr(a, b)
            | Self::BitXor(a, b)
            | Self::ShlExact(a, b)
            | Self::ShrExact(a, b)
            | Self::CmpEq(a, b)
            | Self::CmpNe(a, b)
            | Self::CmpSlt(a, b)
            | Self::CmpSle(a, b)
            | Self::CmpSgt(a, b)
            | Self::CmpSge(a, b)
            | Self::AddChecked(a, b)
            | Self::SubChecked(a, b)
            | Self::MulChecked(a, b)
            | Self::DivChecked(a, b)
            | Self::FAdd(a, b)
            | Self::FSub(a, b)
            | Self::FMul(a, b)
            | Self::FDiv(a, b)
            | Self::FCmpEq(a, b)
            | Self::FCmpNe(a, b)
            | Self::FCmpLt(a, b)
            | Self::FCmpLe(a, b)
            | Self::FCmpGt(a, b)
            | Self::FCmpGe(a, b) => {
                f(*a);
                f(*b);
            }
            Self::Gamma { cond, inputs, .. } => {
                f(*cond);
                for &input in inputs {
                    f(input);
                }
            }
            Self::Theta { init_args, .. } => {
                for &arg in init_args {
                    f(arg);
                }
            }
            Self::Call { args, .. }
            | Self::TailCall { args, .. }
            | Self::ExternCall { args, .. } => {
                for &arg in args {
                    f(arg);
                }
            }
            Self::CallIndirect { fn_ptr, args, .. } => {
                f(*fn_ptr);
                for &arg in args {
                    f(arg);
                }
            }
            Self::FieldPtr { base_ptr, .. }
            | Self::TagPtr { base_ptr }
            | Self::VariantFieldPtr { base_ptr, .. } => f(*base_ptr),
            Self::PtrIsNull(value)
            | Self::BitNot(value)
            | Self::Consume(value)
            | Self::OpaqueBarrier(value)
            | Self::ResultIsOk(value)
            | Self::ResultUnwrapOk(value)
            | Self::ResultUnwrapErr(value)
            | Self::OptionIsSome(value)
            | Self::OptionUnwrap(value)
            | Self::SlicePtr(value)
            | Self::SliceLen(value)
            | Self::FNeg(value)
            | Self::FloatToI32Sat(value) => f(*value),
            Self::PtrCast { ptr, .. } | Self::IntCast { val: ptr, .. } => f(*ptr),
            Self::AtomicLoad { state, ptr, .. } | Self::SimdLoad { state, ptr, .. } => {
                f(*state);
                f(*ptr);
            }
            Self::AtomicStore {
                state, ptr, value, ..
            }
            | Self::AtomicRmw {
                state, ptr, value, ..
            } => {
                f(*state);
                f(*ptr);
                f(*value);
            }
            Self::AtomicCas {
                state,
                ptr,
                expected,
                desired,
                ..
            }
            | Self::AtomicCasWeak {
                state,
                ptr,
                expected,
                desired,
                ..
            } => {
                f(*state);
                f(*ptr);
                f(*expected);
                f(*desired);
            }
            Self::AtomicFence { state, .. }
            | Self::CpuPause { state }
            | Self::ThreadYield { state }
            | Self::AtomicCompilerFence { state } => f(*state),
            Self::SimdSplat { val, .. } => f(*val),
            Self::SimdStore {
                state, ptr, vec, ..
            } => {
                f(*state);
                f(*ptr);
                f(*vec);
            }
            Self::SimdUnary { vec, .. }
            | Self::SimdExtract { vec, .. }
            | Self::SimdBitmask { vec }
            | Self::SimdReduce { vec, .. } => f(*vec),
            Self::SimdBinary { lhs, rhs, .. }
            | Self::SimdCmp { lhs, rhs, .. }
            | Self::SimdShuffle { lhs, rhs, .. } => {
                f(*lhs);
                f(*rhs);
            }
            Self::SimdFma { a, b, c } => {
                f(*a);
                f(*b);
                f(*c);
            }
            Self::SimdSelect {
                mask,
                on_true,
                on_false,
            } => {
                f(*mask);
                f(*on_true);
                f(*on_false);
            }
            Self::SimdReplace { vec, val, .. } => {
                f(*vec);
                f(*val);
            }
            Self::MemLoad { mem, ptr } | Self::MemLoadUnaligned { mem, ptr } => {
                f(*mem);
                f(*ptr);
            }
            Self::MemStore { mem, ptr, value } | Self::MemStoreUnaligned { mem, ptr, value } => {
                f(*mem);
                f(*ptr);
                f(*value);
            }
            Self::MemCopy { mem, dst, src } => {
                f(*mem);
                f(*dst);
                f(*src);
            }
            Self::ResultOk { ok_val, .. } => {
                if let Some(val) = ok_val {
                    f(*val);
                }
            }
            Self::ResultErr { err_val, .. } => f(*err_val),
            Self::OptionSome { val, .. } => f(*val),
            Self::ElemPtr {
                base_ptr, index, ..
            } => {
                f(*base_ptr);
                f(*index);
            }
            Self::BoundsCheck { index, len } => {
                f(*index);
                f(*len);
            }
            Self::SliceBoundsCheck {
                start,
                end,
                len,
                state,
                ..
            } => {
                f(*start);
                f(*end);
                f(*len);
                f(*state);
            }
            Self::SliceMake { ptr, len, .. } => {
                f(*ptr);
                f(*len);
            }
        }
    }

    pub fn operands(&self) -> Vec<KirValId> {
        let mut out = Vec::new();
        self.for_each_operand(|val| out.push(val));
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Omega {
    pub name: String,
    pub abi_version: u16,
    pub edition: u16,
    pub profile_mask: u32,
    pub dialect_mask: u32,
    pub cap_mask: u64,
    pub types: Arena<KirType>,
    pub values: Arena<KirValue>,
    pub nodes: Arena<KirNode>,
    pub regions: Arena<KirRegion>,
    pub lambdas: Arena<KirLambda>,
    pub externs: Arena<KirExternFunc>,
    pub deltas: Arena<KirDelta>,
    pub rec_groups: Vec<Vec<KirLambdaId>>,
}

impl Omega {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            abi_version: 2,
            edition: 2026,
            profile_mask: 0,
            dialect_mask: 0,
            cap_mask: 0,
            types: Arena::new(),
            values: Arena::new(),
            nodes: Arena::new(),
            regions: Arena::new(),
            lambdas: Arena::new(),
            externs: Arena::new(),
            deltas: Arena::new(),
            rec_groups: Vec::new(),
        }
    }

    pub fn value_type(&self, value: KirValId) -> Option<KirTypeId> {
        self.values.get(value).map(|value| value.ty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::StateKind;

    #[test]
    fn operands_are_reported_in_opcode_order() {
        let mut omega = Omega::new("operands");
        let i32_ty = omega.types.alloc(KirType::I32);
        let a = omega.values.alloc(KirValue {
            ty: i32_ty,
            producer: None,
        });
        let b = omega.values.alloc(KirValue {
            ty: i32_ty,
            producer: None,
        });
        assert_eq!(KirOp::AddExact(a, b).operands(), vec![a, b]);
        assert_eq!(KirOp::Trap { code: 1 }.operands(), Vec::new());
    }

    #[test]
    fn value_type_reads_the_arena() {
        let mut omega = Omega::new("types");
        let bool_ty = omega.types.alloc(KirType::Bool);
        let state_ty = omega.types.alloc(KirType::State(StateKind::Mem));
        let value = omega.values.alloc(KirValue {
            ty: bool_ty,
            producer: None,
        });
        assert_eq!(omega.value_type(value), Some(bool_ty));
        assert_ne!(omega.value_type(value), Some(state_ty));
    }
}
