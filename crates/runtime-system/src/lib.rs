//! `libsisu_runtime_system.a`: the Sisu runtime, allocating through the System allocator.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(all(coverage_nightly, test), feature(coverage_attribute))]

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;

use sisu_runtime as _;

/// The largest block size accepted by `sisu_alloc_small` (`128 * sizeof(void*)`), matching
/// `sisu-runtime-mimalloc`.
const SMALL_SIZE_MAX: usize = 128 * size_of::<usize>();

/// Alignment reported on OOM (`malloc` guarantees at least 8-byte alignment on all Sisu targets).
const FAST_ALIGN: usize = 8;

#[expect(
    unsafe_code,
    reason = "calls libc `malloc`, `calloc`, `realloc`, `posix_memalign`, and `free`"
)]
unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    fn posix_memalign(memptr: *mut *mut c_void, align: usize, size: usize) -> i32;
    fn free(ptr: *mut c_void);
}

struct SystemAlloc;

#[cfg(not(test))]
#[global_allocator]
static GLOBAL: SystemAlloc = SystemAlloc;

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    sisu_runtime::panic_abort_with_info(info)
}

// Precompiled `alloc` and `compiler_builtins` in the sysroot carry unwind metadata referencing
// `rust_eh_personality` even though every Sisu binary links with `panic = "abort"`.
#[cfg(not(test))]
#[expect(
    unsafe_code,
    reason = "exports the symbol referenced by sysroot `alloc`/`compiler_builtins` unwind metadata"
)]
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() -> ! {
    sisu_runtime::panic_abort()
}

#[expect(
    unsafe_code,
    reason = "implements `GlobalAlloc` over libc allocator functions"
)]
// SAFETY: delegates to libc `malloc`, `calloc`, `realloc`, `posix_memalign`, and `free`,
// honoring `GlobalAlloc`'s alignment, zeroing, and size-preservation contracts.
unsafe impl GlobalAlloc for SystemAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= FAST_ALIGN && layout.align() <= layout.size() {
            // SAFETY: `GlobalAlloc::alloc` promises `layout.size() > 0`, and
            // `layout.align() <= layout.size()` satisfies C17 DR 445 alignment for `malloc`.
            return unsafe { malloc(layout.size()) }.cast::<u8>();
        }
        let align = layout.align().max(size_of::<*mut c_void>());
        let mut out = core::ptr::null_mut();
        // SAFETY: `align` is a power of two at least `size_of::<*mut c_void>()`, so it is a
        // multiple of `size_of::<*mut c_void>()` as `posix_memalign` requires.
        let rc = unsafe { posix_memalign(&raw mut out, align, layout.size()) };
        if rc == 0 {
            out.cast::<u8>()
        } else {
            core::ptr::null_mut()
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= FAST_ALIGN && layout.align() <= layout.size() {
            // SAFETY: `GlobalAlloc::alloc_zeroed` promises `layout.size() > 0`, and
            // `layout.align() <= layout.size()` satisfies C17 DR 445 alignment for `calloc`.
            return unsafe { calloc(1, layout.size()) }.cast::<u8>();
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc_zeroed`'s contract, which matches `alloc`.
        let ptr = unsafe { self.alloc(layout) };
        if !ptr.is_null() {
            // SAFETY: `ptr` points to `layout.size()` writable bytes just allocated above.
            unsafe { ptr.write_bytes(0, layout.size()) };
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        // SAFETY: caller promises `ptr` came from this allocator and is not used again.
        unsafe { free(ptr.cast::<c_void>()) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.align() <= FAST_ALIGN && layout.align() <= new_size {
            // SAFETY: `ptr` came from `malloc`/`calloc`/`realloc`, `new_size > 0`, and
            // `layout.align() <= new_size` satisfies C17 DR 445 alignment for `realloc`.
            return unsafe { realloc(ptr.cast::<c_void>(), new_size) }.cast::<u8>();
        }
        // SAFETY: `GlobalAlloc::realloc` promises `new_size` is valid with `layout.align()`.
        let new_layout = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        // SAFETY: `new_layout` is non-zero and valid.
        let new_ptr = unsafe { self.alloc(new_layout) };
        if !new_ptr.is_null() {
            // SAFETY: `ptr` holds `layout.size()` bytes and `new_ptr` is disjoint with `new_size`.
            unsafe { core::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size)) };
            // SAFETY: `ptr` was allocated with `layout` and is replaced by `new_ptr`.
            unsafe { self.dealloc(ptr, layout) };
        }
        new_ptr
    }
}

/// Allocates a small block (`1 <= size <= SMALL_SIZE_MAX`, alignment at most 8) directly through
/// the system `malloc`, without layout checks or `LIVE` counter updates. Aborts on OOM.
///
/// # Safety
///
/// - `1 <= size <= SMALL_SIZE_MAX` (matches the precondition of `sisu-runtime-mimalloc`).
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_alloc_small(size: usize) -> *mut u8 {
    debug_assert!(
        (1..=SMALL_SIZE_MAX).contains(&size),
        "`sisu_alloc_small` requires `1 <= size <= {SMALL_SIZE_MAX}`, got {size}"
    );
    // SAFETY: `malloc` accepts any byte count and returns null on failure.
    let ptr = unsafe { malloc(size) }.cast::<u8>();
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Allocates a block (alignment at most 8) directly through the system `malloc`, without layout
/// checks or `LIVE` counter updates. Aborts on OOM.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc_fast(size: usize) -> *mut u8 {
    debug_assert!(size > 0, "`sisu_alloc_fast` requires `size > 0`");
    // SAFETY: `malloc` accepts any byte count and returns null on failure.
    let ptr = unsafe { malloc(size) }.cast::<u8>();
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Allocates a zero-initialized block (alignment at most 8) directly through the system `calloc`,
/// without layout checks or `LIVE` counter updates. Aborts on OOM.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc_zeroed(size: usize) -> *mut u8 {
    debug_assert!(size > 0, "`sisu_alloc_zeroed` requires `size > 0`");
    // SAFETY: `calloc` accepts any count and byte size and returns null on failure.
    let ptr = unsafe { calloc(1, size) }.cast::<u8>();
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Frees a block allocated by the system allocator (through `sisu_alloc_small`,
/// `sisu_alloc_fast`, `sisu_alloc_zeroed`, `sisu_alloc`, or `sisu_realloc`) without `LIVE`
/// counter updates.
///
/// # Safety
///
/// - `ptr` came from the system allocator and is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_free_fast(ptr: *mut u8) {
    // SAFETY: the caller upholds that `ptr` came from the system allocator and is not used again.
    unsafe { free(ptr.cast::<c_void>()) };
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::*;

    #[test]
    #[expect(
        unsafe_code,
        reason = "exercises the raw-pointer allocator entry points and interop with `sisu_realloc`"
    )]
    fn fast_allocator_should_round_trip_small_large_and_reallocated_blocks() {
        for size in [1, 24, SMALL_SIZE_MAX] {
            // SAFETY: `size` is in `1..=SMALL_SIZE_MAX`.
            let ptr = unsafe { sisu_alloc_small(size) };
            assert!(!ptr.is_null());
            assert!((ptr as usize).is_multiple_of(FAST_ALIGN));
            // SAFETY: `ptr` points to `size` writable bytes allocated above.
            unsafe { ptr.write(0xA5) };
            // SAFETY: `ptr` was just initialized above.
            assert_eq!(unsafe { ptr.read() }, 0xA5);
            // SAFETY: `size - 1` stays within the `size`-byte allocation.
            let last = unsafe { ptr.add(size - 1) };
            // SAFETY: `last` points inside the `size`-byte allocation.
            unsafe { last.write(0x5A) };
            // SAFETY: `last` was just initialized above.
            assert_eq!(unsafe { last.read() }, 0x5A);
            // SAFETY: `ptr` came from `sisu_alloc_small` above and is not used again.
            unsafe { sisu_free_fast(ptr) };
        }

        let big = sisu_alloc_fast(SMALL_SIZE_MAX + 64);
        assert!(!big.is_null());
        assert!((big as usize).is_multiple_of(FAST_ALIGN));
        // SAFETY: `big` points to at least 1 writable byte allocated above.
        unsafe { big.write(0x42) };
        // SAFETY: `big` came from `sisu_alloc_fast` with `SMALL_SIZE_MAX + 64` bytes.
        let grown =
            unsafe { sisu_runtime::sisu_realloc(big, SMALL_SIZE_MAX + 64, FAST_ALIGN, 4096) };
        assert!(!grown.is_null());
        assert!((grown as usize).is_multiple_of(FAST_ALIGN));
        // SAFETY: `sisu_realloc` preserved the first byte initialized above.
        assert_eq!(unsafe { grown.read() }, 0x42);
        // SAFETY: `grown` came from `sisu_realloc` above and is not used again.
        unsafe { sisu_free_fast(grown) };
    }

    /// GIVEN small and large byte counts
    /// WHEN `sisu_alloc_zeroed` allocates each block
    /// THEN each block is non-null, `FAST_ALIGN`-aligned, zero-filled, works with `sisu_realloc`,
    ///   and frees cleanly with `sisu_free_fast`
    #[test]
    #[expect(
        unsafe_code,
        reason = "exercises `sisu_alloc_zeroed` and its interop with `sisu_realloc` and `sisu_free_fast`"
    )]
    fn zeroed_allocator_should_return_zeroed_aligned_blocks_and_interop() {
        for size in [1, 24, SMALL_SIZE_MAX, SMALL_SIZE_MAX + 64, 1 << 20] {
            let dirty = sisu_alloc_fast(size);
            assert!(!dirty.is_null());
            // SAFETY: `dirty` points to `size` writable bytes allocated above.
            unsafe { dirty.write_bytes(0xAA, size) };
            // SAFETY: `dirty` came from `sisu_alloc_fast` and is not used again.
            unsafe { sisu_free_fast(dirty) };

            let ptr = sisu_alloc_zeroed(size);
            assert!(!ptr.is_null());
            assert!((ptr as usize).is_multiple_of(FAST_ALIGN));
            // SAFETY: `ptr` points to `size` initialized bytes from `calloc`.
            let bytes = unsafe { core::slice::from_raw_parts(ptr, size) };
            assert!(
                bytes.iter().all(|&b| b == 0),
                "size {size} returned non-zero byte"
            );
            // SAFETY: `ptr` came from `sisu_alloc_zeroed` and is not used again.
            unsafe { sisu_free_fast(ptr) };
        }

        let initial = 64;
        let ptr = sisu_alloc_zeroed(initial);
        assert!(!ptr.is_null());
        assert!((ptr as usize).is_multiple_of(FAST_ALIGN));
        // SAFETY: `ptr` points to `initial` writable bytes allocated above.
        unsafe { ptr.write(0x5A) };
        // SAFETY: `ptr` came from `sisu_alloc_zeroed` with `initial` bytes and `FAST_ALIGN`.
        let grown = unsafe { sisu_runtime::sisu_realloc(ptr, initial, FAST_ALIGN, 4096) };
        assert!(!grown.is_null());
        assert!((grown as usize).is_multiple_of(FAST_ALIGN));
        // SAFETY: `sisu_realloc` preserved the bytes initialized above.
        assert_eq!(unsafe { grown.read() }, 0x5A);
        // SAFETY: `grown` has 4096 bytes, so offset 1 stays inside the allocation.
        let second = unsafe { grown.add(1) };
        // SAFETY: byte 1 was zero-initialized by `sisu_alloc_zeroed`, then kept by `sisu_realloc`.
        assert_eq!(unsafe { second.read() }, 0);
        // SAFETY: `grown` came from `sisu_realloc` above and is not used again.
        unsafe { sisu_free_fast(grown) };
    }

    #[test]
    #[expect(
        unsafe_code,
        reason = "directly exercises `SystemAlloc`'s `GlobalAlloc` implementation"
    )]
    fn system_alloc_should_align_zero_and_preserve_bytes_on_realloc() {
        let alloc = SystemAlloc;
        for align in [8, 16, 64, 4096] {
            let layout = Layout::from_size_align(64, align).expect("valid layout");
            // SAFETY: `layout` has non-zero size.
            let dirty = unsafe { alloc.alloc(layout) };
            assert!(!dirty.is_null(), "alloc failed for align {align}");
            assert!(
                (dirty as usize).is_multiple_of(align),
                "alloc returned misaligned pointer for align {align}"
            );
            // SAFETY: `dirty` points to 64 writable bytes.
            unsafe { dirty.write_bytes(0xAA, 64) };
            // SAFETY: `dirty` came from `alloc.alloc(layout)` and is not used again.
            unsafe { alloc.dealloc(dirty, layout) };

            // SAFETY: `layout` has non-zero size.
            let zeroed = unsafe { alloc.alloc_zeroed(layout) };
            assert!(!zeroed.is_null(), "alloc_zeroed failed for align {align}");
            assert!(
                (zeroed as usize).is_multiple_of(align),
                "alloc_zeroed returned misaligned pointer for align {align}"
            );
            // SAFETY: `zeroed` points to 64 initialized bytes.
            let bytes = unsafe { core::slice::from_raw_parts_mut(zeroed, 64) };
            assert!(
                bytes.iter().all(|&b| b == 0),
                "alloc_zeroed returned non-zero byte for align {align}"
            );
            for (i, slot) in bytes.iter_mut().enumerate() {
                *slot = u8::try_from(i).expect("index < 64 fits in u8");
            }

            let grown_size = 256;
            // SAFETY: `zeroed` came from `alloc.alloc_zeroed(layout)` and `grown_size` is valid.
            let grown = unsafe { alloc.realloc(zeroed, layout, grown_size) };
            assert!(!grown.is_null(), "grow realloc failed for align {align}");
            assert!(
                (grown as usize).is_multiple_of(align),
                "grow realloc returned misaligned pointer for align {align}"
            );
            // SAFETY: `grown` points to 256 bytes with the first 64 initialized.
            let grown_bytes = unsafe { core::slice::from_raw_parts_mut(grown, grown_size) };
            for (i, &byte) in grown_bytes[..64].iter().enumerate() {
                assert_eq!(
                    byte,
                    u8::try_from(i).expect("index < 64 fits in u8"),
                    "grow realloc lost byte {i} for align {align}"
                );
            }
            for (i, slot) in grown_bytes[64..].iter_mut().enumerate() {
                *slot = u8::try_from(i).expect("index < 192 fits in u8");
            }

            let grown_layout = Layout::from_size_align(grown_size, align).expect("valid layout");
            let shrunk_size = 32;
            // SAFETY: `grown` came from `alloc.realloc` with `grown_layout`.
            let shrunk = unsafe { alloc.realloc(grown, grown_layout, shrunk_size) };
            assert!(!shrunk.is_null(), "shrink realloc failed for align {align}");
            assert!(
                (shrunk as usize).is_multiple_of(align),
                "shrink realloc returned misaligned pointer for align {align}"
            );
            // SAFETY: `shrunk` points to 32 bytes preserved from `grown`.
            let shrunk_bytes = unsafe { core::slice::from_raw_parts(shrunk, shrunk_size) };
            for (i, &byte) in shrunk_bytes.iter().enumerate() {
                assert_eq!(
                    byte,
                    u8::try_from(i).expect("index < 32 fits in u8"),
                    "shrink realloc lost byte {i} for align {align}"
                );
            }

            let shrunk_layout = Layout::from_size_align(shrunk_size, align).expect("valid layout");
            // SAFETY: `shrunk` came from `alloc.realloc` with `shrunk_layout`.
            unsafe { alloc.dealloc(shrunk, shrunk_layout) };
        }

        // C17 DR 445 allows `malloc`/`calloc`/`realloc` to under-align when `size < align`.
        for align in [1, 2, 4, 8] {
            assert_small_align(&alloc, align);
        }
    }

    #[expect(
        unsafe_code,
        reason = "directly exercises `SystemAlloc` with `size < align`"
    )]
    fn assert_small_align(alloc: &SystemAlloc, align: usize) {
        let small = Layout::from_size_align(1, align).expect("valid layout");
        // SAFETY: `small` has non-zero size.
        let ptr = unsafe { alloc.alloc(small) };
        assert!(!ptr.is_null(), "small alloc failed for align {align}");
        assert!(
            (ptr as usize).is_multiple_of(align),
            "small alloc returned misaligned pointer for align {align}"
        );
        // SAFETY: `ptr` came from `alloc.alloc(small)` and is not used again.
        unsafe { alloc.dealloc(ptr, small) };

        // SAFETY: `small` has non-zero size.
        let zeroed = unsafe { alloc.alloc_zeroed(small) };
        assert!(
            !zeroed.is_null(),
            "small alloc_zeroed failed for align {align}"
        );
        assert!(
            (zeroed as usize).is_multiple_of(align),
            "small alloc_zeroed returned misaligned pointer for align {align}"
        );
        // SAFETY: `zeroed` points to 1 initialized byte.
        let first_zero = unsafe { zeroed.read() };
        assert_eq!(
            first_zero, 0,
            "small alloc_zeroed returned non-zero byte for align {align}"
        );
        // SAFETY: `zeroed` came from `alloc.alloc_zeroed(small)` and is not used again.
        unsafe { alloc.dealloc(zeroed, small) };

        let wide = Layout::from_size_align(64, align).expect("valid layout");
        // SAFETY: `wide` has non-zero size.
        let buf = unsafe { alloc.alloc(wide) };
        assert!(!buf.is_null(), "wide alloc failed for align {align}");
        // SAFETY: `buf` points to 64 writable bytes.
        unsafe { buf.write(0x5A) };
        // SAFETY: `buf` came from `alloc.alloc(wide)` and new size 1 is non-zero.
        let shrunk = unsafe { alloc.realloc(buf, wide, 1) };
        assert!(
            !shrunk.is_null(),
            "shrink-to-1 realloc failed for align {align}"
        );
        assert!(
            (shrunk as usize).is_multiple_of(align),
            "shrink-to-1 realloc returned misaligned pointer for align {align}"
        );
        // SAFETY: `shrunk` preserves the first byte written before `realloc`.
        let first_shrunk = unsafe { shrunk.read() };
        assert_eq!(
            first_shrunk, 0x5A,
            "shrink-to-1 realloc lost first byte for align {align}"
        );
        // SAFETY: `shrunk` came from `alloc.realloc` with size 1 and `align`.
        unsafe { alloc.dealloc(shrunk, small) };
    }
}
