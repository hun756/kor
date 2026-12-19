#![allow(unsafe_code)]

//! The only module allowed to execute JIT function pointers.

use std::fmt;
use std::sync::{Mutex, OnceLock};

use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncOrDataId, Module, default_libcall_names};
use kor_kir::Omega;

use crate::lower::{compile_and_define, declare_lambdas, lower_module, verify_lowered};
use crate::{CodegenError, host_isa_for};

/// A finalized in-memory module. Keep it alive while calling its functions.
#[repr(C)]
struct KorSlice {
    ptr: *const u8,
    len: usize,
}

pub struct JitCompiledModule {
    module: JITModule,
}

impl fmt::Debug for JitCompiledModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JitCompiledModule")
            .finish_non_exhaustive()
    }
}

pub(crate) fn compile_verified(omega: &Omega) -> Result<JitCompiledModule, CodegenError> {
    let isa = host_isa_for(omega)?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol("kor_rt_alloc", kor_rt_alloc as *const () as *const u8);
    builder.symbol("kor_rt_realloc", kor_rt_realloc as *const () as *const u8);
    builder.symbol("kor_rt_free", kor_rt_free as *const () as *const u8);
    // Sprint 43: infallible aliases the synthesized library thunks
    // bind to (kor1/bind/thunk.kr declares them without `! Alloc`).
    builder.symbol("kor_kabi_alloc", kor_rt_alloc as *const () as *const u8);
    builder.symbol("kor_kabi_free", kor_rt_free as *const () as *const u8);
    // Sprint 44: panic/trap report entry (kor1 kir emits calls to it).
    builder.symbol("kor_rt_trap_at", kor_rt_trap_at as *const () as *const u8);
    builder.symbol("kor_rt_trap_if", kor_rt_trap_if as *const () as *const u8);
    builder.symbol("kor_rt_trap_if2", kor_rt_trap_if2 as *const () as *const u8);
    builder.symbol("kor_rt_now_ns", kor_rt_now_ns as *const () as *const u8);
    builder.symbol("kor_rt_wall_ms", kor_rt_wall_ms as *const () as *const u8);
    builder.symbol("kor_rt_sleep_ms", kor_rt_sleep_ms as *const () as *const u8);
    builder.symbol(
        "kor_rt_diag_emit",
        kor_rt_diag_emit as *const () as *const u8,
    );
    // Sprint 47: TLS KorContext handler stack + DiagCapture shims.
    builder.symbol("kor_rt_ctx_push", kor_rt_ctx_push as *const () as *const u8);
    builder.symbol(
        "kor_rt_ctx_push_ptr",
        kor_rt_ctx_push_ptr as *const () as *const u8,
    );
    builder.symbol("kor_rt_ctx_pop", kor_rt_ctx_pop as *const () as *const u8);
    builder.symbol("kor_rt_ctx_cur", kor_rt_ctx_cur as *const () as *const u8);
    builder.symbol(
        "kor_rt_ctx_depth",
        kor_rt_ctx_depth as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_diag_capture_new",
        kor_rt_diag_capture_new as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_diag_capture_free",
        kor_rt_diag_capture_free as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_diag_capture_count",
        kor_rt_diag_capture_count as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_diag_capture_slot",
        kor_rt_diag_capture_slot as *const () as *const u8,
    );
    builder.symbol("kor_rt_dbg_emit", kor_rt_dbg_emit as *const () as *const u8);
    builder.symbol(
        "kor_rt_fs_remove",
        kor_rt_fs_remove as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_fs_rename",
        kor_rt_fs_rename as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_fs_list_dir",
        kor_rt_fs_list_dir as *const () as *const u8,
    );
    // Sprint 44: test-harness stdout alias (harness source declares
    // this name to avoid clashing with a user sys.rt import).
    builder.symbol(
        "kor_test_write_stdout",
        kor_rt_write_stdout as *const () as *const u8,
    );
    builder.symbol(
        "kor_alloc_aligned",
        kor_alloc_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_realloc_aligned",
        kor_realloc_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_free_aligned",
        kor_free_aligned as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_write_stdout",
        kor_rt_write_stdout as *const () as *const u8,
    );
    builder.symbol("kor_rt_memset", kor_rt_memset as *const () as *const u8);
    builder.symbol("kor_rt_memmove", kor_rt_memmove as *const () as *const u8);
    builder.symbol("memcpy", libc_memcpy as *const () as *const u8);
    builder.symbol("memmove", libc_memmove as *const () as *const u8);
    builder.symbol("memset", libc_memset as *const () as *const u8);
    builder.symbol(
        "kor_rt_write_stderr",
        kor_rt_write_stderr as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_print_i32",
        kor_rt_print_i32 as *const () as *const u8,
    );
    builder.symbol("kor_rt_blake3", kor_rt_blake3 as *const () as *const u8);
    builder.symbol(
        "kor_rt_env_is_set",
        kor_rt_env_is_set as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_mkdir_all",
        kor_rt_mkdir_all as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_mutex_new",
        kor_rt_mutex_new as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_mutex_lock",
        kor_rt_mutex_lock as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_mutex_unlock",
        kor_rt_mutex_unlock as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_mutex_free",
        kor_rt_mutex_free as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_thread_spawn",
        kor_rt_thread_spawn as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_thread_join",
        kor_rt_thread_join as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_thread_yield",
        kor_rt_thread_yield as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_thread_hw_threads",
        kor_rt_thread_hw_threads as *const () as *const u8,
    );
    builder.symbol("kor_rt_argc", kor_rt_argc as *const () as *const u8);
    builder.symbol("kor_rt_argv_len", kor_rt_argv_len as *const () as *const u8);
    builder.symbol(
        "kor_rt_argv_copy",
        kor_rt_argv_copy as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_file_size",
        kor_rt_file_size as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_file_read_into",
        kor_rt_file_read_into as *const () as *const u8,
    );
    // Registered ahead of its first `.kr` declaration: `kor1/sys/fs.kr` exposes
    // only size/read_into today, and the AOT link shim already exports this
    // symbol, so the JIT must match it to keep both backends interchangeable.
    builder.symbol(
        "kor_rt_file_write",
        kor_rt_file_write as *const () as *const u8,
    );
    builder.symbol("kor_rt_is_dir", kor_rt_is_dir as *const () as *const u8);
    builder.symbol(
        "kor_rt_stdin_read",
        kor_rt_stdin_read as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_stdout_write",
        kor_rt_stdout_write as *const () as *const u8,
    );
    builder.symbol(
        "kor_rt_list_kr_files",
        kor_rt_list_kr_files as *const () as *const u8,
    );
    builder.symbol("kor_rt_now_ms", kor_rt_now_ms as *const () as *const u8);
    builder.symbol(
        "kor_rt_cpu_count",
        kor_rt_cpu_count as *const () as *const u8,
    );
    builder.symbol("kor_rt_env_get", kor_rt_env_get as *const () as *const u8);
    builder.symbol("kor_rt_cwd", kor_rt_cwd as *const () as *const u8);
    builder.symbol("kor_rt_str_dup", kor_rt_str_dup as *const () as *const u8);
    for (name, address) in crate::registered_jit_symbols() {
        builder.symbol(name, address);
    }
    let mut module = JITModule::new(builder);
    let tail_set_pre = crate::lower::tail_cc_set(omega);
    let declared = declare_lambdas(&mut module, omega, None, None, &tail_set_pre)?;
    let (func_ids, signatures, tail_set) =
        (declared.func_ids, declared.signatures, declared.tail_set);
    let mut lowered = lower_module(
        &mut module,
        omega,
        &func_ids,
        &signatures,
        &tail_set,
        &crate::lower::LowerOptions::default(),
    )?;
    verify_lowered(omega, &mut lowered, module.isa())?;
    compile_and_define(&mut module, lowered, &func_ids)?;
    module
        .finalize_definitions()
        .map_err(|error| CodegenError::CraneliftError(error.to_string()))?;
    Ok(JitCompiledModule { module })
}

/// Monotonic milliseconds since process start (Sprint 39 Faz 0.2
/// phase timing). Pure: no effect, safe under any layer ceiling.
pub(crate) extern "C" fn kor_rt_now_ms() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_millis().min(i64::MAX as u128) as i64
}

// Sprint 47: fixed-depth TLS KorContext handler stack. A foreign thread
// starts at depth 0; overflow and mismatched pops trap deterministically.
pub(crate) const KOR_CTX_MAX: usize = 32;
const KOR_CTX_DIAG: u32 = 3;
const KOR_DIAG_RING: usize = 256;

struct KorCtxStack {
    channels: [u32; KOR_CTX_MAX],
    handles: [u64; KOR_CTX_MAX],
    len: usize,
}

impl KorCtxStack {
    const fn new() -> Self {
        Self {
            channels: [0; KOR_CTX_MAX],
            handles: [0; KOR_CTX_MAX],
            len: 0,
        }
    }
}

std::thread_local! {
    static KOR_CTX: std::cell::RefCell<KorCtxStack> =
        const { std::cell::RefCell::new(KorCtxStack::new()) };
}

#[repr(C)]
struct KorDiagCapture {
    slots: [u64; KOR_DIAG_RING],
    count: u64,
}

pub(crate) extern "C" fn kor_rt_ctx_push(channel: u32, handle: u64) -> u32 {
    KOR_CTX.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.len >= KOR_CTX_MAX {
            std::process::abort();
        }
        let idx = st.len;
        st.channels[idx] = channel;
        st.handles[idx] = handle;
        st.len = idx + 1;
        st.len as u32
    })
}

pub(crate) extern "C" fn kor_rt_ctx_push_ptr(channel: u32, handle: *const u8) -> u32 {
    kor_rt_ctx_push(channel, handle as usize as u64)
}

pub(crate) extern "C" fn kor_rt_ctx_pop(channel: u32) {
    KOR_CTX.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.len == 0 {
            std::process::abort();
        }
        st.len -= 1;
        if st.channels[st.len] != channel {
            std::process::abort();
        }
    })
}

pub(crate) extern "C" fn kor_rt_ctx_cur(channel: u32) -> u64 {
    KOR_CTX.with(|cell| {
        let st = cell.borrow();
        let mut i = st.len;
        while i > 0 {
            i -= 1;
            if st.channels[i] == channel {
                return st.handles[i];
            }
        }
        0
    })
}

pub(crate) extern "C" fn kor_rt_ctx_depth() -> u32 {
    KOR_CTX.with(|cell| cell.borrow().len as u32)
}

pub(crate) extern "C" fn kor_rt_diag_capture_new() -> u64 {
    let state = Box::new(KorDiagCapture {
        slots: [0u64; KOR_DIAG_RING],
        count: 0,
    });
    Box::into_raw(state) as usize as u64
}

pub(crate) extern "C" fn kor_rt_diag_capture_free(handle: u64) {
    if handle != 0 {
        // SAFETY: handle came from kor_rt_diag_capture_new and is freed once.
        unsafe {
            drop(Box::from_raw(handle as usize as *mut KorDiagCapture));
        }
    }
}

pub(crate) extern "C" fn kor_rt_diag_capture_count(handle: u64) -> u64 {
    if handle == 0 {
        return 0;
    }
    // SAFETY: handle is a live capture pointer from kor_rt_diag_capture_new.
    unsafe { (*((handle as usize) as *const KorDiagCapture)).count }
}

pub(crate) extern "C" fn kor_rt_diag_capture_slot(handle: u64, idx: u32) -> u64 {
    if handle == 0 || (idx as usize) >= KOR_DIAG_RING {
        return 0;
    }
    // SAFETY: handle is a live capture pointer; idx is bounds-checked above.
    unsafe { (*((handle as usize) as *const KorDiagCapture)).slots[idx as usize] }
}

/// Sprint 46: observability ring sink. Zero allocation, fixed-size
/// static ring of (tag hash, value) slots; writes nothing anywhere
/// (pure sink) so `diag.warn` is hermetic and inlinable. Returns void.
/// Sprint 47: when a DiagCapture handler is on the TLS stack, records
/// route into its ring instead (still zero allocation).
pub(crate) extern "C" fn kor_rt_diag_emit(tag_ptr: *const u8, tag_len: usize, val: f64) {
    const RING: usize = 256;
    static SLOTS: std::sync::Mutex<[u64; RING]> = std::sync::Mutex::new([0; RING]);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    if !tag_ptr.is_null() && tag_len > 0 {
        // SAFETY: caller passes a readable tag buffer of `tag_len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(tag_ptr, tag_len) };
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    let bits = val.to_bits() ^ hash;
    let cap_obj = kor_rt_ctx_cur(KOR_CTX_DIAG);
    if cap_obj != 0 {
        // SAFETY: the DIAG channel stores a pointer to the Kor DiagCapture
        // object, whose first u64 field is the KorDiagCapture handle.
        let cap = unsafe { *((cap_obj as usize) as *const u64) };
        if cap != 0 {
            // SAFETY: cap is a live KorDiagCapture pointer.
            unsafe {
                let state = &mut *((cap as usize) as *mut KorDiagCapture);
                let idx = (state.count as usize) & (KOR_DIAG_RING - 1);
                state.slots[idx] = bits;
                state.count += 1;
            }
            return;
        }
    }
    if let Ok(mut slots) = SLOTS.lock() {
        let idx = (hash as usize) & (RING - 1);
        slots[idx] = bits;
    }
}

/// Sprint 46: debug-only stderr line. Emitted calls are stripped at
/// compile time in release mode (KOR_RELEASE=1); this shim is the
/// debug-path sink.
pub(crate) extern "C" fn kor_rt_dbg_emit(msg_ptr: *const u8, msg_len: usize, val: i64) {
    // SAFETY: caller passes a readable message buffer of `msg_len` bytes.
    let msg = if msg_ptr.is_null() || msg_len == 0 {
        ""
    } else {
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(msg_ptr, msg_len) })
            .unwrap_or_default()
    };
    eprintln!("[kor-dbg] {msg} {val}");
}

/// Sprint 45: monotonic nanoseconds since process start.
pub(crate) extern "C" fn kor_rt_now_ns() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

/// Sprint 45: wall-clock Unix epoch milliseconds.
pub(crate) extern "C" fn kor_rt_wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Sprint 45: sleep for the given milliseconds.
pub(crate) extern "C" fn kor_rt_sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Sprint 45: shared fs error mapping (0 ok; -1 NotFound,
/// -2 PermissionDenied, -3 AlreadyExists, -4 IoFailure).
fn kor_fs_err_code(error: &std::io::Error) -> i32 {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => -1,
        ErrorKind::PermissionDenied => -2,
        ErrorKind::AlreadyExists => -3,
        _ => -4,
    }
}

pub(crate) extern "C" fn kor_rt_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -4;
    };
    match std::fs::remove_file(&path) {
        Ok(()) => 0,
        Err(e) => kor_fs_err_code(&e),
    }
}

pub(crate) extern "C" fn kor_rt_fs_rename(
    src_ptr: *const u8,
    src_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
) -> i32 {
    let (Some(src), Some(dst)) = (raw_path(src_ptr, src_len), raw_path(dst_ptr, dst_len)) else {
        return -4;
    };
    match std::fs::rename(&src, &dst) {
        Ok(()) => 0,
        Err(e) => kor_fs_err_code(&e),
    }
}

/// Sprint 45: sorted newline-joined entry names (each name followed
/// by a newline). Null/small buffer returns the needed byte count;
/// errors are negative spec codes.
pub(crate) extern "C" fn kor_rt_fs_list_dir(
    path_ptr: *const u8,
    path_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    let Some(dir) = raw_path(path_ptr, path_len) else {
        return -4;
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => return i64::from(kor_fs_err_code(&e)),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    let mut text = String::new();
    for name in &names {
        text.push_str(name);
        text.push('\n');
    }
    let bytes = text.as_bytes();
    let needed = i64::try_from(bytes.len()).unwrap_or(-4);
    if out_ptr.is_null() || out_cap < bytes.len() {
        return needed;
    }
    // SAFETY: the caller guarantees `out_cap` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, bytes.len()) };
    needed
}

/// Sprint 40 Faz 1.1: hardware thread count for the parallel
/// front-end (`KOR1_JOBS`). Pure: no effect, safe under any ceiling.
pub(crate) extern "C" fn kor_rt_cpu_count() -> u32 {
    std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(1))
        .unwrap_or(1)
}

fn allocation_layout(bytes: usize, align: usize) -> Option<std::alloc::Layout> {
    let align = align.max(1).next_power_of_two();
    std::alloc::Layout::from_size_align(bytes.max(1), align).ok()
}

unsafe extern "C" fn kor_rt_alloc(bytes: usize, align: usize) -> *mut u8 {
    let Some(layout) = allocation_layout(bytes, align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has a non-zero size and a power-of-two alignment.
    unsafe { std::alloc::alloc(layout) }
}

unsafe extern "C" fn kor_rt_realloc(
    ptr: *mut u8,
    old_bytes: usize,
    new_bytes: usize,
    align: usize,
) -> *mut u8 {
    if ptr.is_null() || old_bytes == 0 {
        // SAFETY: the caller is forwarding a valid allocation request.
        return unsafe { kor_rt_alloc(new_bytes, align) };
    }
    if new_bytes == 0 {
        // SAFETY: the pointer and size describe the live allocation.
        unsafe { kor_rt_free(ptr, old_bytes, align) };
        return std::ptr::null_mut();
    }
    let Some(layout) = allocation_layout(old_bytes, align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `ptr` was allocated with the same layout and is still live.
    unsafe { std::alloc::realloc(ptr, layout, new_bytes) }
}

unsafe extern "C" fn kor_rt_free(ptr: *mut u8, bytes: usize, align: usize) {
    if ptr.is_null() || bytes == 0 {
        return;
    }
    let Some(layout) = allocation_layout(bytes, align) else {
        return;
    };
    // SAFETY: `ptr` was allocated with `layout` and is not used afterwards.
    unsafe { std::alloc::dealloc(ptr, layout) };
}

/// Sprint 44: runtime panic/trap report. Prints one clean stderr line
/// (`kor panic[T<code>]: <reason> at <file>:<line>:<col> in <fn>`),
/// flushes, then exits 101. JIT callers reach this through the symbol
/// table; `kor test` runs JIT in a child process precisely so this
/// exit cannot take the runner down with it.
unsafe extern "C" fn kor_rt_trap_at(
    code: u32,
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
    fn_ptr: *const u8,
    fn_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    let reason_static = match code {
        1 => "assertion failed",
        2 => "unwrap on null Option",
        3 => "index out of bounds",
        4 => "integer overflow",
        5 => "division by zero",
        6 => "explicit panic",
        _ => "runtime trap",
    };
    // SAFETY: the caller passes valid UTF-8 slices or zero lengths.
    let msg = if msg_len > 0 && !msg_ptr.is_null() {
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(msg_ptr, msg_len)) }
    } else {
        reason_static
    };
    // SAFETY: same contract as `msg`.
    let func = if fn_len > 0 && !fn_ptr.is_null() {
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(fn_ptr, fn_len)) }
    } else {
        "<unknown>"
    };
    if file_len > 0 && !file_ptr.is_null() {
        // SAFETY: same contract as `msg`.
        let file = unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(file_ptr, file_len))
        };
        eprintln!("kor panic[T{code}]: {msg} at {file}:{line}:{col} in {func}");
    } else {
        eprintln!("kor panic[T{code}]: {msg} at <unknown> in {func}");
    }
    use std::io::Write;
    let _ = std::io::stderr().flush();
    std::process::exit(101);
}

/// Sprint 45: conditional trap report — prints and exits only when
/// `cond` is non-zero. Lets kir guards stay a single cold call with
/// no gamma scaffolding at every bounds/unwrap/assert site.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn kor_rt_trap_if(
    cond: bool,
    code: u32,
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
    fn_ptr: *const u8,
    fn_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    if cond {
        // SAFETY: forwards the caller's valid trap arguments.
        unsafe {
            kor_rt_trap_at(
                code, file_ptr, file_len, line, col, fn_ptr, fn_len, msg_ptr, msg_len,
            )
        };
    }
}

/// Sprint 45: compact conditional trap. `loc` is one rodata blob
/// holding `"<file>\0<fn>"`; the split happens here so guard sites
/// stay a single cold call with deduplicated location strings.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn kor_rt_trap_if2(cond: bool, packed: u64, loc_ptr: *const u8) {
    if !cond {
        return;
    }
    let code = (packed >> 56) as u32;
    let loc_len = ((packed >> 48) & 0xFF) as usize;
    let line = ((packed >> 24) & 0xFF_FFFF) as u32;
    let col = (packed & 0xFF_FFFF) as u32;
    // SAFETY: the caller passes a valid `file\0fn` UTF-8 blob.
    let loc = if loc_ptr.is_null() || loc_len == 0 {
        b"<unknown>\0<unknown>".as_slice()
    } else {
        unsafe { std::slice::from_raw_parts(loc_ptr, loc_len) }
    };
    let split = loc.iter().position(|b| *b == 0).unwrap_or(loc.len());
    let file = String::from_utf8_lossy(&loc[..split]).into_owned();
    let func = if split < loc.len() {
        String::from_utf8_lossy(&loc[split + 1..]).into_owned()
    } else {
        "<unknown>".to_string()
    };
    let reason = match code {
        1 => "assertion failed",
        2 => "unwrap on null Option",
        3 => "index out of bounds",
        4 => "integer overflow",
        5 => "division by zero",
        6 => "explicit panic",
        _ => "runtime trap",
    };
    if file.is_empty() || file == "<unknown>" {
        eprintln!("kor panic[T{code}]: {reason} at <unknown> in {func}");
    } else {
        eprintln!("kor panic[T{code}]: {reason} at {file}:{line}:{col} in {func}");
    }
    use std::io::Write;
    let _ = std::io::stderr().flush();
    std::process::exit(101);
}

/// Aligned-allocation aliases with the `(size, align)` ABI. `std::alloc::Layout`
/// guarantees the alignment on every host OS (including Windows MSVC targets,
/// where it does not go through `_aligned_malloc`).
unsafe extern "C" fn kor_alloc_aligned(size: usize, align: usize) -> *mut u8 {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_alloc(size, align) }
}

unsafe extern "C" fn kor_realloc_aligned(
    ptr: *mut u8,
    old_size: usize,
    new_size: usize,
    align: usize,
) -> *mut u8 {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_realloc(ptr, old_size, new_size, align) }
}

unsafe extern "C" fn kor_free_aligned(ptr: *mut u8, size: usize, align: usize) {
    // SAFETY: forwards to the aligned runtime entry with the same layout.
    unsafe { kor_rt_free(ptr, size, align) }
}

unsafe extern "C" fn kor_rt_memset(ptr: *mut u8, val: i32, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes a writable buffer for exactly `len` bytes.
    unsafe { std::ptr::write_bytes(ptr, val as u8, len) };
}

unsafe extern "C" fn kor_rt_memmove(dst: *mut u8, src: *const u8, len: usize) {
    if dst.is_null() || src.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes overlapping or disjoint buffers of `len` bytes;
    // ptr::copy matches memmove and handles overlap direction-safely.
    unsafe { std::ptr::copy(src, dst, len) };
}

unsafe extern "C" fn libc_memcpy(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    if !dst.is_null() && !src.is_null() && len > 0 {
        // SAFETY: the backend emits memcpy only for non-overlapping buffers.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
    dst
}

unsafe extern "C" fn libc_memmove(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    if !dst.is_null() && !src.is_null() && len > 0 {
        // SAFETY: the caller passes overlapping or disjoint buffers; ptr::copy
        // has memmove semantics.
        unsafe { std::ptr::copy(src, dst, len) };
    }
    dst
}

unsafe extern "C" fn libc_memset(dst: *mut u8, val: i32, len: usize) -> *mut u8 {
    if !dst.is_null() && len > 0 {
        // SAFETY: the caller passes a writable buffer for exactly `len` bytes.
        unsafe { std::ptr::write_bytes(dst, val as u8, len) };
    }
    dst
}

unsafe extern "C" fn kor_rt_write_stdout(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes a readable buffer for exactly `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    let _ = std::io::Write::write_all(&mut stdout, bytes);
    let _ = std::io::Write::flush(&mut stdout);
}

unsafe extern "C" fn kor_rt_write_stderr(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes a readable buffer for exactly `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stderr = std::io::stderr().lock();
    let _ = std::io::Write::write_all(&mut stderr, bytes);
    let _ = std::io::Write::flush(&mut stderr);
}

unsafe extern "C" fn kor_rt_print_i32(value: i32) {
    println!("{value}");
}

// Sprint 35 stdio shims for the native `kor1 lsp` JSON-RPC loop (JIT
// copy; the AOT RUNTIME_SHIM further down carries the same pair).
unsafe extern "C" fn kor_rt_stdin_read(ptr: *mut u8, cap: usize) -> isize {
    if ptr.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: the caller passes a writable buffer for exactly `cap` bytes.
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, cap) };
    let mut stdin = std::io::stdin().lock();
    match std::io::Read::read(&mut stdin, buf) {
        Ok(n) => n as isize,
        Err(_) => -1,
    }
}

unsafe extern "C" fn kor_rt_stdout_write(ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return if len == 0 { 0 } else { -1 };
    }
    // SAFETY: the caller passes a readable buffer for exactly `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    match std::io::Write::write_all(&mut stdout, bytes)
        .and_then(|()| std::io::Write::flush(&mut stdout))
    {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

// Portable BLAKE3-256 (Sprint 32B): textbook implementation used by both
// the JIT runtime below and the AOT RUNTIME_SHIM copy further down. No SIMD,
// no unsafe in the hashing core itself.
const B3_IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
const B3_MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const B3_CHUNK_START: u32 = 1;
const B3_CHUNK_END: u32 = 2;
const B3_PARENT: u32 = 4;
const B3_ROOT: u32 = 8;

fn b3_g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn b3_round(state: &mut [u32; 16], m: &[u32; 16]) {
    b3_g(state, 0, 4, 8, 12, m[0], m[1]);
    b3_g(state, 1, 5, 9, 13, m[2], m[3]);
    b3_g(state, 2, 6, 10, 14, m[4], m[5]);
    b3_g(state, 3, 7, 11, 15, m[6], m[7]);
    b3_g(state, 0, 5, 10, 15, m[8], m[9]);
    b3_g(state, 1, 6, 11, 12, m[10], m[11]);
    b3_g(state, 2, 7, 8, 13, m[12], m[13]);
    b3_g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn b3_permute(m: &mut [u32; 16]) {
    let mut out = [0u32; 16];
    for i in 0..16 {
        out[i] = m[B3_MSG_PERMUTATION[i]];
    }
    *m = out;
}

fn b3_compress(
    cv: &[u32; 8],
    block: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        B3_IV[0],
        B3_IV[1],
        B3_IV[2],
        B3_IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut msg = *block;
    for _ in 0..7 {
        b3_round(&mut state, &msg);
        b3_permute(&mut msg);
    }
    let mut out = [0u32; 16];
    for i in 0..8 {
        out[i] = state[i] ^ state[i + 8];
        out[i + 8] = state[i + 8] ^ cv[i];
    }
    out
}

struct B3Output {
    input_cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl B3Output {
    fn chaining_value(&self) -> [u32; 8] {
        let out = b3_compress(
            &self.input_cv,
            &self.block,
            self.counter,
            self.block_len,
            self.flags,
        );
        out[..8].try_into().unwrap_or([0; 8])
    }
    fn root_digest(&self) -> [u8; 32] {
        let out = b3_compress(
            &self.input_cv,
            &self.block,
            self.counter,
            self.block_len,
            self.flags | B3_ROOT,
        );
        let mut digest = [0u8; 32];
        for (i, word) in out[..8].iter().enumerate() {
            digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        digest
    }
}

struct B3Chunk {
    cv: [u32; 8],
    chunk_counter: u64,
    buf: [u8; 64],
    buf_len: usize,
    blocks: u8,
}

impl B3Chunk {
    fn new(chunk_counter: u64) -> Self {
        Self {
            cv: B3_IV,
            chunk_counter,
            buf: [0; 64],
            buf_len: 0,
            blocks: 0,
        }
    }
    fn len(&self) -> usize {
        usize::from(self.blocks) * 64 + self.buf_len
    }
    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.buf_len == 64 {
                let mut block = [0u32; 16];
                for (word, chunk) in block.iter_mut().zip(self.buf.chunks_exact(4)) {
                    *word = u32::from_le_bytes(chunk.try_into().unwrap_or([0; 4]));
                }
                let start_flag = if self.blocks == 0 { B3_CHUNK_START } else { 0 };
                let out = b3_compress(&self.cv, &block, self.chunk_counter, 64, start_flag);
                self.cv.copy_from_slice(&out[..8]);
                self.blocks += 1;
                self.buf = [0; 64];
                self.buf_len = 0;
            }
            let take = (64 - self.buf_len).min(input.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
        }
    }
    fn output(&self) -> B3Output {
        let mut flags = B3_CHUNK_END;
        if self.blocks == 0 {
            flags |= B3_CHUNK_START;
        }
        let mut block = [0u32; 16];
        for (word, chunk) in block.iter_mut().zip(self.buf.chunks_exact(4)) {
            *word = u32::from_le_bytes(chunk.try_into().unwrap_or([0; 4]));
        }
        B3Output {
            input_cv: self.cv,
            block,
            counter: self.chunk_counter,
            block_len: self.buf_len as u32,
            flags,
        }
    }
}

fn b3_parent_output(left: &[u32; 8], right: &[u32; 8]) -> B3Output {
    let mut block = [0u32; 16];
    block[..8].copy_from_slice(left);
    block[8..].copy_from_slice(right);
    B3Output {
        input_cv: B3_IV,
        block,
        counter: 0,
        block_len: 64,
        flags: B3_PARENT,
    }
}

fn blake3_hash(data: &[u8]) -> [u8; 32] {
    let mut chunk = B3Chunk::new(0);
    let mut stack: Vec<[u32; 8]> = Vec::new();
    let mut input = data;
    while !input.is_empty() {
        if chunk.len() == 1024 {
            let mut cv = chunk.output().chaining_value();
            let mut total_chunks = chunk.chunk_counter + 1;
            chunk = B3Chunk::new(total_chunks);
            while total_chunks & 1 == 0 {
                let left = stack.pop().unwrap_or(B3_IV);
                cv = b3_parent_output(&left, &cv).chaining_value();
                total_chunks >>= 1;
            }
            stack.push(cv);
        }
        let take = (1024 - chunk.len()).min(input.len());
        chunk.update(&input[..take]);
        input = &input[take..];
    }
    let mut out = chunk.output();
    let mut i = stack.len();
    while i > 0 {
        i -= 1;
        out = b3_parent_output(&stack[i], &out.chaining_value());
    }
    out.root_digest()
}

unsafe extern "C" fn kor_rt_blake3(data_ptr: *const u8, data_len: usize, out_ptr: *mut u8) {
    if out_ptr.is_null() {
        return;
    }
    let data: &[u8] = if data_ptr.is_null() || data_len == 0 {
        &[]
    } else {
        // SAFETY: the caller (kor1 runtime) passes a valid data slice and a
        // writable 32-byte output buffer, per the kor_rt_blake3 contract.
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    let digest = blake3_hash(data);
    // SAFETY: out_ptr is writable for 32 bytes per the contract above.
    unsafe { std::ptr::copy_nonoverlapping(digest.as_ptr(), out_ptr, 32) };
}

unsafe extern "C" fn kor_rt_env_is_set(name_ptr: *const u8, name_len: usize) -> i32 {
    if name_ptr.is_null() {
        return 0;
    }
    // SAFETY: name_ptr/name_len describe a valid UTF-8-ish env var name.
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let name = String::from_utf8_lossy(bytes);
    match std::env::var_os(name.as_ref()) {
        Some(value) if !value.is_empty() && value != "0" => 1,
        _ => 0,
    }
}

/// Sprint 40 Faz 1.1: copies an env var value into `out_ptr`
/// (capacity `out_cap` bytes) and returns the byte length actually
/// copied (truncated at capacity), or -1 when unset. Lets kor1 read
/// values like `KOR1_JOBS`, not just presence.
unsafe extern "C" fn kor_rt_env_get(
    name_ptr: *const u8,
    name_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i32 {
    if name_ptr.is_null() || out_ptr.is_null() {
        return -1;
    }
    // SAFETY: name_ptr/name_len describe a valid env var name;
    // out_ptr has room for out_cap bytes per the contract.
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let name = String::from_utf8_lossy(bytes);
    match std::env::var(name.as_ref()) {
        Ok(value) => {
            let raw = value.as_bytes();
            let n = raw.len().min(out_cap);
            // SAFETY: out_ptr writable for out_cap bytes.
            unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), out_ptr, n) };
            i32::try_from(n).unwrap_or(i32::MAX)
        }
        Err(_) => -1,
    }
}

// Sprint 53: std.env shims (JIT copy; the AOT RUNTIME_SHIM further
// down carries the same pair). `kor_rt_cwd` is a size query when
// `out_ptr` is null, otherwise copies the current directory into the
// caller's buffer; negative results are error codes.
unsafe extern "C" fn kor_rt_cwd(out_ptr: *mut u8, out_cap: usize) -> i64 {
    let Ok(cwd) = std::env::current_dir() else {
        return -1;
    };
    let text = cwd.to_string_lossy();
    let raw = text.as_bytes();
    let need = i64::try_from(raw.len()).unwrap_or(-2);
    if out_ptr.is_null() {
        return need;
    }
    if out_cap < raw.len() {
        return -3;
    }
    if !raw.is_empty() {
        // SAFETY: the caller passes a writable buffer of at least
        // `raw.len()` bytes (checked above).
        unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), out_ptr, raw.len()) };
    }
    need
}

// Allocates `max(len + 1, 32)` bytes (matching String's heap layout and
// `kor_rt_free(ptr, cap, 8)`), copies `src_len` bytes and NUL-terminates.
// Returns null on allocation failure or null source.
unsafe extern "C" fn kor_rt_str_dup(src_ptr: *const u8, src_len: usize) -> *mut u8 {
    if src_ptr.is_null() && src_len > 0 {
        return std::ptr::null_mut();
    }
    let cap = if src_len + 1 < 32 { 32 } else { src_len + 1 };
    let Ok(layout) = std::alloc::Layout::from_size_align(cap, 8) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and valid alignment.
    let out = unsafe { std::alloc::alloc(layout) };
    if out.is_null() {
        return std::ptr::null_mut();
    }
    if src_len > 0 {
        // SAFETY: src_ptr readable for src_len bytes; out has cap >= src_len+1
        // bytes.
        unsafe { std::ptr::copy_nonoverlapping(src_ptr, out, src_len) };
    }
    // SAFETY: out has cap > src_len bytes.
    unsafe { *out.add(src_len) = 0 };
    out
}

unsafe extern "C" fn kor_rt_mkdir_all(path_ptr: *const u8, path_len: usize) -> i32 {
    if path_ptr.is_null() {
        return 0;
    }
    // SAFETY: path_ptr/path_len describe a valid UTF-8-ish directory path.
    let bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
    let path = String::from_utf8_lossy(bytes);
    match std::fs::create_dir_all(path.as_ref()) {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

// Sprint 33 native sync shims (JIT copy; the AOT RUNTIME_SHIM further
// down carries an identical copy). `RawOsMutex` is a plain bool under a
// std Mutex+Condvar: guards never cross FFI calls, so nothing is
// forgotten or sent across threads unsoundly.
struct RawOsMutex {
    locked: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

unsafe extern "C" fn kor_rt_mutex_new() -> u64 {
    let mutex = Box::new(RawOsMutex {
        locked: std::sync::Mutex::new(false),
        cv: std::sync::Condvar::new(),
    });
    Box::into_raw(mutex) as usize as u64
}

unsafe extern "C" fn kor_rt_mutex_lock(handle: u64) {
    if handle == 0 {
        return;
    }
    // SAFETY: handle comes from kor_rt_mutex_new and outlives the lock.
    let mutex = unsafe { &*(handle as usize as *const RawOsMutex) };
    let mut guard = match mutex.locked.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    while *guard {
        guard = match mutex.cv.wait(guard) {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    *guard = true;
}

unsafe extern "C" fn kor_rt_mutex_unlock(handle: u64) {
    if handle == 0 {
        return;
    }
    // SAFETY: handle comes from kor_rt_mutex_new and outlives the unlock.
    let mutex = unsafe { &*(handle as usize as *const RawOsMutex) };
    let mut guard = match mutex.locked.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = false;
    mutex.cv.notify_one();
}

unsafe extern "C" fn kor_rt_mutex_free(handle: u64) {
    if handle == 0 {
        return;
    }
    // SAFETY: handle came from kor_rt_mutex_new and is freed exactly once.
    let mutex = unsafe { Box::from_raw(handle as usize as *mut RawOsMutex) };
    drop(mutex);
}

unsafe extern "C" fn kor_rt_thread_spawn(entry: usize, arg: usize) -> u64 {
    if entry == 0 {
        return 0;
    }
    // SAFETY: entry is a kor lambda address obtained via FuncAddr; the
    // worker signature is a single pointer-sized context argument
    // (KIR state values are erased at the machine ABI).
    let func: extern "C" fn(usize) = unsafe { std::mem::transmute(entry) };
    let handle = std::thread::spawn(move || func(arg));
    Box::into_raw(Box::new(handle)) as usize as u64
}

unsafe extern "C" fn kor_rt_thread_join(handle: u64) -> i32 {
    if handle == 0 {
        return -1;
    }
    // SAFETY: handle came from kor_rt_thread_spawn and is joined once.
    let boxed = unsafe { Box::from_raw(handle as usize as *mut std::thread::JoinHandle<()>) };
    match boxed.join() {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

unsafe extern "C" fn kor_rt_thread_yield() {
    std::thread::yield_now();
}

unsafe extern "C" fn kor_rt_thread_hw_threads() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

static JIT_ARGS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn args_store() -> &'static Mutex<Vec<String>> {
    JIT_ARGS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn set_jit_args(args: Vec<String>) {
    if let Ok(mut stored) = args_store().lock() {
        *stored = args;
    }
}

unsafe extern "C" fn kor_rt_argc() -> usize {
    args_store().lock().map(|args| args.len()).unwrap_or(0)
}

unsafe extern "C" fn kor_rt_argv_len(idx: usize) -> usize {
    args_store()
        .lock()
        .ok()
        .and_then(|args| args.get(idx).map(String::len))
        .unwrap_or(0)
}

unsafe extern "C" fn kor_rt_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    if dst.is_null() {
        return 0;
    }
    let Ok(args) = args_store().lock() else {
        return 0;
    };
    let Some(arg) = args.get(idx) else {
        return 0;
    };
    let len = arg.len().min(cap);
    // SAFETY: the caller guarantees `dst` is writable for `cap` bytes and
    // the copy is bounded by `len <= cap`.
    unsafe { std::ptr::copy_nonoverlapping(arg.as_ptr(), dst, len) };
    len
}

fn raw_path(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a readable buffer of at least `len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).ok()?;
    Some(std::path::PathBuf::from(text))
}

unsafe extern "C" fn kor_rt_file_size(path_ptr: *const u8, path_len: usize) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -2;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => i64::try_from(metadata.len()).unwrap_or(-2),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

unsafe extern "C" fn kor_rt_file_read_into(
    path_ptr: *const u8,
    path_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -2;
    };
    if dst.is_null() {
        return -2;
    }
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= cap => {
            // SAFETY: `dst` is writable for `cap` bytes and `bytes.len() <= cap`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
            i64::try_from(bytes.len()).unwrap_or(-2)
        }
        Ok(_) => -3,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

unsafe extern "C" fn kor_rt_file_write(
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> i64 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return -1;
    };
    let bytes = if data_len == 0 {
        &[][..]
    } else {
        if data_ptr.is_null() {
            return -1;
        }
        // SAFETY: the caller passes a readable buffer of exactly `data_len` bytes.
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    match std::fs::write(path, bytes) {
        Ok(()) => i64::try_from(data_len).unwrap_or(-1),
        Err(_) => -1,
    }
}

fn collect_kr_files(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "kr") {
                out.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files
}

unsafe extern "C" fn kor_rt_is_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = raw_path(path_ptr, path_len) else {
        return 0;
    };
    if path.is_dir() { 1 } else { 0 }
}

/// Writes the sorted, newline-separated `.kr` paths under `dir` into `dst`.
/// A null `dst` is a size query and returns the needed byte count; `-1` means
/// the path is not a directory, `-2` an invalid path, `-3` a short buffer.
unsafe extern "C" fn kor_rt_list_kr_files(
    dir_ptr: *const u8,
    dir_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(dir) = raw_path(dir_ptr, dir_len) else {
        return -2;
    };
    if !dir.is_dir() {
        return -1;
    }
    let text = collect_kr_files(&dir).join("\n").into_bytes();
    if dst.is_null() {
        return i64::try_from(text.len()).unwrap_or(-2);
    }
    if cap < text.len() {
        return -3;
    }
    // SAFETY: `dst` is writable for `cap` bytes and `text.len() <= cap`.
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, text.len()) };
    i64::try_from(text.len()).unwrap_or(-2)
}

impl JitCompiledModule {
    /// Returns the finalized machine-code address for a declared lambda.
    ///
    /// The caller must transmute the pointer to the exact ABI signature of the
    /// lambda before calling it.
    pub fn get_fn_ptr(&self, name: &str) -> Result<*const u8, CodegenError> {
        let func_id = match self.module.get_name(name) {
            Some(FuncOrDataId::Func(func_id)) => func_id,
            _ => return Err(CodegenError::SymbolNotFound(name.into())),
        };
        let pointer = self.module.get_finalized_function(func_id);
        if pointer.is_null() {
            Err(CodegenError::SymbolNotFound(name.into()))
        } else {
            Ok(pointer)
        }
    }

    /// Calls a zero-argument to one-`i32` lambda.
    pub fn call_i32_0(&self, name: &str) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls `main(args: Str[])` with a freshly materialized fat-pointer array.
    pub fn call_main_with_args(&self, args: &[String]) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr("main")?;
        let slices = args
            .iter()
            .map(|argument| KorSlice {
                ptr: argument.as_ptr(),
                len: argument.len(),
            })
            .collect::<Vec<_>>();
        // SAFETY: the entry lambda was verified with a single `Slice<Slice<U8>>`
        // parameter, and Cranelift lowered it to `(ptr, len) -> i32`.
        let function: extern "C" fn(*const KorSlice, usize) -> i32 =
            unsafe { std::mem::transmute(pointer) };
        Ok(function(slices.as_ptr(), slices.len()))
    }

    /// Calls a two-`i32` to one-`i32` lambda.
    pub fn call_i32_i32(&self, name: &str, a: i32, b: i32) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I32, I32) -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a, b))
    }

    /// Calls a one-`i32` to one-`i32` lambda.
    pub fn call_i32(&self, name: &str, a: i32) -> Result<i32, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I32) -> I32, and Cranelift finalized that exact function.
        let function: extern "C" fn(i32) -> i32 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a))
    }

    /// Calls a zero-argument to one-`f64` lambda.
    pub fn call_f64_0(&self, name: &str) -> Result<f64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> F64, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> f64 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls a zero-argument to one-`i64` lambda.
    pub fn call_i64_0(&self, name: &str) -> Result<i64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // () -> I64, and Cranelift finalized that exact function.
        let function: extern "C" fn() -> i64 = unsafe { std::mem::transmute(pointer) };
        Ok(function())
    }

    /// Calls a one-`i64` to one-`i64` lambda.
    pub fn call_i64(&self, name: &str, a: i64) -> Result<i64, CodegenError> {
        let pointer = self.get_fn_ptr(name)?;
        // SAFETY: the caller selected a lambda whose KIR signature is
        // (I64) -> I64, and Cranelift finalized that exact function.
        let function: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(pointer) };
        Ok(function(a))
    }
}

// The runtime shim is emitted as Rust source, so it necessarily contains
// `unsafe` text. Keeping it in the crate's one unsafe-allowed module keeps
// `link.rs` free of any unsafe marker for the layer policy check.
pub(crate) const RUNTIME_SHIM: &str = r#"use std::io::{Read, Write};

#[no_mangle]
pub unsafe extern "C" fn kor_rt_alloc(bytes: usize, align: usize) -> *mut u8 {
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(bytes.max(1), align) else {
        return std::ptr::null_mut();
    };
    unsafe { std::alloc::alloc(layout) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_realloc(
    ptr: *mut u8,
    old_bytes: usize,
    new_bytes: usize,
    align: usize,
) -> *mut u8 {
    if ptr.is_null() || old_bytes == 0 {
        return unsafe { kor_rt_alloc(new_bytes, align) };
    }
    if new_bytes == 0 {
        unsafe { kor_rt_free(ptr, old_bytes, align) };
        return std::ptr::null_mut();
    }
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(old_bytes.max(1), align) else {
        return std::ptr::null_mut();
    };
    unsafe { std::alloc::realloc(ptr, layout, new_bytes) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_free(ptr: *mut u8, bytes: usize, align: usize) {
    if ptr.is_null() || bytes == 0 {
        return;
    }
    let align = align.max(1).next_power_of_two();
    let Ok(layout) = std::alloc::Layout::from_size_align(bytes.max(1), align) else {
        return;
    };
    unsafe { std::alloc::dealloc(ptr, layout) };
}

// Sprint 43: infallible aliases for synthesized library thunks.
#[no_mangle]
pub unsafe extern "C" fn kor_kabi_alloc(bytes: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_alloc(bytes, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_kabi_free(ptr: *mut u8, bytes: usize, align: usize) {
    unsafe { kor_rt_free(ptr, bytes, align) }
}

// Sprint 44: runtime panic/trap report (stderr line, then exit 101).
#[no_mangle]
pub unsafe extern "C" fn kor_rt_trap_at(
    code: u32,
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
    fn_ptr: *const u8,
    fn_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    let reason_static = match code {
        1 => "assertion failed",
        2 => "unwrap on null Option",
        3 => "index out of bounds",
        4 => "integer overflow",
        5 => "division by zero",
        6 => "explicit panic",
        _ => "runtime trap",
    };
    let msg = if msg_len > 0 && !msg_ptr.is_null() {
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(msg_ptr, msg_len)) }
    } else {
        reason_static
    };
    let func = if fn_len > 0 && !fn_ptr.is_null() {
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(fn_ptr, fn_len)) }
    } else {
        "<unknown>"
    };
    if file_len > 0 && !file_ptr.is_null() {
        let file = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(file_ptr, file_len)) };
        eprintln!("kor panic[T{code}]: {msg} at {file}:{line}:{col} in {func}");
    } else {
        eprintln!("kor panic[T{code}]: {msg} at <unknown> in {func}");
    }
    let _ = std::io::stderr().flush();
    std::process::exit(101);
}

// Sprint 45: conditional trap report (cold guard call).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kor_rt_trap_if(
    cond: bool,
    code: u32,
    file_ptr: *const u8,
    file_len: usize,
    line: u32,
    col: u32,
    fn_ptr: *const u8,
    fn_len: usize,
    msg_ptr: *const u8,
    msg_len: usize,
) {
    if cond {
        // SAFETY: forwards the caller's valid trap arguments.
        unsafe { kor_rt_trap_at(code, file_ptr, file_len, line, col, fn_ptr, fn_len, msg_ptr, msg_len) };
    }
}

/// Sprint 45: compact conditional trap. `loc` is one rodata blob
/// holding `"<file>\0<fn>"`; the split happens here so guard sites
/// stay a single cold call with deduplicated location strings.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kor_rt_trap_if2(
    cond: bool,
    packed: u64,
    loc_ptr: *const u8,
) {
    if !cond {
        return;
    }
    let code = (packed >> 56) as u32;
    let loc_len = ((packed >> 48) & 0xFF) as usize;
    let line = ((packed >> 24) & 0xFF_FFFF) as u32;
    let col = (packed & 0xFF_FFFF) as u32;
    // SAFETY: the caller passes a valid `file\0fn` UTF-8 blob.
    let loc = if loc_ptr.is_null() || loc_len == 0 {
        b"<unknown>\0<unknown>".as_slice()
    } else {
        unsafe { std::slice::from_raw_parts(loc_ptr, loc_len) }
    };
    let split = loc.iter().position(|b| *b == 0).unwrap_or(loc.len());
    let file = String::from_utf8_lossy(&loc[..split]).into_owned();
    let func = if split < loc.len() {
        String::from_utf8_lossy(&loc[split + 1..]).into_owned()
    } else {
        "<unknown>".to_string()
    };
    let reason = match code {
        1 => "assertion failed",
        2 => "unwrap on null Option",
        3 => "index out of bounds",
        4 => "integer overflow",
        5 => "division by zero",
        6 => "explicit panic",
        _ => "runtime trap",
    };
    if file.is_empty() || file == "<unknown>" {
        eprintln!("kor panic[T{code}]: {reason} at <unknown> in {func}");
    } else {
        eprintln!("kor panic[T{code}]: {reason} at {file}:{line}:{col} in {func}");
    }
    use std::io::Write;
    let _ = std::io::stderr().flush();
    std::process::exit(101);
}

#[no_mangle]
pub unsafe extern "C" fn kor_test_write_stdout(ptr: *const u8, len: usize) {
    unsafe { kor_rt_write_stdout(ptr, len) }
}

#[no_mangle]
pub extern "C" fn kor_rt_now_ms() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_millis().min(i64::MAX as u128) as i64
}

#[no_mangle]
pub extern "C" fn kor_rt_now_ns() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

#[no_mangle]
pub extern "C" fn kor_rt_wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn kor_rt_sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

const KOR_CTX_MAX: usize = 32;
const KOR_CTX_DIAG: u32 = 3;
const KOR_DIAG_RING: usize = 256;

struct KorCtxStack {
    channels: [u32; KOR_CTX_MAX],
    handles: [u64; KOR_CTX_MAX],
    len: usize,
}

impl KorCtxStack {
    const fn new() -> Self {
        Self {
            channels: [0; KOR_CTX_MAX],
            handles: [0; KOR_CTX_MAX],
            len: 0,
        }
    }
}

std::thread_local! {
    static KOR_CTX: std::cell::RefCell<KorCtxStack> =
        const { std::cell::RefCell::new(KorCtxStack::new()) };
}

#[repr(C)]
struct KorDiagCapture {
    slots: [u64; KOR_DIAG_RING],
    count: u64,
}

#[no_mangle]
pub extern "C" fn kor_rt_ctx_push(channel: u32, handle: u64) -> u32 {
    KOR_CTX.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.len >= KOR_CTX_MAX {
            std::process::abort();
        }
        let idx = st.len;
        st.channels[idx] = channel;
        st.handles[idx] = handle;
        st.len = idx + 1;
        st.len as u32
    })
}

#[no_mangle]
pub extern "C" fn kor_rt_ctx_push_ptr(channel: u32, handle: *const u8) -> u32 {
    kor_rt_ctx_push(channel, handle as usize as u64)
}

#[no_mangle]
pub extern "C" fn kor_rt_ctx_pop(channel: u32) {
    KOR_CTX.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.len == 0 {
            std::process::abort();
        }
        st.len -= 1;
        if st.channels[st.len] != channel {
            std::process::abort();
        }
    })
}

#[no_mangle]
pub extern "C" fn kor_rt_ctx_cur(channel: u32) -> u64 {
    KOR_CTX.with(|cell| {
        let st = cell.borrow();
        let mut i = st.len;
        while i > 0 {
            i -= 1;
            if st.channels[i] == channel {
                return st.handles[i];
            }
        }
        0
    })
}

#[no_mangle]
pub extern "C" fn kor_rt_ctx_depth() -> u32 {
    KOR_CTX.with(|cell| cell.borrow().len as u32)
}

#[no_mangle]
pub extern "C" fn kor_rt_diag_capture_new() -> u64 {
    let state = Box::new(KorDiagCapture {
        slots: [0u64; KOR_DIAG_RING],
        count: 0,
    });
    Box::into_raw(state) as usize as u64
}

#[no_mangle]
pub extern "C" fn kor_rt_diag_capture_free(handle: u64) {
    if handle != 0 {
        // SAFETY: handle came from kor_rt_diag_capture_new and is freed once.
        unsafe {
            drop(Box::from_raw(handle as usize as *mut KorDiagCapture));
        }
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_diag_capture_count(handle: u64) -> u64 {
    if handle == 0 {
        return 0;
    }
    // SAFETY: handle is a live capture pointer from kor_rt_diag_capture_new.
    unsafe { (*((handle as usize) as *const KorDiagCapture)).count }
}

#[no_mangle]
pub extern "C" fn kor_rt_diag_capture_slot(handle: u64, idx: u32) -> u64 {
    if handle == 0 || (idx as usize) >= KOR_DIAG_RING {
        return 0;
    }
    // SAFETY: handle is a live capture pointer; idx is bounds-checked above.
    unsafe { (*((handle as usize) as *const KorDiagCapture)).slots[idx as usize] }
}

#[no_mangle]
pub extern "C" fn kor_rt_diag_emit(tag_ptr: *const u8, tag_len: usize, val: f64) {
    const RING: usize = 256;
    static SLOTS: std::sync::Mutex<[u64; RING]> = std::sync::Mutex::new([0; RING]);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    if !tag_ptr.is_null() && tag_len > 0 {
        // SAFETY: caller passes a readable tag buffer of `tag_len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(tag_ptr, tag_len) };
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    let bits = val.to_bits() ^ hash;
    let cap_obj = kor_rt_ctx_cur(KOR_CTX_DIAG);
    if cap_obj != 0 {
        // SAFETY: the DIAG channel stores a pointer to the Kor DiagCapture
        // object, whose first u64 field is the KorDiagCapture handle.
        let cap = unsafe { *((cap_obj as usize) as *const u64) };
        if cap != 0 {
            // SAFETY: cap is a live KorDiagCapture pointer.
            unsafe {
                let state = &mut *((cap as usize) as *mut KorDiagCapture);
                let idx = (state.count as usize) & (KOR_DIAG_RING - 1);
                state.slots[idx] = bits;
                state.count += 1;
            }
            return;
        }
    }
    if let Ok(mut slots) = SLOTS.lock() {
        let idx = (hash as usize) & (RING - 1);
        slots[idx] = bits;
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_dbg_emit(msg_ptr: *const u8, msg_len: usize, val: i64) {
    // SAFETY: caller passes a readable message buffer of `msg_len` bytes.
    let msg = if msg_ptr.is_null() || msg_len == 0 {
        ""
    } else {
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(msg_ptr, msg_len) }).unwrap_or_default()
    };
    eprintln!("[kor-dbg] {msg} {val}");
}

fn kor_fs_err_code(error: &std::io::Error) -> i32 {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => -1,
        ErrorKind::PermissionDenied => -2,
        ErrorKind::AlreadyExists => -3,
        _ => -4,
    }
}

fn kor_raw_path(ptr: *const u8, len: usize) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a valid UTF-8-ish path slice.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

#[no_mangle]
pub extern "C" fn kor_rt_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = kor_raw_path(path_ptr, path_len) else {
        return -4;
    };
    match std::fs::remove_file(&path) {
        Ok(()) => 0,
        Err(e) => kor_fs_err_code(&e),
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_fs_rename(
    src_ptr: *const u8,
    src_len: usize,
    dst_ptr: *const u8,
    dst_len: usize,
) -> i32 {
    let (Some(src), Some(dst)) = (kor_raw_path(src_ptr, src_len), kor_raw_path(dst_ptr, dst_len)) else {
        return -4;
    };
    match std::fs::rename(&src, &dst) {
        Ok(()) => 0,
        Err(e) => kor_fs_err_code(&e),
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_fs_list_dir(
    path_ptr: *const u8,
    path_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64 {
    let Some(dir) = kor_raw_path(path_ptr, path_len) else {
        return -4;
    };
    let entries = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => return i64::from(kor_fs_err_code(&e)),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    let mut text = String::new();
    for name in &names {
        text.push_str(name);
        text.push('\n');
    }
    let bytes = text.as_bytes();
    let needed = i64::try_from(bytes.len()).unwrap_or(-4);
    if out_ptr.is_null() || out_cap < bytes.len() {
        return needed;
    }
    // SAFETY: the caller guarantees `out_cap` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, bytes.len()) };
    needed
}

#[no_mangle]
pub extern "C" fn kor_rt_cpu_count() -> u32 {
    std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(1))
        .unwrap_or(1)
}

#[no_mangle]
pub unsafe extern "C" fn kor_alloc_aligned(size: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_alloc(size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_realloc_aligned(
    ptr: *mut u8,
    old_size: usize,
    new_size: usize,
    align: usize,
) -> *mut u8 {
    unsafe { kor_rt_realloc(ptr, old_size, new_size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_free_aligned(ptr: *mut u8, size: usize, align: usize) {
    unsafe { kor_rt_free(ptr, size, align) }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_memset(ptr: *mut u8, val: i32, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes a writable buffer for exactly `len` bytes.
    unsafe { std::ptr::write_bytes(ptr, val as u8, len) };
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_memmove(dst: *mut u8, src: *const u8, len: usize) {
    if dst.is_null() || src.is_null() || len == 0 {
        return;
    }
    // SAFETY: the caller passes overlapping or disjoint buffers of `len` bytes;
    // ptr::copy matches memmove and handles overlap direction-safely.
    unsafe { std::ptr::copy(src, dst, len) };
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_write_stdout(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(bytes);
    let _ = stdout.flush();
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_write_stderr(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(bytes);
    let _ = stderr.flush();
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_print_i32(value: i32) {
    println!("{value}");
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_stdin_read(ptr: *mut u8, cap: usize) -> isize {
    if ptr.is_null() || cap == 0 {
        return 0;
    }
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, cap) };
    let mut stdin = std::io::stdin().lock();
    match stdin.read(buf) {
        Ok(n) => n as isize,
        Err(_) => -1,
    }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_stdout_write(ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return if len == 0 { 0 } else { -1 };
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

// Portable BLAKE3-256 (Sprint 32B): textbook implementation used by both
// the JIT runtime below and the AOT RUNTIME_SHIM copy further down. No SIMD,
// no unsafe in the hashing core itself.
const B3_IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
const B3_MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const B3_CHUNK_START: u32 = 1;
const B3_CHUNK_END: u32 = 2;
const B3_PARENT: u32 = 4;
const B3_ROOT: u32 = 8;

fn b3_g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn b3_round(state: &mut [u32; 16], m: &[u32; 16]) {
    b3_g(state, 0, 4, 8, 12, m[0], m[1]);
    b3_g(state, 1, 5, 9, 13, m[2], m[3]);
    b3_g(state, 2, 6, 10, 14, m[4], m[5]);
    b3_g(state, 3, 7, 11, 15, m[6], m[7]);
    b3_g(state, 0, 5, 10, 15, m[8], m[9]);
    b3_g(state, 1, 6, 11, 12, m[10], m[11]);
    b3_g(state, 2, 7, 8, 13, m[12], m[13]);
    b3_g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn b3_permute(m: &mut [u32; 16]) {
    let mut out = [0u32; 16];
    for i in 0..16 {
        out[i] = m[B3_MSG_PERMUTATION[i]];
    }
    *m = out;
}

fn b3_compress(cv: &[u32; 8], block: &[u32; 16], counter: u64, block_len: u32, flags: u32) -> [u32; 16] {
    let mut state = [
        cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
        B3_IV[0], B3_IV[1], B3_IV[2], B3_IV[3],
        counter as u32, (counter >> 32) as u32, block_len, flags,
    ];
    let mut msg = *block;
    for _ in 0..7 {
        b3_round(&mut state, &msg);
        b3_permute(&mut msg);
    }
    let mut out = [0u32; 16];
    for i in 0..8 {
        out[i] = state[i] ^ state[i + 8];
        out[i + 8] = state[i + 8] ^ cv[i];
    }
    out
}

struct B3Output {
    input_cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl B3Output {
    fn chaining_value(&self) -> [u32; 8] {
        let out = b3_compress(&self.input_cv, &self.block, self.counter, self.block_len, self.flags);
        out[..8].try_into().unwrap_or([0; 8])
    }
    fn root_digest(&self) -> [u8; 32] {
        let out = b3_compress(
            &self.input_cv,
            &self.block,
            self.counter,
            self.block_len,
            self.flags | B3_ROOT,
        );
        let mut digest = [0u8; 32];
        for (i, word) in out[..8].iter().enumerate() {
            digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        digest
    }
}

struct B3Chunk {
    cv: [u32; 8],
    chunk_counter: u64,
    buf: [u8; 64],
    buf_len: usize,
    blocks: u8,
}

impl B3Chunk {
    fn new(chunk_counter: u64) -> Self {
        Self {
            cv: B3_IV,
            chunk_counter,
            buf: [0; 64],
            buf_len: 0,
            blocks: 0,
        }
    }
    fn len(&self) -> usize {
        usize::from(self.blocks) * 64 + self.buf_len
    }
    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.buf_len == 64 {
                let mut block = [0u32; 16];
                for (word, chunk) in block.iter_mut().zip(self.buf.chunks_exact(4)) {
                    *word = u32::from_le_bytes(
                        chunk.try_into().unwrap_or([0; 4]),
                    );
                }
                let start_flag = if self.blocks == 0 { B3_CHUNK_START } else { 0 };
                let out = b3_compress(&self.cv, &block, self.chunk_counter, 64, start_flag);
                self.cv.copy_from_slice(&out[..8]);
                self.blocks += 1;
                self.buf = [0; 64];
                self.buf_len = 0;
            }
            let take = (64 - self.buf_len).min(input.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
        }
    }
    fn output(&self) -> B3Output {
        let mut flags = B3_CHUNK_END;
        if self.blocks == 0 {
            flags |= B3_CHUNK_START;
        }
        let mut block = [0u32; 16];
        for (word, chunk) in block.iter_mut().zip(self.buf.chunks_exact(4)) {
            *word = u32::from_le_bytes(chunk.try_into().unwrap_or([0; 4]));
        }
        B3Output {
            input_cv: self.cv,
            block,
            counter: self.chunk_counter,
            block_len: self.buf_len as u32,
            flags,
        }
    }
}

fn b3_parent_output(left: &[u32; 8], right: &[u32; 8]) -> B3Output {
    let mut block = [0u32; 16];
    block[..8].copy_from_slice(left);
    block[8..].copy_from_slice(right);
    B3Output {
        input_cv: B3_IV,
        block,
        counter: 0,
        block_len: 64,
        flags: B3_PARENT,
    }
}

fn blake3_hash(data: &[u8]) -> [u8; 32] {
    let mut chunk = B3Chunk::new(0);
    let mut stack: Vec<[u32; 8]> = Vec::new();
    let mut input = data;
    while !input.is_empty() {
        if chunk.len() == 1024 {
            let mut cv = chunk.output().chaining_value();
            let mut total_chunks = chunk.chunk_counter + 1;
            chunk = B3Chunk::new(total_chunks);
            while total_chunks & 1 == 0 {
                let left = stack.pop().unwrap_or(B3_IV);
                cv = b3_parent_output(&left, &cv).chaining_value();
                total_chunks >>= 1;
            }
            stack.push(cv);
        }
        let take = (1024 - chunk.len()).min(input.len());
        chunk.update(&input[..take]);
        input = &input[take..];
    }
    let mut out = chunk.output();
    let mut i = stack.len();
    while i > 0 {
        i -= 1;
        out = b3_parent_output(&stack[i], &out.chaining_value());
    }
    out.root_digest()
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_blake3(data_ptr: *const u8, data_len: usize, out_ptr: *mut u8) {
    if out_ptr.is_null() {
        return;
    }
    let data: &[u8] = if data_ptr.is_null() || data_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    let digest = blake3_hash(data);
    unsafe { std::ptr::copy_nonoverlapping(digest.as_ptr(), out_ptr, 32) };
}

#[no_mangle]
pub extern "C" fn kor_rt_env_is_set(name_ptr: *const u8, name_len: usize) -> i32 {
    if name_ptr.is_null() {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let name = String::from_utf8_lossy(bytes);
    match std::env::var_os(name.as_ref()) {
        Some(value) if !value.is_empty() && value != "0" => 1,
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_env_get(
    name_ptr: *const u8,
    name_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i32 {
    if name_ptr.is_null() || out_ptr.is_null() {
        return -1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let name = String::from_utf8_lossy(bytes);
    match std::env::var(name.as_ref()) {
        Ok(value) => {
            let raw = value.as_bytes();
            let n = raw.len().min(out_cap);
            unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), out_ptr, n) };
            i32::try_from(n).unwrap_or(i32::MAX)
        }
        Err(_) => -1,
    }
}

// Sprint 53: std.env shims (AOT copy; the JIT runtime above carries
// identical bodies).
#[no_mangle]
pub unsafe extern "C" fn kor_rt_cwd(out_ptr: *mut u8, out_cap: usize) -> i64 {
    let Ok(cwd) = std::env::current_dir() else {
        return -1;
    };
    let text = cwd.to_string_lossy();
    let raw = text.as_bytes();
    let need = i64::try_from(raw.len()).unwrap_or(-2);
    if out_ptr.is_null() {
        return need;
    }
    if out_cap < raw.len() {
        return -3;
    }
    if !raw.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), out_ptr, raw.len()) };
    }
    need
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_str_dup(src_ptr: *const u8, src_len: usize) -> *mut u8 {
    if src_ptr.is_null() && src_len > 0 {
        return std::ptr::null_mut();
    }
    let cap = if src_len + 1 < 32 { 32 } else { src_len + 1 };
    let Ok(layout) = std::alloc::Layout::from_size_align(cap, 8) else {
        return std::ptr::null_mut();
    };
    let out = unsafe { std::alloc::alloc(layout) };
    if out.is_null() {
        return std::ptr::null_mut();
    }
    if src_len > 0 {
        unsafe { std::ptr::copy_nonoverlapping(src_ptr, out, src_len) };
    }
    unsafe { *out.add(src_len) = 0 };
    out
}

#[no_mangle]
pub extern "C" fn kor_rt_mkdir_all(path_ptr: *const u8, path_len: usize) -> i32 {
    if path_ptr.is_null() {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
    let path = String::from_utf8_lossy(bytes);
    match std::fs::create_dir_all(path.as_ref()) {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

// Sprint 33 native sync shims (AOT copy; the JIT runtime above carries
// an identical copy). Guards never cross FFI calls.
struct RawOsMutex {
    locked: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
}

#[no_mangle]
pub extern "C" fn kor_rt_mutex_new() -> u64 {
    let mutex = Box::new(RawOsMutex {
        locked: std::sync::Mutex::new(false),
        cv: std::sync::Condvar::new(),
    });
    Box::into_raw(mutex) as usize as u64
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_mutex_lock(handle: u64) {
    if handle == 0 {
        return;
    }
    let mutex = unsafe { &*(handle as usize as *const RawOsMutex) };
    let mut guard = match mutex.locked.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    while *guard {
        guard = match mutex.cv.wait(guard) {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    *guard = true;
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_mutex_unlock(handle: u64) {
    if handle == 0 {
        return;
    }
    let mutex = unsafe { &*(handle as usize as *const RawOsMutex) };
    let mut guard = match mutex.locked.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = false;
    mutex.cv.notify_one();
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_mutex_free(handle: u64) {
    if handle == 0 {
        return;
    }
    let mutex = unsafe { Box::from_raw(handle as usize as *mut RawOsMutex) };
    drop(mutex);
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_thread_spawn(entry: usize, arg: usize) -> u64 {
    if entry == 0 {
        return 0;
    }
    let func: extern "C" fn(usize) = unsafe { std::mem::transmute(entry) };
    let handle = std::thread::spawn(move || func(arg));
    Box::into_raw(Box::new(handle)) as usize as u64
}

#[no_mangle]
pub unsafe extern "C" fn kor_rt_thread_join(handle: u64) -> i32 {
    if handle == 0 {
        return -1;
    }
    let boxed = unsafe { Box::from_raw(handle as usize as *mut std::thread::JoinHandle<()>) };
    match boxed.join() {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_thread_yield() {
    std::thread::yield_now();
}

#[no_mangle]
pub extern "C" fn kor_rt_thread_hw_threads() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}


#[no_mangle]
pub extern "C" fn kor_rt_argc() -> usize {
    std::env::args_os().count()
}

#[no_mangle]
pub extern "C" fn kor_rt_argv_len(idx: usize) -> usize {
    std::env::args_os()
        .nth(idx)
        .map(|argument| argument.to_string_lossy().len())
        .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn kor_rt_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    if dst.is_null() {
        return 0;
    }
    let Some(argument) = std::env::args_os().nth(idx) else {
        return 0;
    };
    let text = argument.to_string_lossy();
    let len = text.len().min(cap);
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, len) };
    len
}

fn shim_path(ptr: *const u8, len: usize) -> Option<std::path::PathBuf> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).ok()?;
    Some(std::path::PathBuf::from(text))
}

#[no_mangle]
pub extern "C" fn kor_rt_file_size(path_ptr: *const u8, path_len: usize) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -2;
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => i64::try_from(metadata.len()).unwrap_or(-2),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_file_read_into(
    path_ptr: *const u8,
    path_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -2;
    };
    if dst.is_null() {
        return -2;
    }
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= cap => {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
            i64::try_from(bytes.len()).unwrap_or(-2)
        }
        Ok(_) => -3,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

#[no_mangle]
pub extern "C" fn kor_rt_file_write(
    path_ptr: *const u8,
    path_len: usize,
    data_ptr: *const u8,
    data_len: usize,
) -> i64 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return -1;
    };
    let bytes = if data_len == 0 {
        &[][..]
    } else {
        if data_ptr.is_null() {
            return -1;
        }
        unsafe { std::slice::from_raw_parts(data_ptr, data_len) }
    };
    match std::fs::write(path, bytes) {
        Ok(()) => i64::try_from(data_len).unwrap_or(-1),
        Err(_) => -1,
    }
}

fn shim_collect_kr_files(dir: &std::path::Path) -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "kr") {
                out.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files
}

#[no_mangle]
pub extern "C" fn kor_rt_is_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    let Some(path) = shim_path(path_ptr, path_len) else {
        return 0;
    };
    if path.is_dir() { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn kor_rt_list_kr_files(
    dir_ptr: *const u8,
    dir_len: usize,
    dst: *mut u8,
    cap: usize,
) -> i64 {
    let Some(dir) = shim_path(dir_ptr, dir_len) else {
        return -2;
    };
    if !dir.is_dir() {
        return -1;
    }
    let text = shim_collect_kr_files(&dir).join("\n").into_bytes();
    if dst.is_null() {
        return i64::try_from(text.len()).unwrap_or(-2);
    }
    if cap < text.len() {
        return -3;
    }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), dst, text.len()) };
    i64::try_from(text.len()).unwrap_or(-2)
}

//__KOR_MAIN__
"#;

pub(crate) const MAIN_WITHOUT_ARGS: &str = r#"
unsafe extern "C" {
    fn kor_entry_main() -> i32;
}

fn main() {
    let code = unsafe { kor_entry_main() };
    std::process::exit(code);
}
"#;

pub(crate) const MAIN_WITH_ARGS: &str = r#"
#[repr(C)]
struct KorSlice {
    ptr: *const u8,
    len: usize,
}

unsafe extern "C" {
    fn kor_entry_main(args_ptr: *const KorSlice, args_len: usize) -> i32;
}

fn main() {
    let owned: Vec<String> = std::env::args().collect();
    let slices: Vec<KorSlice> = owned
        .iter()
        .map(|argument| KorSlice {
            ptr: argument.as_ptr(),
            len: argument.len(),
        })
        .collect();
    let code = unsafe { kor_entry_main(slices.as_ptr(), slices.len()) };
    std::process::exit(code);
}
"#;

#[cfg(test)]
mod tests {
    use kor_base::ContentHash;

    #[test]
    fn portable_blake3_matches_crate() {
        for size in [0usize, 64, 1024, 1025, 3000, 100_000] {
            let data: Vec<u8> = (0..size).map(|i| ((i * 31 + 7) % 251) as u8).collect();
            let expected = *ContentHash::of_bytes(&data).as_bytes();
            let mut out = [0u8; 32];
            // SAFETY: data/out are live for the call.
            unsafe {
                super::kor_rt_blake3(data.as_ptr(), data.len(), out.as_mut_ptr());
            }
            assert_eq!(out, expected, "size {size}");
            assert_eq!(super::blake3_hash(&data), expected, "size {size}");
        }
    }

    #[test]
    fn thread_shim_spawns_and_joins_workers() {
        use std::sync::atomic::{AtomicU64, Ordering};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        extern "C" fn worker(arg: usize) {
            for _ in 0..arg {
                COUNTER.fetch_add(1, Ordering::Relaxed);
                // CAS loop exercises compare_exchange against contention.
                let mut cur = COUNTER.load(Ordering::Relaxed);
                while COUNTER
                    .compare_exchange(cur, cur, Ordering::Acquire, Ordering::Relaxed)
                    .is_err()
                {
                    cur = COUNTER.load(Ordering::Relaxed);
                }
            }
        }

        let entry = worker as *const () as usize;
        let h1 = unsafe { super::kor_rt_thread_spawn(entry, 500) };
        let h2 = unsafe { super::kor_rt_thread_spawn(entry, 500) };
        assert_ne!(h1, 0);
        assert_ne!(h2, 0);
        assert_eq!(unsafe { super::kor_rt_thread_join(h1) }, 0);
        assert_eq!(unsafe { super::kor_rt_thread_join(h2) }, 0);
        assert_eq!(unsafe { super::kor_rt_thread_join(0) }, -1);
        assert!(COUNTER.load(Ordering::Relaxed) >= 1000);
        assert!(unsafe { super::kor_rt_thread_hw_threads() } >= 1);
        unsafe {
            super::kor_rt_thread_yield();
        }
    }

    #[test]
    fn mutex_shim_excludes_and_transfers() {
        use std::sync::atomic::{AtomicU64, Ordering};

        static SUM: AtomicU64 = AtomicU64::new(0);

        extern "C" fn transfer(arg: usize) {
            let handle = arg as u64;
            for _ in 0..1000 {
                unsafe {
                    super::kor_rt_mutex_lock(handle);
                }
                SUM.fetch_add(1, Ordering::Relaxed);
                unsafe {
                    super::kor_rt_mutex_unlock(handle);
                }
            }
        }

        let handle = unsafe { super::kor_rt_mutex_new() };
        assert_ne!(handle, 0);
        let entry = transfer as *const () as usize;
        let h1 = unsafe { super::kor_rt_thread_spawn(entry, handle as usize) };
        let h2 = unsafe { super::kor_rt_thread_spawn(entry, handle as usize) };
        assert_eq!(unsafe { super::kor_rt_thread_join(h1) }, 0);
        assert_eq!(unsafe { super::kor_rt_thread_join(h2) }, 0);
        assert_eq!(SUM.load(Ordering::Relaxed), 2000);
        unsafe {
            super::kor_rt_mutex_free(handle);
        }
    }

    #[test]
    fn simd_ops_jit_and_aot_execute() {
        use kor_kir::builder::KirBuilder;
        use kor_kir::{CallingConv, KirOp, KirType};

        let mut b = KirBuilder::new("simd-jit");
        let f32_ty = b.ty(KirType::F32);
        let f64_ty = b.ty(KirType::F64);
        let u8_ty = b.ty(KirType::U8);
        let u32_ty = b.ty(KirType::U32);
        let i32_ty = b.ty_i32();
        let i64_ty = b.ty(KirType::I64);
        let state_ty = b.ty_state_mem();
        let f32x4 = b.ty(KirType::Simd {
            elem: f32_ty,
            lanes: 4,
        });
        let u32x4 = b.ty(KirType::Simd {
            elem: u32_ty,
            lanes: 4,
        });
        let u8x16 = b.ty(KirType::Simd {
            elem: u8_ty,
            lanes: 16,
        });
        let i64x2 = b.ty(KirType::Simd {
            elem: i64_ty,
            lanes: 2,
        });
        let f64x2 = b.ty(KirType::Simd {
            elem: f64_ty,
            lanes: 2,
        });
        let ptr_f32x4 = b.ty(KirType::Ptr {
            pointee: f32x4,
            mutable: true,
        });

        // Helper lambda: extract lane 2 of a vector parameter (internal
        // v128 ABI crossing, exercised through a real Call).
        let hv = b.alloc_value(f32x4);
        let hs = b.alloc_value(state_ty);
        let hreg = b.begin_region(vec![hv, hs]).unwrap();
        let hext = b
            .emit_op(KirOp::SimdExtract { vec: hv, lane: 2 }, vec![f32_ty])
            .unwrap()[0];
        b.finish_region(hreg, vec![hext, hs]).unwrap();
        let hsig = b.ty_fn_sig(vec![f32x4, state_ty], vec![f32_ty, state_ty]);
        let helper = b.begin_lambda("helper", hsig, CallingConv::Kor);
        let helper = b.finish_lambda(helper, hreg);

        let st0 = b.alloc_value(state_ty);
        let region = b.begin_region(vec![st0]).unwrap();
        let slot = b
            .emit_op(KirOp::StackSlot { elem_ty: f32x4 }, vec![ptr_f32x4])
            .unwrap()[0];
        let c2 = b
            .emit_const_float(f32_ty, u64::from(f32::to_bits(2.0)))
            .unwrap();
        let c3 = b
            .emit_const_float(f32_ty, u64::from(f32::to_bits(3.0)))
            .unwrap();
        let c16 = b
            .emit_const_float(f32_ty, u64::from(f32::to_bits(16.0)))
            .unwrap();
        let c68 = b
            .emit_const_float(f32_ty, u64::from(f32::to_bits(68.0)))
            .unwrap();
        let va = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f32x4,
                    val: c2,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let vb = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f32x4,
                    val: c3,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let sum = b
            .emit_op(
                KirOp::SimdBinary {
                    lhs: va,
                    rhs: vb,
                    op: 0,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let st1 = b
            .emit_op(
                KirOp::SimdStore {
                    state: st0,
                    ptr: slot,
                    vec: sum,
                    aligned: true,
                },
                vec![state_ty],
            )
            .unwrap()[0];
        let loaded = b
            .emit_op(
                KirOp::SimdLoad {
                    state: st1,
                    ptr: slot,
                    simd_ty: f32x4,
                    aligned: true,
                },
                vec![f32x4, state_ty],
            )
            .unwrap();
        let fma = b
            .emit_op(
                KirOp::SimdFma {
                    a: sum,
                    b: vb,
                    c: va,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let v16 = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f32x4,
                    val: c16,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let sq = b
            .emit_op(KirOp::SimdUnary { vec: v16, op: 2 }, vec![f32x4])
            .unwrap()[0];
        let prod = b
            .emit_op(
                KirOp::SimdBinary {
                    lhs: fma,
                    rhs: sq,
                    op: 2,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let v68 = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f32x4,
                    val: c68,
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let mask = b
            .emit_op(
                KirOp::SimdCmp {
                    lhs: prod,
                    rhs: v68,
                    op: 0,
                },
                vec![u32x4],
            )
            .unwrap()[0];
        let sel = b
            .emit_op(
                KirOp::SimdSelect {
                    mask,
                    on_true: prod,
                    on_false: loaded[0],
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let red = b
            .emit_op(KirOp::SimdReduce { vec: sel, op: 0 }, vec![f32_ty])
            .unwrap()[0];
        let red_i = b.emit_op(KirOp::FloatToI32Sat(red), vec![i32_ty]).unwrap()[0];
        let bits = b
            .emit_op(KirOp::SimdBitmask { vec: mask }, vec![u32_ty])
            .unwrap()[0];
        let bits_i = b
            .emit_op(
                KirOp::IntCast {
                    val: bits,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0];
        let ext = b
            .emit_op(KirOp::SimdExtract { vec: prod, lane: 0 }, vec![f32_ty])
            .unwrap()[0];
        let ext_i = b.emit_op(KirOp::FloatToI32Sat(ext), vec![i32_ty]).unwrap()[0];
        let help = b
            .emit_call(helper, vec![sel, loaded[1]], vec![f32_ty, state_ty])
            .unwrap();
        let help_i = b
            .emit_op(KirOp::FloatToI32Sat(help[0]), vec![i32_ty])
            .unwrap()[0];
        let shuf = b
            .emit_op(
                KirOp::SimdShuffle {
                    lhs: sel,
                    rhs: vb,
                    mask_lo: u64::from_le_bytes([4, 5, 6, 7, 4, 5, 6, 7]),
                    mask_hi: u64::from_le_bytes([4, 5, 6, 7, 4, 5, 6, 7]),
                },
                vec![f32x4],
            )
            .unwrap()[0];
        let shuf_ext = b
            .emit_op(KirOp::SimdExtract { vec: shuf, lane: 3 }, vec![f32_ty])
            .unwrap()[0];
        let shuf_i = b
            .emit_op(KirOp::FloatToI32Sat(shuf_ext), vec![i32_ty])
            .unwrap()[0];
        let total = b.emit_add_exact(i32_ty, red_i, bits_i).unwrap();
        let total = b.emit_add_exact(i32_ty, total, ext_i).unwrap();
        let total = b.emit_add_exact(i32_ty, total, help_i).unwrap();
        let total = b.emit_add_exact(i32_ty, total, shuf_i).unwrap();
        // U8x16: splat 'A', cmpEq, bitmask == 65535.
        let uc = b.emit_const_int(u8_ty, 65).unwrap();
        let ua = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: u8x16,
                    val: uc,
                },
                vec![u8x16],
            )
            .unwrap()[0];
        let m8 = b
            .emit_op(
                KirOp::SimdCmp {
                    lhs: ua,
                    rhs: ua,
                    op: 0,
                },
                vec![u8x16],
            )
            .unwrap()[0];
        let bits8 = b
            .emit_op(KirOp::SimdBitmask { vec: m8 }, vec![u32_ty])
            .unwrap()[0];
        let bits8_i = b
            .emit_op(
                KirOp::IntCast {
                    val: bits8,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0];
        let total = b.emit_add_exact(i32_ty, total, bits8_i).unwrap();
        // I64x2: 20 + 22, extract lane 1 == 42.
        let i20 = b.emit_const_int(i64_ty, 20).unwrap();
        let i22 = b.emit_const_int(i64_ty, 22).unwrap();
        let ia = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: i64x2,
                    val: i20,
                },
                vec![i64x2],
            )
            .unwrap()[0];
        let ib = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: i64x2,
                    val: i22,
                },
                vec![i64x2],
            )
            .unwrap()[0];
        let isum = b
            .emit_op(
                KirOp::SimdBinary {
                    lhs: ia,
                    rhs: ib,
                    op: 0,
                },
                vec![i64x2],
            )
            .unwrap()[0];
        let iext = b
            .emit_op(KirOp::SimdExtract { vec: isum, lane: 1 }, vec![i64_ty])
            .unwrap()[0];
        let iext_i = b
            .emit_op(
                KirOp::IntCast {
                    val: iext,
                    dst_ty: i32_ty,
                },
                vec![i32_ty],
            )
            .unwrap()[0];
        let total = b.emit_add_exact(i32_ty, total, iext_i).unwrap();
        // F64x2: 1.5 + 2.5 per lane, reduceSum == 8.0 -> 8.
        let d1 = b.emit_const_float(f64_ty, f64::to_bits(1.5)).unwrap();
        let d2 = b.emit_const_float(f64_ty, f64::to_bits(2.5)).unwrap();
        let da = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f64x2,
                    val: d1,
                },
                vec![f64x2],
            )
            .unwrap()[0];
        let db = b
            .emit_op(
                KirOp::SimdSplat {
                    simd_ty: f64x2,
                    val: d2,
                },
                vec![f64x2],
            )
            .unwrap()[0];
        let dsum = b
            .emit_op(
                KirOp::SimdBinary {
                    lhs: da,
                    rhs: db,
                    op: 0,
                },
                vec![f64x2],
            )
            .unwrap()[0];
        let dred = b
            .emit_op(KirOp::SimdReduce { vec: dsum, op: 0 }, vec![f64_ty])
            .unwrap()[0];
        let dred_i = b.emit_op(KirOp::FloatToI32Sat(dred), vec![i32_ty]).unwrap()[0];
        let total = b.emit_add_exact(i32_ty, total, dred_i).unwrap();
        b.finish_region(region, vec![total, help[1]]).unwrap();
        let sig = b.ty_fn_sig(vec![state_ty], vec![i32_ty, state_ty]);
        let main = b.begin_lambda("main", sig, CallingConv::Kor);
        b.finish_lambda(main, region);
        let omega = b.finish();

        assert!(kor_kir::verify_module(&omega, u64::MAX).is_ok());
        // AOT object emission must succeed (covers ISLE lowering without
        // executing through the linker).
        let object = crate::emit_object(&omega).unwrap();
        assert!(!object.is_empty());
        // JIT execution: 272 + 15 + 68 + 68(helper) + 68(shuffle)
        //              + 65535 + 42 + 8 = 66076.
        let jit = super::compile_verified(&omega).unwrap();
        assert_eq!(jit.call_i32_0("main").unwrap(), 66076);
    }

    #[test]
    fn portable_blake3_empty_vector() {
        let digest = super::blake3_hash(&[]);
        let expected: [u8; 32] = [
            0xaf, 0x13, 0x49, 0xb9, 0xf5, 0xf9, 0xa1, 0xa6, 0xa0, 0x40, 0x4d, 0xea, 0x36, 0xdc,
            0xc9, 0x49, 0x9b, 0xcb, 0x25, 0xc9, 0xad, 0xc1, 0x12, 0xb7, 0xcc, 0x9a, 0x93, 0xca,
            0xe4, 0x1f, 0x32, 0x62,
        ];
        assert_eq!(digest, expected);
    }
}
