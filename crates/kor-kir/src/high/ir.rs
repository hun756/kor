//! `KIR-High` Block-Argument SSA CFG data structures.
//!
//! See `docs/contracts/kir.md` (`KIR-REGION-001`, `KIR-OP-004`, `KIR-ABI-005`).

use kor_base::{Arena, Idx};

use super::types::{
    AliasDomain, AtomicOrder, HighCallingConv, HighType, HighTypeId, LoopHint, MemEffect,
};

pub type HighValId = Idx<HighValue>;
pub type HighInstId = Idx<HighInst>;
pub type HighBlockId = Idx<HighBlock>;
pub type HighFuncId = Idx<HighFunc>;
pub type HighDeltaId = Idx<HighDelta>;
pub type HighExternId = Idx<HighExternFunc>;

pub const EXEC_ENTRY: u32 = 1 << 0;
pub const EXEC_KERNEL: u32 = 1 << 1;
pub const EXEC_GRAPHICS: u32 = 1 << 2;

pub const CONTRACT_HAS_DEBUG: u32 = 1 << 0;
pub const CONTRACT_HAS_PROOF_CERTS: u32 = 1 << 1;
pub const CONTRACT_ZSTD_BODY: u32 = 1 << 2;
pub const CONTRACT_NO_RECURSION: u32 = 1 << 3;
pub const CONTRACT_RUNTIME_NONE: u32 = 1 << 4;
pub const CONTRACT_TRAP_HOOK: u32 = 1 << 5;

/// An SSA value in a `KIR-High` function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighValue {
    pub ty: HighTypeId,
}

/// A single non-terminating instruction in a `KIR-High` basic block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighInst {
    pub op: HighOp,
    pub results: Vec<HighValId>,
    pub domain: AliasDomain,
    pub effect: MemEffect,
    /// Capability bits used by this instruction (checked against active `YieldFrame` `ForbidsMask`).
    pub uses_mask: u64,
}

/// Branch target edge passing explicit block arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockTarget {
    pub block: HighBlockId,
    pub args: Vec<HighValId>,
}

/// `KIR-High` instruction opcodes (no `phi` nodes, no `!m` state chains).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighOp {
    // Constants
    ConstInt {
        ty: HighTypeId,
        value: i128,
    },
    ConstBool(bool),
    ConstFloat {
        ty: HighTypeId,
        bits: u64,
    },

    // Arithmetic — trapping (default +, -, *, /, %)
    AddTrap(HighValId, HighValId),
    SubTrap(HighValId, HighValId),
    MulTrap(HighValId, HighValId),
    SdivTrap(HighValId, HighValId),
    SremTrap(HighValId, HighValId),

    // Arithmetic — proven nowrap (pure, !mayTrap, E-Graph eligible)
    AddNowrap(HighValId, HighValId),
    SubNowrap(HighValId, HighValId),
    MulNowrap(HighValId, HighValId),
    SdivNowrap(HighValId, HighValId),

    // Arithmetic — wrapping (+%, -%, *%), saturating (+|, -|, *|), checked (+?, -?, *?, /?)
    AddWrap(HighValId, HighValId),
    SubWrap(HighValId, HighValId),
    MulWrap(HighValId, HighValId),
    AddSat(HighValId, HighValId),
    SubSat(HighValId, HighValId),
    MulSat(HighValId, HighValId),
    AddChecked(HighValId, HighValId),
    SubChecked(HighValId, HighValId),
    MulChecked(HighValId, HighValId),
    SdivChecked(HighValId, HighValId),

    // Bitwise & integer comparisons
    BitAnd(HighValId, HighValId),
    BitOr(HighValId, HighValId),
    BitXor(HighValId, HighValId),
    BitNot(HighValId),
    CmpEq(HighValId, HighValId),
    CmpNe(HighValId, HighValId),
    CmpSlt(HighValId, HighValId),
    CmpSle(HighValId, HighValId),
    CmpSgt(HighValId, HighValId),
    CmpSge(HighValId, HighValId),

    // Zero-UB deterministic freeze (ONLY [u8; N] and T: Pod)
    FreezeAny {
        ty: HighTypeId,
    },

    // Memory & Strict Provenance (no !m token)
    MemLoad {
        ptr: HighValId,
        unaligned: bool,
    },
    MemStore {
        ptr: HighValId,
        value: HighValId,
        unaligned: bool,
    },
    MemZeroVolatile {
        ptr: HighValId,
        len: HighValId,
    },
    PtrAddr(HighValId),
    PtrWithAddr {
        ptr: HighValId,
        addr: HighValId,
    },
    PtrFromAddr {
        addr: HighValId,
        dst_ptr_ty: HighTypeId,
    },
    PtrWrappingAdd {
        ptr: HighValId,
        offset: HighValId,
    },
    PtrCast {
        ptr: HighValId,
        dst_ptr_ty: HighTypeId,
    },
    PtrCastMut {
        ptr: HighValId,
        dst_ptr_ty: HighTypeId,
    },
    ElemPtr {
        base: HighValId,
        index: HighValId,
    },
    BoundsCheck {
        index: HighValId,
        len: HighValId,
    },

    // Hardware atomics (partial order via MemEffect::Atomic)
    AtomicLoad {
        ptr: HighValId,
        order: AtomicOrder,
    },
    AtomicStore {
        ptr: HighValId,
        value: HighValId,
        order: AtomicOrder,
    },
    AtomicFence {
        order: AtomicOrder,
    },

    // Destination Semantics (q=1 linear slot<T> / init_tok<T>)
    SlotAlloc {
        elem_ty: HighTypeId,
    },
    SlotWrite {
        slot: HighValId,
        value: HighValId,
    },
    SlotExplode {
        slot: HighValId,
    },
    SlotSeal {
        tokens: Vec<HighValId>,
        dst_ty: HighTypeId,
    },
    SlotInitVariant {
        slot: HighValId,
        variant_index: u32,
    },
    SlotSealVariant {
        token: HighValId,
        variant_index: u32,
        dst_ty: HighTypeId,
    },
    SlotAbandon {
        slot: HighValId,
    },
    SlotDrop {
        token: HighValId,
    },

    // 2-phase yield inout / hold-release (yield_coro)
    CallYieldEnter {
        callee: HighFuncId,
        frame_slot: HighValId,
        args: Vec<HighValId>,
    },
    CallYieldExit {
        frame: HighValId,
    },

    // TLS KorContext (`with` handler scope)
    CtxPush {
        slot_id: u32,
        handler_ptr: HighValId,
    },
    CtxGet {
        slot_id: u32,
        handler_ty: HighTypeId,
    },
    CtxPop {
        guard: HighValId,
    },

    // Benchmark barrier vs. Constant-time cryptography
    OptBlackBox(HighValId),
    CtSelect {
        cond: HighValId,
        on_true: HighValId,
        on_false: HighValId,
    },
    CtCmpEq(HighValId, HighValId),
    CtCmpLt(HighValId, HighValId),
    CtZeroVolatile {
        ptr: HighValId,
        len: HighValId,
    },

    // Calls & aggregates
    Call {
        callee: HighFuncId,
        args: Vec<HighValId>,
    },
    CallIndirect {
        fn_ptr: HighValId,
        args: Vec<HighValId>,
    },
    ExternCall {
        callee: HighExternId,
        args: Vec<HighValId>,
    },
    DynCall {
        receiver: HighValId,
        method_slot: u32,
        args: Vec<HighValId>,
    },
    ResultOk {
        val: Option<HighValId>,
        result_ty: HighTypeId,
    },
    ResultErr {
        err: HighValId,
        result_ty: HighTypeId,
    },
    OptionSome {
        val: HighValId,
        opt_ty: HighTypeId,
    },
    OptionNone {
        opt_ty: HighTypeId,
    },
    Consume(HighValId),
}

impl HighOp {
    /// Visits every operand [`HighValId`] in deterministic order without allocation.
    pub fn for_each_operand(&self, mut f: impl FnMut(HighValId)) {
        match self {
            Self::ConstInt { .. }
            | Self::ConstBool(_)
            | Self::ConstFloat { .. }
            | Self::FreezeAny { .. }
            | Self::AtomicFence { .. }
            | Self::SlotAlloc { .. }
            | Self::CtxGet { .. }
            | Self::OptionNone { .. } => {}
            Self::AddTrap(a, b)
            | Self::SubTrap(a, b)
            | Self::MulTrap(a, b)
            | Self::SdivTrap(a, b)
            | Self::SremTrap(a, b)
            | Self::AddNowrap(a, b)
            | Self::SubNowrap(a, b)
            | Self::MulNowrap(a, b)
            | Self::SdivNowrap(a, b)
            | Self::AddWrap(a, b)
            | Self::SubWrap(a, b)
            | Self::MulWrap(a, b)
            | Self::AddSat(a, b)
            | Self::SubSat(a, b)
            | Self::MulSat(a, b)
            | Self::AddChecked(a, b)
            | Self::SubChecked(a, b)
            | Self::MulChecked(a, b)
            | Self::SdivChecked(a, b)
            | Self::BitAnd(a, b)
            | Self::BitOr(a, b)
            | Self::BitXor(a, b)
            | Self::CmpEq(a, b)
            | Self::CmpNe(a, b)
            | Self::CmpSlt(a, b)
            | Self::CmpSle(a, b)
            | Self::CmpSgt(a, b)
            | Self::CmpSge(a, b)
            | Self::CtCmpEq(a, b)
            | Self::CtCmpLt(a, b) => {
                f(*a);
                f(*b);
            }
            Self::BitNot(v)
            | Self::PtrAddr(v)
            | Self::OptBlackBox(v)
            | Self::Consume(v)
            | Self::MemLoad { ptr: v, .. }
            | Self::PtrFromAddr { addr: v, .. }
            | Self::PtrCast { ptr: v, .. }
            | Self::PtrCastMut { ptr: v, .. }
            | Self::AtomicLoad { ptr: v, .. }
            | Self::SlotExplode { slot: v }
            | Self::SlotInitVariant { slot: v, .. }
            | Self::SlotSealVariant { token: v, .. }
            | Self::SlotAbandon { slot: v }
            | Self::SlotDrop { token: v }
            | Self::CallYieldExit { frame: v }
            | Self::CtxPush { handler_ptr: v, .. }
            | Self::CtxPop { guard: v }
            | Self::ResultErr { err: v, .. }
            | Self::OptionSome { val: v, .. } => f(*v),
            Self::MemStore { ptr, value, .. } | Self::AtomicStore { ptr, value, .. } => {
                f(*ptr);
                f(*value);
            }
            Self::MemZeroVolatile { ptr, len } | Self::CtZeroVolatile { ptr, len } => {
                f(*ptr);
                f(*len);
            }
            Self::PtrWithAddr { ptr, addr } => {
                f(*ptr);
                f(*addr);
            }
            Self::PtrWrappingAdd { ptr, offset } => {
                f(*ptr);
                f(*offset);
            }
            Self::ElemPtr { base, index } => {
                f(*base);
                f(*index);
            }
            Self::BoundsCheck { index, len } => {
                f(*index);
                f(*len);
            }
            Self::SlotWrite { slot, value } => {
                f(*slot);
                f(*value);
            }
            Self::SlotSeal { tokens, .. } => {
                for &tok in tokens {
                    f(tok);
                }
            }
            Self::CallYieldEnter {
                frame_slot, args, ..
            } => {
                f(*frame_slot);
                for &arg in args {
                    f(arg);
                }
            }
            Self::CtSelect {
                cond,
                on_true,
                on_false,
            } => {
                f(*cond);
                f(*on_true);
                f(*on_false);
            }
            Self::Call { args, .. } | Self::ExternCall { args, .. } => {
                for &arg in args {
                    f(arg);
                }
            }
            Self::CallIndirect { fn_ptr, args } => {
                f(*fn_ptr);
                for &arg in args {
                    f(arg);
                }
            }
            Self::DynCall { receiver, args, .. } => {
                f(*receiver);
                for &arg in args {
                    f(arg);
                }
            }
            Self::ResultOk { val, .. } => {
                if let Some(v) = val {
                    f(*v);
                }
            }
        }
    }
}

/// Control-flow terminator ending every `KIR-High` basic block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighTerminator {
    Br(BlockTarget),
    CondBr {
        cond: HighValId,
        then_target: BlockTarget,
        else_target: BlockTarget,
    },
    Switch {
        scrutinee: HighValId,
        default: BlockTarget,
        cases: Vec<(i128, BlockTarget)>,
    },
    TryBr {
        result: HighValId,
        ok_target: BlockTarget,
        err_target: BlockTarget,
    },
    Ret(Option<HighValId>),
    TailCall {
        callee: HighFuncId,
        args: Vec<HighValId>,
    },
    Trap {
        code: u16,
    },
    Unreachable,
}

impl HighTerminator {
    /// Visits every operand used directly by the terminator (not including block-arg edge values).
    pub fn for_each_direct_operand(&self, mut f: impl FnMut(HighValId)) {
        match self {
            Self::Br(_) | Self::Trap { .. } | Self::Unreachable => {}
            Self::CondBr { cond, .. } => f(*cond),
            Self::Switch { scrutinee, .. } => f(*scrutinee),
            Self::TryBr { result, .. } => f(*result),
            Self::Ret(val) => {
                if let Some(v) = val {
                    f(*v);
                }
            }
            Self::TailCall { args, .. } => {
                for &arg in args {
                    f(arg);
                }
            }
        }
    }

    /// Visits every outgoing [`BlockTarget`] edge.
    pub fn for_each_target(&self, mut f: impl FnMut(&BlockTarget)) {
        match self {
            Self::Br(target) => f(target),
            Self::CondBr {
                then_target,
                else_target,
                ..
            } => {
                f(then_target);
                f(else_target);
            }
            Self::Switch { default, cases, .. } => {
                f(default);
                for (_, target) in cases {
                    f(target);
                }
            }
            Self::TryBr {
                ok_target,
                err_target,
                ..
            } => {
                f(ok_target);
                f(err_target);
            }
            Self::Ret(_) | Self::TailCall { .. } | Self::Trap { .. } | Self::Unreachable => {}
        }
    }
}

/// Basic block with explicit parameters (no `phi` nodes) and optional `@loop` metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighBlock {
    pub params: Vec<HighValId>,
    pub insts: Vec<HighInstId>,
    pub terminator: HighTerminator,
    pub loop_hint: Option<LoopHint>,
    pub is_cold: bool,
}

/// A `KIR-High` function with an explicit SSA CFG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighFunc {
    pub name: String,
    pub params: Vec<HighTypeId>,
    pub result: HighTypeId,
    pub calling_conv: HighCallingConv,
    pub exec_model_mask: u32,
    pub uses_mask: u64,
    pub forbids_mask: u64,
    pub values: Arena<HighValue>,
    pub insts: Arena<HighInst>,
    pub blocks: Arena<HighBlock>,
    pub entry: HighBlockId,
}

impl HighFunc {
    pub fn value_type(&self, val: HighValId) -> Option<HighTypeId> {
        self.values.get(val).map(|v| v.ty)
    }
}

/// Static data object (`.rodata` / `.data` / vtable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighDelta {
    pub name: String,
    pub bytes: Vec<u8>,
    pub align: u32,
    pub writable: bool,
    pub relocs: Vec<(u32, HighFuncId)>,
}

/// Foreign function declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighExternFunc {
    pub name: String,
    pub params: Vec<HighTypeId>,
    pub result: HighTypeId,
    pub calling_conv: HighCallingConv,
}

/// Root `KIR-High` module (target-conditioned, layout-abstract).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighModule {
    pub name: String,
    pub edition: u16,
    /// Mandatory non-zero `BLAKE3_64(TargetTriple, TargetFeatures, PtrWidth, Endian, CAbi, OptProfile)`.
    pub target_abi_id: u64,
    pub exec_model_mask: u32,
    pub contract_flags: u32,
    pub dialect_mask: u32,
    pub cap_mask: u64,
    pub types: Arena<HighType>,
    pub funcs: Arena<HighFunc>,
    pub externs: Arena<HighExternFunc>,
    pub deltas: Arena<HighDelta>,
}

impl HighModule {
    pub fn new(name: impl Into<String>, target_abi_id: u64) -> Self {
        Self {
            name: name.into(),
            edition: 2026,
            target_abi_id,
            exec_model_mask: EXEC_ENTRY,
            contract_flags: 0,
            dialect_mask: 0,
            cap_mask: 0,
            types: Arena::new(),
            funcs: Arena::new(),
            externs: Arena::new(),
            deltas: Arena::new(),
        }
    }
}
