#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! KOR-native RVSDG intermediate representation, verifier, and KBC2/KBC3 codec.
//!
//! This crate is L3: it must only depend on L0 crates and L3 siblings. It never
//! imports syntax, HIR, semantic-analysis, or query-database types.
//! See RFC-0014 Rev 5 for the current structural audit and KBC4 two-tier roadmap.

pub mod builder;
pub mod ir;
pub mod kbc;
pub mod layout;
pub mod text;
pub mod types;
pub mod verify;

pub use builder::{BuildError, KirBuilder, LambdaDraft};
pub use ir::{
    CallingConv, DIALECT_AD, DIALECT_CORE, DIALECT_GPU, DIALECT_MANAGED, DIALECT_MEM, DIALECT_SIMD,
    DIALECT_SYNC, KirDelta, KirDeltaId, KirExternFunc, KirExternId, KirLambda, KirLambdaId,
    KirNode, KirNodeId, KirOp, KirRegion, KirRegionId, KirValId, KirValue, Omega,
    PROFILE_FREESTANDING, PROFILE_GPU, PROFILE_NATIVE, PROFILE_WASM,
};
pub use kbc::{
    DecodedKbc, KbcError, KbcHeader, decode_kbc, emit_kbc, encode_op_v3_bytes, encode_type_v3_bytes,
};
pub use layout::{KirLayout, layout_of};
pub use text::emit_text;
pub use types::{KirType, KirTypeId, KirUnionVariant, StateKind};
pub use verify::{KirVerifyError, ProofCertSummary, verify_module};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_types_cover_linear_and_state() {
        let mut omega = Omega::new("types");
        let i32_ty = omega.types.alloc(KirType::I32);
        let linear = omega.types.alloc(KirType::Linear(i32_ty));
        let state = omega.types.alloc(KirType::State(StateKind::Mem));
        assert!(omega.types[linear].is_linear());
        assert!(omega.types[state].is_linear());
        assert!(!omega.types[i32_ty].is_linear());
    }

    #[test]
    fn omega_starts_at_abi_two() {
        let omega = Omega::new("module");
        assert_eq!(omega.abi_version, 2);
        assert_eq!(omega.edition, 2026);
        assert_eq!(omega.profile_mask, 0);
        assert_eq!(omega.dialect_mask, 0);
        assert_eq!(omega.cap_mask, 0);
    }
}
