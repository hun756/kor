//! `KIR-High`: Target-conditioned, layout-abstract Block-Argument SSA CFG.
//!
//! Implements the normative `KIR-High` core data structures and `O(V + E)`
//! verifier specified in `docs/contracts/kir.md`.

pub mod ir;
pub mod types;
pub mod verify;

pub use ir::{
    BlockTarget, CONTRACT_HAS_DEBUG, CONTRACT_HAS_PROOF_CERTS, CONTRACT_NO_RECURSION,
    CONTRACT_RUNTIME_NONE, CONTRACT_TRAP_HOOK, CONTRACT_ZSTD_BODY, EXEC_ENTRY, EXEC_GRAPHICS,
    EXEC_KERNEL, HighBlock, HighBlockId, HighDelta, HighDeltaId, HighExternFunc, HighExternId,
    HighFunc, HighFuncId, HighInst, HighInstId, HighModule, HighOp, HighTerminator, HighValId,
    HighValue,
};
pub use types::{
    AddrSpace, AffKind, AliasDomain, AtomicOrder, HighCallingConv, HighType, HighTypeId, LoopHint,
    LoopUniformity, MemEffect, Nullability, PtrMult, PtrMut, SimdLanes,
};
pub use verify::{HighVerifyError, verify_high_module};
