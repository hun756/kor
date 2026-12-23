//! Stack, global, pointer, memory-state and slice/array indexing checks.

use super::ctx::NodeCheckCtx;
use super::{KirValId, is_state_mem, same_type};
use crate::ir::KirDeltaId;
use crate::types::{KirType, KirTypeId, StateKind};

pub(super) fn stack_slot(ctx: &mut NodeCheckCtx<'_>, elem_ty: KirTypeId) {
    let expected = KirType::Ptr {
        pointee: elem_ty,
        mutable: true,
    };
    if !ctx.result_matches_kind(|ty| ty == &expected) {
        ctx.fail("StackSlot must produce a mutable pointer");
    }
}

pub(super) fn global_data_addr(ctx: &mut NodeCheckCtx<'_>, delta: KirDeltaId) {
    let omega = ctx.omega;
    let Some(delta_rec) = omega.deltas.get(delta) else {
        ctx.fail("unknown GlobalDataAddr delta");
        return;
    };
    let mutable = delta_rec.writable;
    let Ok(u8_ty) = omega
        .types
        .iter()
        .find(|(_, ty)| matches!(ty, KirType::U8))
        .map(|(id, _)| id)
        .ok_or(())
    else {
        ctx.fail("GlobalDataAddr requires a U8 type");
        return;
    };
    let expected = KirType::Ptr {
        pointee: u8_ty,
        mutable,
    };
    if !ctx.result_matches_kind(|ty| ty == &expected) {
        if mutable {
            ctx.fail("GlobalDataAddr must produce ptr<u8> for a writable delta");
        } else {
            ctx.fail("GlobalDataAddr must produce ptr.ro<u8>");
        }
    }
}

pub(super) fn func_addr(ctx: &mut NodeCheckCtx<'_>, callee: crate::ir::KirLambdaId) {
    if ctx.omega.lambdas.get(callee).is_none() {
        ctx.fail("FuncAddr target lambda does not exist");
        return;
    }
    if !ctx.result_matches_kind(|ty| matches!(ty, KirType::Ptr { .. })) {
        ctx.fail("FuncAddr must produce a pointer");
    }
}

pub(super) fn ptr_null(ctx: &mut NodeCheckCtx<'_>, ptr_ty: KirTypeId) {
    let omega = ctx.omega;
    if !matches!(omega.types.get(ptr_ty), Some(KirType::Ptr { .. })) {
        ctx.fail("PtrNull type must be a pointer");
        return;
    }
    if !ctx.result_matches_kind(|ty| omega.types.get(ptr_ty) == Some(ty)) {
        ctx.fail("PtrNull result type mismatch");
    }
}

pub(super) fn ptr_is_null(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let Some(KirType::Ptr { .. }) = omega.value_type(value).and_then(|ty| omega.types.get(ty))
    else {
        ctx.fail("PtrIsNull operand must be a pointer");
        return;
    };
    if !ctx.result_matches_kind(|ty| matches!(ty, KirType::Bool)) {
        ctx.fail("PtrIsNull result must be bool");
    }
}

/// `PtrCast` verifier contract.
///
/// Both operands must be pointer types and the result is exactly
/// `dst_ptr_ty`; the destination pointee is unconstrained because a cast may
/// reinterpret it. Mutability may be dropped (`ptr<T> -> ptr.ro<T>`) but
/// never gained: a `ptr.ro` may alias other live readers, so turning it into
/// an exclusive `ptr` would break the aliasing guarantee that `MemStore`,
/// `inout` arguments and E-Graph/CSE purity rely on.
///
/// `InteriorMut` is the one sanctioned way to write through a shared
/// pointer, and it is deliberately *not* a plain `PtrCast`:
///
/// - the capability is an explicit type marker, `InteriorMut<ptr.ro<T>>`
///   (KBC type tag 27); it is never inferred from a bare `ptr.ro`;
/// - the cast keeps the pointee identical: `InteriorMut<ptr.ro<T>>` yields
///   exactly `ptr<T>`, never a different `T`;
/// - the capability is produced only for pointees whose owner declared
///   `@interior_mut`, which is a frontend fact the L3 verifier cannot see,
///   so the lowering must emit it explicitly;
/// - `PtrCast` itself cannot manufacture the capability: a plain pointer may
///   never be cast *to* `InteriorMut`;
/// - writes through the result still use `MemStore`/atomics, keeping the
///   memory-state chain intact.
pub(super) fn ptr_cast(ctx: &mut NodeCheckCtx<'_>, ptr: KirValId, dst_ptr_ty: KirTypeId) {
    let omega = ctx.omega;
    let Some(source) = omega.value_type(ptr).and_then(|ty| omega.types.get(ty)) else {
        ctx.fail("PtrCast source must be a pointer");
        return;
    };
    let Some(destination) = omega.types.get(dst_ptr_ty) else {
        ctx.fail("PtrCast destination must be a pointer type");
        return;
    };
    match source {
        KirType::InteriorMut(inner) => {
            let Some(KirType::Ptr {
                pointee: source_pointee,
                mutable: false,
            }) = omega.types.get(*inner)
            else {
                ctx.fail("InteriorMut must wrap a read-only pointer");
                return;
            };
            let KirType::Ptr {
                pointee: destination_pointee,
                mutable: true,
            } = destination
            else {
                ctx.fail("InteriorMut projection must produce an exclusive pointer");
                return;
            };
            if !same_type(omega, *source_pointee, *destination_pointee) {
                ctx.fail("InteriorMut projection must keep the pointee type identical");
            }
        }
        KirType::Ptr {
            mutable: src_mutable,
            ..
        } => match destination {
            KirType::InteriorMut(_) => {
                ctx.fail("PtrCast cannot manufacture an InteriorMut capability");
            }
            KirType::Ptr {
                mutable: dst_mutable,
                ..
            } => {
                if !src_mutable && *dst_mutable {
                    ctx.fail("PtrCast cannot turn ptr.ro into an exclusive pointer");
                }
            }
            _ => ctx.fail("PtrCast destination must be a pointer type"),
        },
        _ => ctx.fail("PtrCast source must be a pointer"),
    }
    if !ctx.result_matches_kind(|ty| omega.types.get(dst_ptr_ty) == Some(ty)) {
        ctx.fail("PtrCast result type mismatch");
    }
}

pub(super) fn mem_load(ctx: &mut NodeCheckCtx<'_>, mem: KirValId, ptr: KirValId) {
    let omega = ctx.omega;
    let Some(mem_ty) = omega.value_type(mem) else {
        ctx.fail("unknown memory state");
        return;
    };
    let Some(ptr_ty) = omega.value_type(ptr) else {
        ctx.fail("unknown memory pointer");
        return;
    };
    let Some(KirType::Ptr { pointee, .. }) = omega.types.get(ptr_ty) else {
        ctx.fail("MemLoad pointer type is not a pointer");
        return;
    };
    let results = ctx.results;
    let expected_ok = results.len() == 2
        && omega
            .value_type(results[0])
            .is_some_and(|actual| same_type(omega, actual, *pointee))
        && omega
            .value_type(results[1])
            .is_some_and(|actual| is_state_mem(omega, actual));
    if !is_state_mem(omega, mem_ty) || !expected_ok {
        ctx.fail("MemLoad result or state type mismatch");
    }
}

pub(super) fn mem_store(ctx: &mut NodeCheckCtx<'_>, mem: KirValId, ptr: KirValId, value: KirValId) {
    let omega = ctx.omega;
    let Some(mem_ty) = omega.value_type(mem) else {
        ctx.fail("unknown memory state");
        return;
    };
    let Some(ptr_ty) = omega.value_type(ptr) else {
        ctx.fail("unknown memory pointer");
        return;
    };
    let Some(value_ty) = omega.value_type(value) else {
        ctx.fail("unknown stored value");
        return;
    };
    let Some(KirType::Ptr { pointee, .. }) = omega.types.get(ptr_ty) else {
        ctx.fail("MemStore pointer type is not a pointer");
        return;
    };
    let results = ctx.results;
    let expected_ok = results.len() == 1
        && omega
            .value_type(results[0])
            .is_some_and(|actual| is_state_mem(omega, actual));
    if !is_state_mem(omega, mem_ty) || !same_type(omega, value_ty, *pointee) || !expected_ok {
        ctx.fail("MemStore type mismatch");
    }
}

pub(super) fn mem_copy(ctx: &mut NodeCheckCtx<'_>, mem: KirValId, dst: KirValId, src: KirValId) {
    let omega = ctx.omega;
    let Some(mem_ty) = omega.value_type(mem) else {
        ctx.fail("unknown memory state");
        return;
    };
    let Some(dst_ty) = omega.value_type(dst) else {
        ctx.fail("unknown destination pointer");
        return;
    };
    let Some(src_ty) = omega.value_type(src) else {
        ctx.fail("unknown source pointer");
        return;
    };
    let Some(KirType::Ptr {
        pointee: dst_pointee,
        mutable: dst_mut,
    }) = omega.types.get(dst_ty)
    else {
        ctx.fail("MemCopy destination type is not a pointer");
        return;
    };
    let Some(KirType::Ptr {
        pointee: src_pointee,
        ..
    }) = omega.types.get(src_ty)
    else {
        ctx.fail("MemCopy source type is not a pointer");
        return;
    };
    if !*dst_mut {
        ctx.fail("MemCopy destination must be an exclusive pointer");
        return;
    }
    if !same_type(omega, *dst_pointee, *src_pointee) {
        ctx.fail("MemCopy pointee types differ");
        return;
    }
    let results = ctx.results;
    let expected_ok = results.len() == 1
        && omega
            .value_type(results[0])
            .is_some_and(|actual| is_state_mem(omega, actual));
    if !is_state_mem(omega, mem_ty) || !expected_ok {
        ctx.fail("MemCopy result or state type mismatch");
    }
}

pub(super) fn elem_ptr(
    ctx: &mut NodeCheckCtx<'_>,
    base_ptr: KirValId,
    index: KirValId,
    elem_stride: u32,
) {
    let omega = ctx.omega;
    let base = omega
        .value_type(base_ptr)
        .and_then(|ty| omega.types.get(ty));
    let index_ok = omega
        .value_type(index)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::Usize));
    let Some(KirType::Ptr { pointee, mutable }) = base else {
        ctx.fail("ElemPtr base must be a pointer");
        return;
    };
    let elem = match omega.types.get(*pointee) {
        Some(KirType::Array { elem, stride, .. }) => {
            if *stride != elem_stride {
                ctx.fail("ElemPtr stride does not match the array layout");
            }
            Some(*elem)
        }
        Some(_) => Some(*pointee),
        None => None,
    };
    let Some(elem) = elem else {
        ctx.fail("ElemPtr base pointee is unknown");
        return;
    };
    if !index_ok
        || !ctx.result_matches_kind(|ty| {
            matches!(
                ty,
                KirType::Ptr {
                    pointee,
                    mutable: result_mutable,
                } if *pointee == elem && *result_mutable == *mutable
            )
        })
    {
        ctx.fail("ElemPtr requires a usize index and matching element pointer result");
    }
}

pub(super) fn bounds_check(ctx: &mut NodeCheckCtx<'_>, index: KirValId, len: KirValId) {
    let omega = ctx.omega;
    let operands_ok = omega
        .value_type(index)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::Usize))
        && omega
            .value_type(len)
            .and_then(|ty| omega.types.get(ty))
            .is_some_and(|ty| matches!(ty, KirType::Usize));
    if !operands_ok || !ctx.results.is_empty() {
        ctx.fail("BoundsCheck requires usize operands and no results");
    }
}

pub(super) fn slice_bounds_check(
    ctx: &mut NodeCheckCtx<'_>,
    start: KirValId,
    end: KirValId,
    len: KirValId,
    state: KirValId,
) {
    let omega = ctx.omega;
    let usize_operand = |value| {
        omega
            .value_type(value)
            .and_then(|ty| omega.types.get(ty))
            .is_some_and(|ty| matches!(ty, KirType::Usize))
    };
    let state_ok = omega
        .value_type(state)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::State(crate::types::StateKind::Mem)));
    let results = ctx.results;
    let result_ok = results.len() == 1
        && omega
            .value_type(results[0])
            .and_then(|ty| omega.types.get(ty))
            .is_some_and(|ty| matches!(ty, KirType::State(crate::types::StateKind::Mem)));
    if !usize_operand(start)
        || !usize_operand(end)
        || !usize_operand(len)
        || !state_ok
        || !result_ok
    {
        ctx.fail("SliceBoundsCheck requires usize bounds, a mem state, and one mem state result");
    }
}

pub(super) fn slice_make(
    ctx: &mut NodeCheckCtx<'_>,
    ptr: KirValId,
    len: KirValId,
    slice_ty: KirTypeId,
) {
    let omega = ctx.omega;
    let expected = match omega.types.get(slice_ty) {
        Some(KirType::Slice { elem, mutable }) => Some((*elem, *mutable)),
        _ => None,
    };
    let Some((slice_elem, slice_mutable)) = expected else {
        ctx.fail("SliceMake type is not a slice");
        return;
    };
    let ptr_info = omega.value_type(ptr).and_then(|ty| omega.types.get(ty));
    let ptr_ok = match ptr_info {
        Some(KirType::Ptr {
            pointee,
            mutable: true,
        }) => match omega.types.get(*pointee) {
            Some(KirType::Array { elem, .. }) => *elem == slice_elem,
            Some(_) => *pointee == slice_elem,
            None => false,
        },
        Some(KirType::Ptr {
            pointee,
            mutable: false,
        }) => {
            if slice_mutable {
                false
            } else {
                match omega.types.get(*pointee) {
                    Some(KirType::Array { elem, .. }) => *elem == slice_elem,
                    Some(_) => *pointee == slice_elem,
                    None => false,
                }
            }
        }
        _ => false,
    };
    let len_ok = omega
        .value_type(len)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::Usize));
    if !ptr_ok || !len_ok || !ctx.result_matches(&[slice_ty]) {
        ctx.fail("SliceMake pointer, length or result type mismatch");
    }
}

pub(super) fn slice_ptr(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let slice = omega.value_type(value).and_then(|ty| omega.types.get(ty));
    let Some(KirType::Slice { elem, mutable }) = slice else {
        ctx.fail("SlicePtr operand is not a slice");
        return;
    };
    if !ctx.result_matches_kind(|ty| {
        matches!(
            ty,
            KirType::Ptr {
                pointee,
                mutable: result_mutable,
            } if *pointee == *elem && *result_mutable == *mutable
        )
    }) {
        ctx.fail("SlicePtr requires a pointer result");
    }
}

pub(super) fn slice_len(ctx: &mut NodeCheckCtx<'_>, value: KirValId) {
    let omega = ctx.omega;
    let is_slice = omega
        .value_type(value)
        .and_then(|ty| omega.types.get(ty))
        .is_some_and(|ty| matches!(ty, KirType::Slice { .. }));
    if !is_slice || !ctx.result_matches_kind(|ty| matches!(ty, KirType::Usize)) {
        ctx.fail("SliceLen requires a slice operand and usize result");
    }
}

// ---------------------------------------------------------------------------
// Hardware atomics (Sprint 33, tags 81..85). The `state` operand threads
// the memory-state chain (State(Mem) or State(Atomic); the result state
// must carry the same kind) so atomics stay ordered against surrounding
// plain accesses in the RVSDG state graph. Pointees are restricted to
// scalar atomic widths; ordering codes: 0 Relaxed, 1 Acquire, 2 Release,
// 3 AcqRel, 4 SeqCst. Load rejects Release/AcqRel; store rejects
// Acquire/AcqRel (mirrors the C++ memory model).
//
// Sprint 79 parity: this verifier mirrors the KOR-1 `core.atomic` contract.
// `Atomic<T>` widths match the supported set validated by E0619, and the
// load/store ordering exclusions match the static ordering rules of E0620.
// ---------------------------------------------------------------------------

fn atomic_state_kind(omega: &crate::ir::Omega, ty: KirTypeId) -> Option<StateKind> {
    match omega.types.get(ty) {
        Some(KirType::State(kind @ (StateKind::Mem | StateKind::Atomic))) => Some(*kind),
        _ => None,
    }
}

fn atomic_pointee(omega: &crate::ir::Omega, ptr_ty: KirTypeId) -> Option<KirTypeId> {
    let KirType::Ptr { pointee, .. } = omega.types.get(ptr_ty)? else {
        return None;
    };
    let ok = matches!(
        omega.types.get(*pointee),
        Some(
            KirType::Bool
                | KirType::I8
                | KirType::I16
                | KirType::I32
                | KirType::I64
                | KirType::U8
                | KirType::U16
                | KirType::U32
                | KirType::U64
                | KirType::Isize
                | KirType::Usize
                | KirType::Ptr { .. }
        )
    );
    ok.then_some(*pointee)
}

/// 128-bit scalars have no lock-free atomic instruction on x86-64 or AArch64:
/// only a `cmpxchg16b`-style compare-exchange can touch 16 bytes, and KBC has
/// no opcode that promises it. Rejecting these pointees keeps the guarantee
/// honest instead of lowering a 128-bit RMW as two racing 64-bit accesses.
fn reject_wide_atomic(ctx: &mut NodeCheckCtx<'_>, ptr: KirValId, op: &str) -> bool {
    let omega = ctx.omega;
    let wide = omega
        .value_type(ptr)
        .and_then(|ty| omega.types.get(ty))
        .and_then(|ty| match ty {
            KirType::Ptr { pointee, .. } => omega.types.get(*pointee),
            _ => None,
        })
        .is_some_and(|pointee| matches!(pointee, KirType::I128 | KirType::U128));
    if wide {
        ctx.fail(format!(
            "{op} on a 128-bit pointee is not supported: no lock-free 128-bit atomic instruction exists and KBC has no cmpxchg16b opcode"
        ));
    }
    wide
}

fn atomic_value_result_ok(
    omega: &crate::ir::Omega,
    results: &[KirValId],
    state_kind: StateKind,
    pointee: KirTypeId,
    arity: usize,
) -> bool {
    results.len() == arity
        && omega
            .value_type(results[0])
            .is_some_and(|actual| same_type(omega, actual, pointee))
        && omega
            .value_type(results[arity - 1])
            .and_then(|ty| omega.types.get(ty))
            == Some(&KirType::State(state_kind))
}

pub(super) fn atomic_load(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    ordering: u8,
) {
    let omega = ctx.omega;
    if reject_wide_atomic(ctx, ptr, "AtomicLoad") {
        return;
    }
    let state_kind = omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty));
    let pointee = omega
        .value_type(ptr)
        .and_then(|ty| atomic_pointee(omega, ty));
    let ordering_ok = ordering <= 4 && ordering != 2 && ordering != 3;
    let results_ok = match (state_kind, pointee) {
        (Some(kind), Some(pointee)) => atomic_value_result_ok(omega, ctx.results, kind, pointee, 2),
        _ => false,
    };
    if !ordering_ok || !results_ok {
        ctx.fail("AtomicLoad ordering, pointer, or result type mismatch");
    }
}

pub(super) fn atomic_store(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    value: KirValId,
    ordering: u8,
) {
    let omega = ctx.omega;
    if reject_wide_atomic(ctx, ptr, "AtomicStore") {
        return;
    }
    let state_kind = omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty));
    let pointee = omega
        .value_type(ptr)
        .and_then(|ty| atomic_pointee(omega, ty));
    let value_ok = match (pointee, omega.value_type(value)) {
        (Some(pointee), Some(value_ty)) => same_type(omega, value_ty, pointee),
        _ => false,
    };
    let ordering_ok = ordering <= 4 && ordering != 1 && ordering != 3;
    let results_ok = match state_kind {
        Some(kind) => {
            ctx.results.len() == 1
                && omega
                    .value_type(ctx.results[0])
                    .and_then(|ty| omega.types.get(ty))
                    == Some(&KirType::State(kind))
        }
        None => false,
    };
    if !ordering_ok || !value_ok || !results_ok {
        ctx.fail("AtomicStore ordering, pointer, value, or result type mismatch");
    }
}

/// `op` domain: 0 Add, 1 Sub, 2 And, 3 Or, 4 Xor, 5 Xchg (Sprint 79) plus
/// WP10's 6 Nand, 7 Min, 8 Max. Min/Max take their signedness from the
/// pointee type, so they need no extra operand and no separate opcode.
pub(super) fn atomic_rmw(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    value: KirValId,
    op: u8,
    ordering: u8,
) {
    let omega = ctx.omega;
    if reject_wide_atomic(ctx, ptr, "AtomicRmw") {
        return;
    }
    let state_kind = omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty));
    let pointee = omega
        .value_type(ptr)
        .and_then(|ty| atomic_pointee(omega, ty));
    let value_ok = match (pointee, omega.value_type(value)) {
        (Some(pointee), Some(value_ty)) => same_type(omega, value_ty, pointee),
        _ => false,
    };
    let results_ok = match (state_kind, pointee) {
        (Some(kind), Some(pointee)) => atomic_value_result_ok(omega, ctx.results, kind, pointee, 2),
        _ => false,
    };
    if op > 8 || ordering > 4 || !value_ok || !results_ok {
        ctx.fail("AtomicRmw op/ordering, pointer, value, or result type mismatch");
    }
}

pub(super) fn atomic_cas(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    expected: KirValId,
    desired: KirValId,
    ordering: u8,
) {
    atomic_cas_checks(ctx, state, ptr, expected, desired, ordering, "AtomicCas");
}

/// WP10 tag 99. A weak compare-exchange may fail spuriously, which is a
/// lowering obligation on the caller (retry loop) rather than a type
/// difference, so the operand, result and ordering contract is exactly
/// `AtomicCas`.
pub(super) fn atomic_cas_weak(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    expected: KirValId,
    desired: KirValId,
    ordering: u8,
) {
    atomic_cas_checks(
        ctx,
        state,
        ptr,
        expected,
        desired,
        ordering,
        "AtomicCasWeak",
    );
}

fn atomic_cas_checks(
    ctx: &mut NodeCheckCtx<'_>,
    state: KirValId,
    ptr: KirValId,
    expected: KirValId,
    desired: KirValId,
    ordering: u8,
    label: &str,
) {
    let omega = ctx.omega;
    if reject_wide_atomic(ctx, ptr, label) {
        return;
    }
    let state_kind = omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty));
    let pointee = omega
        .value_type(ptr)
        .and_then(|ty| atomic_pointee(omega, ty));
    let operands_ok = pointee.is_some_and(|pointee| {
        omega
            .value_type(expected)
            .is_some_and(|ty| same_type(omega, ty, pointee))
            && omega
                .value_type(desired)
                .is_some_and(|ty| same_type(omega, ty, pointee))
    });
    let results_ok = match (state_kind, pointee) {
        (Some(kind), Some(pointee)) => atomic_value_result_ok(omega, ctx.results, kind, pointee, 2),
        _ => false,
    };
    if ordering > 4 || !operands_ok || !results_ok {
        ctx.fail(format!(
            "{label} ordering, pointer, value, or result type mismatch"
        ));
    }
}

pub(super) fn atomic_fence(ctx: &mut NodeCheckCtx<'_>, state: KirValId, ordering: u8) {
    let omega = ctx.omega;
    let state_kind = omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty));
    let results_ok = match state_kind {
        Some(kind) => {
            ctx.results.len() == 1
                && omega
                    .value_type(ctx.results[0])
                    .and_then(|ty| omega.types.get(ty))
                    == Some(&KirType::State(kind))
        }
        None => false,
    };
    if ordering > 4 || !results_ok {
        ctx.fail("AtomicFence ordering or result type mismatch");
    }
}

/// WP10 shared shape for the state-only ops (tags 100..102): they take no
/// value operands and produce exactly the next state of whichever chain
/// (`Mem` or `Atomic`) they were fed, so the state chain that already
/// orders memory traffic stays unbroken through them.
fn state_passthrough_ok(ctx: &NodeCheckCtx<'_>, state: KirValId) -> bool {
    let omega = ctx.omega;
    match omega
        .value_type(state)
        .and_then(|ty| atomic_state_kind(omega, ty))
    {
        Some(kind) => {
            ctx.results.len() == 1
                && omega
                    .value_type(ctx.results[0])
                    .and_then(|ty| omega.types.get(ty))
                    == Some(&KirType::State(kind))
        }
        None => false,
    }
}

pub(super) fn cpu_pause(ctx: &mut NodeCheckCtx<'_>, state: KirValId) {
    if !state_passthrough_ok(ctx, state) {
        ctx.fail("CpuPause state operand or result type mismatch");
    }
}

pub(super) fn thread_yield(ctx: &mut NodeCheckCtx<'_>, state: KirValId) {
    if !state_passthrough_ok(ctx, state) {
        ctx.fail("ThreadYield state operand or result type mismatch");
    }
}

pub(super) fn atomic_compiler_fence(ctx: &mut NodeCheckCtx<'_>, state: KirValId) {
    if !state_passthrough_ok(ctx, state) {
        ctx.fail("AtomicCompilerFence state operand or result type mismatch");
    }
}
