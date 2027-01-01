//! Minimal spin lock for `#![no_std]` runtime statics.

use core::cell::UnsafeCell;
use core::fmt;
use core::hint::spin_loop;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// Mutual exclusion lock that spins without `std::sync::Mutex`.
///
/// Sisu programs run on one thread today, so acquisition succeeds on the first atomic exchange;
/// tests may access statics from multiple threads.
pub(crate) struct SpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

#[expect(
    unsafe_code,
    reason = "shares `UnsafeCell<T>` across threads behind an atomic lock"
)]
// SAFETY: `SpinLock<T>` provides exclusive access to `T` while `locked` is `true`, so sharing a
// reference across threads is sound whenever `T` can move across threads.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    /// Acquires the lock and returns a guard that releases it on drop.
    pub(crate) fn lock(&self) -> SpinLockGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                spin_loop();
            }
        }
        SpinLockGuard {
            lock: self,
            _marker: PhantomData,
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for SpinLock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            let guard = SpinLockGuard {
                lock: self,
                _marker: PhantomData,
            };
            f.debug_struct("SpinLock").field("value", &*guard).finish()
        } else {
            f.debug_struct("SpinLock")
                .field("value", &"<locked>")
                .finish()
        }
    }
}

/// Guard returned by [`SpinLock::lock`].
pub(crate) struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
    // Ensures `SpinLockGuard<'a, T>` is `Sync` only when `T: Sync`.
    _marker: PhantomData<&'a mut T>,
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        #[expect(
            unsafe_code,
            reason = "borrows the value protected by the held spin lock"
        )]
        // SAFETY: the guard proves exclusive ownership of `locked`.
        unsafe {
            &*self.lock.value.get()
        }
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        #[expect(
            unsafe_code,
            reason = "mutably borrows the value protected by the held spin lock"
        )]
        // SAFETY: the guard proves exclusive ownership of `locked`.
        unsafe {
            &mut *self.lock.value.get()
        }
    }
}

impl<T> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

impl<T: fmt::Debug> fmt::Debug for SpinLockGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}
