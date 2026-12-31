//! Attribution of why one prompt turn ended.
//!
//! Every path that ends a turn early records the same `Cancelled` stop reason in history: the user
//! cancelling from the session UI, the inactivity policy giving up, the client abandoning the
//! stream, and the session dying are indistinguishable there. Only the actor sees which request or
//! control ended the turn, so it reports the cause once and the turn's owner reads it after its
//! stream settled (workflow park) instead of inferring it from the stop reason.

use crate::{PromptSessionEvent, RuntimeError};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::mpsc;

/// One out-of-band result for an owner whose last update filled the bounded channel.
/// Box only the exceptional case so ordinary turns need no space for a full event.
pub(crate) type DeferredEnd<E> = Mutex<Option<Box<Result<E, RuntimeError>>>>;

/// Why one prompt turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptEndCause {
    /// The provider answered the prompt; its stop reason describes the turn.
    Settled,
    /// The user cancelled the prompt from the session UI.
    UserStopped,
    /// The prompt-inactivity policy exhausted its retry windows.
    InactivityTimeout,
    /// The owner abandoned the stream before the turn settled.
    StreamDropped,
    /// The agent session ended without answering.
    SessionCrashed,
    /// The end could not be attributed to a known side.
    Unknown,
}

/// Write-once report of how one prompt turn ended.
///
/// The first writer wins: a turn settles at most once, and a cancellation request that arrives
/// after it settled must not rewrite the reason its owner already saw.
#[derive(Debug, Clone, Default)]
pub struct PromptEndReport {
    pub(crate) steering: crate::steering::AttemptSlot,
    cause: Arc<Mutex<Option<PromptEndCause>>>,
    cancel: Arc<CancelFlags>,
    deferred: Weak<DeferredEnd<PromptSessionEvent>>,
}

#[derive(Debug, Default)]
struct CancelFlags {
    /// Set when a turn cancel stopped the prompt after admission but before it was written, so
    /// the Agent never received this turn.
    unsent: std::sync::atomic::AtomicBool,
    /// Set when a turn cancel acted on this prompt: it stopped the write, or `session/cancel` was
    /// written (by the turn cancel or by a watchdog stop it merged into).
    cancel_applied: std::sync::atomic::AtomicBool,
}

impl PromptEndReport {
    /// Builds an empty report for one prompt operation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Only the receiving stream should keep an undelivered result and its source chain alive.
    pub(crate) fn for_owner() -> (Self, Arc<DeferredEnd<PromptSessionEvent>>) {
        let slot = Arc::default();
        let report = Self {
            deferred: Arc::downgrade(&slot),
            ..Self::default()
        };
        (report, slot)
    }

    /// Preserve the terminal item on saturation without waiting for the owner. Return the
    /// original delivery status so channel isolation and pending config changes are unchanged.
    pub(crate) fn send_terminal(
        &self,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
        item: Result<PromptSessionEvent, RuntimeError>,
    ) -> Result<(), ()> {
        match events.try_send(item) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
            Err(mpsc::error::TrySendError::Full(item)) => {
                self.deferred
                    .upgrade()
                    .ok_or(())?
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_or_insert_with(|| Box::new(item));
                Err(())
            }
        }
    }

    /// Records the cause unless this turn already reported one.
    pub fn record(&self, cause: PromptEndCause) {
        let mut slot = self
            .cause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(cause);
        }
    }

    /// Marks a prompt that a turn cancel stopped before it reached the Agent.
    pub(crate) fn mark_unsent(&self) {
        self.cancel
            .unsent
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Marks a prompt a turn cancel acted on.
    pub(crate) fn mark_cancel_applied(&self) {
        self.cancel
            .cancel_applied
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether a turn cancel acted on this prompt. Without it, the prompt ended on its own, even
    /// if a cancel was requested and even if its stop reason is `cancelled`.
    pub fn cancel_applied(&self) -> bool {
        self.cancel
            .cancel_applied
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the Agent never received this prompt because a turn cancel stopped it first.
    pub fn unsent(&self) -> bool {
        self.cancel
            .unsent
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Returns the recorded cause once the turn has ended.
    pub fn recorded(&self) -> Option<PromptEndCause> {
        *self
            .cause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::{PromptEndCause, PromptEndReport};
    use pretty_assertions::assert_eq;

    /// The first recorded cause survives later requests, so a late cancellation cannot rewrite it.
    #[test]
    fn the_first_recorded_cause_wins() {
        let report = PromptEndReport::new();
        assert_eq!(report.recorded(), None);
        report.record(PromptEndCause::UserStopped);
        report.record(PromptEndCause::StreamDropped);
        assert_eq!(report.recorded(), Some(PromptEndCause::UserStopped));
    }

    /// Clones share one slot, so the actor and the stream owner read the same cause.
    #[test]
    fn clones_share_the_recorded_cause() {
        let report = PromptEndReport::new();
        let reader = report.clone();
        report.record(PromptEndCause::InactivityTimeout);
        assert_eq!(reader.recorded(), Some(PromptEndCause::InactivityTimeout));
    }
}
