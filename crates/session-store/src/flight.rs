//! Per-key miss coalescing gate shared by the transcript and snapshot caches.

use std::sync::{Condvar, Mutex};

/// A one-shot completion gate: waiters block until the miss owner calls [`Flight::finish`].
pub(crate) struct Flight {
    done: Mutex<bool>,
    ready: Condvar,
}

impl Flight {
    /// Creates a pending flight gate.
    pub(crate) fn new() -> Self {
        Self {
            done: Mutex::new(false),
            ready: Condvar::new(),
        }
    }

    /// Blocks until the owner publishes its outcome and wakes every waiter.
    pub(crate) fn wait(&self) {
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            done = self
                .ready
                .wait(done)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Marks the flight complete and wakes all waiters.
    pub(crate) fn finish(&self) {
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *done = true;
        self.ready.notify_all();
    }
}
