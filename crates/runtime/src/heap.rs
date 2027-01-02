//! Heap allocation entry points and reference-count diagnostics for compiled Sisu programs.

use alloc::alloc::{Layout, alloc, dealloc, realloc};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::{eprint_fmt, flush_and_ignore_sigpipe, os};

/// Number of objects `sisu_alloc` returned that `sisu_free` has not yet freed.
///
/// A Sisu program runs on one thread, so a separate load and store keep the count exact.
/// `fetch_add` and `fetch_sub` would be locked instructions, each a full memory barrier on
/// x86-64, on every allocation and free: a quarter of the `binary_trees` benchmark's time.
/// Tasks on several threads (ADR 0010) will need a count per thread.
static LIVE: AtomicU64 = AtomicU64::new(0);

/// Validates a non-zero allocation layout, aborting on zero size or invalid alignment.
fn checked_layout(size: usize, align: usize) -> Layout {
    let Ok(layout) = Layout::from_size_align(size, align) else {
        os::abort()
    };
    if size == 0 {
        os::abort()
    }
    layout
}

/// Allocates `size` bytes aligned to `align` for a Sisu object. Generated code calls this
/// to construct a class instance.
///
/// Aborts when `size` is 0 or `align` is not a power of two, or when the layout overflows
/// `isize`; codegen never asks for any of these. Reports out-of-memory and aborts when the
/// allocator returns null, so the result is never null.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_alloc(size: usize, align: usize) -> *mut u8 {
    let layout = checked_layout(size, align);
    // SAFETY: `layout` has a non-zero size, which `alloc` requires.
    let ptr = unsafe { alloc(layout) };
    if ptr.is_null() {
        crate::alloc_oom(layout.size(), layout.align())
    }
    LIVE.store(LIVE.load(Relaxed).wrapping_add(1), Relaxed);
    ptr
}

/// Frees an object that `sisu_alloc`, `sisu_alloc_small`, `sisu_alloc_fast`, or
/// `sisu_alloc_zeroed` returned.
/// Generated code calls this when `--rc-checks` is on or alignment exceeds 8 bytes.
///
/// # Safety
///
/// - `ptr` came from an allocator in the linked runtime with these `size` and `align`.
/// - `ptr` is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_free(ptr: *mut u8, size: usize, align: usize) {
    // SAFETY: `sisu_alloc` accepted `size` and `align` as a valid layout, and the caller
    // passes the same two values.
    let layout = unsafe { Layout::from_size_align_unchecked(size, align) };
    // SAFETY: the caller upholds the `# Safety` contract above: `ptr` was allocated with
    // `layout` and is not used again.
    unsafe { dealloc(ptr, layout) };
    LIVE.store(LIVE.load(Relaxed).wrapping_sub(1), Relaxed);
}

/// Grows or shrinks an object that `sisu_alloc`, `sisu_alloc_small`, `sisu_alloc_fast`,
/// `sisu_alloc_zeroed`, or `sisu_realloc` returned to `new_size` bytes, keeping its first
/// `min(old_size, new_size)` bytes. Generated code calls this to grow a string's block, and an
/// array's block when `push` finds it full. The object stays one object, so the live count does
/// not change.
///
/// Aborts when `new_size` is 0 or the new layout overflows `isize`, as `sisu_alloc` does.
/// Calls `alloc_oom` to report out-of-memory and abort when the allocator returns null, so the
/// result is never null.
///
/// # Safety
///
/// - `ptr` came from an allocator of the linked runtime (`sisu_alloc`, `sisu_alloc_small`,
///   `sisu_alloc_fast`, `sisu_alloc_zeroed`, or `sisu_realloc`) with `old_size` and `align`.
/// - `ptr` is not used after this call.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name and passes a raw pointer"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_realloc(
    ptr: *mut u8,
    old_size: usize,
    align: usize,
    new_size: usize,
) -> *mut u8 {
    let new_layout = checked_layout(new_size, align);
    // SAFETY: the block was allocated with `old_size` and `align`, which `sisu_alloc` or an
    // earlier `sisu_realloc` accepted as a valid layout.
    let layout = unsafe { Layout::from_size_align_unchecked(old_size, align) };
    // SAFETY: the caller upholds the `# Safety` contract above, and `new_size` is non-zero and
    // valid with `align`, as `new_layout` proves.
    let grown = unsafe { realloc(ptr, layout, new_size) };
    if grown.is_null() {
        crate::alloc_oom(new_layout.size(), new_layout.align())
    }
    grown
}

/// Exit code for a reference-count check failure under `--rc-checks`.
const RC_CHECK_EXIT: i32 = 102;

/// Exits with code 102 when any object is still live. Programs compiled with
/// `--rc-checks` call this on a normal exit to detect leaks.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_rc_check_exit() {
    let live = LIVE.load(Relaxed);
    if live != 0 {
        // The flush is a no-op here (`main` already flushed); the call ignores SIGPIPE.
        flush_and_ignore_sigpipe();
        eprint_fmt(format_args!(
            "sisu: rc check: live objects at exit: {live}\n"
        ));
        os::exit(RC_CHECK_EXIT);
    }
}

/// Reports a reference-count fault and exits with code 102. Kind 0 retains an object at count 0.
/// Kind 1 releases an object at count 0. Kind 2 reads a local after a move. Codegen names the
/// kinds `RC_FAULT_RETAIN`, `RC_FAULT_RELEASE` and `RC_FAULT_MOVED` in
/// `crates/sisuc/src/codegen/abi.rs`.
#[cfg_attr(
    not(test),
    expect(
        unsafe_code,
        reason = "generated code calls this function by its unmangled symbol name"
    )
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_rc_fault(kind: u32) -> ! {
    flush_and_ignore_sigpipe();
    match kind {
        0 => eprint_fmt(format_args!(
            "sisu: rc check: retain of an object whose count is 0\n"
        )),
        1 => eprint_fmt(format_args!(
            "sisu: rc check: release of an object whose count is 0\n"
        )),
        2 => eprint_fmt(format_args!(
            "sisu: rc check: read of a local after it was moved\n"
        )),
        other => eprint_fmt(format_args!("sisu: rc check: fault {other}\n")),
    }
    os::exit(RC_CHECK_EXIT)
}
