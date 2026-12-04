//! A single reclaim for a caller that keeps no evidence and will not look again.
//!
//! [`super::freeze`] may leave a frozen process stopped when it cannot pin it again for the final
//! kill, because its callers scan again and kill it later. A caller that reclaims once has no
//! later call, so here every process is frozen only through a pidfd that was opened first and is
//! kept until the end, and the end always either kills it or lets it run again. The number of kept
//! pidfds is bounded; past the bound a newly claimed process is killed without being frozen.
//!
//! The call also has a deadline that cancels it where it runs rather than only releasing whoever
//! waits on it: once the deadline passes no new scan starts and no newly found process is claimed,
//! frozen or signalled, so a scan that hung past it cannot reach processes a later launch started.

use super::super::linux_process::{LinuxPidFd, ProcessSignal, linux_process};
use super::freeze::FREEZE_BOUND;
use super::{ClaimedProcess, MarkScan, scan};
use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The bounds of one reclaim.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// How long after the call starts frozen processes are settled even while a scan hangs.
    pub(super) freeze_bound: Duration,
    /// How many pidfds of frozen processes one call keeps at most.
    pub(super) kept_pidfds: usize,
    /// Freezing passes before the frozen processes are settled.
    pub(super) passes: usize,
}

impl Limits {
    /// The freeze bound and pass count of [`super::MarkScope::kill`], and at most 256 pidfds.
    pub(super) const DEFAULT: Self = Self {
        freeze_bound: FREEZE_BOUND,
        kept_pidfds: 256,
        passes: 32,
    };
}

/// Why a reclaim stopped looking for processes.
#[derive(Debug)]
pub enum ReclaimEnd {
    /// A pass found no process it had not handled yet.
    Quiet,
    /// The passes ran out while new processes kept appearing.
    PassLimit,
    /// The deadline passed, before the call started or while it ran.
    DeadlinePassed,
    /// A scan failed; the frozen processes were settled all the same.
    ScanFailed(io::Error),
}

/// What one reclaim did. Counts never prove that nothing of the scope remains.
#[derive(Debug)]
pub struct ReclaimReport {
    /// Processes that were frozen or killed.
    pub claimed: usize,
    /// Frozen processes that could not be killed and were let run again instead.
    pub resumed: usize,
    pub end: ReclaimEnd,
}

/// A pinned process the reclaim can signal and ask about. Production uses [`LinuxPidFd`]; tests
/// substitute handles whose signals fail.
pub(super) trait Pinned {
    /// Delivers `signal` to the pinned process only.
    fn signal(&self, signal: ProcessSignal) -> io::Result<()>;
    /// Whether the pinned process has exited.
    fn has_exited(&self) -> io::Result<bool>;
}

impl Pinned for LinuxPidFd {
    fn signal(&self, signal: ProcessSignal) -> io::Result<()> {
        LinuxPidFd::signal(self, signal)
    }

    fn has_exited(&self) -> io::Result<bool> {
        LinuxPidFd::has_exited(self)
    }
}

/// The frozen set shared by the passes and the watchdog.
struct Settle<H> {
    frozen: Vec<H>,
    /// Set once the frozen set was settled, by the passes finishing or by the watchdog.
    closed: bool,
    resumed: usize,
}

/// Freezes what each `scan` claims through pidfds `pin` opens, until a pass finds nothing new or
/// `deadline` passes, then settles every frozen process. A watchdog settles them at
/// `limits.freeze_bound` or `deadline`, whichever comes first, even while a scan hangs.
pub(super) fn reclaim_within<H: Pinned + Send>(
    limits: Limits,
    deadline: Instant,
    mut pin: impl FnMut(ClaimedProcess) -> io::Result<H>,
    mut scan: impl FnMut() -> io::Result<MarkScan>,
) -> ReclaimReport {
    let began = Instant::now();
    if began >= deadline {
        return ReclaimReport {
            claimed: 0,
            resumed: 0,
            end: ReclaimEnd::DeadlinePassed,
        };
    }
    let state = Mutex::new(Settle {
        frozen: Vec::new(),
        closed: false,
        resumed: 0,
    });
    let woken = Condvar::new();
    let watchdog_at = deadline.min(began + limits.freeze_bound);
    let (claimed, end) = std::thread::scope(|threads| {
        threads.spawn(|| {
            let mut settle = lock(&state);
            while !settle.closed {
                let left = watchdog_at.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    close(&mut settle);
                    break;
                }
                settle = woken
                    .wait_timeout(settle, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        });
        let outcome = passes(limits, deadline, &state, &mut pin, &mut scan);
        close(&mut lock(&state));
        woken.notify_all();
        outcome
    });
    let resumed = lock(&state).resumed;
    ReclaimReport {
        claimed,
        resumed,
        end,
    }
}

/// Runs the freezing passes against the shared state; returns how many processes they froze or
/// killed and why they stopped.
fn passes<H: Pinned>(
    limits: Limits,
    deadline: Instant,
    state: &Mutex<Settle<H>>,
    pin: &mut impl FnMut(ClaimedProcess) -> io::Result<H>,
    scan: &mut impl FnMut() -> io::Result<MarkScan>,
) -> (usize, ReclaimEnd) {
    let mut seen = BTreeSet::new();
    let mut claimed = 0;
    for _ in 0..limits.passes {
        if Instant::now() >= deadline {
            return (claimed, ReclaimEnd::DeadlinePassed);
        }
        let found = match scan() {
            Ok(scan) => scan.claimed,
            Err(error) => return (claimed, ReclaimEnd::ScanFailed(error)),
        };
        let mut quiet = true;
        for process in found {
            if seen.contains(&process) {
                continue;
            }
            quiet = false;
            // Checked under the lock with the signal, so no process found by a scan that returned
            // after the deadline is touched, however long that scan hung.
            let mut settle = lock(state);
            if Instant::now() >= deadline {
                return (claimed, ReclaimEnd::DeadlinePassed);
            }
            match pin(process) {
                // Settled already, or no pidfd may be kept any more: nothing would end a process
                // frozen now, so it is killed instead.
                Ok(handle) if settle.closed || settle.frozen.len() >= limits.kept_pidfds => {
                    let _ = handle.signal(ProcessSignal::Kill);
                    seen.insert(process);
                    claimed += 1;
                }
                Ok(handle) => {
                    if handle.signal(ProcessSignal::Stop).is_ok() {
                        settle.frozen.push(handle);
                    }
                    seen.insert(process);
                    claimed += 1;
                }
                // It exited, or it is no longer a process the scope may signal.
                Err(error) if scan::gone(&error) => {
                    seen.insert(process);
                }
                // Not remembered and nothing sent, so the next pass tries this process again.
                Err(_) => {}
            }
        }
        if quiet {
            return (claimed, ReclaimEnd::Quiet);
        }
    }
    (claimed, ReclaimEnd::PassLimit)
}

/// Kills every frozen process through its kept pidfd, letting it run again when the kill could
/// not be sent and it has not exited, so none stays stopped after the call.
fn close<H: Pinned>(settle: &mut Settle<H>) {
    if settle.closed {
        return;
    }
    settle.closed = true;
    for handle in std::mem::take(&mut settle.frozen) {
        if handle.signal(ProcessSignal::Kill).is_err() && !handle.has_exited().unwrap_or(false) {
            let _ = handle.signal(ProcessSignal::Continue);
            settle.resumed += 1;
        }
    }
}

/// Locks the shared state, which stays consistent even if a holder panicked.
fn lock<H>(state: &Mutex<Settle<H>>) -> MutexGuard<'_, Settle<H>> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Pins the claimed process again, refusing a PID that a later process has taken over and, when
/// `owner` is set, a process whose proc directory another user now owns.
pub(super) fn pin(process: ClaimedProcess, owner: Option<u32>) -> io::Result<LinuxPidFd> {
    let current = linux_process(process.pid)?;
    if current.start_ticks != process.start_ticks {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    if let Some(owner) = owner
        && current.directory.metadata()?.uid() != owner
    {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    LinuxPidFd::from_observation(&current)
}

#[cfg(test)]
mod tests;
