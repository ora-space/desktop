//! Evidence for specs/test-cases/node/agent-runtime/agent-background-process-reclaim.md
//! "Frozen Processes Always Settle And A Timed Out Reclaim Touches No New Process".

use super::{Limits, Pinned, ReclaimEnd, pin, reclaim_within};
use crate::process::{ClaimedProcess, MarkScan, ProcessSignal, linux_process};
use pretty_assertions::assert_eq;
use std::io;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A child that is killed and reaped however the test ends.
struct Sleeper(Child);

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts a long sleep and names it as a scan would.
fn sleeper() -> Result<(Sleeper, ClaimedProcess), Box<dyn std::error::Error>> {
    let child = Sleeper(Command::new("/bin/sleep").arg("60").spawn()?);
    let process = ClaimedProcess {
        pid: child.0.id(),
        start_ticks: linux_process(child.0.id())?.start_ticks,
    };
    Ok((child, process))
}

/// One scan result claiming `processes`.
fn claiming(processes: &[ClaimedProcess]) -> MarkScan {
    MarkScan {
        claimed: processes.to_vec(),
        undecided: 0,
    }
}

/// Hands out recorded scans in order, then clean ones.
fn scans(mut recorded: Vec<MarkScan>) -> impl FnMut() -> io::Result<MarkScan> {
    recorded.reverse();
    move || Ok(recorded.pop().unwrap_or_default())
}

/// Waits up to five seconds for a pinned real process to exit.
fn exits(process: ClaimedProcess) -> io::Result<bool> {
    let handle = pin(process, /*owner*/ None)?;
    let began = Instant::now();
    while !handle.has_exited()? {
        if began.elapsed() > Duration::from_secs(5) {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(true)
}

/// The signals a fake process received, by PID.
type Log = Arc<Mutex<Vec<(u32, &'static str)>>>;

/// A process handle that records signals and can refuse the kill.
struct Fake {
    pid: u32,
    log: Log,
    refuses_kill: bool,
}

impl Pinned for Fake {
    fn signal(&self, signal: ProcessSignal) -> io::Result<()> {
        let name = match signal {
            ProcessSignal::Terminate => "term",
            ProcessSignal::Kill => "kill",
            ProcessSignal::Stop => "stop",
            ProcessSignal::Continue => "cont",
        };
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((self.pid, name));
        match signal {
            ProcessSignal::Kill if self.refuses_kill => {
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
            ProcessSignal::Terminate
            | ProcessSignal::Kill
            | ProcessSignal::Stop
            | ProcessSignal::Continue => Ok(()),
        }
    }

    fn has_exited(&self) -> io::Result<bool> {
        Ok(false)
    }
}

/// A fake process named by its PID.
fn fake(pid: u32) -> ClaimedProcess {
    ClaimedProcess {
        pid,
        start_ticks: u64::from(pid),
    }
}

/// Pins fakes into one log; `refusing` names the PIDs whose kill fails.
fn fakes(log: &Log, refusing: &'static [u32]) -> impl FnMut(ClaimedProcess) -> io::Result<Fake> {
    let log = log.clone();
    move |process| {
        Ok(Fake {
            pid: process.pid,
            log: log.clone(),
            refuses_kill: refusing.contains(&process.pid),
        })
    }
}

/// The recorded signals.
fn signals(log: &Log) -> Vec<(u32, &'static str)> {
    log.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// A deadline far enough away not to matter.
fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

/// Without a hang the passes finish first and kill every frozen process through its kept pidfd.
#[test]
fn frozen_processes_die_when_the_passes_finish() -> TestResult {
    let (_child, process) = sleeper()?;
    let report = reclaim_within(
        Limits::DEFAULT,
        later(),
        |claimed| pin(claimed, /*owner*/ None),
        scans(vec![claiming(&[process])]),
    );
    assert_eq!(
        (
            report.claimed,
            report.resumed,
            matches!(report.end, ReclaimEnd::Quiet)
        ),
        (1, 0, true)
    );
    assert!(exits(process)?, "still alive");
    Ok(())
}

/// A process frozen by the first pass dies at the freeze bound while the next scan still hangs:
/// the watchdog settles it on its own, without waiting for the scan to return.
#[test]
fn the_watchdog_settles_frozen_processes_while_a_scan_hangs() -> TestResult {
    let (_child, process) = sleeper()?;
    let handle = pin(process, /*owner*/ None)?;
    let limits = Limits {
        freeze_bound: Duration::from_millis(200),
        ..Limits::DEFAULT
    };
    let hang = Duration::from_secs(3);
    let began = Instant::now();
    let reclaimer = std::thread::spawn(move || {
        let mut first = true;
        reclaim_within(
            limits,
            later(),
            |claimed| pin(claimed, /*owner*/ None),
            move || {
                if std::mem::take(&mut first) {
                    return Ok(claiming(&[process]));
                }
                std::thread::sleep(hang);
                Ok(MarkScan::default())
            },
        )
    });
    while !handle.has_exited()? && began.elapsed() < hang {
        std::thread::sleep(Duration::from_millis(5));
    }
    let died_after = began.elapsed();
    let report = reclaimer.join().map_err(|_| "reclaim thread panicked")?;
    assert_eq!(report.claimed, 1);
    assert!(
        died_after < limits.freeze_bound + Duration::from_millis(500),
        "{died_after:?}"
    );
    Ok(())
}

/// Past the pidfd bound a newly claimed process is killed straight away instead of frozen, and
/// every frozen one is killed at the end.
#[test]
fn processes_past_the_pidfd_bound_are_killed_without_freezing() {
    let log = Log::default();
    let limits = Limits {
        kept_pidfds: 2,
        ..Limits::DEFAULT
    };
    let report = reclaim_within(
        limits,
        later(),
        fakes(&log, &[]),
        scans(vec![claiming(&[fake(1), fake(2), fake(3)])]),
    );
    assert_eq!(
        (report.claimed, signals(&log)),
        (
            3,
            vec![
                (1, "stop"),
                (2, "stop"),
                (3, "kill"),
                (1, "kill"),
                (2, "kill")
            ]
        )
    );
}

/// A frozen process whose kill cannot be sent is let run again rather than left stopped.
#[test]
fn a_frozen_process_that_cannot_be_killed_is_resumed() {
    let log = Log::default();
    let report = reclaim_within(
        Limits::DEFAULT,
        later(),
        fakes(&log, &[2]),
        scans(vec![claiming(&[fake(1), fake(2)])]),
    );
    assert_eq!(
        (report.resumed, signals(&log)),
        (
            1,
            vec![
                (1, "stop"),
                (2, "stop"),
                (1, "kill"),
                (2, "kill"),
                (2, "cont")
            ]
        )
    );
}

/// A scan that returns after the deadline hands back processes that receive no signal at all,
/// while the process frozen before the deadline is still settled.
#[test]
fn a_scan_returning_after_the_deadline_touches_no_new_process() {
    let log = Log::default();
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut scanned = 0;
    let report = reclaim_within(Limits::DEFAULT, deadline, fakes(&log, &[]), || {
        scanned += 1;
        if scanned == 1 {
            return Ok(claiming(&[fake(1)]));
        }
        std::thread::sleep(Duration::from_millis(300));
        Ok(claiming(&[fake(1), fake(2)]))
    });
    assert_eq!(
        (
            matches!(report.end, ReclaimEnd::DeadlinePassed),
            signals(&log)
        ),
        (true, vec![(1, "stop"), (1, "kill")])
    );
}

/// A reclaim that starts past its deadline does not scan at all.
#[test]
fn an_expired_reclaim_does_nothing() {
    let log = Log::default();
    let mut scanned = false;
    let report = reclaim_within(Limits::DEFAULT, Instant::now(), fakes(&log, &[]), || {
        scanned = true;
        Ok(claiming(&[fake(1)]))
    });
    assert_eq!(
        (
            scanned,
            matches!(report.end, ReclaimEnd::DeadlinePassed),
            signals(&log)
        ),
        (false, true, Vec::new())
    );
}

/// A failing scan still settles what earlier passes froze.
#[test]
fn a_failed_scan_still_settles_the_frozen_processes() {
    let log = Log::default();
    let mut scanned = 0;
    let report = reclaim_within(Limits::DEFAULT, later(), fakes(&log, &[]), || {
        scanned += 1;
        if scanned == 1 {
            return Ok(claiming(&[fake(1)]));
        }
        Err(io::Error::other("procfs"))
    });
    assert_eq!(
        (
            matches!(report.end, ReclaimEnd::ScanFailed(_)),
            signals(&log)
        ),
        (true, vec![(1, "stop"), (1, "kill")])
    );
}
