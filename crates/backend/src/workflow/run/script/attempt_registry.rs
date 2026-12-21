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
        if self
            .tickets
            .iter()
            .any(|ticket| ticket.matches_region(&region))
        {
            return Ok(());
        }
        let holder = self
            .tickets
            .first()
            .and_then(|ticket| ticket.holder())
            .ok_or_else(|| {
                crate::error::BackendError::internal(
                    "script reservation unavailable",
                    std::io::Error::other("worktree reservation is missing"),
                )
            })?;
        self.tickets
            .push(self.owner.reserve_region(region, holder)?);
        Ok(())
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
    active: Mutex<HashMap<WorkflowNodeRunId, ActiveScriptAttempt>>,
    #[cfg(test)]
    backend_override: Mutex<Option<Arc<dyn ScriptExecutionBackend>>>,
}

struct ActiveScriptAttempt {
    cancel: CancellationToken,
    done: watch::Receiver<Option<Result<(), String>>>,
}

/// RAII registration for one active script attempt. Dropping it publishes the teardown outcome
/// and wakes every caller awaiting [`ScriptAttemptRegistry::stop_and_wait`].
pub(crate) struct ScriptAttemptGuard {
    registry: Arc<ScriptAttemptRegistry>,
    node_run_id: WorkflowNodeRunId,
    cancel: CancellationToken,
    done_tx: watch::Sender<Option<Result<(), String>>>,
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
        let _ = self.done_tx.send(Some(outcome));
        self.registry
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.node_run_id);
    }
}

impl ScriptAttemptRegistry {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                node_run_id.clone(),
                ActiveScriptAttempt {
                    cancel: cancel.clone(),
                    done: done_rx,
                },
            );
        ScriptAttemptGuard {
            registry: self.clone(),
            node_run_id,
            cancel,
            done_tx,
            outcome: None,
            admission: None,
        }
    }

    /// Triggers cancellation for `node_run_id` if active and waits until its process tree exit is
    /// confirmed. Returns `Err` when teardown could not prove the process tree exited.
    pub(crate) async fn stop_and_wait(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<(), String> {
        let waiter = {
            let active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.get(node_run_id).map(|attempt| {
                attempt.cancel.cancel();
                attempt.done.clone()
            })
        };
        let Some(mut done) = waiter else {
            return Ok(());
        };
        match done.wait_for(Option::is_some).await {
            Ok(state) => state.clone().unwrap_or_else(|| {
                Err("script attempt ended without teardown outcome".to_string())
            }),
            Err(_) => {
                Err("script attempt driver dropped before confirming process tree exit".to_string())
            }
        }
    }
}
