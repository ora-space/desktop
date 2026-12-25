//! Times that go into records.

use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Wall clock in milliseconds; good for showing and for ages of days.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Names the current boot of the server.
pub fn boot_id() -> io::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

/// A moment whose age can be told even when the wall clock is corrected, as long as the server
/// was not restarted.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Moment {
    pub wall_ms: u64,
    pub boot: String,
    pub since_boot_ms: u64,
}

impl Moment {
    pub fn now() -> io::Result<Self> {
        Ok(Self {
            wall_ms: now_ms(),
            boot: boot_id()?,
            since_boot_ms: since_boot_ms(),
        })
    }

    /// How long ago it was; zero when the clock says it is in the future.
    pub fn age(&self) -> io::Result<Duration> {
        let now = Self::now()?;
        Ok(Duration::from_millis(if self.boot == now.boot {
            now.since_boot_ms.saturating_sub(self.since_boot_ms)
        } else {
            now.wall_ms.saturating_sub(self.wall_ms)
        }))
    }
}

/// Time since the server started, including time it was suspended.
fn since_boot_ms() -> u64 {
    let now = clock_gettime(ClockId::Boottime);
    now.tv_sec as u64 * 1000 + now.tv_nsec as u64 / 1_000_000
}
