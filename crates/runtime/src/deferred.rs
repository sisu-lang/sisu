//! The queue of drops that wait past the drop depth limit (ADR 0038).
//!
//! A generated drop function counts its depth. At the limit it does not recurse: it puts its
//! block in this queue and returns. The drop that brings the depth back to 0 empties the queue.
//! A deferred block has count 0 and keeps its fields, so its drop function frees them when it
//! runs. The generated code calls [`sisu_drop_drain`] only at drop depth 0. A Sisu program runs
//! on one thread, and the queue is only used at the limit, so a spin lock is cheap enough.

use alloc::collections::VecDeque;

use crate::sync::SpinLock;

/// A block and the drop function that frees it.
type Entry = (*mut u8, unsafe extern "C" fn(*mut u8));

struct Deferred {
    /// The deferred drops, oldest first. The capacity stays after the queue is empty.
    queue: VecDeque<Entry>,
    /// Whether a call of [`sisu_drop_drain`] is running its loop.
    draining: bool,
}

#[expect(
    unsafe_code,
    reason = "stores raw block pointers inside the `SpinLock`-protected deferred queue"
)]
// SAFETY: Sisu programs run on one thread, and `DEFERRED` is only accessed while holding the
// spin lock; `Entry` carries a raw pointer that moves between defer and drain on that thread.
unsafe impl Send for Deferred {}

// shortcut: process-global deferred queue assumes one thread; move to per-thread storage
// before ADR 0063 Stage 1.
static DEFERRED: SpinLock<Deferred> = SpinLock::new(Deferred {
    queue: VecDeque::new(),
    draining: false,
});

/// Puts `(block, drop)` at the back of the queue. `drop(block)` runs when [`sisu_drop_drain`]
/// reaches it. A failed allocation aborts the process, as `VecDeque` does.
///
/// # Safety
///
/// `drop(block)` is sound to call once, at any later time on this thread, and `block` stays
/// valid until then.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn sisu_drop_defer(block: *mut u8, drop: unsafe extern "C" fn(*mut u8)) {
    DEFERRED.lock().queue.push_back((block, drop));
}

/// Takes the front entry of the queue and calls its drop function, until the queue is empty.
/// A drop function can add entries, and this loop runs them too. When a loop is already
/// running, a call returns at once, so the stack does not grow with the chain.
#[expect(
    unsafe_code,
    reason = "generated code calls this function by its unmangled symbol name"
)]
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn sisu_drop_drain() {
    {
        let mut state = DEFERRED.lock();
        if state.draining {
            return;
        }
        state.draining = true;
    }
    // The entry leaves the queue and the lock drops before the call, so the call can defer
    // again or re-enter `sisu_drop_drain` without deadlocking.
    loop {
        let next = {
            let mut state = DEFERRED.lock();
            let entry = state.queue.pop_front();
            if entry.is_none() {
                state.draining = false;
            }
            entry
        };
        let Some((block, drop)) = next else {
            return;
        };
        // SAFETY: `sisu_drop_defer`'s caller promised that this call is sound.
        unsafe { drop(block) };
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
#[expect(
    unsafe_code,
    reason = "the test calls the runtime's unsafe C ABI functions"
)]
mod tests {
    use std::cell::RefCell;
    use std::ptr;

    use super::{sisu_drop_defer, sisu_drop_drain};

    thread_local! {
        /// The tags of the drops that ran, in order.
        static RECORD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    /// The tag that a test passes as a block: the block's address, which nothing reads through.
    fn tag(n: u8) -> *mut u8 {
        ptr::without_provenance_mut(usize::from(n))
    }

    fn record(block: *mut u8) {
        RECORD.with_borrow_mut(|record| record.push(u8::try_from(block.addr()).unwrap()));
    }

    unsafe extern "C" fn record_1(block: *mut u8) {
        record(block);
    }

    unsafe extern "C" fn record_2(block: *mut u8) {
        record(block);
        // SAFETY: `record_4` only records the tag, and the queue is not borrowed here.
        unsafe { sisu_drop_defer(tag(4), record_4) };
        // A loop is already running, so this call returns at once.
        sisu_drop_drain();
        // A second loop would have run 3 and 4 here.
        assert_eq!(recorded(), [1, 2]);
    }

    unsafe extern "C" fn record_3(block: *mut u8) {
        record(block);
    }

    unsafe extern "C" fn record_4(block: *mut u8) {
        record(block);
    }

    unsafe extern "C" fn record_5(block: *mut u8) {
        record(block);
    }

    fn recorded() -> Vec<u8> {
        RECORD.with_borrow(Clone::clone)
    }

    /// GIVEN the runtime's deferred queue and three deferred drops whose drop functions
    ///   record their order
    /// AND the second drop function adds a fourth drop and then calls the function that
    ///   empties the queue
    /// WHEN the queue is emptied, in the runtime's unit tests and under `make miri`
    /// THEN the drop functions run in the order 1, 2, 3, 4
    /// AND at most one loop that empties the queue runs at a time
    /// AND a later call that empties the queue runs a later drop
    #[test]
    fn deferred_queue_should_run_drops_in_order_in_one_loop() {
        // SAFETY: `record_1` only records the tag it gets.
        unsafe { sisu_drop_defer(tag(1), record_1) };
        // SAFETY: `record_2` only records the tag it gets.
        unsafe { sisu_drop_defer(tag(2), record_2) };
        // SAFETY: `record_3` only records the tag it gets.
        unsafe { sisu_drop_defer(tag(3), record_3) };
        sisu_drop_drain();
        assert_eq!(recorded(), [1, 2, 3, 4]);
        sisu_drop_drain();
        assert_eq!(
            recorded(),
            [1, 2, 3, 4],
            "a second drain should find nothing"
        );
        // SAFETY: `record_5` only records the tag it gets.
        unsafe { sisu_drop_defer(tag(5), record_5) };
        sisu_drop_drain();
        assert_eq!(
            recorded(),
            [1, 2, 3, 4, 5],
            "a drain should run after the first loop ended"
        );
    }
}
