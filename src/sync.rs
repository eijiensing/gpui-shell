//! Poison-tolerant locking for state shared with background threads.
//!
//! A panic in a watcher thread marks its mutex as poisoned. Panicking the UI
//! thread on every later access would turn a recoverable background failure
//! into an application crash, so these helpers recover the inner value
//! instead.

use std::sync::{Mutex, MutexGuard};

/// Locks `mutex`, recovering the value if a previous holder panicked.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
