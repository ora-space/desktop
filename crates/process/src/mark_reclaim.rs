//! The one worker that runs every environment-mark reclaim in this process, one at a time.
//!
//! A reclaim walks procfs, freezes and kills, all blocking work that must not run on an async
//! runtime thread. Running every reclaim on a single thread keeps a burst of them (a workflow
//! ending many sessions at once) from scanning procfs in parallel; each request carries its own
//! deadline, counted from when it was queued, so one stuck behind others expires instead of
//! holding its caller, and a request still queued past its deadline is not run at all.
//!
//! Scopes that must be reclaimed if the process exits before their owner reclaims them are kept
//! here as well, because by the time the application exits the owners may already be gone.

use ora_utils::process::{MarkScope, ReclaimEnd, ReclaimReport};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// One queued reclaim and where its report goes.
struct Request {
    scope: MarkScope,
    deadline: Instant,
    reply: oneshot::Sender<ReclaimReport>,
}

/// The worker's queue, started on first use.
static WORKER: Mutex<Option<mpsc::Sender<Request>>> = Mutex::new(None);

/// Scopes to reclaim at application exit, by the key their guard holds.
static KEPT: Mutex<KeptScopes> = Mutex::new(KeptScopes {
    next: 0,
    scopes: BTreeMap::new(),
});

struct KeptScopes {
    next: u64,
    scopes: BTreeMap<u64, MarkScope>,
}

/// Queues one reclaim of `scope` and waits for it. `budget` covers the time spent queued as well
/// as the reclaim itself; past it the reclaim is cancelled where it runs.
///
/// Returns `None` only when the worker could not be started or went away; callers treat that like
/// any other failed reclaim and only report it.
pub async fn reclaim_marked(scope: MarkScope, budget: Duration) -> Option<ReclaimReport> {
    queue(scope, Instant::now() + budget)?.await.ok()
}

/// Sends one request to the worker, starting it if needed.
fn queue(scope: MarkScope, deadline: Instant) -> Option<oneshot::Receiver<ReclaimReport>> {
    let (reply, report) = oneshot::channel();
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    let request = Request {
        scope,
        deadline,
        reply,
    };
    let request = match worker.as_ref() {
        Some(sender) => match sender.send(request) {
            Ok(()) => return Some(report),
            // The thread is gone; start a new one below with the request it refused.
            Err(mpsc::SendError(request)) => request,
        },
        None => request,
    };
    let (sender, requests) = mpsc::channel::<Request>();
    std::thread::Builder::new()
        .name("ora-mark-reclaim".to_string())
        .spawn(move || {
            for request in requests {
                let report = request.scope.reclaim(request.deadline);
                let _ = request.reply.send(report);
            }
        })
        .ok()?;
    sender.send(request).ok()?;
    *worker = Some(sender);
    Some(report)
}

/// Keeps a scope for [`reclaim_kept_on_exit`] until the guard is dropped.
#[must_use = "the scope is forgotten as soon as the guard is dropped"]
pub struct KeptScope(u64);

/// Keeps `scope` to be reclaimed if the application exits while the guard is alive.
pub fn keep_for_exit(scope: MarkScope) -> KeptScope {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let key = kept.next;
    kept.next = kept.next.wrapping_add(1);
    kept.scopes.insert(key, scope);
    KeptScope(key)
}

impl Drop for KeptScope {
    fn drop(&mut self) {
        KEPT.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .scopes
            .remove(&self.0);
    }
}

/// Reclaims every kept scope within one shared `budget`, blocking the calling thread, and
/// returns the reports that arrived in time. Called once while the application exits, after its
/// own process trees were terminated, so it must never wait past the budget.
pub fn reclaim_kept_on_exit(budget: Duration) -> Vec<ReclaimReport> {
    let deadline = Instant::now() + budget;
    let scopes = std::mem::take(&mut KEPT.lock().unwrap_or_else(PoisonError::into_inner).scopes);
    let pending: Vec<_> = scopes
        .into_values()
        .filter_map(|scope| queue(scope, deadline))
        .collect();
    let mut reports = Vec::new();
    for mut report in pending {
        // The worker answers every request it takes, by its deadline at the latest; polling keeps
        // this thread from waiting on one that a dead worker will never answer.
        loop {
            match report.try_recv() {
                Ok(report) => {
                    reports.push(report);
                    break;
                }
                Err(oneshot::error::TryRecvError::Closed) => break,
                Err(oneshot::error::TryRecvError::Empty) if Instant::now() >= deadline => break,
                Err(oneshot::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    reports
}

/// Whether a reclaim ran to the end without its deadline or a failed scan cutting it short.
pub fn reclaim_completed(report: &ReclaimReport) -> bool {
    match report.end {
        ReclaimEnd::Quiet | ReclaimEnd::PassLimit => true,
        ReclaimEnd::DeadlinePassed | ReclaimEnd::ScanFailed(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{keep_for_exit, reclaim_kept_on_exit, reclaim_marked};
    use ora_utils::process::{EnvironmentMark, MarkScope, ReclaimEnd, linux_boot_ticks};
    use pretty_assertions::assert_eq;
    use std::process::Command;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A scope for a token no other process carries, starting now.
    fn scope(test: &str) -> Result<(EnvironmentMark, MarkScope), Box<dyn std::error::Error>> {
        let mark = EnvironmentMark::new(
            "ORA_PROCESS_TEST_MARK",
            format!("{test}-{}-{}", std::process::id(), linux_boot_ticks()?),
        )?;
        // SAFETY: geteuid only reads this process's credentials.
        let uid = unsafe { libc::geteuid() };
        let scope = MarkScope::new(mark.clone(), linux_boot_ticks()?, uid).scope_user_only();
        Ok((mark, scope))
    }

    /// A queued reclaim ends a marked process; one queued with no budget left does nothing.
    #[tokio::test]
    async fn the_worker_reclaims_in_turn_and_skips_expired_requests() -> TestResult {
        let (mark, scope) = scope("worker")?;
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .env(mark.name(), mark.child_value(None))
            .spawn()?;
        let expired = reclaim_marked(scope.clone(), Duration::ZERO).await;
        let report = reclaim_marked(scope, Duration::from_secs(5)).await;
        let status = child.wait()?;
        assert_eq!(
            (
                expired.map(|report| matches!(report.end, ReclaimEnd::DeadlinePassed)),
                report.map(|report| report.claimed),
                status.success()
            ),
            (Some(true), Some(1), false)
        );
        Ok(())
    }

    /// A kept scope is reclaimed at exit until its guard is dropped.
    #[test]
    fn kept_scopes_are_reclaimed_at_exit_until_released() -> TestResult {
        let (mark, scope) = scope("exit")?;
        let (_, released) = self::scope("released")?;
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .env(mark.name(), mark.child_value(None))
            .spawn()?;
        let kept = keep_for_exit(scope);
        drop(keep_for_exit(released));
        let reports = reclaim_kept_on_exit(Duration::from_secs(5));
        let status = child.wait()?;
        drop(kept);
        assert_eq!(
            (
                reports.iter().map(|report| report.claimed).sum::<usize>(),
                status.success()
            ),
            (1, false)
        );
        Ok(())
    }
}
