//! ArrayBuffer backing stores aren't covered by the JS heap limit. Charge
//! fixed buffers against a separate per-isolate budget. V8 directly manages
//! resizable buffers but also consults the maximum allocation size for them.
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};

const LIMIT: usize = 128 * 1024 * 1024;

extern "C" fn allocate(used: &AtomicUsize, len: usize) -> *mut c_void {
    let reserved = used.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        current.checked_add(len).filter(|&sum| sum <= LIMIT)
    });
    if reserved.is_err() {
        return std::ptr::null_mut();
    }
    // SAFETY: same C allocator as release; zero-fill even when V8 doesn't
    // require it. Allocation failure is reported to V8 as a null pointer.
    let ptr = unsafe { libc::calloc(len.max(1), 1) };
    if ptr.is_null() {
        used.fetch_sub(len, Ordering::Relaxed);
    }
    ptr
}
extern "C" fn release(used: &AtomicUsize, ptr: *mut c_void, len: usize) {
    // SAFETY: V8 returns each allocation once to its originating allocator.
    unsafe { libc::free(ptr) };
    used.fetch_sub(len, Ordering::Relaxed);
}
extern "C" fn destroy(handle: *const AtomicUsize) {
    // SAFETY: V8 invokes this once after the last allocator reference drops.
    drop(unsafe { Box::from_raw(handle.cast_mut()) });
}
extern "C" fn maximum(_: &AtomicUsize) -> usize {
    LIMIT
}

pub fn params() -> v8::CreateParams {
    static TABLE: v8::RustAllocatorVtable<AtomicUsize> = v8::RustAllocatorVtable {
        allocate,
        allocate_uninitialized: allocate,
        free: release,
        drop: destroy,
        max_allocation_size: Some(maximum),
    };
    let handle = Box::into_raw(Box::new(AtomicUsize::new(0)));
    // SAFETY: TABLE has static lifetime. Ownership of the boxed counter moves
    // to the allocator; only destroy reclaims it. All callbacks are thread safe.
    let allocator = unsafe { v8::new_rust_allocator(handle, &TABLE) };
    v8::CreateParams::default().array_buffer_allocator(allocator)
}
