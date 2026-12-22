//! Lifecycle and physical reservation ownership for dispatched script attempts.

#[cfg(test)]
use super::ScriptExecutionBackend;
use ora_domain::WorkflowNodeRunId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// All checkouts involved in an actual script process, retained together until stop is proven.
pub(in crate::workflow::run) struct ScriptReservations {
    owner: Arc<super::super::admission::RunAdmissions>,
    tickets: Vec<Arc<crate::worktree_admission::SharedTicket>>,
}

impl ScriptReservations {
    pub(in crate::workflow::run) fn new(
        owner: Arc<super::super::admission::RunAdmissions>,
        ticket: Arc<crate::worktree_admission::SharedTicket>,
    ) -> Self {
        Self {
            owner,
            tickets: vec![ticket],
        }
    }

    pub(in crate::workflow::run) async fn admit_cwd(
        &mut self,
        cwd: &std::path::Path,
    ) -> Result<(), crate::error::BackendError> {
        let cwd = cwd.to_path_buf();
        let region = tokio::task::spawn_blocking(move || {
            crate::worktree_admission::WorktreeRegion::resolve_shared(&cwd)
        })
        .await
        .map_err(|error| {
            crate::error::BackendError::internal("script worktree identity worker failed", error)
        })?
        .map_err(|error| {
            crate::error::BackendError::internal("cannot verify script worktree identity", error)
        })?;
        loop {
            let result = if self
                .tickets
                .iter()
                .any(|ticket| ticket.matches_region(&region))
            {
                self.owner.check_update_admission()
            } else {
                let parent = self.tickets.first().ok_or_else(|| {
                    crate::error::BackendError::internal(
                        "script reservation unavailable",
                        std::io::Error::other("worktree reservation is missing"),
                    )
                })?;
                self.owner
                    .reserve_region_under(region.clone(), parent)
                    .map(|ticket| self.tickets.push(ticket))
            };
            match result {
                Err(error)
                    if crate::worktree_admission::is_installation_busy(error.public_error()) =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                result => return result,
            }
        }
    }

    pub(super) fn retain(self, confirmation: Option<watch::Receiver<bool>>) {
        for ticket in self.tickets {
            if let Some(confirmation) = &confirmation {
                self.owner
                    .retain_until_confirmed(ticket, confirmation.clone());
            } else {
                self.owner.retain_unconfirmed(ticket);
            }
        }
    }
}

/// Tracks active script attempts so run cancel, loop-exit drain, and debug quiescence can stop
/// any running script attempt and wait until its process tree has exited.
#[derive(Default)]
pub(crate) struct ScriptAttemptRegistry {
    attempts: Mutex<RegisteredAttempts>,
    #[cfg(test)]
    backend_override: Mutex<Option<Arc<dyn ScriptExecutionBackend>>>,
}

#[derive(Default)]
struct RegisteredAttempts {
    active: HashMap<WorkflowNodeRunId, Vec<ActiveScriptAttempt>>,
    unconfirmed: HashMap<WorkflowNodeRunId, Vec<ScriptStopFailure>>,
}

impl RegisteredAttempts {
    /// Keep unresolved physical evidence across driver retirement without retaining settled history.
    fn prune_confirmed(&mut self) {
        self.unconfirmed.retain(|_, attempts| {
            attempts.retain(|attempt| !attempt.is_confirmed());
            !attempts.is_empty()
        });
    }
}

#[derive(Clone)]
struct ActiveScriptAttempt {
    id: uuid::Uuid,
    cancel: CancellationToken,
    done: watch::Receiver<Option<Result<(), ScriptStopFailure>>>,
}

/// A failed initial stop, carrying the same durable exit signal as the worktree reservation.
#[derive(Debug, Clone)]
pub(in crate::workflow::run) struct ScriptStopFailure {
    pub reason: String,
    confirmation: Option<watch::Receiver<bool>>,
}

impl ScriptStopFailure {
    /// Captures an initial failure and any independently observable physical exit.
    pub(in crate::workflow::run) fn new(
        reason: String,
        confirmation: Option<watch::Receiver<bool>>,
    ) -> Self {
        Self {
            reason,
            confirmation,
        }
    }

    /// Read the current fact even if the notification preceded cancellation settlement.
    pub(in crate::workflow::run) fn is_confirmed(&self) -> bool {
        self.confirmation
            .as_ref()
            .is_some_and(|confirmation| *confirmation.borrow())
    }

    /// An absent or closed false signal cannot complete this obligation.
    pub(in crate::workflow::run) async fn wait_for_confirmation(mut self) {
        if let Some(confirmation) = self.confirmation.as_mut()
            && (*confirmation.borrow() || confirmation.wait_for(|stopped| *stopped).await.is_ok())
        {
            return;
        }
        std::future::pending::<()>().await;
    }
}

/// Exact attempt evidence pinned under the run gate, independent of future registrations.
pub(in crate::workflow::run) struct PinnedScriptAttempt(PinnedScriptState);

enum PinnedScriptState {
    Active(ActiveScriptAttempt),
    Unconfirmed(ScriptStopFailure),
}

impl PinnedScriptAttempt {
    /// Stop an active driver, or return its already recorded physical stop failure.
    pub(in crate::workflow::run) async fn stop(self) -> Result<(), ScriptStopFailure> {
        let result = match self.0 {
            PinnedScriptState::Active(attempt) => attempt.stop().await,
            PinnedScriptState::Unconfirmed(failure) => Err(failure),
        };
        match result {
            Err(failure) if failure.is_confirmed() => Ok(()),
            result => result,
        }
    }
}

impl ActiveScriptAttempt {
    /// Wait for the driver's original stop result, preserving its exit evidence.
    async fn stop(mut self) -> Result<(), ScriptStopFailure> {
        self.cancel.cancel();
        let outcome = self.done.wait_for(Option::is_some).await;
        match outcome {
            Ok(state) => state.clone().unwrap_or_else(|| {
                Err(ScriptStopFailure::new(
                    "script attempt ended without teardown outcome".into(),
                    /*confirmation*/ None,
                ))
            }),
            Err(_) => Err(ScriptStopFailure::new(
                "script attempt driver dropped before confirming process tree exit".into(),
                /*confirmation*/ None,
            )),
        }
    }
}

/// RAII registration for one active script attempt. Dropping it publishes the teardown outcome
/// and wakes every caller awaiting [`ScriptAttemptRegistry::stop_and_wait`].
pub(crate) struct ScriptAttemptGuard {
    registry: Arc<ScriptAttemptRegistry>,
    node_run_id: WorkflowNodeRunId,
    id: uuid::Uuid,
    cancel: CancellationToken,
    done_tx: watch::Sender<Option<Result<(), ScriptStopFailure>>>,
    confirmation: Option<watch::Receiver<bool>>,
    outcome: Option<Result<(), String>>,
    pub(super) admission: Option<ScriptReservations>,
}

impl ScriptAttemptGuard {
    /// Keeps the run's physical reservation until this attempt has confirmed its process-tree exit.
    pub(in crate::workflow::run) fn with_admission(
        mut self,
        owner: Arc<super::super::admission::RunAdmissions>,
        ticket: Arc<crate::worktree_admission::SharedTicket>,
    ) -> Self {
        self.admission = Some(ScriptReservations::new(owner, ticket));
        self
    }
    pub(super) fn retain_until_confirmed(&mut self, confirmation: Option<watch::Receiver<bool>>) {
        self.confirmation = confirmation.clone();
        if let Some(confirmation) = confirmation
            && let Some(reservation) = self.admission.take()
        {
            reservation.retain(Some(confirmation));
        }
    }

    pub(crate) fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Records whether this attempt's process tree exited cleanly before releasing waiters.
    pub(crate) fn finish(mut self, outcome: Result<(), String>) {
        self.outcome = Some(outcome);
        drop(self);
    }
}

impl Drop for ScriptAttemptGuard {
    fn drop(&mut self) {
        let outcome = self.outcome.take().unwrap_or_else(|| {
            Err("script attempt driver exited without confirming process tree teardown".to_string())
        });
        if outcome.is_err()
            && let Some(reservation) = self.admission.take()
        {
            reservation.retain(None);
        }
        let outcome =
            outcome.map_err(|reason| ScriptStopFailure::new(reason, self.confirmation.take()));
        let mut attempts = self
            .registry
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Publish the persistent failed fact and retire the driver atomically; a later pin must
        // never mistake a removed driver for a physically stopped tree.
        if let Err(failure) = &outcome
            && !failure.is_confirmed()
        {
            attempts
                .unconfirmed
                .entry(self.node_run_id.clone())
                .or_default()
                .push(failure.clone());
        }
        if let Some(active) = attempts.active.get_mut(&self.node_run_id) {
            active.retain(|attempt| attempt.id != self.id);
            if active.is_empty() {
                attempts.active.remove(&self.node_run_id);
            }
        }
        self.done_tx.send_replace(Some(outcome));
    }
}

impl ScriptAttemptRegistry {
    #[cfg(test)]
    pub(in crate::workflow::run) fn is_empty(&self) -> bool {
        self.attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .is_empty()
    }

    /// Overrides the [`ScriptExecutionBackend`] used by `WorkflowRunNodeExecutor` in tests.
    #[cfg(test)]
    pub(crate) fn set_backend_override(&self, backend: Option<Arc<dyn ScriptExecutionBackend>>) {
        *self
            .backend_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = backend;
    }

    /// Returns the test-injected [`ScriptExecutionBackend`] override, if any.
    #[cfg(test)]
    pub(crate) fn backend_override(&self) -> Option<Arc<dyn ScriptExecutionBackend>> {
        self.backend_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Registers one attempt synchronously before spawning so no stop request can miss it.
    pub(crate) fn register(self: &Arc<Self>, node_run_id: WorkflowNodeRunId) -> ScriptAttemptGuard {
        let cancel = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(None);
        let id = uuid::Uuid::new_v4();
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        attempts.prune_confirmed();
        attempts
            .active
            .entry(node_run_id.clone())
            .or_default()
            .push(ActiveScriptAttempt {
                id,
                cancel: cancel.clone(),
                done: done_rx,
            });
        ScriptAttemptGuard {
            registry: self.clone(),
            node_run_id,
            id,
            cancel,
            done_tx,
            confirmation: None,
            outcome: None,
            admission: None,
        }
    }

    /// Captures all exact active and unresolved attempts associated with a pinned node run.
    pub(in crate::workflow::run) fn pin_for_cancel(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Vec<PinnedScriptAttempt> {
        let mut attempts = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        attempts.prune_confirmed();
        attempts
            .active
            .get(node_run_id)
            .into_iter()
            .flatten()
            .cloned()
            .map(|attempt| PinnedScriptAttempt(PinnedScriptState::Active(attempt)))
            .chain(
                attempts
                    .unconfirmed
                    .get(node_run_id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(|failure| PinnedScriptAttempt(PinnedScriptState::Unconfirmed(failure))),
            )
            .collect()
    }

    /// Triggers cancellation for active node attempts and waits for their initial stop outcome.
    /// Debug and loop-exit retain their existing settlement semantics.
    pub(crate) async fn stop_and_wait(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<(), String> {
        let active = self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .get(node_run_id)
            .cloned()
            .unwrap_or_default();
        for attempt in active {
            attempt.stop().await.map_err(|failure| failure.reason)?;
        }
        Ok(())
    }
}
