//! Coordinates workflow deletion with ordinary cancel teardown.

use crate::error::BackendError;
use ora_application::ApplicationError;
use ora_db::RepositoryPool;
use std::sync::Arc;

/// Per-run teardown fence held while `cancel` stops pinned script attempts outside the run lock.
#[derive(Debug, Clone)]
pub(super) enum CancelFenceState {
    Stopping,
    StopFailed(String),
}

/// Shared cancel-teardown fence checked under the per-run gate by scheduling and debug-commit
/// entry points so a concurrent cancel cannot race with claim, restart, or resume.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunCancelFences {
    pub(super) states: Arc<std::sync::Mutex<std::collections::HashMap<String, CancelFenceState>>>,
    diagnoses: Arc<std::sync::Mutex<std::collections::HashMap<ora_domain::WorkflowId, usize>>>,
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
            .cloned();
        match state {
            None => Ok(()),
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
        if !states.is_empty() {
            let runs = ora_db::SqliteWorkflowRunRepository::new(pool.clone())
                .list_runs_by_workflow(workflow_id)
                .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
            if runs.iter().any(|run| states.contains_key(run.id.as_ref())) {
                return Err(ApplicationError::WorkflowActiveRuns.into());
            }
        }
        delete()
    }

    #[cfg(test)]
    /// Marks `run_id` as actively stopping cancelled attempts.
    pub(in crate::workflow::run) fn mark_stopping(&self, run_id: &str) {
        self.states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string(), CancelFenceState::Stopping);
    }

    /// Releases the fence on clean teardown or latches `StopFailed` when teardown is unconfirmed.
    pub(super) fn finish(&self, run_id: &str, failure: Option<String>) {
        let mut states = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match failure {
            None => {
                states.remove(run_id);
            }
            Some(reason) => {
                states.insert(run_id.to_string(), CancelFenceState::StopFailed(reason));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::test_fixture::{AGENT_GRAPH, bootstrap, started_run};
    use ora_application::WorkflowRunRepository;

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
