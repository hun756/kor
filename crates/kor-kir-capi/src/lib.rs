#![allow(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Unstable, 100% KOR-native C99 `libkir` driver surface (legacy KOR-0 KBC2/KBC3).
//!
//! Fine-grained C99 node-builder ABI freezing is deferred (`ABI 0` experimental
//! policy) until `KIR-High`, `KIR-Low-Base`, `KBC4`, and `kor1` self-hosting
//! stabilize; see `docs/contracts/kbc.md` (`KBC-LIBKIR-006`).
//!
//! Every pointer dereference is confined to an `extern "C"` boundary, guarded
//! by `catch_unwind`, and documented with a `// SAFETY:` comment.

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null_mut, slice_from_raw_parts_mut};

use kor_diag::DiagCode;
use kor_kir::{KirVerifyError, Omega, decode_kbc, emit_kbc, emit_text, verify_module};

mod bridge;

pub use bridge::{
    capi_link_args, kor_capi_aot_build_kbc, kor_capi_jit_run_kbc, kor_capi_verify_kbc,
    locate_capi_staticlib, register_capi_jit_symbols,
};

pub const KOR_KIR_ABI_VERSION: u32 = 2;

#[derive(Debug)]
pub struct KirContext {
    _abi_version: u32,
}

#[derive(Debug)]
pub struct KirModule {
    omega: Omega,
    allowed_cap_mask: u64,
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
pub struct KirBuffer {
    pub data: *mut u8,
    pub len: usize,
}

#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(C)]
pub enum KirStatus {
    KIR_OK = 0,
    KIR_ERR_INVALID_ARG = 1,
    KIR_ERR_ABI_MISMATCH = 2,
    KIR_ERR_INTERNAL_PANIC = 3,
    KIR_ERR_VERIFY_CAP_MISMATCH = 101,
    KIR_ERR_VERIFY_PORT_MISMATCH = 110,
    KIR_ERR_VERIFY_LINEAR_LEAK = 120,
    KIR_ERR_VERIFY_GPU_VIOLATION = 135,
    KIR_ERR_ENCODE_FAILED = 150,
}

#[unsafe(no_mangle)]
pub extern "C" fn kir_ctx_create(abi_version: u32) -> *mut KirContext {
    if abi_version != KOR_KIR_ABI_VERSION {
        return null_mut();
    }
    catch_ptr(|| {
        Box::into_raw(Box::new(KirContext {
            _abi_version: abi_version,
        }))
    })
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `ctx` must be null or a pointer returned by [`kir_ctx_create`].
pub unsafe extern "C" fn kir_ctx_destroy(ctx: *mut KirContext) {
    if ctx.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees ownership and a live context pointer.
        drop(unsafe { Box::from_raw(ctx) });
    }));
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `ctx` must be a live context created by [`kir_ctx_create`], and `name` must
/// be null or a valid null-terminated UTF-8 C string.
pub unsafe extern "C" fn kir_module_create(
    ctx: *mut KirContext,
    name: *const c_char,
    profile_mask: u32,
    dialect_mask: u32,
) -> *mut KirModule {
    if ctx.is_null() || name.is_null() {
        return null_mut();
    }
    catch_ptr(|| {
        // SAFETY: null was checked and the caller guarantees a valid C string.
        let name = unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let mut omega = Omega::new(name);
        omega.profile_mask = profile_mask;
        omega.dialect_mask = dialect_mask;
        Box::into_raw(Box::new(KirModule {
            omega,
            allowed_cap_mask: u64::MAX,
        }))
    })
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `ctx` must be live, `bytes` must point to `len` readable bytes, and
/// `out_status` must be null or writable.
pub unsafe extern "C" fn kir_module_decode_kbc(
    ctx: *mut KirContext,
    bytes: *const u8,
    len: usize,
    out_status: *mut KirStatus,
) -> *mut KirModule {
    if ctx.is_null() || bytes.is_null() {
        set_status(out_status, KirStatus::KIR_ERR_INVALID_ARG);
        return null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees `bytes` is readable for `len` bytes.
        let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
        decode_kbc(slice)
    }));
    match result {
        Ok(Ok(decoded)) => {
            set_status(out_status, KirStatus::KIR_OK);
            Box::into_raw(Box::new(KirModule {
                omega: decoded.omega,
                allowed_cap_mask: decoded.allowed_cap_mask,
            }))
        }
        Ok(Err(_)) => {
            set_status(out_status, KirStatus::KIR_ERR_INVALID_ARG);
            null_mut()
        }
        Err(_) => {
            set_status(out_status, KirStatus::KIR_ERR_INTERNAL_PANIC);
            null_mut()
        }
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `module` must be null or a live module pointer.
pub unsafe extern "C" fn kir_module_destroy(module: *mut KirModule) {
    if module.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller guarantees ownership and a live module pointer.
        drop(unsafe { Box::from_raw(module) });
    }));
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `module` must be null or live, and `err_buf` must be null or writable for
/// `err_cap` bytes.
pub unsafe extern "C" fn kir_module_verify(
    module: *const KirModule,
    allowed_cap_mask: u64,
    err_buf: *mut c_char,
    err_cap: usize,
) -> KirStatus {
    if module.is_null() {
        return KirStatus::KIR_ERR_INVALID_ARG;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null was checked and the caller guarantees a live module.
        let module = unsafe { &*module };
        verify_module(&module.omega, allowed_cap_mask)
    }));
    match result {
        Ok(Ok(_)) => {
            write_error(err_buf, err_cap, "");
            KirStatus::KIR_OK
        }
        Ok(Err(errors)) => {
            write_first_error(err_buf, err_cap, &errors);
            errors
                .first()
                .map(map_verify_code)
                .unwrap_or(KirStatus::KIR_ERR_VERIFY_PORT_MISMATCH)
        }
        Err(_) => {
            write_error(err_buf, err_cap, "internal panic");
            KirStatus::KIR_ERR_INTERNAL_PANIC
        }
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `module` must be null or live, and `out_text` must be null or writable.
pub unsafe extern "C" fn kir_module_emit_text(
    module: *const KirModule,
    out_text: *mut KirBuffer,
) -> KirStatus {
    if module.is_null() || out_text.is_null() {
        return KirStatus::KIR_ERR_INVALID_ARG;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null was checked and the caller guarantees a live module.
        let module = unsafe { &*module };
        emit_text(&module.omega).into_bytes()
    }));
    match result {
        Ok(bytes) => {
            // SAFETY: null was checked and the caller guarantees `out_text`.
            unsafe { *out_text = into_buffer(bytes) };
            KirStatus::KIR_OK
        }
        Err(_) => KirStatus::KIR_ERR_INTERNAL_PANIC,
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `module` must be null or live, and `out_kbc` must be null or writable.
pub unsafe extern "C" fn kir_module_emit_kbc(
    module: *const KirModule,
    out_kbc: *mut KirBuffer,
) -> KirStatus {
    if module.is_null() || out_kbc.is_null() {
        return KirStatus::KIR_ERR_INVALID_ARG;
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: null was checked and the caller guarantees a live module.
        let module = unsafe { &*module };
        emit_kbc(&module.omega, module.allowed_cap_mask)
    }));
    match result {
        Ok(Ok(bytes)) => {
            // SAFETY: null was checked and the caller guarantees `out_kbc`.
            unsafe { *out_kbc = into_buffer(bytes) };
            KirStatus::KIR_OK
        }
        Ok(Err(_)) => KirStatus::KIR_ERR_ENCODE_FAILED,
        Err(_) => KirStatus::KIR_ERR_INTERNAL_PANIC,
    }
}

#[unsafe(no_mangle)]
/// # Safety
///
/// `buf.data` must be null or a pointer returned by this library's emit
/// functions with the matching `buf.len`; the buffer is consumed exactly once.
pub unsafe extern "C" fn kir_buffer_free(buf: KirBuffer) {
    if buf.data.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the pointer and length came from `Box<[u8]>::into_raw`.
        let slice = slice_from_raw_parts_mut(buf.data, buf.len);
        drop(unsafe { Box::from_raw(slice) });
    }));
}

fn catch_ptr<T>(f: impl FnOnce() -> *mut T + std::panic::UnwindSafe) -> *mut T {
    match catch_unwind(f) {
        Ok(pointer) => pointer,
        Err(_) => null_mut(),
    }
}

fn into_buffer(bytes: Vec<u8>) -> KirBuffer {
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let raw = Box::into_raw(boxed) as *mut u8;
    KirBuffer { data: raw, len }
}

fn set_status(out_status: *mut KirStatus, status: KirStatus) {
    if out_status.is_null() {
        return;
    }
    // SAFETY: null was checked and the caller guarantees writable storage.
    unsafe { *out_status = status };
}

fn write_first_error(err_buf: *mut c_char, err_cap: usize, errors: &[KirVerifyError]) {
    let message = errors
        .first()
        .map(|error| format!("{}: {}", error.code, error.message))
        .unwrap_or_else(|| "verification failed".into());
    write_error(err_buf, err_cap, &message);
}

fn write_error(err_buf: *mut c_char, err_cap: usize, message: &str) {
    if err_buf.is_null() || err_cap == 0 {
        return;
    }
    let bytes = message.as_bytes();
    let count = bytes.len().min(err_cap.saturating_sub(1));
    // SAFETY: the caller guarantees writable storage of `err_cap` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), err_buf.cast::<u8>(), count);
        *err_buf.cast::<u8>().add(count) = 0;
    }
}

fn map_verify_code(error: &KirVerifyError) -> KirStatus {
    match error.code {
        DiagCode::KbcChecksumOrCapMismatch => KirStatus::KIR_ERR_VERIFY_CAP_MISMATCH,
        DiagCode::KirLinearEdgeViolation => KirStatus::KIR_ERR_VERIFY_LINEAR_LEAK,
        DiagCode::KirGpuProfileViolation => KirStatus::KIR_ERR_VERIFY_GPU_VIOLATION,
        DiagCode::KbcMalformedHeader => KirStatus::KIR_ERR_INVALID_ARG,
        _ => KirStatus::KIR_ERR_VERIFY_PORT_MISMATCH,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    use kor_kir::{CallingConv, KirBuilder, Omega, emit_kbc};

    fn demo_omega() -> Omega {
        let mut builder = KirBuilder::new("capi-demo");
        let i32_ty = builder.ty_i32();
        let lhs = builder.alloc_value(i32_ty);
        let rhs = builder.alloc_value(i32_ty);
        let region = builder.begin_region(vec![lhs, rhs]).unwrap();
        let sum = builder.emit_add_exact(i32_ty, lhs, rhs).unwrap();
        builder.finish_region(region, vec![sum]).unwrap();
        let sig = builder.ty_fn_sig(vec![i32_ty, i32_ty], vec![i32_ty]);
        let lambda = builder.begin_lambda("main", sig, CallingConv::Kor);
        builder.finish_lambda(lambda, region);
        builder.finish()
    }

    #[test]
    fn abi_version_mismatch_returns_null() {
        assert!(kir_ctx_create(999).is_null());
        let ctx = kir_ctx_create(2);
        assert!(!ctx.is_null());
        // SAFETY: ctx came from kir_ctx_create.
        unsafe { kir_ctx_destroy(ctx) };
    }

    #[test]
    fn null_arguments_return_invalid_arg() {
        let mut buffer = KirBuffer {
            data: null_mut(),
            len: 0,
        };
        assert_eq!(
            unsafe { kir_module_verify(null_mut(), 0, null_mut(), 0) },
            KirStatus::KIR_ERR_INVALID_ARG
        );
        assert_eq!(
            unsafe { kir_module_emit_text(null_mut(), &mut buffer) },
            KirStatus::KIR_ERR_INVALID_ARG
        );
        assert_eq!(
            unsafe { kir_module_emit_kbc(null_mut(), &mut buffer) },
            KirStatus::KIR_ERR_INVALID_ARG
        );
        unsafe { kir_ctx_destroy(null_mut()) };
        unsafe { kir_module_destroy(null_mut()) };
        unsafe { kir_buffer_free(buffer) };
    }

    #[test]
    fn full_kbc_roundtrip_over_c_abi() {
        let bytes = emit_kbc(&demo_omega(), u64::MAX).unwrap();
        let ctx = kir_ctx_create(2);
        assert!(!ctx.is_null());
        let mut status = KirStatus::KIR_ERR_INVALID_ARG;
        let module =
            unsafe { kir_module_decode_kbc(ctx, bytes.as_ptr(), bytes.len(), &mut status) };
        assert_eq!(status, KirStatus::KIR_OK);
        assert!(!module.is_null());
        let mut err = [0i8; 256];
        assert_eq!(
            unsafe { kir_module_verify(module, u64::MAX, err.as_mut_ptr(), err.len()) },
            KirStatus::KIR_OK
        );
        let mut text = KirBuffer {
            data: null_mut(),
            len: 0,
        };
        assert_eq!(
            unsafe { kir_module_emit_text(module, &mut text) },
            KirStatus::KIR_OK
        );
        let text_slice = unsafe { std::slice::from_raw_parts(text.data, text.len) };
        assert!(String::from_utf8_lossy(text_slice).contains("omega"));
        unsafe { kir_buffer_free(text) };
        let mut kbc = KirBuffer {
            data: null_mut(),
            len: 0,
        };
        assert_eq!(
            unsafe { kir_module_emit_kbc(module, &mut kbc) },
            KirStatus::KIR_OK
        );
        let kbc_slice = unsafe { std::slice::from_raw_parts(kbc.data, kbc.len) };
        assert_eq!(&kbc_slice[..4], b"KBC2");
        unsafe { kir_buffer_free(kbc) };
        unsafe { kir_module_destroy(module) };
        unsafe { kir_ctx_destroy(ctx) };
    }

    #[test]
    fn verify_maps_error_codes_and_writes_err_buf() {
        let mut builder = KirBuilder::new("cap");
        builder.set_cap_mask(2);
        let bytes = emit_kbc(&builder.finish(), 2).unwrap();
        let ctx = kir_ctx_create(2);
        let mut status = KirStatus::KIR_ERR_INVALID_ARG;
        let module =
            unsafe { kir_module_decode_kbc(ctx, bytes.as_ptr(), bytes.len(), &mut status) };
        assert_eq!(status, KirStatus::KIR_OK);
        let mut err = [0i8; 256];
        assert_eq!(
            unsafe { kir_module_verify(module, 1, err.as_mut_ptr(), err.len()) },
            KirStatus::KIR_ERR_VERIFY_CAP_MISMATCH
        );
        let err_text = unsafe { CStr::from_ptr(err.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert!(err_text.contains("K0101"));
        unsafe { kir_module_destroy(module) };
        unsafe { kir_ctx_destroy(ctx) };

        let mut corrupt = emit_kbc(&demo_omega(), u64::MAX).unwrap();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0x01;
        let ctx = kir_ctx_create(2);
        let module =
            unsafe { kir_module_decode_kbc(ctx, corrupt.as_ptr(), corrupt.len(), &mut status) };
        assert!(module.is_null());
        assert_eq!(status, KirStatus::KIR_ERR_INVALID_ARG);
        unsafe { kir_ctx_destroy(ctx) };
    }

    #[test]
    fn module_create_and_destroy() {
        let ctx = kir_ctx_create(2);
        let name = CString::new("module").unwrap();
        let module = unsafe { kir_module_create(ctx, name.as_ptr(), 0, 0) };
        assert!(!module.is_null());
        unsafe { kir_module_destroy(module) };
        unsafe { kir_ctx_destroy(ctx) };
    }
}
