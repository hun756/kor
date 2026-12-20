//! 128-bit SIMD checks (Sprint 34, tags 86..98, `DIALECT_SIMD`).
//!
//! Valid KOR-1 combinations are exactly the 16-byte pairings:
//! (I8|U8, 16), (I16|U16, 8), (I32|U32|F32, 4), (I64|U64|F64, 2).
//! Anything else is rejected here; state operands thread the same
//! Mem/Atomic chain as the hardware atomics.

use super::ctx::NodeCheckCtx;
use super::same_type;
use crate::ir::{KirValId, Omega};
use crate::types::{KirType, KirTypeId, StateKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElemKind {
    Float,
    Signed,
    Unsigned,
}

struct SimdInfo {
    elem: KirTypeId,
    lanes: u8,
    kind: ElemKind,
}

fn elem_kind(omega: &Omega, elem: KirTypeId) -> Option<ElemKind> {
    match omega.types.get(elem) {
        Some(KirType::F32 | KirType::F64) => Some(ElemKind::Float),
        Some(KirType::I8 | KirType::I16 | KirType::I32 | KirType::I64) => Some(ElemKind::Signed),
        Some(KirType::U8 | KirType::U16 | KirType::U32 | KirType::U64) => Some(ElemKind::Unsigned),
        _ => None,
    }
}

fn valid_combo(kind: ElemKind, elem: &KirType, lanes: u8) -> bool {
    match elem {
        KirType::I8 | KirType::U8 => lanes == 16,
        KirType::I16 | KirType::U16 => lanes == 8,
        KirType::I32 | KirType::U32 | KirType::F32 => lanes == 4,
        KirType::I64 | KirType::U64 | KirType::F64 => lanes == 2,
        _ => {
            let _ = kind;
            false
        }
    }
}

fn simd_info(omega: &Omega, ty: KirTypeId) -> Option<SimdInfo> {
    let KirType::Simd { elem, lanes } = omega.types.get(ty)? else {
        return None;
    };
    let kind = elem_kind(omega, *elem)?;
    let elem_ty = omega.types.get(*elem)?;
    if !valid_combo(kind, elem_ty, *lanes) {
        return None;
    }
    Some(SimdInfo {
        elem: *elem,
        lanes: *lanes,
        kind,
    })
}

/// Mask vectors are the unsigned lane-width twins: F32x4 -> U32x4,
/// I32x4 -> U32x4, U8x16 -> U8x16, and so on.
fn mask_info(omega: &Omega, ty: KirTypeId) -> Option<SimdInfo> {
    let info = simd_info(omega, ty)?;
    if info.kind != ElemKind::Unsigned {
        return None;
    }
    Some(info)
}

fn state_kind(omega: &Omega, ty: KirTypeId) -> Option<StateKind> {
    match omega.types.get(ty) {
        Some(KirType::State(kind @ (StateKind::Mem | StateKind::Atomic))) => Some(*kind),
        _ => None,
    }
}

fn ty_of(omega: &Omega, value: KirValId) -> Option<KirTypeId> {
    omega.value_type(value)
}

fn is_state(omega: &Omega, ty: KirTypeId, kind: StateKind) -> bool {
    omega.types.get(ty) == Some(&KirType::State(kind))
}

pub(super) fn simd_splat(ctx: &mut NodeCheckCtx<'_>, simd_ty: KirTypeId, val: KirValId) {
    let omega = ctx.omega;
    let ok = simd_info(omega, simd_ty).is_some_and(|info| {
        ty_of(omega, val).is_some_and(|actual| same_type(omega, actual, info.elem))
    }) && ctx.results.len() == 1
        && ty_of(omega, ctx.results[0]).is_some_and(|actual| same_type(omega, actual, simd_ty));
    if !ok {
        ctx.fail("SimdSplat element, type, or result type mismatch");
    }
}

pub(super) fn simd_load(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    simd_ty: KirTypeId,
    _aligned: bool,
) {
    let omega = ctx.omega;
    let kind = ty_of(omega, state).and_then(|ty| state_kind(omega, ty));
    let ptr_ok = ty_of(omega, ptr).is_some_and(|ptr_ty| {
        matches!(
            omega.types.get(ptr_ty),
            Some(KirType::Ptr { pointee, .. }) if *pointee == simd_ty
                || simd_info(omega, simd_ty).is_some_and(|info| *pointee == info.elem)
                || matches!(omega.types.get(*pointee), Some(KirType::U8))
        )
    });
    let results_ok = ctx.results.len() == 2
        && ty_of(omega, ctx.results[0]).is_some_and(|actual| same_type(omega, actual, simd_ty))
        && match (kind, ty_of(omega, ctx.results[1])) {
            (Some(k), Some(r)) => is_state(omega, r, k),
            _ => false,
        };
    let ok = simd_info(omega, simd_ty).is_some() && kind.is_some() && ptr_ok && results_ok;
    if !ok {
        ctx.fail("SimdLoad state, pointer, or result type mismatch");
    }
}

pub(super) fn simd_store(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    vec: KirValId,
    _aligned: bool,
) {
    let omega = ctx.omega;
    let kind = ty_of(omega, state).and_then(|ty| state_kind(omega, ty));
    let vec_ty = ty_of(omega, vec);
    let ptr_ok = match (vec_ty, ty_of(omega, ptr)) {
        (Some(vec_ty), Some(ptr_ty)) => matches!(
            omega.types.get(ptr_ty),
            Some(KirType::Ptr { pointee, .. }) if *pointee == vec_ty
                || simd_info(omega, vec_ty).is_some_and(|info| *pointee == info.elem)
                || matches!(omega.types.get(*pointee), Some(KirType::U8))
        ),
        _ => false,
    };
    let results_ok = ctx.results.len() == 1
        && match (kind, ty_of(omega, ctx.results[0])) {
            (Some(k), Some(r)) => is_state(omega, r, k),
            _ => false,
        };
    let ok = vec_ty.is_some_and(|ty| simd_info(omega, ty).is_some())
        && kind.is_some()
        && ptr_ok
        && results_ok;
    if !ok {
        ctx.fail("SimdStore state, pointer, or result type mismatch");
    }
}

pub(super) fn simd_unary(ctx: &mut NodeCheckCtx<'_>, vec: KirValId, op: u8) {
    let omega = ctx.omega;
    let vec_ty = ty_of(omega, vec);
    let info = vec_ty.and_then(|ty| simd_info(omega, ty));
    let ok = op <= 3
        && info.is_some()
        && (op != 2 || info.is_some_and(|i| i.kind == ElemKind::Float))
        && ctx.results.len() == 1
        && match (vec_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdUnary op or operand type mismatch");
    }
}

pub(super) fn simd_binary(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId, op: u8) {
    let omega = ctx.omega;
    let lhs_ty = ty_of(omega, lhs);
    let rhs_ty = ty_of(omega, rhs);
    let info = lhs_ty.and_then(|ty| simd_info(omega, ty));
    let same = match (lhs_ty, rhs_ty) {
        (Some(a), Some(b)) => same_type(omega, a, b),
        _ => false,
    };
    let op_ok = op <= 10
        && (op != 3 || info.as_ref().is_some_and(|i| i.kind == ElemKind::Float))
        && (op < 9 || info.as_ref().is_some_and(|i| i.kind != ElemKind::Float));
    let ok = op_ok
        && same
        && info.is_some()
        && ctx.results.len() == 1
        && match (lhs_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdBinary op or operand type mismatch");
    }
}

pub(super) fn simd_fma(ctx: &mut NodeCheckCtx<'_>, a: KirValId, b: KirValId, c: KirValId) {
    let omega = ctx.omega;
    let a_ty = ty_of(omega, a);
    let info = a_ty.and_then(|ty| simd_info(omega, ty));
    let same = [b, c].iter().all(|v| match (a_ty, ty_of(omega, *v)) {
        (Some(x), Some(y)) => same_type(omega, x, y),
        _ => false,
    });
    let ok = same
        && info.is_some_and(|i| i.kind == ElemKind::Float)
        && ctx.results.len() == 1
        && match (a_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdFma operand type mismatch");
    }
}

pub(super) fn simd_cmp(ctx: &mut NodeCheckCtx<'_>, lhs: KirValId, rhs: KirValId, op: u8) {
    let omega = ctx.omega;
    let lhs_ty = ty_of(omega, lhs);
    let rhs_ty = ty_of(omega, rhs);
    let info = lhs_ty.and_then(|ty| simd_info(omega, ty));
    let same = match (lhs_ty, rhs_ty) {
        (Some(a), Some(b)) => same_type(omega, a, b),
        _ => false,
    };
    let lanes = info.as_ref().map(|i| i.lanes);
    let result_ok = ctx.results.len() == 1
        && ty_of(omega, ctx.results[0])
            .and_then(|ty| mask_info(omega, ty))
            .is_some_and(|m| Some(m.lanes) == lanes);
    if op > 5 || !same || info.is_none() || !result_ok {
        ctx.fail("SimdCmp op or operand type mismatch");
    }
}

pub(super) fn simd_select(
    ctx: &mut NodeCheckCtx<'_>,
    mask: KirValId,
    on_true: KirValId,
    on_false: KirValId,
) {
    let omega = ctx.omega;
    let mask_ty = ty_of(omega, mask);
    let mask_info = mask_ty.and_then(|ty| mask_info(omega, ty));
    let true_ty = ty_of(omega, on_true);
    let false_ty = ty_of(omega, on_false);
    let info = true_ty.and_then(|ty| simd_info(omega, ty));
    let same = match (true_ty, false_ty) {
        (Some(a), Some(b)) => same_type(omega, a, b),
        _ => false,
    };
    let ok = same
        && info.is_some()
        && mask_info.is_some_and(|m| info.is_some_and(|i| m.lanes == i.lanes))
        && ctx.results.len() == 1
        && match (true_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdSelect operand type mismatch");
    }
}

pub(super) fn simd_extract(ctx: &mut NodeCheckCtx<'_>, vec: KirValId, lane: u8) {
    let omega = ctx.omega;
    let vec_ty = ty_of(omega, vec);
    let info = vec_ty.and_then(|ty| simd_info(omega, ty));
    let elem = info.as_ref().map(|i| i.elem);
    let ok = info.is_some_and(|i| u32::from(lane) < u32::from(i.lanes))
        && ctx.results.len() == 1
        && match (elem, ty_of(omega, ctx.results[0])) {
            (Some(e), Some(r)) => same_type(omega, r, e),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdExtract lane or result type mismatch");
    }
}

pub(super) fn simd_replace(ctx: &mut NodeCheckCtx<'_>, vec: KirValId, val: KirValId, lane: u8) {
    let omega = ctx.omega;
    let vec_ty = ty_of(omega, vec);
    let info = vec_ty.and_then(|ty| simd_info(omega, ty));
    let val_ok = match (info.as_ref(), ty_of(omega, val)) {
        (Some(i), Some(v)) => same_type(omega, v, i.elem),
        _ => false,
    };
    let ok = info.is_some_and(|i| u32::from(lane) < u32::from(i.lanes))
        && val_ok
        && ctx.results.len() == 1
        && match (vec_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdReplace lane or operand type mismatch");
    }
}

pub(super) fn simd_shuffle(
    ctx: &mut NodeCheckCtx<'_>,
    lhs: KirValId,
    rhs: KirValId,
    mask_lo: u64,
    mask_hi: u64,
) {
    let omega = ctx.omega;
    let lhs_ty = ty_of(omega, lhs);
    let rhs_ty = ty_of(omega, rhs);
    let same = match (lhs_ty, rhs_ty) {
        (Some(a), Some(b)) => same_type(omega, a, b),
        _ => false,
    };
    let mask_bytes_ok = mask_lo
        .to_le_bytes()
        .iter()
        .chain(mask_hi.to_le_bytes().iter())
        .all(|b| *b < 32);
    let ok = same
        && lhs_ty.is_some_and(|ty| simd_info(omega, ty).is_some())
        && mask_bytes_ok
        && ctx.results.len() == 1
        && match (lhs_ty, ty_of(omega, ctx.results[0])) {
            (Some(v), Some(r)) => same_type(omega, r, v),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdShuffle operand or mask mismatch");
    }
}

pub(super) fn simd_bitmask(ctx: &mut NodeCheckCtx<'_>, vec: KirValId) {
    let omega = ctx.omega;
    let vec_ty = ty_of(omega, vec);
    let ok = vec_ty.is_some_and(|ty| simd_info(omega, ty).is_some())
        && ctx.results.len() == 1
        && ty_of(omega, ctx.results[0])
            .is_some_and(|ty| omega.types.get(ty) == Some(&KirType::U32));
    if !ok {
        ctx.fail("SimdBitmask operand or result type mismatch");
    }
}

pub(super) fn simd_reduce(ctx: &mut NodeCheckCtx<'_>, vec: KirValId, op: u8) {
    let omega = ctx.omega;
    let vec_ty = ty_of(omega, vec);
    let info = vec_ty.and_then(|ty| simd_info(omega, ty));
    let elem = info.as_ref().map(|i| i.elem);
    let ok = op <= 2
        && info.is_some()
        && ctx.results.len() == 1
        && match (elem, ty_of(omega, ctx.results[0])) {
            (Some(e), Some(r)) => same_type(omega, r, e),
            _ => false,
        };
    if !ok {
        ctx.fail("SimdReduce op or result type mismatch");
    }
}
