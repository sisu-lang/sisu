//! `libsisu_runtime_mimalloc.a`: the Sisu runtime, allocating through mimalloc.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(all(coverage_nightly, test), feature(coverage_attribute))]

use mimalloc::MiMalloc;
use sisu_runtime as _;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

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

/// The largest block size that mimalloc v3's `mi_malloc_small` accepts (`128 * sizeof(void*)`).
const SMALL_SIZE_MAX: usize = 128 * size_of::<usize>();

/// Natural alignment guaranteed by `mi_malloc_small` and `mi_malloc` for every non-zero Sisu
/// block (at least 8 bytes on 64-bit targets).
const FAST_ALIGN: usize = 8;

#[expect(
    unsafe_code,
    reason = "calls mimalloc's C symbols already linked by the `mimalloc` crate"
)]
unsafe extern "C" {
    fn mi_malloc_small(size: usize) -> *mut u8;
    fn mi_malloc(size: usize) -> *mut u8;
    fn mi_zalloc(size: usize) -> *mut u8;
    fn mi_free(ptr: *mut u8);
}

/// Allocates a small block (`1 <= size <= SMALL_SIZE_MAX`, alignment at most 8) directly through
/// mimalloc, without layout checks or `LIVE` counter updates. Aborts on OOM.
///
/// # Safety
///
/// - `1 <= size <= SMALL_SIZE_MAX` (`mi_malloc_small` indexes the direct small-page table without
///   a release bounds check).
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
    // SAFETY: caller upholds `1 <= size <= SMALL_SIZE_MAX`, which `mi_malloc_small` requires.
    let ptr = unsafe { mi_malloc_small(size) };
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Allocates a block (alignment at most 8) directly through mimalloc, without layout checks or
/// `LIVE` counter updates. Aborts on OOM.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc_fast(size: usize) -> *mut u8 {
    debug_assert!(size > 0, "`sisu_alloc_fast` requires `size > 0`");
    // SAFETY: `mi_malloc` accepts any byte count and returns null on failure.
    let ptr = unsafe { mi_malloc(size) };
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Allocates a zero-initialized block (alignment at most 8) directly through mimalloc, without
/// layout checks or `LIVE` counter updates. Aborts on OOM.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc_zeroed(size: usize) -> *mut u8 {
    debug_assert!(size > 0, "`sisu_alloc_zeroed` requires `size > 0`");
    // SAFETY: `mi_zalloc` accepts any byte count and returns null on failure.
    let ptr = unsafe { mi_zalloc(size) };
    if ptr.is_null() {
        sisu_runtime::alloc_oom(size, FAST_ALIGN);
    }
    ptr
}

/// Frees a block allocated by mimalloc (through `sisu_alloc_small`, `sisu_alloc_fast`,
/// `sisu_alloc_zeroed`, `sisu_alloc`, or `sisu_realloc`) without `LIVE` counter updates.
///
/// # Safety
///
/// - `ptr` came from this runtime's allocator and is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_free_fast(ptr: *mut u8) {
    // SAFETY: the caller upholds that `ptr` came from mimalloc and is not used again.
    unsafe { mi_free(ptr) };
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
            // SAFETY: `ptr` points to `size` initialized bytes from `mi_zalloc`.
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
}
