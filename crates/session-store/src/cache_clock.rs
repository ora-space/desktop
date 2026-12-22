//! Injectable monotonic clock for native-session cache expiry.

use std::time::{Duration, Instant};

/// Supplies a monotonic elapsed time used for transcript-cache and snapshot-cache TTLs.
///
/// Production uses [`SystemCacheClock`]; tests inject a manually advanced clock to drive idle
/// and absolute expiry deterministically without sleeping.
pub trait NativeSessionClock: Send + Sync {
    /// Returns the elapsed time since the clock's arbitrary origin.
    fn elapsed(&self) -> Duration;
}

/// Monotonic process clock anchored when the cache runtime is created.
#[derive(Debug)]
pub struct SystemCacheClock {
    start: Instant,
}

impl SystemCacheClock {
    /// Creates a clock anchored at the current instant.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemCacheClock {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeSessionClock for SystemCacheClock {
    fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }
}
