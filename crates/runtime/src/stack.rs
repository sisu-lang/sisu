//! Stack growth for the generated show and `==` helpers (ADR 0047).
//!
//! A helper that can call itself through an array or an `any` box takes frames for each link of
//! a value. It runs through [`sisu_stack_grow`], so a deep value goes on to a new stack segment.

use core::ffi::c_void;
#[cfg(all(not(miri), not(test)))]
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The stack that must be left for a helper to stay on the current segment. It holds the frames
/// between two checks. The type fixes how many frames those are, and `sisuc` has the same value
/// for its own walks over a type. Keep it below the 256 KiB stack of the small-stack tests.
#[cfg(not(miri))]
const RED_ZONE: usize = 100 * 1024;

/// The size of each new stack segment. A larger size makes fewer system calls, and a deep value
/// holds about one segment for each few thousand links.
#[cfg(not(miri))]
const SEGMENT: usize = 1024 * 1024;

/// Lower bound of the current stack segment (0 until initialized lazily).
// shortcut: process-global stack limit assumes one thread; move to per-thread storage
// before ADR 0063 Stage 1.
#[cfg(all(not(miri), not(test)))]
static STACK_LIMIT: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(not(miri), test))]
std::thread_local! {
    static TEST_STACK_LIMIT: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(not(miri))]
fn load_stack_limit() -> usize {
    #[cfg(not(test))]
    {
        STACK_LIMIT.load(Relaxed)
    }
    #[cfg(test)]
    {
        TEST_STACK_LIMIT.get()
    }
}

#[cfg(not(miri))]
fn store_stack_limit(limit: usize) {
    #[cfg(not(test))]
    STACK_LIMIT.store(limit, Relaxed);
    #[cfg(test)]
    TEST_STACK_LIMIT.set(limit);
}

#[cfg(all(not(miri), target_os = "linux"))]
struct PthreadAttr(libc::pthread_attr_t);

#[cfg(all(not(miri), target_os = "linux"))]
impl Drop for PthreadAttr {
    fn drop(&mut self) {
        // SAFETY: `PthreadAttr` wraps an initialized `pthread_attr_t` destroyed once here.
        #[expect(unsafe_code, reason = "calls libc `pthread_attr_destroy`")]
        unsafe {
            libc::pthread_attr_destroy(&raw mut self.0);
        }
    }
}

#[cfg(all(not(miri), target_os = "linux"))]
fn os_stack_limit() -> Option<usize> {
    let mut attr = core::mem::MaybeUninit::<libc::pthread_attr_t>::zeroed();
    // SAFETY: `attr` is valid writable storage for `pthread_attr_t`.
    #[expect(unsafe_code, reason = "calls libc `pthread_attr_init`")]
    let init = unsafe { libc::pthread_attr_init(attr.as_mut_ptr()) };
    if init != 0 {
        return None;
    }
    #[expect(
        unsafe_code,
        reason = "assumes `pthread_attr_t` was initialized by libc"
    )]
    // SAFETY: `pthread_attr_init` returned 0, so `attr` is initialized.
    let mut attr = PthreadAttr(unsafe { attr.assume_init() });
    // SAFETY: `pthread_self` has no preconditions and returns the current thread handle.
    #[expect(unsafe_code, reason = "calls libc `pthread_self`")]
    let thread = unsafe { libc::pthread_self() };
    // SAFETY: `thread` is the current thread and `attr.0` is initialized.
    #[expect(unsafe_code, reason = "calls libc `pthread_getattr_np`")]
    let getattr = unsafe { libc::pthread_getattr_np(thread, &raw mut attr.0) };
    if getattr != 0 {
        return None;
    }
    let mut stack_addr = core::ptr::null_mut();
    let mut stack_size = 0;
    // SAFETY: `attr.0` was populated by `pthread_getattr_np`; output pointers are writable.
    #[expect(unsafe_code, reason = "calls libc `pthread_attr_getstack`")]
    let getstack = unsafe {
        libc::pthread_attr_getstack(&raw const attr.0, &raw mut stack_addr, &raw mut stack_size)
    };
    if getstack != 0 {
        return None;
    }
    Some(stack_addr.addr())
}

#[cfg(all(not(miri), target_os = "macos"))]
fn os_stack_limit() -> Option<usize> {
    // SAFETY: `pthread_self` has no preconditions and returns the current thread handle.
    #[expect(unsafe_code, reason = "calls libc `pthread_self`")]
    let thread = unsafe { libc::pthread_self() };
    // SAFETY: `thread` is the current thread handle.
    #[expect(unsafe_code, reason = "calls libc `pthread_get_stackaddr_np`")]
    let top = unsafe { libc::pthread_get_stackaddr_np(thread) };
    // SAFETY: `thread` is the current thread handle.
    #[expect(unsafe_code, reason = "calls libc `pthread_get_stacksize_np`")]
    let size = unsafe { libc::pthread_get_stacksize_np(thread) };
    if top.is_null() || size == 0 {
        return None;
    }
    Some(top.addr().saturating_sub(size))
}

#[cfg(not(miri))]
fn page_size() -> usize {
    // SAFETY: `sysconf(_SC_PAGESIZE)` has no preconditions and queries the OS page size.
    #[expect(unsafe_code, reason = "calls libc `sysconf`")]
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(ps).ok().filter(|&n| n > 0).unwrap_or(4096)
}

#[cfg(not(miri))]
struct SegmentGuard {
    base: *mut c_void,
    total: usize,
    prev_limit: usize,
}

#[cfg(not(miri))]
impl Drop for SegmentGuard {
    fn drop(&mut self) {
        store_stack_limit(self.prev_limit);
        // SAFETY: `base` and `total` come from `mmap` and `psm::on_stack` has already returned.
        #[expect(unsafe_code, reason = "calls libc `munmap`")]
        unsafe {
            libc::munmap(self.base, self.total);
        }
    }
}

#[cfg(not(miri))]
#[cold]
#[expect(
    unsafe_code,
    reason = "maps a new stack segment and switches onto it via `psm::on_stack`"
)]
unsafe fn grow_and_run(
    prev_limit: usize,
    body: unsafe extern "C" fn(*mut c_void),
    env: *mut c_void,
) {
    let ps = page_size();
    let Some(seg_size) = SEGMENT.div_ceil(ps).checked_mul(ps) else {
        crate::os::abort()
    };
    let Some(total) = ps.checked_mul(2).and_then(|g| seg_size.checked_add(g)) else {
        crate::os::abort()
    };
    // SAFETY: anonymous private mapping with `total > 0` and no backing file descriptor.
    // Reserve the whole range as `PROT_NONE` so both ends stay guarded.
    let base = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            total,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        crate::alloc_oom(total, ps)
    }
    let stack_base = base.cast::<u8>().wrapping_add(ps);
    // SAFETY: `stack_base` is page-aligned and `[stack_base, stack_base + seg_size)` lies strictly
    // inside the `total`-byte mapping, leaving one `PROT_NONE` guard page at each end.
    let rw = unsafe {
        libc::mprotect(
            stack_base.cast(),
            seg_size,
            libc::PROT_READ | libc::PROT_WRITE,
        )
    };
    if rw != 0 {
        // SAFETY: `base` and `total` are the mapping created above.
        unsafe {
            libc::munmap(base, total);
        }
        crate::alloc_oom(total, ps)
    }
    let _guard = SegmentGuard {
        base,
        total,
        prev_limit,
    };
    store_stack_limit(stack_base.addr());
    let run = || {
        // SAFETY: the caller of `sisu_stack_grow` promised `body(env)` is sound.
        unsafe { body(env) };
    };
    // SAFETY: `stack_base` and `seg_size` are page-aligned, backed by writable `mmap` memory,
    // guarded at both ends by `PROT_NONE` pages, and `body` cannot unwind (`panic = "abort"`).
    unsafe {
        psm::on_stack(stack_base, seg_size, run);
    }
}

#[cfg(not(miri))]
#[cold]
#[inline(never)]
fn init_stack_limit() -> usize {
    let Some(os_limit) = os_stack_limit() else {
        return 0;
    };
    store_stack_limit(os_limit);
    os_limit
}

/// Runs `body(env)` on this stack, or on a new stack segment when less than `RED_ZONE` is left.
///
/// # Safety
///
/// `body` must be safe to call with `env`.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_stack_grow(
    body: unsafe extern "C" fn(*mut c_void),
    env: *mut c_void,
) {
    #[cfg(miri)]
    {
        // SAFETY: the caller promised that this call is sound.
        unsafe { body(env) };
    }
    #[cfg(not(miri))]
    {
        let mut limit = load_stack_limit();
        if limit == 0 {
            limit = init_stack_limit();
        }
        let sp = psm::stack_pointer().addr();
        if limit != 0 && sp >= limit.saturating_add(RED_ZONE) {
            // SAFETY: the caller promised that this call is sound.
            unsafe { body(env) };
            return;
        }
        // SAFETY: the caller promised that `body(env)` is sound.
        unsafe { grow_and_run(limit, body, env) };
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
#[expect(
    unsafe_code,
    reason = "the test calls the runtime's unsafe C ABI functions"
)]
mod tests {
    use super::sisu_stack_grow;
    use core::ffi::c_void;
    use core::hint::black_box;

    /// Subtracts 1 from the `i64` at `env`, and calls itself until that `i64` is 0. Each call holds
    /// 16 KiB of stack while the next call runs.
    unsafe extern "C" fn count_down(env: *mut c_void) {
        // SAFETY: each caller passes the address of an `i64`.
        let left = unsafe { &mut *env.cast::<i64>() };
        *left -= 1;
        let frame = black_box([0_u8; 16 * 1024]);
        if *left > 0 {
            // SAFETY: `count_down` takes the address of an `i64`, and `env` is one.
            unsafe { sisu_stack_grow(count_down, env) };
        }
        black_box(frame);
    }

    #[test]
    fn stack_grow_should_call_the_body_with_the_env() {
        let mut left = 1_i64;
        // SAFETY: `count_down` takes the address of an `i64`, and `left` is one.
        unsafe { sisu_stack_grow(count_down, (&raw mut left).cast()) };
        assert_eq!(left, 0);
    }

    /// 2000 levels of 16 KiB take 32 MiB, more than the stack of a test thread. So a run that ends
    /// has grown the stack.
    #[test]
    #[cfg_attr(miri, ignore = "the levels take too long under Miri")]
    fn stack_grow_should_run_deeper_than_the_stack() {
        let mut left = 2000_i64;
        // SAFETY: `count_down` takes the address of an `i64`, and `left` is one.
        unsafe { sisu_stack_grow(count_down, (&raw mut left).cast()) };
        assert_eq!(left, 0);
    }
}
