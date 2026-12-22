//! Coordinates workflow deletion with ordinary cancel teardown.

use crate::error::BackendError;
use crate::git_cleanup::KeyedResourceLocks;
use crate::workflow::run::script::ScriptStopFailure;
use ora_application::ApplicationError;
use ora_db::RepositoryPool;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Per-run teardown fence held while `cancel` stops pinned script attempts outside the run lock.
#[derive(Debug, Clone)]
pub(super) enum CancelFenceState {
    Stopping,
    StopFailed(String),
}

/// One cancel generation; removal or replacement also stops its background waiter.
#[derive(Debug)]
pub(super) struct CancelFence {
    generation: Uuid,
    state: CancelFenceState,
    waiter: CancellationToken,
}

impl CancelFence {
    pub(super) fn new() -> Self {
        Self {
            generation: Uuid::new_v4(),
            state: CancelFenceState::Stopping,
            waiter: CancellationToken::new(),
        }
    }

    /// Identity captured while the cancel transition and fence are protected by the run gate.
    pub(super) fn generation(&self) -> Uuid {
        self.generation
    }
}

impl Drop for CancelFence {
    fn drop(&mut self) {
        self.waiter.cancel();
    }
}

/// Shared cancel-teardown fence checked under the per-run gate by scheduling and debug-commit
/// entry points so a concurrent cancel cannot race with claim, restart, or resume.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunCancelFences {
    pub(super) states: Arc<std::sync::Mutex<std::collections::HashMap<String, CancelFence>>>,
    diagnoses: Arc<std::sync::Mutex<std::collections::HashMap<ora_domain::WorkflowId, usize>>>,
    driver_tasks: Arc<crate::workflow::run::executor::LoopExitTasks>,
}

/// Holds the workflow deletion gate for an in-flight AI diagnosis, including errors/cancellation.
pub(super) struct DiagnosisGuard {
    fences: RunCancelFences,
    workflow_id: ora_domain::WorkflowId,
}

impl Drop for DiagnosisGuard {
    fn drop(&mut self) {
        let mut diagnoses = self
            .fences
            .diagnoses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = diagnoses.get_mut(&self.workflow_id) {
            *count -= 1;
            if *count == 0 {
                diagnoses.remove(&self.workflow_id);
            }
        }
    }
}

impl RunCancelFences {
    pub(super) fn with_driver_tasks(
        mut self,
        driver_tasks: Arc<crate::workflow::run::executor::LoopExitTasks>,
    ) -> Self {
        self.driver_tasks = driver_tasks;
        self
    }

    /// Registers diagnosis before starting its agent and serializes admission with workflow deletion.
    pub(super) fn begin_diagnosis(
        &self,
        pool: &RepositoryPool,
        run_id: &str,
    ) -> Result<DiagnosisGuard, BackendError> {
        use ora_application::WorkflowRunRepository;
        let mut diagnoses = self
            .diagnoses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let repository = ora_db::SqliteWorkflowRunRepository::new(pool.clone());
        repository
            .ensure_workflow_live(run_id)
            .map_err(BackendError::from_debug_store)?;
        let run = repository
            .find_run(&ora_domain::WorkflowRunId::new(run_id))
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
            .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
                run_id: run_id.into(),
            })?;
        *diagnoses.entry(run.workflow_id.clone()).or_default() += 1;
        Ok(DiagnosisGuard {
            fences: self.clone(),
            workflow_id: run.workflow_id,
        })
    }
    /// Rejects scheduling or debug operations while a cancel teardown is pending or unconfirmed.
    pub(in crate::workflow::run) fn ensure_open(&self, run_id: &str) -> Result<(), BackendError> {
        let state = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .map(|fence| fence.state.clone());
        match state {
            None => match self.driver_tasks.failed_startup_state(run_id) {
                None => Ok(()),
                Some(ora_contracts::WorkflowRunCancelTeardown::Stopping) => {
                    Err(ApplicationError::WorkflowRunCancelTeardownPending {
                        run_id: run_id.to_owned(),
                    }
                    .into())
                }
                Some(ora_contracts::WorkflowRunCancelTeardown::StopUnconfirmed) => {
                    Err(ApplicationError::WorkflowRunCancelTeardownUnconfirmed {
                        run_id: run_id.to_owned(),
                        reason: "failed Agent startup has not confirmed provider isolation".into(),
                    }
                    .into())
                }
            },
            Some(CancelFenceState::Stopping) => {
                Err(ApplicationError::WorkflowRunCancelTeardownPending {
                    run_id: run_id.to_string(),
                }
                .into())
            }
            Some(CancelFenceState::StopFailed(reason)) => {
                Err(ApplicationError::WorkflowRunCancelTeardownUnconfirmed {
                    run_id: run_id.to_string(),
                    reason,
                }
                .into())
            }
        }
    }

    /// Prevents workflow deletion from crossing a cancel commit before its fence is visible.
    pub(crate) fn with_workflow_deletion<T>(
        &self,
        pool: &RepositoryPool,
        workflow_id: &ora_domain::WorkflowId,
        delete: impl FnOnce() -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        use ora_application::WorkflowRunRepository;
        let states = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let diagnoses = self
            .diagnoses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if diagnoses.contains_key(workflow_id) {
            return Err(ApplicationError::WorkflowActiveRuns.into());
        }
        self.driver_tasks.with_failed_startups(|failed| {
            if !states.is_empty() || !failed.is_empty() {
                let runs = ora_db::SqliteWorkflowRunRepository::new(pool.clone())
                    .list_runs_by_workflow(workflow_id)
                    .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
                if runs
                    .iter()
                    .any(|run| states.contains_key(run.id.as_ref()) || failed.contains(&run.id))
                {
                    return Err(ApplicationError::WorkflowActiveRuns.into());
                }
            }
            delete()
        })
    }

    #[cfg(test)]
    /// Marks `run_id` as actively stopping cancelled attempts.
    pub(in crate::workflow::run) fn mark_stopping(&self, run_id: &str) {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string(), CancelFence::new());
    }

    #[cfg(test)]
    /// Observes the live generation without mutating the fence or its waiter.
    pub(in crate::workflow::run) fn generation_for_test(&self, run_id: &str) -> Option<Uuid> {
        self.states
            .lock()
            .unwrap()
            .get(run_id)
            .map(CancelFence::generation)
    }

    /// Projects the in-memory runtime fence without changing persisted business status.
    pub(super) fn projected_state(
        &self,
        run_id: &str,
    ) -> Option<ora_contracts::WorkflowRunCancelTeardown> {
        use ora_contracts::WorkflowRunCancelTeardown;
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .map(|fence| match &fence.state {
                CancelFenceState::Stopping => WorkflowRunCancelTeardown::Stopping,
                CancelFenceState::StopFailed(_) => WorkflowRunCancelTeardown::StopUnconfirmed,
            })
            .or_else(|| self.driver_tasks.failed_startup_state(run_id))
    }

    /// Settle the initial cancel only after its original cleanup is complete. The same generation
    /// owns the only waiter; a newer or already-settled fence cannot be modified.
    #[cfg(test)]
    pub(super) fn finish(
        &self,
        run_id: &str,
        generation: Uuid,
        failures: Vec<ScriptStopFailure>,
        run_locks: &Arc<KeyedResourceLocks>,
    ) {
        self.finish_with_startup(run_id, generation, failures, Vec::new(), run_locks);
    }

    /// Settles the same cancel generation only after script exits and startup isolation are proven.
    pub(super) fn finish_with_startup(
        &self,
        run_id: &str,
        generation: Uuid,
        mut failures: Vec<ScriptStopFailure>,
        mut startup_failures: Vec<crate::workflow::run::executor::DriverStopFailure>,
        run_locks: &Arc<KeyedResourceLocks>,
    ) {
        let mut states = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(fence) = states.get_mut(run_id).filter(|fence| {
            fence.generation == generation && matches!(&fence.state, CancelFenceState::Stopping)
        }) else {
            return;
        };
        failures.retain(|failure| !failure.is_confirmed());
        startup_failures.retain(|failure| !failure.is_confirmed());
        let reason = failures
            .first()
            .map(|first| first.reason.clone())
            .or_else(|| startup_failures.first().map(|first| first.reason.clone()));
        let Some(reason) = reason else {
            states.remove(run_id);
            return;
        };
        fence.state = CancelFenceState::StopFailed(reason);
        let cancelled = fence.waiter.clone();
        // Weak ownership prevents the waiter from extending the application's lifetime.
        let states = Arc::downgrade(&self.states);
        let run_locks = Arc::downgrade(run_locks);
        let run_id = run_id.to_owned();
        tokio::spawn(async move {
            let confirmed = async {
                for failure in failures {
                    failure.wait_for_confirmation().await;
                }
                for failure in startup_failures {
                    failure.wait_for_confirmation().await;
                }
            };
            tokio::select! {
                _ = cancelled.cancelled() => return,
                _ = confirmed => {}
            }
            let (Some(states), Some(run_locks)) = (states.upgrade(), run_locks.upgrade()) else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || {
                let _gate = run_locks.acquire_exclusive(run_id.clone());
                let mut states = states
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if states.get(&run_id).is_some_and(|fence| {
                    fence.generation == generation
                        && matches!(&fence.state, CancelFenceState::StopFailed(_))
                }) {
                    states.remove(&run_id);
                }
            })
            .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::test_fixture::{AGENT_GRAPH, bootstrap, started_run};
    use ora_application::WorkflowRunRepository;

    /// Read the test generation without introducing a separate production projection.
    fn generation(fences: &RunCancelFences, run_id: &str) -> Uuid {
        fences
            .states
            .lock()
            .unwrap()
            .get(run_id)
            .unwrap()
            .generation()
    }

    /// A duplicate settlement does not spawn another waiter; replacement cancels the old one.
    #[tokio::test]
    async fn old_waiter_exits_when_fence_is_replaced() {
        let fences = RunCancelFences::default();
        let locks = KeyedResourceLocks::new();
        fences.mark_stopping("run");
        let old = generation(&fences, "run");
        let (tx, rx) = tokio::sync::watch::channel(false);
        fences.finish(
            "run",
            old,
            vec![ScriptStopFailure::new("initial".into(), Some(rx.clone()))],
            &locks,
        );
        fences.finish(
            "run",
            old,
            vec![ScriptStopFailure::new("duplicate".into(), Some(rx))],
            &locks,
        );
        assert_eq!(tx.receiver_count(), 1);
        fences.mark_stopping("run");
        let current = generation(&fences, "run");
        assert_ne!(current, old);
        tokio::time::timeout(std::time::Duration::from_secs(5), tx.closed())
            .await
            .unwrap();
        tx.send_replace(true);
        fences.finish("run", old, Vec::new(), &locks);
        assert_eq!(generation(&fences, "run"), current);
        assert_eq!(
            fences.projected_state("run"),
            Some(ora_contracts::WorkflowRunCancelTeardown::Stopping)
        );
    }

    /// Once the old callback has all evidence and is blocked on the run gate, replacing its
    /// generation must still prevent it from removing the newer fence.
    #[tokio::test]
    async fn confirmed_old_callback_waiting_on_run_gate_cannot_clear_replacement() {
        let fences = RunCancelFences::default();
        let locks = KeyedResourceLocks::new();
        let gate = locks.acquire_exclusive("run");
        fences.mark_stopping("run");
        let old = generation(&fences, "run");
        let (tx, rx) = tokio::sync::watch::channel(false);
        fences.finish(
            "run",
            old,
            vec![ScriptStopFailure::new("initial".into(), Some(rx))],
            &locks,
        );
        tx.send_replace(true);
        // The receiver disappearing proves confirmation was consumed. The callback now owns a
        // strong map reference while waiting on our held gate; replacing the fence here cannot
        // cancel that already-confirmed callback before its final identity check.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tx.closed().await;
            while Arc::strong_count(&fences.states) == 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        fences.mark_stopping("run");
        let replacement = generation(&fences, "run");
        assert_ne!(replacement, old);
        let (_new_tx, new_rx) = tokio::sync::watch::channel(false);
        fences.finish(
            "run",
            replacement,
            vec![ScriptStopFailure::new("new timeout".into(), Some(new_rx))],
            &locks,
        );
        drop(gate);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while Arc::strong_count(&fences.states) != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(generation(&fences, "run"), replacement);
        assert_eq!(
            fences.projected_state("run"),
            Some(ora_contracts::WorkflowRunCancelTeardown::StopUnconfirmed)
        );
    }

    /// Dropping the owning fence table ends unresolved background waiters.
    #[tokio::test]
    async fn unresolved_waiter_ends_with_fence_owner() {
        let fences = RunCancelFences::default();
        let locks = KeyedResourceLocks::new();
        fences.mark_stopping("run");
        let (tx, rx) = tokio::sync::watch::channel(false);
        fences.finish(
            "run",
            generation(&fences, "run"),
            vec![ScriptStopFailure::new("initial".into(), Some(rx))],
            &locks,
        );
        assert_eq!(tx.receiver_count(), 1);
        drop(fences);
        tokio::time::timeout(std::time::Duration::from_secs(5), tx.closed())
            .await
            .unwrap();
    }

    /// A closed false notification must leave StopFailed latched. A confirmed fact is reread.
    #[tokio::test]
    async fn closed_unconfirmed_signal_does_not_release_fence() {
        let fences = RunCancelFences::default();
        let locks = KeyedResourceLocks::new();
        fences.mark_stopping("run");
        let (tx, rx) = tokio::sync::watch::channel(false);
        drop(tx);
        fences.finish(
            "run",
            generation(&fences, "run"),
            vec![ScriptStopFailure::new("closed".into(), Some(rx))],
            &locks,
        );
        tokio::task::yield_now().await;
        assert_eq!(
            fences.projected_state("run"),
            Some(ora_contracts::WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        fences.mark_stopping("other");
        let (tx, rx) = tokio::sync::watch::channel(false);
        tx.send_replace(true);
        drop(tx);
        fences.finish(
            "other",
            generation(&fences, "other"),
            vec![ScriptStopFailure::new("already stopped".into(), Some(rx))],
            &locks,
        );
        assert!(fences.ensure_open("other").is_ok());
        assert!(fences.ensure_open("run").is_err());
    }

    #[test]
    fn multiple_inflight_diagnoses_hold_workflow_deletion_gate_until_last_finishes() {
        let (temp, pool) = bootstrap();
        let (run_id, _) = started_run(&temp, &pool, AGENT_GRAPH);
        let run = ora_db::SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        let fences = RunCancelFences::default();
        let first = fences.begin_diagnosis(&pool, run_id.as_ref()).unwrap();
        let second = fences.begin_diagnosis(&pool, run_id.as_ref()).unwrap();
        let delete = || fences.with_workflow_deletion(&pool, &run.workflow_id, || Ok(()));
        assert!(delete().is_err());
        drop(first);
        assert!(delete().is_err());
        drop(second);
        assert!(delete().is_ok());
    }
}
