//! Ending every process of a command: first asking, then killing.

use crate::helper::processes::{descendants, signal};
use ora_remote_protocol::StopReason;
use rustix::process::Signal;
use std::io;
use std::time::{Duration, Instant};

/// Pause between two rounds of killing. A round only finds what exists at that moment, and
/// processes may still start others.
const KILL_INTERVAL: Duration = Duration::from_millis(50);

/// An end that has begun and is not taken back.
pub struct Ending {
    pub reason: StopReason,
    pub next_step: Instant,
    kill_at: Instant,
    was_asked: bool,
}

impl Ending {
    pub fn begin(reason: StopReason, patience: Duration) -> Self {
        let now = Instant::now();
        Self {
            reason,
            next_step: now,
            kill_at: now + patience,
            was_asked: false,
        }
    }

    /// Leaves less time than before.
    pub fn hurry(&mut self, patience: Duration) {
        self.kill_at = self.kill_at.min(Instant::now() + patience);
        self.next_step = self.next_step.min(self.kill_at);
    }

    /// Does what is due. Only processes below this one are signalled, so it cannot hit others.
    pub fn proceed(&mut self, now: Instant) -> io::Result<()> {
        if now < self.next_step {
            return Ok(());
        }
        let kill = now >= self.kill_at;
        if kill || !self.was_asked {
            for process in descendants(std::process::id())? {
                signal(process, if kill { Signal::KILL } else { Signal::TERM })?;
            }
        }
        self.was_asked = true;
        self.next_step = if kill {
            now + KILL_INTERVAL
        } else {
            self.kill_at
        };
        Ok(())
    }
}
