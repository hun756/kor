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
    builder.symbol("__kor_pal_alloc", jit_pal_alloc as *const () as *const u8);
    builder.symbol(
        "__kor_pal_realloc",
        jit_pal_realloc as *const () as *const u8,
    );
    builder.symbol("__kor_pal_free", jit_pal_free as *const () as *const u8);
    builder.symbol(
        "__kor_pal_write_fd",
        jit_pal_write_fd as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_panic_write",
        jit_pal_panic_write as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_read_fd",
        jit_pal_read_fd as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_env_is_set",
        jit_env_is_set as *const () as *const u8,
    );
    builder.symbol("__kor_pal_env_get", jit_env_get as *const () as *const u8);
    builder.symbol(
        "__kor_pal_save_args",
        jit_pal_save_args as *const () as *const u8,
    );
    builder.symbol("__kor_pal_argc", jit_pal_argc as *const () as *const u8);
    builder.symbol(
        "__kor_pal_argv_len",
        jit_pal_argv_len as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_argv_copy",
        jit_pal_argv_copy as *const () as *const u8,
    );
    builder.symbol("__kor_pal_cwd", kor_rt_cwd as *const () as *const u8);
    builder.symbol(
        "__kor_pal_file_size",
        kor_rt_file_size as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_file_read",
        kor_rt_file_read_into as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_file_write",
        kor_rt_file_write as *const () as *const u8,
    );
    builder.symbol("__kor_pal_is_dir", kor_rt_is_dir as *const () as *const u8);
    builder.symbol(
        "__kor_pal_mkdir_all",
        kor_rt_mkdir_all as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_list_kr_files",
        kor_rt_list_kr_files as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_fs_list_dir",
        kor_rt_fs_list_dir as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_fs_rename",
        kor_rt_fs_rename as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_fs_remove",
        kor_rt_fs_remove as *const () as *const u8,
    );
    builder.symbol("__kor_pal_now_ns", jit_now_ns as *const () as *const u8);
    builder.symbol("__kor_pal_wall_ms", jit_wall_ms as *const () as *const u8);
    builder.symbol(
        "__kor_pal_sleep_ms",
        jit_pal_sleep_ms as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_cpu_count",
        kor_rt_cpu_count as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_host_kind",
        jit_pal_host_kind as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_tls_get",
        jit_pal_tls_get as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_tls_set",
        jit_pal_tls_set as *const () as *const u8,
    );
    builder.symbol("__kor_pal_exit", jit_pal_exit as *const () as *const u8);
    builder.symbol(
        "__kor_pal_thread_spawn",
        jit_thread_spawn_ptr as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_thread_join",
        jit_pal_thread_join as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_thread_yield",
        jit_pal_thread_yield as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_hw_threads",
        kor_rt_thread_hw_threads as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_mutex_new",
        kor_rt_mutex_new as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_mutex_lock",
        kor_rt_mutex_lock as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_mutex_unlock",
        kor_rt_mutex_unlock as *const () as *const u8,
    );
    builder.symbol(
        "__kor_pal_mutex_free",
        kor_rt_mutex_free as *const () as *const u8,
    );
    builder.symbol(
        "_aligned_malloc",
        jit_win_aligned_malloc as *const () as *const u8,
    );
    builder.symbol(
        "_aligned_realloc",
        jit_win_aligned_realloc as *const () as *const u8,
    );
    builder.symbol(
        "_aligned_free",
        jit_win_aligned_free as *const () as *const u8,
    );
    builder.symbol("GetStdHandle", jit_std_handle as *const () as *const u8);
    builder.symbol("WriteFile", jit_write_file as *const () as *const u8);
    builder.symbol("ReadFile", jit_read_file as *const () as *const u8);
    builder.symbol("_write", jit_win_write as *const () as *const u8);
    builder.symbol("ExitProcess", jit_win_exit as *const () as *const u8);
    builder.symbol(
        "QueryPerformanceCounter",
        jit_win_perf_counter as *const () as *const u8,
    );
    builder.symbol(
        "QueryPerformanceFrequency",
        jit_win_perf_freq as *const () as *const u8,
    );
    builder.symbol(
        "GetSystemTimeAsFileTime",
        jit_win_filetime as *const () as *const u8,
    );
    builder.symbol("Sleep", jit_sleep_u32 as *const () as *const u8);
    builder.symbol(
        "GetEnvironmentVariableA",
        jit_win_env_get_a as *const () as *const u8,
    );
    builder.symbol(
        "GetSystemInfo",
        jit_win_system_info as *const () as *const u8,
    );
    builder.symbol(
        "GetCurrentDirectoryA",
        jit_win_cwd as *const () as *const u8,
    );
    builder.symbol(
        "GetFileAttributesA",
        jit_win_attrs as *const () as *const u8,
    );
    builder.symbol(
        "CreateDirectoryA",
        jit_win_create_dir as *const () as *const u8,
    );
    builder.symbol("DeleteFileA", jit_win_delete_file as *const () as *const u8);
    builder.symbol(
        "RemoveDirectoryA",
        jit_win_remove_dir as *const () as *const u8,
    );
    builder.symbol("MoveFileExA", jit_win_move_file as *const () as *const u8);
    builder.symbol("FindFirstFileA", jit_find_first as *const () as *const u8);
    builder.symbol("FindNextFileA", jit_find_next as *const () as *const u8);
    builder.symbol("FindClose", jit_find_close as *const () as *const u8);
    builder.symbol("GetLastError", jit_get_last_error as *const () as *const u8);
    builder.symbol("CreateFileW", jit_create_file_w as *const () as *const u8);
    builder.symbol(
        "GetFileSizeEx",
        jit_get_file_size_ex as *const () as *const u8,
    );
    builder.symbol(
        "GetEnvironmentVariableW",
        jit_win_env_get_w as *const () as *const u8,
    );
    builder.symbol(
        "GetCurrentDirectoryW",
        jit_win_cwd_w as *const () as *const u8,
    );
    builder.symbol(
        "GetFileAttributesW",
        jit_win_attrs_w as *const () as *const u8,
    );
    builder.symbol(
        "CreateDirectoryW",
        jit_win_create_dir_w as *const () as *const u8,
    );
    builder.symbol(
        "DeleteFileW",
        jit_win_delete_file_w as *const () as *const u8,
    );
    builder.symbol(
        "RemoveDirectoryW",
        jit_win_remove_dir_w as *const () as *const u8,
    );
    builder.symbol("MoveFileExW", jit_win_move_file_w as *const () as *const u8);
    builder.symbol("FindFirstFileW", jit_find_first_w as *const () as *const u8);
    builder.symbol("FindNextFileW", jit_find_next_w as *const () as *const u8);
    builder.symbol("fopen", jit_fopen as *const () as *const u8);
    builder.symbol("fclose", jit_fclose as *const () as *const u8);
    builder.symbol("fread", jit_fread as *const () as *const u8);
    builder.symbol("fwrite", jit_fwrite as *const () as *const u8);
    builder.symbol("fseek", jit_fseek as *const () as *const u8);
    builder.symbol("ftell", jit_ftell as *const () as *const u8);
    builder.symbol("TlsAlloc", jit_tls_alloc as *const () as *const u8);
    builder.symbol("TlsGetValue", jit_tls_get_value as *const () as *const u8);
    builder.symbol("TlsSetValue", jit_tls_set_value as *const () as *const u8);
    builder.symbol("TlsFree", jit_tls_free as *const () as *const u8);
    builder.symbol(
        "CreateThread",
        jit_win_thread_create as *const () as *const u8,
    );
    builder.symbol(
        "WaitForSingleObject",
        jit_win_wait as *const () as *const u8,
    );
    builder.symbol("CloseHandle", jit_win_close as *const () as *const u8);
    builder.symbol("SwitchToThread", jit_win_switch as *const () as *const u8);
    builder.symbol(
        "InitializeCriticalSection",
        jit_cs_init as *const () as *const u8,
    );
    builder.symbol(
        "EnterCriticalSection",
        jit_cs_enter as *const () as *const u8,
    );
    builder.symbol(
        "LeaveCriticalSection",
        jit_cs_leave as *const () as *const u8,
    );
    builder.symbol(
        "DeleteCriticalSection",
        jit_cs_delete as *const () as *const u8,
    );
    builder.symbol(
        "aligned_alloc",
        jit_unix_aligned_alloc as *const () as *const u8,
    );
    builder.symbol("free", jit_unix_free as *const () as *const u8);
    builder.symbol("write", jit_unix_write as *const () as *const u8);
    builder.symbol("read", jit_unix_read as *const () as *const u8);
    builder.symbol("_exit", jit_unix_exit as *const () as *const u8);
    builder.symbol("getenv", jit_getenv_ptr as *const () as *const u8);
    builder.symbol("unlink", jit_unlink as *const () as *const u8);
    builder.symbol("rmdir", jit_rmdir as *const () as *const u8);
    builder.symbol("rename", jit_rename as *const () as *const u8);
    builder.symbol("open", jit_open as *const () as *const u8);
    builder.symbol("close", jit_close as *const () as *const u8);
    builder.symbol("fstat", jit_fstat as *const () as *const u8);
    builder.symbol("stat", jit_stat as *const () as *const u8);
    builder.symbol(
        "__errno_location",
        jit_errno_location as *const () as *const u8,
    );
    builder.symbol("pthread_once", jit_pthread_once as *const () as *const u8);
    builder.symbol("renameat", jit_renameat as *const () as *const u8);
    builder.symbol("mkdir", jit_mkdir as *const () as *const u8);
    builder.symbol("getcwd", jit_getcwd as *const () as *const u8);
    builder.symbol("opendir", jit_opendir as *const () as *const u8);
    builder.symbol("readdir", jit_readdir as *const () as *const u8);
    builder.symbol("closedir", jit_closedir as *const () as *const u8);
    builder.symbol("clock_gettime", jit_clock_gettime as *const () as *const u8);
    builder.symbol("nanosleep", jit_nanosleep as *const () as *const u8);
    builder.symbol("sysconf", jit_sysconf as *const () as *const u8);
    builder.symbol(
        "pthread_key_create",
        jit_tls_key_create as *const () as *const u8,
    );
    builder.symbol(
        "pthread_getspecific",
        jit_tls_get_value as *const () as *const u8,
    );
    builder.symbol(
        "pthread_setspecific",
        jit_tls_set_value as *const () as *const u8,
    );
    builder.symbol(
        "pthread_create",
        jit_pthread_create as *const () as *const u8,
    );
    builder.symbol("pthread_join", jit_pthread_join as *const () as *const u8);
    builder.symbol("sched_yield", jit_sched_yield as *const () as *const u8);
    builder.symbol("pthread_mutex_init", jit_cs_init as *const () as *const u8);
    builder.symbol("pthread_mutex_lock", jit_cs_enter as *const () as *const u8);
    builder.symbol(
        "pthread_mutex_unlock",
        jit_cs_leave as *const () as *const u8,
    );
    builder.symbol(
        "pthread_mutex_destroy",
        jit_cs_delete as *const () as *const u8,
    );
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
        Some(_) => 1,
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

// ---------------------------------------------------------------------------
// Sprint 68: canonical `__kor_pal_*` host primitives and target-PAL JIT
// host symbols. Plain Rust ABI functions registered by name in JITBuilder;
// JIT resolves addresses from the symbol table. The AOT compiler shim
// carries its own no_mangle copies of the canonical primitives.
// ---------------------------------------------------------------------------

fn jit_raw_bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if ptr.is_null() && len > 0 {
        return None;
    }
    if len == 0 {
        return Some(&[]);
    }
    // SAFETY: caller provides a readable buffer of len bytes.
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn jit_cstr_bytes(ptr: *const u8) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    loop {
        if i >= 65536 {
            return None;
        }
        // SAFETY: scans a NUL-terminated C string within a bounded window.
        let b = unsafe { *ptr.add(i) };
        if b == 0 {
            return Some(out);
        }
        out.push(b);
        i += 1;
    }
}

fn jit_cstr_string(ptr: *const u8) -> Option<String> {
    let bytes = jit_cstr_bytes(ptr)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn jit_write_fd(fd: i32, ptr: *const u8, len: usize) -> i32 {
    let bytes = match jit_raw_bytes(ptr, len) {
        Some(bytes) => bytes,
        None => return -1,
    };
    if len == 0 {
        return 0;
    }
    let result = if fd == 1 {
        let mut out = std::io::stdout().lock();
        std::io::Write::write_all(&mut out, bytes).and_then(|()| std::io::Write::flush(&mut out))
    } else {
        let mut err = std::io::stderr().lock();
        std::io::Write::write_all(&mut err, bytes).and_then(|()| std::io::Write::flush(&mut err))
    };
    if result.is_ok() { 0 } else { -1 }
}

fn jit_panic_write_fd(fd: i32, ptr: *const u8, len: usize) -> i32 {
    let bytes = match jit_raw_bytes(ptr, len) {
        Some(bytes) => bytes,
        None => return -1,
    };
    if len == 0 {
        return 0;
    }
    let _ = fd;
    let mut err = std::io::stderr().lock();
    let _ = std::io::Write::write_all(&mut err, bytes);
    let _ = std::io::Write::flush(&mut err);
    i32::try_from(len).unwrap_or(i32::MAX)
}

fn jit_read_fd(fd: i32, ptr: *mut u8, cap: usize) -> i32 {
    let _ = fd;
    if ptr.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: caller provides a writable buffer of cap bytes.
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, cap) };
    let mut input = std::io::stdin().lock();
    match std::io::Read::read(&mut input, buf) {
        Ok(n) => i32::try_from(n).unwrap_or(-1),
        Err(_) => -1,
    }
}

fn jit_aligned_alloc(size: usize, align: usize) -> *mut u8 {
    let want = size.max(1);
    let align = align.max(1).next_power_of_two();
    let alloc_align = align.max(16);
    let header = 32usize;
    let total = want + alloc_align + header;
    let Ok(layout) = std::alloc::Layout::from_size_align(total, alloc_align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has nonzero size and valid alignment.
    let base = unsafe { std::alloc::alloc(layout) };
    if base.is_null() {
        return std::ptr::null_mut();
    }
    let base_addr = base as usize;
    let aligned_addr = (base_addr + header + align - 1) & !(align - 1);
    let aligned = aligned_addr as *mut u8;
    // SAFETY: aligned + 32 >= base + header and fits in the allocation.
    unsafe {
        (aligned.sub(header) as *mut usize).write(base_addr);
        (aligned.sub(header - 8) as *mut usize).write(want);
        (aligned.sub(header - 16) as *mut usize).write(total);
        (aligned.sub(header - 24) as *mut usize).write(alloc_align);
    }
    aligned
}

fn jit_aligned_free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: ptr came from jit_aligned_alloc; header sits 32 bytes before.
    unsafe {
        let base_addr = (ptr.sub(32) as *const usize).read();
        let total = (ptr.sub(16) as *const usize).read();
        let alloc_align = (ptr.sub(8) as *const usize).read();
        let base = base_addr as *mut u8;
        if let Ok(layout) = std::alloc::Layout::from_size_align(total, alloc_align) {
            std::alloc::dealloc(base, layout);
        }
    }
}

struct JitPalFile {
    file: std::fs::File,
    pos: u64,
}

fn jit_fopen(path: *const u8, mode: *const u8) -> *mut u8 {
    let Some(path) = jit_cstr_string(path) else {
        return std::ptr::null_mut();
    };
    let mode = jit_cstr_string(mode).unwrap_or_default();
    let writable = mode.contains('w');
    let opened = if writable {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
    } else {
        std::fs::File::open(&path)
    };
    match opened {
        Ok(file) => Box::into_raw(Box::new(JitPalFile { file, pos: 0 })) as *mut u8,
        Err(_) => std::ptr::null_mut(),
    }
}

fn jit_file_of(stream: *mut u8) -> Option<&'static mut JitPalFile> {
    if stream.is_null() {
        return None;
    }
    // SAFETY: stream is a live Box<JitPalFile> returned by jit_fopen.
    Some(unsafe { &mut *(stream as *mut JitPalFile) })
}

fn jit_fclose(stream: *mut u8) -> i32 {
    if stream.is_null() {
        return -1;
    }
    // SAFETY: stream came from Box::into_raw in jit_fopen.
    let _ = unsafe { Box::from_raw(stream as *mut JitPalFile) };
    0
}

fn jit_fread(ptr: *mut u8, size: usize, count: usize, stream: *mut u8) -> usize {
    if ptr.is_null() || size == 0 {
        return 0;
    }
    let Some(handle) = jit_file_of(stream) else {
        return 0;
    };
    let total = size.saturating_mul(count);
    // SAFETY: caller provides a writable buffer of total bytes.
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, total) };
    match std::io::Read::read(&mut handle.file, buf) {
        Ok(n) => {
            handle.pos = handle.pos.saturating_add(n as u64);
            n / size
        }
        Err(_) => 0,
    }
}

fn jit_fwrite(ptr: *const u8, size: usize, count: usize, stream: *mut u8) -> usize {
    let Some(bytes) = jit_raw_bytes(ptr, size.saturating_mul(count)) else {
        return 0;
    };
    let Some(handle) = jit_file_of(stream) else {
        return 0;
    };
    match std::io::Write::write_all(&mut handle.file, bytes) {
        Ok(()) => {
            handle.pos = handle.pos.saturating_add(bytes.len() as u64);
            count
        }
        Err(_) => 0,
    }
}

fn jit_fseek(stream: *mut u8, offset: i64, whence: i32) -> i32 {
    let Some(handle) = jit_file_of(stream) else {
        return -1;
    };
    let base = match whence {
        0 => 0i128,
        1 => handle.pos as i128,
        2 => match std::io::Seek::seek(&mut handle.file, std::io::SeekFrom::End(0)) {
            Ok(pos) => pos as i128,
            Err(_) => return -1,
        },
        _ => return -1,
    };
    let target = base + offset as i128;
    if target < 0 {
        return -1;
    }
    match std::io::Seek::seek(&mut handle.file, std::io::SeekFrom::Start(target as u64)) {
        Ok(pos) => {
            handle.pos = pos;
            0
        }
        Err(_) => -1,
    }
}

fn jit_ftell(stream: *mut u8) -> i64 {
    let Some(handle) = jit_file_of(stream) else {
        return -1;
    };
    match std::io::Seek::seek(&mut handle.file, std::io::SeekFrom::Current(0)) {
        Ok(pos) => {
            handle.pos = pos;
            i64::try_from(pos).unwrap_or(i32::MAX as i64)
        }
        Err(_) => -1,
    }
}

fn jit_env_bytes(name_ptr: *const u8, name_len: usize) -> Option<String> {
    let bytes = jit_raw_bytes(name_ptr, name_len)?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn jit_env_is_set(name_ptr: *const u8, name_len: usize) -> i32 {
    let Some(name) = jit_env_bytes(name_ptr, name_len) else {
        return 0;
    };
    match std::env::var_os(name) {
        Some(_) => 1,
        _ => 0,
    }
}

fn jit_env_get(name_ptr: *const u8, name_len: usize, out_ptr: *mut u8, out_cap: usize) -> i32 {
    if out_ptr.is_null() {
        return -1;
    }
    let Some(name) = jit_env_bytes(name_ptr, name_len) else {
        return -1;
    };
    let Ok(value) = std::env::var(name) else {
        return -1;
    };
    let raw = value.as_bytes();
    let n = raw.len().min(out_cap);
    if n > 0 {
        // SAFETY: out_ptr is writable for out_cap bytes.
        unsafe { std::ptr::copy_nonoverlapping(raw.as_ptr(), out_ptr, n) };
    }
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn jit_getenv_ptr(name: *const u8) -> *mut u8 {
    let Some(name) = jit_cstr_string(name) else {
        return std::ptr::null_mut();
    };
    let Ok(value) = std::env::var(name) else {
        return std::ptr::null_mut();
    };
    let mut bytes = value.into_bytes();
    bytes.push(0);
    let leaked = Box::leak(bytes.into_boxed_slice());
    leaked.as_mut_ptr()
}

fn jit_getcwd(buf: *mut u8, size: usize) -> *mut u8 {
    if buf.is_null() || size == 0 {
        return std::ptr::null_mut();
    }
    let Ok(cwd) = std::env::current_dir() else {
        return std::ptr::null_mut();
    };
    let text = cwd.to_string_lossy();
    let raw = text.as_bytes();
    if raw.len() + 1 > size {
        return std::ptr::null_mut();
    }
    // SAFETY: buf is writable for size bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, raw.len());
        *buf.add(raw.len()) = 0;
    }
    buf
}

struct JitDir {
    entries: Vec<(String, bool)>,
    idx: usize,
    current: Vec<u8>,
}

fn jit_opendir(path: *const u8) -> *mut u8 {
    let Some(path) = jit_cstr_string(path) else {
        return std::ptr::null_mut();
    };
    let Ok(rd) = std::fs::read_dir(&path) else {
        return std::ptr::null_mut();
    };
    let mut entries: Vec<(String, bool)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((name, is_dir));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Box::into_raw(Box::new(JitDir {
        entries,
        idx: 0,
        current: Vec::new(),
    })) as *mut u8
}

fn jit_readdir(dir: *mut u8) -> *mut u8 {
    if dir.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: dir is a live Box<JitDir> returned by jit_opendir.
    let state = unsafe { &mut *(dir as *mut JitDir) };
    if state.idx >= state.entries.len() {
        return std::ptr::null_mut();
    }
    let name = state.entries[state.idx].0.clone();
    state.idx += 1;
    let mut current = vec![0u8; 19];
    current.extend_from_slice(name.as_bytes());
    current.push(0);
    state.current = current;
    state.current.as_mut_ptr()
}

fn jit_closedir(dir: *mut u8) -> i32 {
    if dir.is_null() {
        return -1;
    }
    // SAFETY: dir came from Box::into_raw in jit_opendir.
    let _ = unsafe { Box::from_raw(dir as *mut JitDir) };
    0
}

struct JitFind {
    entries: Vec<(String, bool)>,
    idx: usize,
}

fn jit_fill_find_data(data: *mut u8, entry: &(String, bool)) {
    if data.is_null() {
        return;
    }
    // SAFETY: caller passes a 1024-byte WIN32_FIND_DATAA buffer.
    unsafe {
        std::ptr::write_bytes(data, 0, 1024);
        let attr: u32 = if entry.1 { 0x10 } else { 0x80 };
        (data as *mut u32).write(attr);
        let name = entry.0.as_bytes();
        let n = name.len().min(259);
        std::ptr::copy_nonoverlapping(name.as_ptr(), data.add(44), n);
        *data.add(44 + n) = 0;
    }
}

fn jit_find_first(pattern: *const u8, data: *mut u8) -> *mut u8 {
    let Some(pattern) = jit_cstr_string(pattern) else {
        return std::ptr::null_mut();
    };
    let trimmed = pattern.trim_end_matches(['*', '?', '\\', '/']);
    let dir_path = if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_string()
    };
    let Ok(rd) = std::fs::read_dir(&dir_path) else {
        return std::ptr::null_mut();
    };
    let mut entries: Vec<(String, bool)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((name, is_dir));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.is_empty() {
        return std::ptr::null_mut();
    }
    let mut state = Box::new(JitFind { entries, idx: 0 });
    jit_fill_find_data(data, &state.entries[0]);
    state.idx = 1;
    Box::into_raw(state) as *mut u8
}

fn jit_find_next(handle: *mut u8, data: *mut u8) -> i32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: handle is a live Box<JitFind> from jit_find_first.
    let state = unsafe { &mut *(handle as *mut JitFind) };
    if state.idx >= state.entries.len() {
        return 0;
    }
    let entry = state.entries[state.idx].clone();
    state.idx += 1;
    jit_fill_find_data(data, &entry);
    1
}

fn jit_find_close(handle: *mut u8) -> i32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: handle came from Box::into_raw in jit_find_first.
    let _ = unsafe { Box::from_raw(handle as *mut JitFind) };
    1
}

type JitMutexPair = (Mutex<bool>, std::sync::Condvar);
static JIT_OS_MAP: OnceLock<Mutex<std::collections::HashMap<usize, std::sync::Arc<JitMutexPair>>>> =
    OnceLock::new();

fn jit_os_map() -> &'static Mutex<std::collections::HashMap<usize, std::sync::Arc<JitMutexPair>>> {
    JIT_OS_MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn jit_mutex_init(ptr: *mut u8) -> i32 {
    if ptr.is_null() {
        return -1;
    }
    if let Ok(mut map) = jit_os_map().lock() {
        map.insert(
            ptr as usize,
            std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        );
        0
    } else {
        -1
    }
}

fn jit_mutex_lock_ptr(ptr: *mut u8) -> i32 {
    let Some(pair) = ({
        let Ok(map) = jit_os_map().lock() else {
            return -1;
        };
        map.get(&(ptr as usize)).cloned()
    }) else {
        return -1;
    };
    let mut guard = match pair.0.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    while *guard {
        guard = match pair.1.wait(guard) {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    *guard = true;
    0
}

fn jit_mutex_unlock_ptr(ptr: *mut u8) -> i32 {
    let Some(pair) = ({
        let Ok(map) = jit_os_map().lock() else {
            return -1;
        };
        map.get(&(ptr as usize)).cloned()
    }) else {
        return -1;
    };
    let mut guard = match pair.0.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = false;
    pair.1.notify_one();
    0
}

fn jit_mutex_destroy(ptr: *mut u8) -> i32 {
    if let Ok(mut map) = jit_os_map().lock() {
        map.remove(&(ptr as usize));
    }
    0
}

static JIT_TLS_MAP: OnceLock<
    Mutex<std::collections::HashMap<(std::thread::ThreadId, u32), usize>>,
> = OnceLock::new();
static JIT_TLS_NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn jit_tls_key_create(out: *mut u32, dest: *const u8) -> i32 {
    let _ = dest;
    if out.is_null() {
        return -1;
    }
    let key = JIT_TLS_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: out is writable for one u32.
    unsafe { *out = key };
    0
}

fn jit_tls_map() -> &'static Mutex<std::collections::HashMap<(std::thread::ThreadId, u32), usize>> {
    JIT_TLS_MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn jit_tls_get_key(key: u32) -> usize {
    if let Ok(map) = jit_tls_map().lock() {
        map.get(&(std::thread::current().id(), key))
            .copied()
            .unwrap_or(0)
    } else {
        0
    }
}

fn jit_tls_set_key(key: u32, value: usize) -> i32 {
    if let Ok(mut map) = jit_tls_map().lock() {
        map.insert((std::thread::current().id(), key), value);
        0
    } else {
        -1
    }
}

struct JitThread {
    handle: Option<std::thread::JoinHandle<()>>,
}

fn jit_spawn_thread(start: *const u8, arg: *const u8) -> u64 {
    if start.is_null() {
        return 0;
    }
    // SAFETY: entry is a KOR lambda address with a single pointer-sized arg.
    let func: extern "C" fn(usize) = unsafe { std::mem::transmute(start) };
    let arg_addr = arg as usize;
    let handle = std::thread::spawn(move || func(arg_addr));
    Box::into_raw(Box::new(JitThread {
        handle: Some(handle),
    })) as usize as u64
}

fn jit_thread_box(handle: u64) -> Option<&'static mut JitThread> {
    if handle == 0 {
        return None;
    }
    // SAFETY: handle is a Box<JitThread> pointer allocated by jit_spawn_thread.
    Some(unsafe { &mut *(handle as usize as *mut JitThread) })
}

fn jit_thread_join_ptr(handle: u64) -> i32 {
    if let Some(thread) = jit_thread_box(handle) {
        if let Some(join) = thread.handle.take() {
            return if join.join().is_ok() { 0 } else { -1 };
        }
        return 0;
    }
    -1
}

fn jit_thread_close_ptr(handle: u64) -> i32 {
    if handle == 0 {
        return 0;
    }
    // SAFETY: handle is a single Box<JitThread> allocation.
    let mut thread = unsafe { Box::from_raw(handle as usize as *mut JitThread) };
    if let Some(join) = thread.handle.take() {
        let _ = join.join();
    }
    0
}

fn jit_win_thread_create(
    attr: *const u8,
    stack: usize,
    start: *const u8,
    param: *const u8,
    flags: u32,
    tid: *mut u32,
) -> *mut u8 {
    let _ = (attr, stack, flags);
    if !tid.is_null() {
        // SAFETY: tid is writable for one u32 when non-null.
        unsafe { *tid = 0 };
    }
    jit_spawn_thread(start, param) as usize as *mut u8
}

fn jit_win_wait(handle: *mut u8, ms: u32) -> u32 {
    let _ = ms;
    if handle.is_null() {
        return 0xFFFFFFFF;
    }
    if let Some(thread) = jit_thread_box(handle as usize as u64) {
        if let Some(join) = thread.handle.take() {
            return if join.join().is_ok() { 0 } else { 1 };
        }
        0
    } else {
        0xFFFFFFFF
    }
}

fn jit_win_close(handle: *mut u8) -> i32 {
    if handle.is_null() {
        return 0;
    }
    if jit_wfile_take(handle as usize) {
        return 1;
    }
    // SAFETY: handle is a single Box<JitThread> allocation.
    let mut thread = unsafe { Box::from_raw(handle as *mut JitThread) };
    if let Some(join) = thread.handle.take() {
        let _ = join.join();
    }
    1
}

fn jit_std_handle(which: i32) -> *mut u8 {
    match which {
        -10 => 0x10usize as *mut u8,
        -11 => 0x11usize as *mut u8,
        -12 => 0x12usize as *mut u8,
        _ => 0xFFFFFFFFFFFFFFFFusize as *mut u8,
    }
}

fn jit_write_file(
    handle: *mut u8,
    buf: *const u8,
    n: u32,
    written: *mut u32,
    ov: *const u8,
) -> i32 {
    let _ = ov;
    if handle as usize >= 0x1000 {
        let Some(bytes) = jit_raw_bytes(buf, n as usize) else {
            return 0;
        };
        return if jit_wfile_write(handle as usize, bytes, written) {
            1
        } else {
            0
        };
    }
    let fd = if handle as usize == 0x12 { 2 } else { 1 };
    let rc = jit_write_fd(fd, buf, n as usize);
    if rc < 0 {
        return 0;
    }
    if !written.is_null() {
        // SAFETY: written is writable for one u32.
        unsafe { *written = n };
    }
    1
}

fn jit_read_file(handle: *mut u8, buf: *mut u8, n: u32, got: *mut u32, ov: *const u8) -> i32 {
    let _ = ov;
    if buf.is_null() {
        return 0;
    }
    if handle as usize >= 0x1000 {
        return if jit_wfile_read(handle as usize, buf, n as usize, got) {
            1
        } else {
            0
        };
    }
    // SAFETY: buf is writable for n bytes.
    let slice = unsafe { std::slice::from_raw_parts_mut(buf, n as usize) };
    let mut input = std::io::stdin().lock();
    match std::io::Read::read(&mut input, slice) {
        Ok(count) => {
            if !got.is_null() {
                // SAFETY: got is writable for one u32.
                unsafe { *got = count as u32 };
            }
            1
        }
        Err(_) => 0,
    }
}

fn jit_win_env_get(name: *const u8, buf: *mut u8, size: u32) -> u32 {
    let Some(name_str) = jit_cstr_string(name) else {
        return 0;
    };
    let Ok(value) = std::env::var(name_str) else {
        return 0;
    };
    let raw = value.as_bytes();
    let cap = size as usize;
    if buf.is_null() || cap == 0 {
        return u32::try_from(raw.len() + 1).unwrap_or(u32::MAX);
    }
    let n = raw.len().min(cap.saturating_sub(1));
    // SAFETY: buf writable for size bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    if cap < raw.len() + 1 {
        u32::try_from(raw.len() + 1).unwrap_or(u32::MAX)
    } else {
        u32::try_from(raw.len()).unwrap_or(u32::MAX)
    }
}

fn jit_win_cwd(size: u32, buf: *mut u8) -> u32 {
    let Ok(cwd) = std::env::current_dir() else {
        return 0;
    };
    let text = cwd.to_string_lossy();
    let raw = text.as_bytes();
    let need = raw.len() + 1;
    if !buf.is_null() && size > 0 {
        let cap = size as usize;
        if cap < need {
            return 0;
        }
        // SAFETY: buf writable for size bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, raw.len());
            *buf.add(raw.len()) = 0;
        }
    }
    u32::try_from(need).unwrap_or(u32::MAX)
}

fn jit_path_stat(path: *const u8) -> Option<std::fs::Metadata> {
    let path = jit_cstr_string(path)?;
    std::fs::metadata(path).ok()
}

fn jit_win_attrs(path: *const u8) -> u32 {
    match jit_path_stat(path) {
        Some(meta) if meta.is_dir() => 0x10,
        Some(_) => 0x80,
        None => 0xFFFFFFFF,
    }
}

fn jit_win_create_dir(path: *const u8, sec: *const u8) -> i32 {
    let _ = sec;
    let Some(path) = jit_cstr_string(path) else {
        return 0;
    };
    if std::fs::create_dir(path).is_ok() {
        1
    } else {
        0
    }
}

fn jit_win_delete_file(path: *const u8) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        return 0;
    };
    if std::fs::remove_file(path).is_ok() {
        1
    } else {
        0
    }
}

fn jit_win_remove_dir(path: *const u8) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        return 0;
    };
    if std::fs::remove_dir(path).is_ok() {
        1
    } else {
        0
    }
}

fn jit_win_move_file(src: *const u8, dst: *const u8, flags: u32) -> i32 {
    let _ = flags;
    let (Some(src), Some(dst)) = (jit_cstr_string(src), jit_cstr_string(dst)) else {
        return 0;
    };
    if std::fs::rename(src, dst).is_ok() {
        1
    } else {
        0
    }
}

// --- Windows target-PAL *W shims -------------------------------------
// The direct Windows PAL speaks UTF-16 to the OS; under the JIT these
// shims translate at the boundary and share a small file-handle table
// (ids start at 0x1000, clear of the std-handle sentinels 0x10..0x12).

std::thread_local! {
    static JIT_LAST_ERROR: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn jit_set_last_error(code: u32) {
    JIT_LAST_ERROR.with(|cell| cell.set(code));
}

fn jit_set_last_error_io(error: &std::io::Error) {
    use std::io::ErrorKind;
    let code = error.raw_os_error().map_or_else(
        || match error.kind() {
            ErrorKind::NotFound => 2,
            ErrorKind::PermissionDenied => 5,
            ErrorKind::AlreadyExists => 183,
            _ => 87,
        },
        |c| u32::try_from(c).unwrap_or(u32::MAX),
    );
    jit_set_last_error(code);
}

fn jit_get_last_error() -> u32 {
    JIT_LAST_ERROR.with(|cell| cell.get())
}

fn jit_wide_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    loop {
        // SAFETY: ptr is a NUL-terminated UTF-16 string from the caller.
        let u = unsafe { *ptr.add(i) };
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    Some(String::from_utf16_lossy(&units))
}

fn jit_wide_write(buf: *mut u16, units: &[u16]) {
    // SAFETY: caller guarantees buf capacity for units.len() + NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
        *buf.add(units.len()) = 0;
    }
}

static JIT_WFILE_MAP: OnceLock<Mutex<std::collections::HashMap<usize, std::fs::File>>> =
    OnceLock::new();
static JIT_WFILE_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0x1000);

fn jit_wfile_map() -> &'static Mutex<std::collections::HashMap<usize, std::fs::File>> {
    JIT_WFILE_MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn jit_wfile_insert(file: std::fs::File) -> usize {
    let id = JIT_WFILE_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut map) = jit_wfile_map().lock() {
        map.insert(id, file);
    }
    id
}

fn jit_wfile_take(id: usize) -> bool {
    match jit_wfile_map().lock() {
        Ok(mut map) => map.remove(&id).is_some(),
        Err(_) => false,
    }
}

fn jit_wfile_write(id: usize, bytes: &[u8], written: *mut u32) -> bool {
    let Ok(mut map) = jit_wfile_map().lock() else {
        return false;
    };
    let Some(file) = map.get_mut(&id) else {
        return false;
    };
    match std::io::Write::write_all(file, bytes) {
        Ok(()) => {
            if !written.is_null() {
                // SAFETY: written is writable for one u32.
                unsafe { *written = u32::try_from(bytes.len()).unwrap_or(u32::MAX) };
            }
            true
        }
        Err(e) => {
            jit_set_last_error_io(&e);
            false
        }
    }
}

fn jit_wfile_read(id: usize, buf: *mut u8, n: usize, got: *mut u32) -> bool {
    let Ok(mut map) = jit_wfile_map().lock() else {
        return false;
    };
    let Some(file) = map.get_mut(&id) else {
        return false;
    };
    // SAFETY: buf is writable for n bytes.
    let slice = unsafe { std::slice::from_raw_parts_mut(buf, n) };
    match std::io::Read::read(file, slice) {
        Ok(count) => {
            if !got.is_null() {
                // SAFETY: got is writable for one u32.
                unsafe { *got = u32::try_from(count).unwrap_or(u32::MAX) };
            }
            true
        }
        Err(e) => {
            jit_set_last_error_io(&e);
            false
        }
    }
}

fn jit_create_file_w(
    name: *const u16,
    access: u32,
    _share: u32,
    _sec: *const u8,
    creation: u32,
    _flags: u32,
    _template: *const u8,
) -> *mut u8 {
    let invalid = usize::MAX as *mut u8;
    let Some(path) = jit_wide_string(name) else {
        jit_set_last_error(87);
        return invalid;
    };
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(access & GENERIC_READ != 0)
        .write(access & GENERIC_WRITE != 0);
    match creation {
        2 => {
            opts.create(true).truncate(true);
        }
        4 => {
            opts.create(true);
        }
        5 => {
            opts.truncate(true);
        }
        _ => {}
    }
    match opts.open(&path) {
        Ok(file) => jit_wfile_insert(file) as *mut u8,
        Err(e) => {
            jit_set_last_error_io(&e);
            invalid
        }
    }
}

fn jit_get_file_size_ex(handle: *mut u8, out: *mut i64) -> i32 {
    if out.is_null() {
        return 0;
    }
    let Ok(map) = jit_wfile_map().lock() else {
        return 0;
    };
    let Some(file) = map.get(&(handle as usize)) else {
        jit_set_last_error(6);
        return 0;
    };
    match file.metadata() {
        Ok(meta) => {
            // SAFETY: out is writable for one i64.
            unsafe { *out = i64::try_from(meta.len()).unwrap_or(i64::MAX) };
            1
        }
        Err(e) => {
            jit_set_last_error_io(&e);
            0
        }
    }
}

fn jit_win_env_get_w(name: *const u16, buf: *mut u16, size: u32) -> u32 {
    let Some(name) = jit_wide_string(name) else {
        return 0;
    };
    let Ok(value) = std::env::var(&name) else {
        jit_set_last_error(203);
        return 0;
    };
    let units: Vec<u16> = value.encode_utf16().collect();
    let need = units.len();
    let cap = size as usize;
    if buf.is_null() || cap == 0 {
        return u32::try_from(need + 1).unwrap_or(u32::MAX);
    }
    let copy = need.min(cap.saturating_sub(1));
    jit_wide_write(buf, &units[..copy]);
    if cap < need + 1 {
        u32::try_from(need + 1).unwrap_or(u32::MAX)
    } else {
        u32::try_from(copy).unwrap_or(u32::MAX)
    }
}

fn jit_win_cwd_w(size: u32, buf: *mut u16) -> u32 {
    let Ok(cwd) = std::env::current_dir() else {
        return 0;
    };
    let text = cwd.to_string_lossy().into_owned();
    let units: Vec<u16> = text.encode_utf16().collect();
    let need = units.len() + 1;
    let cap = size as usize;
    if buf.is_null() || cap == 0 {
        return u32::try_from(need).unwrap_or(u32::MAX);
    }
    if cap < need {
        return u32::try_from(need).unwrap_or(u32::MAX);
    }
    jit_wide_write(buf, &units);
    u32::try_from(units.len()).unwrap_or(u32::MAX)
}

fn jit_win_attrs_w(path: *const u16) -> u32 {
    let Some(path) = jit_wide_string(path) else {
        jit_set_last_error(87);
        return 0xFFFF_FFFF;
    };
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => 0x10,
        Ok(_) => 0x80,
        Err(e) => {
            jit_set_last_error_io(&e);
            0xFFFF_FFFF
        }
    }
}

fn jit_win_create_dir_w(path: *const u16, _sec: *const u8) -> i32 {
    let Some(path) = jit_wide_string(path) else {
        return 0;
    };
    match std::fs::create_dir(&path) {
        Ok(()) => 1,
        Err(e) => {
            jit_set_last_error_io(&e);
            0
        }
    }
}

fn jit_win_delete_file_w(path: *const u16) -> i32 {
    let Some(path) = jit_wide_string(path) else {
        return 0;
    };
    match std::fs::remove_file(&path) {
        Ok(()) => 1,
        Err(e) => {
            jit_set_last_error_io(&e);
            0
        }
    }
}

fn jit_win_remove_dir_w(path: *const u16) -> i32 {
    let Some(path) = jit_wide_string(path) else {
        return 0;
    };
    match std::fs::remove_dir(&path) {
        Ok(()) => 1,
        Err(e) => {
            jit_set_last_error_io(&e);
            0
        }
    }
}

fn jit_win_move_file_w(src: *const u16, dst: *const u16, _flags: u32) -> i32 {
    let (Some(src), Some(dst)) = (jit_wide_string(src), jit_wide_string(dst)) else {
        return 0;
    };
    match std::fs::rename(&src, &dst) {
        Ok(()) => 1,
        Err(e) => {
            jit_set_last_error_io(&e);
            0
        }
    }
}

fn jit_fill_find_data_w(data: *mut u8, entry: &(String, bool)) {
    if data.is_null() {
        return;
    }
    // SAFETY: caller passes a 1024-byte WIN32_FIND_DATAW buffer; the
    // wide name field starts at byte offset 44 and holds 260 units.
    unsafe {
        std::ptr::write_bytes(data, 0, 1024);
        let attr: u32 = if entry.1 { 0x10 } else { 0x80 };
        (data as *mut u32).write(attr);
        let units: Vec<u16> = entry.0.encode_utf16().take(259).collect();
        let name_ptr = data.add(44) as *mut u16;
        std::ptr::copy_nonoverlapping(units.as_ptr(), name_ptr, units.len());
        *name_ptr.add(units.len()) = 0;
    }
}

fn jit_find_first_w(pattern: *const u16, data: *mut u8) -> *mut u8 {
    let Some(pattern) = jit_wide_string(pattern) else {
        return std::ptr::null_mut();
    };
    let trimmed = pattern.trim_end_matches(['*', '?', '\\', '/']);
    let dir_path = if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_string()
    };
    let Ok(rd) = std::fs::read_dir(&dir_path) else {
        jit_set_last_error(2);
        return std::ptr::null_mut();
    };
    let mut entries: Vec<(String, bool)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((name, is_dir));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    if entries.is_empty() {
        jit_set_last_error(2);
        return std::ptr::null_mut();
    }
    let mut state = Box::new(JitFind { entries, idx: 0 });
    jit_fill_find_data_w(data, &state.entries[0]);
    state.idx = 1;
    Box::into_raw(state) as *mut u8
}

fn jit_find_next_w(handle: *mut u8, data: *mut u8) -> i32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: handle is a live Box<JitFind> from jit_find_first_w.
    let state = unsafe { &mut *(handle as *mut JitFind) };
    if state.idx >= state.entries.len() {
        jit_set_last_error(259);
        return 0;
    }
    let entry = state.entries[state.idx].clone();
    state.idx += 1;
    jit_fill_find_data_w(data, &entry);
    1
}

fn jit_win_system_info(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let n =
        std::thread::available_parallelism().map_or(1u32, |v| u32::try_from(v.get()).unwrap_or(1));
    // SAFETY: caller provides at least 64 writable bytes; offset 32 is
    // dwNumberOfProcessors in SYSTEM_INFO.
    unsafe {
        std::ptr::write_bytes(out, 0, 64);
        (out.add(32) as *mut u32).write(n);
    }
}

fn jit_win_perf_counter(out: *mut i64) -> i32 {
    if out.is_null() {
        return 0;
    }
    let ns = jit_now_ns() as i64;
    // SAFETY: out is writable for one i64.
    unsafe { *out = ns };
    1
}

fn jit_win_perf_frequency(out: *mut i64) -> i32 {
    if out.is_null() {
        return 0;
    }
    // SAFETY: out is writable for one i64.
    unsafe { *out = 1_000_000_000 };
    1
}

fn jit_win_filetime(out: *mut u64) {
    if out.is_null() {
        return;
    }
    let unix_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u128::from(u64::MAX)))
        .unwrap_or(0);
    let unix_ms = (unix_ns / 1_000_000) as u64;
    let ft = unix_ms
        .saturating_add(11644473600000)
        .saturating_mul(10_000);
    // SAFETY: out is writable for one u64.
    unsafe { *out = ft };
}

fn jit_sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

fn jit_now_ns() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

fn jit_wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn jit_clock_gettime(clk_id: i32, out: *mut u64) -> i32 {
    if out.is_null() {
        return -1;
    }
    let (secs, nsecs) = if clk_id == 0 {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        (d.as_secs(), d.subsec_nanos() as u64)
    } else {
        let ns = jit_now_ns();
        (ns / 1_000_000_000, ns % 1_000_000_000)
    };
    // SAFETY: out points to a two-element [u64; 2] timespec-like buffer.
    unsafe {
        *out = secs;
        *out.add(1) = nsecs;
    }
    0
}

fn jit_nanosleep(req: *const u64, rem: *mut u64) -> i32 {
    let _ = rem;
    if req.is_null() {
        return -1;
    }
    // SAFETY: req points to a two-element [u64; 2] buffer.
    let (secs, nsecs) = unsafe { (*req, *req.add(1)) };
    let total_ms = secs.saturating_mul(1000).saturating_add(nsecs / 1_000_000);
    std::thread::sleep(std::time::Duration::from_millis(total_ms));
    0
}

fn jit_sysconf(name: i32) -> i64 {
    if name == 84 {
        std::thread::available_parallelism()
            .map(|n| i64::try_from(n.get()).unwrap_or(1))
            .unwrap_or(1)
    } else {
        -1
    }
}

fn jit_unlink(path: *const u8) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        return -1;
    };
    if std::fs::remove_file(path).is_ok() {
        0
    } else {
        -1
    }
}

fn jit_rmdir(path: *const u8) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        return -1;
    };
    if std::fs::remove_dir(path).is_ok() {
        0
    } else {
        -1
    }
}

fn jit_rename(src: *const u8, dst: *const u8) -> i32 {
    let (Some(src), Some(dst)) = (jit_cstr_string(src), jit_cstr_string(dst)) else {
        return -1;
    };
    if std::fs::rename(src, dst).is_ok() {
        0
    } else {
        -1
    }
}

fn jit_mkdir(path: *const u8, mode: u32) -> i32 {
    let _ = mode;
    let Some(path) = jit_cstr_string(path) else {
        return -1;
    };
    if std::fs::create_dir(path).is_ok() {
        0
    } else {
        -1
    }
}

// --- Linux target-PAL fd shims ---------------------------------------
// The direct Linux PAL speaks POSIX fds; under the JIT an fd table
// (ids from 3) backs open/fstat/stat/read/write/close, and a
// thread-local cell backs __errno_location.

std::thread_local! {
    static JIT_ERRNO: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

fn jit_set_errno(code: i32) {
    JIT_ERRNO.with(|cell| cell.set(code));
}

fn jit_set_errno_io(error: &std::io::Error) {
    use std::io::ErrorKind;
    let code = error.raw_os_error().unwrap_or_else(|| match error.kind() {
        ErrorKind::NotFound => 2,
        ErrorKind::PermissionDenied => 13,
        ErrorKind::AlreadyExists => 17,
        _ => 5,
    });
    jit_set_errno(code);
}

fn jit_errno_location() -> *mut i32 {
    JIT_ERRNO.with(|cell| cell.as_ptr())
}

static JIT_FD_MAP: OnceLock<Mutex<std::collections::HashMap<i32, std::fs::File>>> = OnceLock::new();
static JIT_FD_NEXT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(3);

fn jit_fd_map() -> &'static Mutex<std::collections::HashMap<i32, std::fs::File>> {
    JIT_FD_MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn jit_open(path: *const u8, flags: i32, _mode: i32) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        jit_set_errno(22);
        return -1;
    };
    const O_ACCMODE: i32 = 0x3;
    const O_CREAT: i32 = 0x40;
    const O_EXCL: i32 = 0x80;
    const O_TRUNC: i32 = 0x200;
    const O_APPEND: i32 = 0x400;
    let acc = flags & O_ACCMODE;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(acc == 0 || acc == 2).write(acc == 1 || acc == 2);
    if flags & O_CREAT != 0 {
        if flags & O_EXCL != 0 {
            opts.create_new(true);
        } else {
            opts.create(true);
        }
    }
    if flags & O_TRUNC != 0 {
        opts.truncate(true);
    }
    if flags & O_APPEND != 0 {
        opts.append(true);
    }
    match opts.open(&path) {
        Ok(file) => {
            let fd = JIT_FD_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut map) = jit_fd_map().lock() {
                map.insert(fd, file);
            }
            fd
        }
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

fn jit_close(fd: i32) -> i32 {
    match jit_fd_map().lock() {
        Ok(mut map) => {
            if map.remove(&fd).is_some() {
                0
            } else {
                jit_set_errno(9);
                -1
            }
        }
        Err(_) => -1,
    }
}

fn jit_fd_write(fd: i32, bytes: &[u8]) -> isize {
    let Ok(mut map) = jit_fd_map().lock() else {
        return -1;
    };
    let Some(file) = map.get_mut(&fd) else {
        jit_set_errno(9);
        return -1;
    };
    match std::io::Write::write(file, bytes) {
        Ok(n) => isize::try_from(n).unwrap_or(isize::MAX),
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

fn jit_fd_read(fd: i32, ptr: *mut u8, count: usize) -> isize {
    if ptr.is_null() {
        return -1;
    }
    let Ok(mut map) = jit_fd_map().lock() else {
        return -1;
    };
    let Some(file) = map.get_mut(&fd) else {
        jit_set_errno(9);
        return -1;
    };
    // SAFETY: ptr is writable for count bytes.
    let slice = unsafe { std::slice::from_raw_parts_mut(ptr, count) };
    match std::io::Read::read(file, slice) {
        Ok(n) => isize::try_from(n).unwrap_or(isize::MAX),
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

fn jit_fill_stat(buf: *mut u8, meta: &std::fs::Metadata) {
    if buf.is_null() {
        return;
    }
    let mode: u32 = if meta.is_dir() {
        0x4000 | 0o755
    } else if meta.is_file() {
        0x8000 | 0o644
    } else {
        0xA000 | 0o777
    };
    let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    // SAFETY: caller provides a 256-byte zeroed stat buffer; st_mode
    // lives at offset 24 and st_size at offset 48 (x86_64 glibc).
    unsafe {
        std::ptr::write_bytes(buf, 0, 256);
        (buf.add(24) as *mut u32).write(mode);
        (buf.add(48) as *mut i64).write(size);
    }
}

fn jit_fstat(fd: i32, buf: *mut u8) -> i32 {
    let Ok(map) = jit_fd_map().lock() else {
        return -1;
    };
    let Some(file) = map.get(&fd) else {
        jit_set_errno(9);
        return -1;
    };
    match file.metadata() {
        Ok(meta) => {
            jit_fill_stat(buf, &meta);
            0
        }
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

fn jit_stat(path: *const u8, buf: *mut u8) -> i32 {
    let Some(path) = jit_cstr_string(path) else {
        jit_set_errno(22);
        return -1;
    };
    match std::fs::metadata(&path) {
        Ok(meta) => {
            jit_fill_stat(buf, &meta);
            0
        }
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

fn jit_renameat(from_fd: i32, old_path: *const u8, to_fd: i32, new_path: *const u8) -> i32 {
    const AT_FDCWD: i32 = -100;
    if from_fd != AT_FDCWD || to_fd != AT_FDCWD {
        jit_set_errno(38);
        return -1;
    }
    let (Some(src), Some(dst)) = (jit_cstr_string(old_path), jit_cstr_string(new_path)) else {
        jit_set_errno(22);
        return -1;
    };
    match std::fs::rename(&src, &dst) {
        Ok(()) => 0,
        Err(e) => {
            jit_set_errno_io(&e);
            -1
        }
    }
}

static JIT_ONCE_DONE: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();

fn jit_pthread_once(once: *mut u64, init: *const u8) -> i32 {
    if once.is_null() || init.is_null() {
        return -1;
    }
    let done_set = JIT_ONCE_DONE.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let key = once as usize;
    {
        let Ok(mut done) = done_set.lock() else {
            return -1;
        };
        if done.contains(&key) {
            return 0;
        }
        // SAFETY: init is a plain void(void) callback (the KOR TLS key
        // initializer); calling it while holding the lock matches
        // pthread_once's run-exactly-once contract for this shim.
        let init_fn: extern "C" fn() = unsafe { std::mem::transmute(init) };
        init_fn();
        done.insert(key);
    }
    // SAFETY: once points to writable pthread_once_t storage.
    unsafe { *once = 1 };
    0
}

unsafe extern "C" fn jit_pal_alloc(bytes: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_alloc(bytes, align) }
}
unsafe extern "C" fn jit_pal_realloc(
    ptr: *mut u8,
    old_bytes: usize,
    new_bytes: usize,
    align: usize,
) -> *mut u8 {
    unsafe { kor_rt_realloc(ptr, old_bytes, new_bytes, align) }
}
unsafe extern "C" fn jit_pal_free(ptr: *mut u8, bytes: usize, align: usize) {
    unsafe { kor_rt_free(ptr, bytes, align) }
}
unsafe extern "C" fn jit_pal_write_fd(fd: i32, ptr: *const u8, len: usize) -> i32 {
    jit_write_fd(fd, ptr, len)
}
unsafe extern "C" fn jit_pal_panic_write(fd: i32, ptr: *const u8, len: usize) -> i32 {
    jit_panic_write_fd(fd, ptr, len)
}
unsafe extern "C" fn jit_pal_read_fd(fd: i32, ptr: *mut u8, len: usize) -> i32 {
    jit_read_fd(fd, ptr, len)
}
unsafe extern "C" fn jit_pal_save_args(argc: i32, argv: *const *const u8) {
    if argc <= 0 || argv.is_null() {
        return;
    }
    let mut out: Vec<String> = Vec::new();
    let count = argc as usize;
    for i in 0..count.min(4096) {
        // SAFETY: argv is a C argv array.
        let p = unsafe { *argv.add(i) };
        if let Some(s) = jit_cstr_string(p) {
            out.push(s);
        }
    }
    set_jit_args(out);
}
unsafe extern "C" fn jit_pal_argc() -> usize {
    unsafe { kor_rt_argc() }
}
unsafe extern "C" fn jit_pal_argv_len(idx: usize) -> usize {
    unsafe { kor_rt_argv_len(idx) }
}
unsafe extern "C" fn jit_pal_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    unsafe { kor_rt_argv_copy(idx, dst, cap) }
}
unsafe extern "C" fn jit_pal_sleep_ms(ms: u64) {
    jit_sleep_ms(ms);
}
extern "C" fn jit_pal_host_kind() -> i32 {
    if cfg!(windows) {
        1
    } else if cfg!(unix) {
        2
    } else {
        0
    }
}
unsafe extern "C" fn jit_pal_tls_get() -> u64 {
    jit_tls_get_key(0) as u64
}
unsafe extern "C" fn jit_pal_tls_set(v: u64) {
    let _ = jit_tls_set_key(0, v as usize);
}
extern "C" fn jit_pal_exit(code: i32) -> ! {
    std::process::exit(code);
}
unsafe extern "C" fn jit_thread_spawn_ptr(entry: *const u8, arg: *const u8) -> u64 {
    jit_spawn_thread(entry, arg)
}
extern "C" fn jit_pal_thread_join(handle: u64) -> i32 {
    jit_thread_join_ptr(handle)
}
extern "C" fn jit_pal_thread_yield() {
    std::thread::yield_now();
}
unsafe extern "C" fn jit_win_aligned_malloc(size: usize, align: usize) -> *mut u8 {
    jit_aligned_alloc(size, align)
}
unsafe extern "C" fn jit_win_aligned_realloc(ptr: *mut u8, size: usize, align: usize) -> *mut u8 {
    if ptr.is_null() {
        return jit_aligned_alloc(size, align);
    }
    let old_size = unsafe { (ptr.sub(24) as *const usize).read() };
    let next = jit_aligned_alloc(size, align);
    if next.is_null() {
        return next;
    }
    let n = old_size.min(size);
    unsafe { std::ptr::copy_nonoverlapping(ptr, next, n) };
    jit_aligned_free(ptr);
    next
}
unsafe extern "C" fn jit_win_aligned_free(ptr: *mut u8) {
    jit_aligned_free(ptr);
}
extern "C" fn jit_win_write(fd: i32, ptr: *const u8, count: u32) -> i32 {
    if jit_write_fd(fd, ptr, count as usize) == 0 {
        i32::try_from(count).unwrap_or(i32::MAX)
    } else {
        -1
    }
}
extern "C" fn jit_win_exit(code: u32) -> ! {
    std::process::exit(code as i32);
}
extern "C" fn jit_win_perf_freq(out: *mut i64) -> i32 {
    jit_win_perf_frequency(out)
}
extern "C" fn jit_sleep_u32(ms: u32) {
    jit_sleep_ms(ms as u64);
}
extern "C" fn jit_win_env_get_a(name: *const u8, buf: *mut u8, size: u32) -> u32 {
    jit_win_env_get(name, buf, size)
}
unsafe extern "C" fn jit_tls_alloc() -> u32 {
    JIT_TLS_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
extern "C" fn jit_tls_get_value(key: u32) -> usize {
    jit_tls_get_key(key)
}
extern "C" fn jit_tls_set_value(key: u32, value: usize) -> i32 {
    jit_tls_set_key(key, value)
}
extern "C" fn jit_tls_free(key: u32) -> i32 {
    if let Ok(mut map) = jit_tls_map().lock() {
        map.retain(|(_, k), _| *k != key);
    }
    1
}
extern "C" fn jit_win_switch() -> i32 {
    std::thread::yield_now();
    0
}
extern "C" fn jit_cs_init(ptr: *mut u8) -> i32 {
    jit_mutex_init(ptr)
}
extern "C" fn jit_cs_enter(ptr: *mut u8) {
    let _ = jit_mutex_lock_ptr(ptr);
}
extern "C" fn jit_cs_leave(ptr: *mut u8) {
    let _ = jit_mutex_unlock_ptr(ptr);
}
extern "C" fn jit_cs_delete(ptr: *mut u8) {
    let _ = jit_mutex_destroy(ptr);
}
unsafe extern "C" fn jit_unix_aligned_alloc(align: usize, size: usize) -> *mut u8 {
    jit_aligned_alloc(size, align)
}
unsafe extern "C" fn jit_unix_free(ptr: *mut u8) {
    jit_aligned_free(ptr);
}
extern "C" fn jit_unix_write(fd: i32, ptr: *const u8, count: usize) -> isize {
    if fd >= 3 {
        if let Some(bytes) = jit_raw_bytes(ptr, count) {
            return jit_fd_write(fd, bytes);
        }
        return -1;
    }
    if jit_write_fd(fd, ptr, count) == 0 {
        isize::try_from(count).unwrap_or(isize::MAX)
    } else {
        -1
    }
}
extern "C" fn jit_unix_read(fd: i32, ptr: *mut u8, count: usize) -> isize {
    if fd >= 3 {
        return jit_fd_read(fd, ptr, count);
    }
    jit_read_fd(fd, ptr, count) as isize
}
extern "C" fn jit_unix_exit(code: i32) -> ! {
    std::process::exit(code);
}
extern "C" fn jit_pthread_create(
    tid_out: *mut u64,
    attr: *const u8,
    start: *const u8,
    arg: *const u8,
) -> i32 {
    let _ = attr;
    if tid_out.is_null() {
        return -1;
    }
    let handle = jit_spawn_thread(start, arg);
    if handle == 0 {
        return -1;
    }
    // SAFETY: tid_out is writable for one u64.
    unsafe { *tid_out = handle };
    0
}
extern "C" fn jit_pthread_join(thread: u64, ret: *const u8) -> i32 {
    let _ = ret;
    let rc = jit_thread_join_ptr(thread);
    let _ = jit_thread_close_ptr(thread);
    rc
}
extern "C" fn jit_sched_yield() -> i32 {
    std::thread::yield_now();
    0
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
        Some(_) => 1,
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


// Sprint 68 canonical portable PAL host primitives (AOT shim copy).
#[no_mangle]
pub unsafe extern "C" fn __kor_pal_alloc(bytes: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_alloc(bytes, align) }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_realloc(ptr: *mut u8, old_bytes: usize, new_bytes: usize, align: usize) -> *mut u8 {
    unsafe { kor_rt_realloc(ptr, old_bytes, new_bytes, align) }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_free(ptr: *mut u8, bytes: usize, align: usize) {
    unsafe { kor_rt_free(ptr, bytes, align) }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_write_fd(fd: i32, ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return if len == 0 { 0 } else { -1 };
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let result = if fd == 1 {
        let mut out = std::io::stdout().lock();
        out.write_all(bytes).and_then(|()| out.flush())
    } else {
        let mut err = std::io::stderr().lock();
        err.write_all(bytes).and_then(|()| err.flush())
    };
    if result.is_ok() { 0 } else { -1 }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_panic_write(fd: i32, ptr: *const u8, len: usize) -> i32 {
    let _ = fd;
    if ptr.is_null() {
        return if len == 0 { 0 } else { -1 };
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(bytes);
    let _ = err.flush();
    i32::try_from(len).unwrap_or(i32::MAX)
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_read_fd(fd: i32, ptr: *mut u8, len: usize) -> i32 {
    let _ = fd;
    if ptr.is_null() || len == 0 {
        return 0;
    }
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
    let mut input = std::io::stdin().lock();
    match input.read(buf) {
        Ok(n) => i32::try_from(n).unwrap_or(-1),
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "C" fn __kor_pal_env_is_set(name_ptr: *const u8, name_len: usize) -> i32 {
    kor_rt_env_is_set(name_ptr, name_len)
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_env_get(name_ptr: *const u8, name_len: usize, out_ptr: *mut u8, out_cap: usize) -> i32 {
    unsafe { kor_rt_env_get(name_ptr, name_len, out_ptr, out_cap) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_save_args(argc: i32, argv: *const *const u8) {
    let _ = (argc, argv);
}

#[no_mangle]
pub extern "C" fn __kor_pal_argc() -> usize {
    kor_rt_argc()
}

#[no_mangle]
pub extern "C" fn __kor_pal_argv_len(idx: usize) -> usize {
    kor_rt_argv_len(idx)
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_argv_copy(idx: usize, dst: *mut u8, cap: usize) -> usize {
    unsafe { kor_rt_argv_copy(idx, dst, cap) }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_cwd(out_ptr: *mut u8, out_cap: usize) -> i64 {
    unsafe { kor_rt_cwd(out_ptr, out_cap) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_file_size(path_ptr: *const u8, path_len: usize) -> i64 {
    kor_rt_file_size(path_ptr, path_len)
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_file_read(path_ptr: *const u8, path_len: usize, dst: *mut u8, cap: usize) -> i64 {
    unsafe { kor_rt_file_read_into(path_ptr, path_len, dst, cap) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_file_write(path_ptr: *const u8, path_len: usize, data_ptr: *const u8, data_len: usize) -> i64 {
    kor_rt_file_write(path_ptr, path_len, data_ptr, data_len)
}

#[no_mangle]
pub extern "C" fn __kor_pal_is_dir(path_ptr: *const u8, path_len: usize) -> i32 {
    kor_rt_is_dir(path_ptr, path_len)
}

#[no_mangle]
pub extern "C" fn __kor_pal_mkdir_all(path_ptr: *const u8, path_len: usize) -> i32 {
    kor_rt_mkdir_all(path_ptr, path_len)
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_list_kr_files(dir_ptr: *const u8, dir_len: usize, dst: *mut u8, cap: usize) -> i64 {
    unsafe { kor_rt_list_kr_files(dir_ptr, dir_len, dst, cap) }
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_fs_list_dir(path_ptr: *const u8, path_len: usize, out_ptr: *mut u8, out_cap: usize) -> i64 {
    unsafe { kor_rt_fs_list_dir(path_ptr, path_len, out_ptr, out_cap) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_fs_rename(src_ptr: *const u8, src_len: usize, dst_ptr: *const u8, dst_len: usize) -> i32 {
    kor_rt_fs_rename(src_ptr, src_len, dst_ptr, dst_len)
}

#[no_mangle]
pub extern "C" fn __kor_pal_fs_remove(path_ptr: *const u8, path_len: usize) -> i32 {
    kor_rt_fs_remove(path_ptr, path_len)
}

#[no_mangle]
pub extern "C" fn __kor_pal_now_ns() -> u64 {
    kor_rt_now_ns()
}

#[no_mangle]
pub extern "C" fn __kor_pal_wall_ms() -> u64 {
    kor_rt_wall_ms()
}

#[no_mangle]
pub extern "C" fn __kor_pal_sleep_ms(ms: u64) {
    kor_rt_sleep_ms(ms);
}

#[no_mangle]
pub extern "C" fn __kor_pal_cpu_count() -> u32 {
    kor_rt_cpu_count()
}

#[no_mangle]
pub extern "C" fn __kor_pal_host_kind() -> i32 {
    if cfg!(windows) { 1 } else if cfg!(unix) { 2 } else { 0 }
}

thread_local! {
    static KOR_PAL_TLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[no_mangle]
pub extern "C" fn __kor_pal_tls_get() -> u64 {
    KOR_PAL_TLS.with(|cell| cell.get())
}

#[no_mangle]
pub extern "C" fn __kor_pal_tls_set(v: u64) {
    KOR_PAL_TLS.with(|cell| cell.set(v));
}

#[no_mangle]
pub extern "C" fn __kor_pal_exit(code: i32) {
    std::process::exit(code);
}

#[no_mangle]
pub unsafe extern "C" fn __kor_pal_thread_spawn(entry: *const u8, arg: *const u8) -> u64 {
    unsafe { kor_rt_thread_spawn(entry as usize, arg as usize) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_thread_join(handle: u64) -> i32 {
    unsafe { kor_rt_thread_join(handle) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_thread_yield() {
    kor_rt_thread_yield();
}

#[no_mangle]
pub extern "C" fn __kor_pal_hw_threads() -> usize {
    kor_rt_thread_hw_threads()
}

#[no_mangle]
pub extern "C" fn __kor_pal_mutex_new() -> u64 {
    kor_rt_mutex_new()
}

#[no_mangle]
pub extern "C" fn __kor_pal_mutex_lock(handle: u64) {
    unsafe { kor_rt_mutex_lock(handle) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_mutex_unlock(handle: u64) {
    unsafe { kor_rt_mutex_unlock(handle) }
}

#[no_mangle]
pub extern "C" fn __kor_pal_mutex_free(handle: u64) {
    unsafe { kor_rt_mutex_free(handle) }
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
