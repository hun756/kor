//! Hand-encoded runtime bodies for the wasm32 target (Sprint 48, Faz 1):
//! the bump+freelist allocator behind `kor_rt_alloc`/`kor_rt_free` (also
//! exported as `kor_wasm_alloc`/`kor_wasm_free` and the `kor_kabi_*`
//! aliases), `memory.copy`/`memory.fill` shims, a byte-loop `memeq`, the
//! zero-returning host stubs, and the binary-mode entry wrapper.
//!
//! Memory map (offsets are absolute byte addresses in the single linear
//! memory): `[0, 512)` null guard, a fixed 512-byte KorContext stack in
//! `[512, 1024)`, rodata at 1024, a descending 64 KiB shadow stack whose
//! top is global 0 (`$sp`), and the heap starting at `align16($sp_top)`
//! tracked by global 1 (`$heap_ptr`). Global 2 is the allocator freelist
//! head (0 = empty). Block header layout: `[size:u32, next:u32]`
//! immediately below the returned pointer.

use super::encode::*;

pub(crate) const GLOBAL_SP: u32 = 0;
pub(crate) const GLOBAL_HEAP_PTR: u32 = 1;
pub(crate) const GLOBAL_FREE_HEAD: u32 = 2;

/// Offsets of the runtime functions within the runtime block.
pub(crate) const IDX_ALLOC: usize = 0;
pub(crate) const IDX_FREE: usize = 1;
pub(crate) const IDX_REALLOC: usize = 2;
pub(crate) const IDX_MEMSET: usize = 3;
pub(crate) const IDX_MEMCPY: usize = 4;
pub(crate) const IDX_MEMZERO: usize = 5;
pub(crate) const IDX_MEMEQ: usize = 6;
pub(crate) const IDX_CTX_PUSH: usize = 7;
pub(crate) const IDX_CTX_POP: usize = 8;
pub(crate) const IDX_CTX_CUR: usize = 9;
pub(crate) const IDX_CTX_DEPTH: usize = 10;

// Sprint 51: fixed-depth KorContext handler stack mirroring the native TLS
// stack (channel + u64 handle per entry). Layout inside `[512, 1024)`:
// `+0` length u32, `+8` channels `[u32; 32]`, `+136` handles `[u64; 32]`.
const CTX_BASE: u32 = 512;
const CTX_MAX: i64 = 32;
const CTX_LEN: u32 = CTX_BASE;
const CTX_CH: u32 = CTX_BASE + 8;
const CTX_HANDLE: u32 = CTX_BASE + 136;

fn load32(code: &mut Vec<u8>) {
    code.push(0x28); // i32.load
    memarg(code, 2, 0);
}

fn store32(code: &mut Vec<u8>) {
    code.push(0x36); // i32.store
    memarg(code, 2, 0);
}

fn load64(code: &mut Vec<u8>) {
    code.push(0x29); // i64.load
    memarg(code, 3, 0);
}

fn store64(code: &mut Vec<u8>) {
    code.push(0x37); // i64.store
    memarg(code, 3, 0);
}

fn wrap_i64(code: &mut Vec<u8>) {
    code.push(0xa7); // i32.wrap_i64
}

fn extend_u32(code: &mut Vec<u8>) {
    code.push(0xad); // i64.extend_i32_u
}

/// (params, results) for the runtime functions, in `IDX_*` order.
pub(crate) fn runtime_signatures() -> Vec<(Vec<ValType>, Vec<ValType>)> {
    use ValType::{I32, I64};
    vec![
        (vec![I64, I64], vec![I64]),           // alloc(bytes, align) -> ptr
        (vec![I64, I64, I64], vec![]),         // free(ptr, bytes, align)
        (vec![I64, I64, I64, I64], vec![I64]), // realloc(ptr, old, new, align)
        (vec![I64, I32, I64], vec![]),         // memset(ptr, val, len)
        (vec![I64, I64, I64], vec![]),         // memcpy(dst, src, len)
        (vec![I64, I64], vec![]),              // memzero(ptr, len)
        (vec![I64, I64, I64], vec![I32]),      // memeq(a, b, len) -> i32
        (vec![I32, I64], vec![I32]),           // ctx_push(channel, handle) -> depth
        (vec![I32], vec![]),                   // ctx_pop(channel)
        (vec![I32], vec![I64]),                // ctx_cur(channel) -> handle
        (vec![], vec![I32]),                   // ctx_depth() -> depth
    ]
}

/// Framed bodies for the runtime functions; `base` is the function
/// index of `alloc` (realloc calls alloc/free by absolute index).
pub(crate) fn runtime_bodies(base: u32) -> Vec<Vec<u8>> {
    vec![
        alloc_body(),
        free_body(),
        realloc_body(base + IDX_ALLOC as u32, base + IDX_FREE as u32),
        memset_body(),
        memcpy_body(),
        memzero_body(),
        memeq_body(),
        ctx_push_body(),
        ctx_pop_body(),
        ctx_cur_body(),
        ctx_depth_body(),
    ]
}

fn alloc_body() -> Vec<u8> {
    // locals: 2 size32, 3 align32, 4 blk, 5 cur, 6 nxt, 7 end, 8 memsz, 9 tmp
    use ValType::I32;
    let locals = [I32; 8];
    let mut c: Vec<u8> = Vec::new();
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    local_set(&mut c, 2);
    local_get(&mut c, 1);
    wrap_i64(&mut c);
    local_set(&mut c, 3);
    // size32 == 0 -> 8
    local_get(&mut c, 2);
    c.push(0x45); // i32.eqz
    if_(&mut c);
    i32_const(&mut c, 8);
    local_set(&mut c, 2);
    end(&mut c);
    // align32 < 8 -> 8
    local_get(&mut c, 3);
    i32_const(&mut c, 8);
    c.push(0x49); // i32.lt_s
    if_(&mut c);
    i32_const(&mut c, 8);
    local_set(&mut c, 3);
    end(&mut c);
    // size32 = align8(size32)
    local_get(&mut c, 2);
    i32_const(&mut c, 7);
    c.push(0x6a); // i32.add
    i32_const(&mut c, -8);
    c.push(0x71); // i32.and
    local_set(&mut c, 2);
    // freelist search
    global_get(&mut c, GLOBAL_FREE_HEAD);
    local_set(&mut c, 5);
    block(&mut c);
    loop_(&mut c);
    local_get(&mut c, 5);
    c.push(0x45);
    br_if(&mut c, 1);
    local_get(&mut c, 5);
    i32_const(&mut c, 4);
    c.push(0x6a);
    load32(&mut c);
    local_set(&mut c, 6);
    local_get(&mut c, 5);
    load32(&mut c);
    local_get(&mut c, 2);
    c.push(0x46); // i32.eq
    if_(&mut c);
    // ((cur + 8) & (align32 - 1)) == 0
    local_get(&mut c, 5);
    i32_const(&mut c, 8);
    c.push(0x6a);
    local_get(&mut c, 3);
    i32_const(&mut c, 1);
    c.push(0x6b); // i32.sub
    c.push(0x71);
    c.push(0x45);
    if_(&mut c);
    local_get(&mut c, 6);
    global_set(&mut c, GLOBAL_FREE_HEAD);
    local_get(&mut c, 5);
    i32_const(&mut c, 8);
    c.push(0x6a);
    extend_u32(&mut c);
    return_(&mut c);
    end(&mut c);
    end(&mut c);
    local_get(&mut c, 6);
    local_set(&mut c, 5);
    br(&mut c, 0);
    end(&mut c);
    end(&mut c);
    // blk = align_up(heap_ptr + 8, align32) - 8
    global_get(&mut c, GLOBAL_HEAP_PTR);
    i32_const(&mut c, 8);
    c.push(0x6a);
    local_set(&mut c, 4);
    local_get(&mut c, 3);
    i32_const(&mut c, 1);
    c.push(0x6b);
    local_set(&mut c, 9); // tmp = align - 1
    local_get(&mut c, 4);
    local_get(&mut c, 9);
    c.push(0x6a);
    local_get(&mut c, 9);
    i32_const(&mut c, -1);
    c.push(0x73); // i32.xor (~tmp)
    c.push(0x71);
    local_set(&mut c, 4);
    local_get(&mut c, 4);
    i32_const(&mut c, 8);
    c.push(0x6b);
    local_set(&mut c, 4);
    // end = blk + 8 + size32
    local_get(&mut c, 4);
    i32_const(&mut c, 8);
    c.push(0x6a);
    local_get(&mut c, 2);
    c.push(0x6a);
    local_set(&mut c, 7);
    // memsz = memory.size * 65536
    c.push(0x3f); // memory.size
    c.push(0x00);
    i32_const(&mut c, 65536);
    c.push(0x6c); // i32.mul
    local_set(&mut c, 8);
    local_get(&mut c, 7);
    local_get(&mut c, 8);
    c.push(0x4a); // i32.gt_s
    if_(&mut c);
    local_get(&mut c, 7);
    local_get(&mut c, 8);
    c.push(0x6b);
    i32_const(&mut c, 65535);
    c.push(0x6a);
    i32_const(&mut c, 16);
    c.push(0x76); // i32.shr_u
    local_set(&mut c, 9);
    local_get(&mut c, 9);
    c.push(0x40); // memory.grow
    c.push(0x00);
    i32_const(&mut c, -1);
    c.push(0x46); // i32.eq
    if_(&mut c);
    unreachable(&mut c);
    end(&mut c);
    end(&mut c);
    local_get(&mut c, 7);
    global_set(&mut c, GLOBAL_HEAP_PTR);
    // header: size at blk, next = 0 at blk+4
    local_get(&mut c, 4);
    local_get(&mut c, 2);
    store32(&mut c);
    local_get(&mut c, 4);
    i32_const(&mut c, 4);
    c.push(0x6a);
    i32_const(&mut c, 0);
    store32(&mut c);
    local_get(&mut c, 4);
    i32_const(&mut c, 8);
    c.push(0x6a);
    extend_u32(&mut c);
    return_(&mut c);
    function_body(&locals, &c)
}

fn free_body() -> Vec<u8> {
    // locals: 3 p, 4 blk, 5 sz
    use ValType::I32;
    let locals = [I32; 3];
    let mut c: Vec<u8> = Vec::new();
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    local_set(&mut c, 3);
    local_get(&mut c, 3);
    c.push(0x45);
    if_(&mut c);
    return_(&mut c);
    end(&mut c);
    local_get(&mut c, 3);
    i32_const(&mut c, 8);
    c.push(0x6b);
    local_set(&mut c, 4);
    local_get(&mut c, 1);
    wrap_i64(&mut c);
    local_set(&mut c, 5);
    local_get(&mut c, 5);
    i32_const(&mut c, 7);
    c.push(0x6a);
    i32_const(&mut c, -8);
    c.push(0x71);
    local_set(&mut c, 5);
    local_get(&mut c, 4);
    local_get(&mut c, 5);
    store32(&mut c);
    local_get(&mut c, 4);
    i32_const(&mut c, 4);
    c.push(0x6a);
    global_get(&mut c, GLOBAL_FREE_HEAD);
    store32(&mut c);
    local_get(&mut c, 4);
    global_set(&mut c, GLOBAL_FREE_HEAD);
    function_body(&locals, &c)
}

fn realloc_body(alloc_idx: u32, free_idx: u32) -> Vec<u8> {
    // locals: 4 n(i64), 5 np(i64)
    use ValType::I64;
    let locals = [I64; 2];
    let mut c: Vec<u8> = Vec::new();
    local_get(&mut c, 2);
    local_get(&mut c, 3);
    call(&mut c, alloc_idx);
    local_set(&mut c, 5);
    local_get(&mut c, 1);
    local_get(&mut c, 2);
    c.push(0x53); // i64.lt_s
    if_(&mut c);
    local_get(&mut c, 1);
    local_set(&mut c, 4);
    else_(&mut c);
    local_get(&mut c, 2);
    local_set(&mut c, 4);
    end(&mut c);
    local_get(&mut c, 5);
    wrap_i64(&mut c);
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    local_get(&mut c, 4);
    wrap_i64(&mut c);
    misc(&mut c, 10, &[0, 0]); // memory.copy
    local_get(&mut c, 0);
    local_get(&mut c, 1);
    local_get(&mut c, 3);
    call(&mut c, free_idx);
    local_get(&mut c, 5);
    return_(&mut c);
    function_body(&locals, &c)
}

fn memset_body() -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    local_get(&mut c, 1);
    local_get(&mut c, 2);
    wrap_i64(&mut c);
    misc(&mut c, 11, &[0]); // memory.fill
    function_body(&[], &c)
}

// memory.copy is specified with memmove semantics, so it backs both
// kor_rt_memcpy and kor_rt_memmove (overlapping ranges copy direction-safely).
fn memcpy_body() -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    for p in 0..3 {
        local_get(&mut c, p);
        wrap_i64(&mut c);
    }
    misc(&mut c, 10, &[0, 0]); // memory.copy
    function_body(&[], &c)
}

fn memzero_body() -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    i32_const(&mut c, 0);
    local_get(&mut c, 1);
    wrap_i64(&mut c);
    misc(&mut c, 11, &[0]);
    function_body(&[], &c)
}

fn memeq_body() -> Vec<u8> {
    // locals: 3 i(i32)
    use ValType::I32;
    let locals = [I32];
    let mut c: Vec<u8> = Vec::new();
    i32_const(&mut c, 0);
    local_set(&mut c, 3);
    block(&mut c);
    loop_(&mut c);
    local_get(&mut c, 3);
    local_get(&mut c, 2);
    wrap_i64(&mut c);
    c.push(0x4f); // i32.ge_u
    br_if(&mut c, 1);
    local_get(&mut c, 0);
    wrap_i64(&mut c);
    local_get(&mut c, 3);
    c.push(0x6a);
    c.push(0x2d); // i32.load8_u
    memarg(&mut c, 0, 0);
    local_get(&mut c, 1);
    wrap_i64(&mut c);
    local_get(&mut c, 3);
    c.push(0x6a);
    c.push(0x2d);
    memarg(&mut c, 0, 0);
    c.push(0x47); // i32.ne
    if_(&mut c);
    i32_const(&mut c, 0);
    return_(&mut c);
    end(&mut c);
    local_get(&mut c, 3);
    i32_const(&mut c, 1);
    c.push(0x6a);
    local_set(&mut c, 3);
    br(&mut c, 0);
    end(&mut c);
    end(&mut c);
    i32_const(&mut c, 1);
    return_(&mut c);
    function_body(&locals, &c)
}

fn ctx_push_body() -> Vec<u8> {
    // params: 0 channel(i32), 1 handle(i64); locals: 2 len(i32)
    use ValType::I32;
    let locals = [I32; 1];
    let mut c: Vec<u8> = Vec::new();
    // len = load32(CTX_LEN)
    i32_const(&mut c, i64::from(CTX_LEN));
    load32(&mut c);
    local_set(&mut c, 2);
    // if len >= 32 -> trap
    local_get(&mut c, 2);
    i32_const(&mut c, CTX_MAX);
    c.push(0x4e); // i32.ge_s
    if_(&mut c);
    unreachable(&mut c);
    end(&mut c);
    // channels[len] = channel
    i32_const(&mut c, i64::from(CTX_CH));
    local_get(&mut c, 2);
    i32_const(&mut c, 2);
    c.push(0x74); // i32.shl
    c.push(0x6a); // i32.add
    local_get(&mut c, 0);
    store32(&mut c);
    // handles[len] = handle
    i32_const(&mut c, i64::from(CTX_HANDLE));
    local_get(&mut c, 2);
    i32_const(&mut c, 3);
    c.push(0x74); // i32.shl
    c.push(0x6a); // i32.add
    local_get(&mut c, 1);
    store64(&mut c);
    // len += 1; store; return len
    local_get(&mut c, 2);
    i32_const(&mut c, 1);
    c.push(0x6a); // i32.add
    local_set(&mut c, 2);
    i32_const(&mut c, i64::from(CTX_LEN));
    local_get(&mut c, 2);
    store32(&mut c);
    local_get(&mut c, 2);
    function_body(&locals, &c)
}

fn ctx_pop_body() -> Vec<u8> {
    // param: 0 channel(i32); locals: 1 newlen(i32)
    use ValType::I32;
    let locals = [I32; 1];
    let mut c: Vec<u8> = Vec::new();
    // if len == 0 -> trap
    i32_const(&mut c, i64::from(CTX_LEN));
    load32(&mut c);
    c.push(0x45); // i32.eqz
    if_(&mut c);
    unreachable(&mut c);
    end(&mut c);
    // newlen = len - 1
    i32_const(&mut c, i64::from(CTX_LEN));
    load32(&mut c);
    i32_const(&mut c, 1);
    c.push(0x6b); // i32.sub
    local_set(&mut c, 1);
    // if channels[newlen] != channel -> trap
    i32_const(&mut c, i64::from(CTX_CH));
    local_get(&mut c, 1);
    i32_const(&mut c, 2);
    c.push(0x74); // i32.shl
    c.push(0x6a); // i32.add
    load32(&mut c);
    local_get(&mut c, 0);
    c.push(0x47); // i32.ne
    if_(&mut c);
    unreachable(&mut c);
    end(&mut c);
    // store len = newlen
    i32_const(&mut c, i64::from(CTX_LEN));
    local_get(&mut c, 1);
    store32(&mut c);
    function_body(&locals, &c)
}

fn ctx_cur_body() -> Vec<u8> {
    // param: 0 channel(i32); locals: 1 i(i32)
    use ValType::I32;
    let locals = [I32; 1];
    let mut c: Vec<u8> = Vec::new();
    i32_const(&mut c, i64::from(CTX_LEN));
    load32(&mut c);
    local_set(&mut c, 1);
    block(&mut c);
    loop_(&mut c);
    local_get(&mut c, 1);
    c.push(0x45); // i32.eqz
    br_if(&mut c, 1);
    local_get(&mut c, 1);
    i32_const(&mut c, 1);
    c.push(0x6b); // i32.sub
    local_set(&mut c, 1);
    i32_const(&mut c, i64::from(CTX_CH));
    local_get(&mut c, 1);
    i32_const(&mut c, 2);
    c.push(0x74); // i32.shl
    c.push(0x6a); // i32.add
    load32(&mut c);
    local_get(&mut c, 0);
    c.push(0x46); // i32.eq
    if_(&mut c);
    i32_const(&mut c, i64::from(CTX_HANDLE));
    local_get(&mut c, 1);
    i32_const(&mut c, 3);
    c.push(0x74); // i32.shl
    c.push(0x6a); // i32.add
    load64(&mut c);
    return_(&mut c);
    end(&mut c);
    br(&mut c, 0);
    end(&mut c);
    end(&mut c);
    i64_const(&mut c, 0);
    function_body(&locals, &c)
}

fn ctx_depth_body() -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    i32_const(&mut c, i64::from(CTX_LEN));
    load32(&mut c);
    function_body(&[], &c)
}

/// Body for a host stub: push a zero constant per declared result.
pub(crate) fn stub_body(results: &[ValType]) -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    for ty in results {
        const_zero(&mut c, *ty);
    }
    function_body(&[], &c)
}

/// Body for the binary-mode `main` wrapper: call the entry lambda with
/// zeroed parameters and forward its first result.
pub(crate) fn entry_wrapper_body(entry: u32, param_count: usize, result_count: usize) -> Vec<u8> {
    let mut c: Vec<u8> = Vec::new();
    for _ in 0..param_count {
        i64_const(&mut c, 0);
    }
    call(&mut c, entry);
    for _ in 1..result_count {
        drop_(&mut c);
    }
    function_body(&[], &c)
}
