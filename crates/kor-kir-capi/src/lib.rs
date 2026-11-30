#![allow(unsafe_code)]

//! Stable C99 ABI for the universal KIR engine.
//!
//! KOR-0 milestone: opaque handle only. Every unsafe boundary introduced by
//! later milestones must carry a `// SAFETY:` comment.

/// Opaque KIR builder handle. The concrete representation is intentionally
/// hidden from C consumers.
#[derive(Debug)]
#[repr(C)]
pub struct KirBuilder {
    _private: [u8; 0],
}

/// Creates an empty builder.
///
/// # Safety
///
/// The returned pointer must be released with [`kir_builder_free`] exactly once.
#[unsafe(no_mangle)]
pub extern "C" fn kir_builder_new() -> *mut KirBuilder {
    let builder = Box::new(KirBuilder { _private: [] });
    Box::into_raw(builder)
}

/// Releases a builder created by [`kir_builder_new`].
///
/// # Safety
///
/// `builder` must be null or a pointer returned by [`kir_builder_new`] and must
/// not have been freed previously.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kir_builder_free(builder: *mut KirBuilder) {
    // SAFETY: caller guarantees the pointer is live and owned by this handle.
    if !builder.is_null() {
        drop(unsafe { Box::from_raw(builder) });
    }
}

/// Returns the number of nodes currently held by the builder.
///
/// # Safety
///
/// `builder` must point to a live builder for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kir_builder_node_count(builder: *const KirBuilder) -> usize {
    // SAFETY: the caller guarantees a live, properly aligned builder pointer.
    let _ = unsafe { &*builder };
    0
}
