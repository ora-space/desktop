use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Tracks active editor-side script dry-runs so the UI can cancel a long-running script and wait
/// until its process tree has exited, without interacting with formal run scheduling.
#[derive(Default)]
pub(crate) struct ScriptDryRunRegistry {
    state: Mutex<RegistryState>,
}

#[derive(Default)]
struct RegistryState {
    entries: HashMap<String, DryRunEntry>,
    /// Fail-closed latch set if opaque (non-timestamped) early-cancellation markers hit capacity.
    opaque_pruned: bool,
}

enum DryRunEntry {
    Active(ActiveDryRun),
    CancelledBeforeRegistration {
        cancelled_at: Instant,
        issued_at_ms: Option<u64>,
    },
}

pub(super) enum RegistrationError {
    Cancelled,
    AlreadyRunning,
}

// Retain cancellation markers beyond the normal request delivery window.
const EARLY_CANCELLATION_TTL: Duration = Duration::from_secs(300);
const MAX_OPAQUE_EARLY_CANCELLATIONS: usize = 4096;

/// Samples monotonic time for retention and backend wall time for request validity.
#[derive(Clone, Copy)]
struct RequestTime {
    monotonic: Instant,
    unix_ms: u128,
}

impl RequestTime {
    fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        }
    }

    /// Determines expiry independently of other requests' timestamps.
    fn is_expired(self, issued_ms: u64) -> bool {
        self.unix_ms.saturating_sub(u128::from(issued_ms)) >= EARLY_CANCELLATION_TTL.as_millis()
    }

    /// Allows bounded clock skew while rejecting implausibly far future IDs.
    fn is_current(self, issued_ms: u64) -> bool {
        !self.is_expired(issued_ms)
            && u128::from(issued_ms).saturating_sub(self.unix_ms)
                < EARLY_CANCELLATION_TTL.as_millis()
    }
}

/// Extracts the millisecond issue timestamp from editor-generated `dry-run-<epochMs>-<nonce>` IDs.
fn parse_dry_run_issued_at_ms(dry_run_id: &str) -> Option<u64> {
    let rest = dry_run_id.strip_prefix("dry-run-")?;
    let (epoch_part, nonce) = rest.split_once('-')?;
    if nonce.is_empty() {
        return None;
    }
    epoch_part.parse::<u64>().ok()
}

struct ActiveDryRun {
    cancel: CancellationToken,
    done: watch::Receiver<bool>,
}

pub(super) struct DryRunGuard {
    registry: Arc<ScriptDryRunRegistry>,
    dry_run_id: String,
    cancel: CancellationToken,
    done_tx: watch::Sender<bool>,
}

impl DryRunGuard {
    /// Shares cancellation with the execution backend.
    pub(super) fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

impl Drop for DryRunGuard {
    fn drop(&mut self) {
        let _ = self.done_tx.send(true);
        self.registry
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .remove(&self.dry_run_id);
    }
}

impl RegistryState {
    /// Removes timestamped markers after both their retention period and request lifetime pass.
    fn prune_expired(&mut self, now: RequestTime) {
        let mut opaque_count = 0usize;
        self.entries.retain(|_, entry| match entry {
            DryRunEntry::Active(_) => true,
            DryRunEntry::CancelledBeforeRegistration {
                cancelled_at,
                issued_at_ms: Some(issued_ms),
            } => {
                now.monotonic.saturating_duration_since(*cancelled_at) < EARLY_CANCELLATION_TTL
                    || !now.is_expired(*issued_ms)
            }
            DryRunEntry::CancelledBeforeRegistration {
                issued_at_ms: None, ..
            } => {
                opaque_count += 1;
                true
            }
        });
        if opaque_count > MAX_OPAQUE_EARLY_CANCELLATIONS {
            self.entries.retain(|_, entry| {
                !matches!(
                    entry,
                    DryRunEntry::CancelledBeforeRegistration {
                        issued_at_ms: None,
                        ..
                    }
                )
            });
            self.opaque_pruned = true;
        }
    }
}

impl ScriptDryRunRegistry {
    /// Serializes registration against active runs and cancellations, and rejects expired IDs.
    pub(super) fn register(
        self: &Arc<Self>,
        dry_run_id: String,
    ) -> Result<DryRunGuard, RegistrationError> {
        self.register_at(dry_run_id, RequestTime::now())
    }

    fn register_at(
        self: &Arc<Self>,
        dry_run_id: String,
        now: RequestTime,
    ) -> Result<DryRunGuard, RegistrationError> {
        let mut state = self.lock_and_prune(now);
        match state.entries.get(&dry_run_id) {
            Some(DryRunEntry::Active(_)) => return Err(RegistrationError::AlreadyRunning),
            Some(DryRunEntry::CancelledBeforeRegistration { .. }) => {
                return Err(RegistrationError::Cancelled);
            }
            None => {}
        }
        match parse_dry_run_issued_at_ms(&dry_run_id) {
            Some(issued_ms) if !now.is_current(issued_ms) => {
                return Err(RegistrationError::Cancelled);
            }
            None if state.opaque_pruned => return Err(RegistrationError::Cancelled),
            _ => {}
        }
        let cancel = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(false);
        state.entries.insert(
            dry_run_id.clone(),
            DryRunEntry::Active(ActiveDryRun {
                cancel: cancel.clone(),
                done: done_rx,
            }),
        );
        Ok(DryRunGuard {
            registry: self.clone(),
            dry_run_id,
            cancel,
            done_tx,
        })
    }

    fn lock_and_prune(&self, now: RequestTime) -> std::sync::MutexGuard<'_, RegistryState> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.prune_expired(now);
        state
    }

    /// Records an early cancellation or waits for an active run's process teardown.
    pub(crate) async fn cancel_and_wait(&self, dry_run_id: &str) -> bool {
        self.cancel_and_wait_at(dry_run_id, RequestTime::now())
            .await
    }

    async fn cancel_and_wait_at(&self, dry_run_id: &str, now: RequestTime) -> bool {
        if dry_run_id.is_empty() {
            return false;
        }
        let mut done = {
            let mut state = self.lock_and_prune(now);
            match state.entries.get(dry_run_id) {
                Some(DryRunEntry::Active(entry)) => {
                    entry.cancel.cancel();
                    entry.done.clone()
                }
                _ => {
                    let issued_at_ms = parse_dry_run_issued_at_ms(dry_run_id);
                    if issued_at_ms
                        .map_or(!state.opaque_pruned, |issued_ms| now.is_current(issued_ms))
                    {
                        state.entries.entry(dry_run_id.to_owned()).or_insert(
                            DryRunEntry::CancelledBeforeRegistration {
                                cancelled_at: now.monotonic,
                                issued_at_ms,
                            },
                        );
                    }
                    return true;
                }
            }
        };
        let _ = done.wait_for(|finished| *finished).await;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expired requests stay rejected after pruning, even without an exact marker.
    #[tokio::test]
    async fn dry_run_rejects_expired_requests_after_pruning() {
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let start = RequestTime {
            monotonic: Instant::now(),
            unix_ms: 1_000,
        };
        let old_id = "dry-run-1000-old";
        assert!(registry.cancel_and_wait_at(old_id, start).await);

        let later = RequestTime {
            monotonic: start.monotonic + EARLY_CANCELLATION_TTL,
            unix_ms: start.unix_ms + EARLY_CANCELLATION_TTL.as_millis(),
        };
        assert!(!registry.lock_and_prune(later).entries.contains_key(old_id));
        for id in [old_id, "dry-run-1000-never-cancelled"] {
            assert!(matches!(
                registry.register_at(id.to_owned(), later),
                Err(RegistrationError::Cancelled)
            ));
        }
        let fresh = format!("dry-run-{}-fresh", later.unix_ms);
        assert!(registry.register_at(fresh, later).is_ok());
    }

    /// A wall-clock step or a future ID cannot cancel a different request.
    #[tokio::test]
    async fn dry_run_accepts_fresh_requests_after_clock_rollback() {
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let start = RequestTime {
            monotonic: Instant::now(),
            unix_ms: 1_000_000,
        };
        let cancelled_id = "dry-run-1000000-cancelled";
        assert!(registry.cancel_and_wait_at(cancelled_id, start).await);
        let future_id = format!("dry-run-{}-future", u64::MAX);
        assert!(registry.cancel_and_wait_at(&future_id, start).await);
        assert!(matches!(
            registry.register_at(future_id, start),
            Err(RegistrationError::Cancelled)
        ));

        let rolled_back = RequestTime {
            monotonic: start.monotonic + EARLY_CANCELLATION_TTL,
            unix_ms: 990_000,
        };
        assert!(matches!(
            registry.register_at(cancelled_id.to_owned(), rolled_back),
            Err(RegistrationError::Cancelled)
        ));
        assert!(
            registry
                .register_at("dry-run-990000-fresh".to_owned(), rolled_back)
                .is_ok()
        );
    }
}
