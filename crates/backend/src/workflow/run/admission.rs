//! Run eligibility is an owned reservation. Active node drivers retain the same generation even
//! after the persisted run becomes terminal, until the relevant execution has stopped.

use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use crate::worktree_admission::{
    ExclusiveTicket, Holder, SharedTicket, WorktreeAdmission, WorktreeRegion,
};
use ora_application::{ApplicationError, ExecutionContext, WorkflowRunEngineRepository};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowRunId, WorkflowRunStatus};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) struct RunAdmissions {
    admission: WorktreeAdmission,
    eligible: Mutex<HashMap<WorkflowRunId, Arc<SharedTicket>>>,
    unconfirmed: Mutex<Vec<Arc<SharedTicket>>>,
}

impl RunAdmissions {
    #[cfg(test)]
    pub(super) fn coordinator_for_test(&self) -> &WorktreeAdmission {
        &self.admission
    }
    /// Creates run eligibility on the same process-wide coordinator as Git mutations and cleanup.
    pub(crate) fn new(admission: WorktreeAdmission) -> Self {
        Self {
            admission,
            eligible: Mutex::default(),
            unconfirmed: Mutex::default(),
        }
    }

    /// Restores persisted eligibility before the boot sweep can dispatch or expose destructive
    /// operations. A subsequent sweep releases rows it finalized.
    pub(crate) fn restore_running(
        &self,
        pool: &RepositoryPool,
        runtime: &AgentRuntimeManager,
    ) -> Result<Vec<WorkflowRunId>, BackendError> {
        let ids = SqliteWorkflowRunEngineRepository::new(pool.clone())
            .list_recoverable_runs()
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
        for id in &ids {
            if let Err(error) = self.reserve(pool, runtime, id) {
                ora_logging::ora_warn!(run_id = %id, error = %error, "could not restore worktree eligibility");
            }
        }
        Ok(ids)
    }

    /// Admits a run through the authoritative workspace context, before its start transaction.
    pub(super) fn reserve(
        &self,
        pool: &RepositoryPool,
        runtime: &AgentRuntimeManager,
        id: &WorkflowRunId,
    ) -> Result<(), BackendError> {
        let context = SqliteWorkflowRunEngineRepository::new(pool.clone())
            .find_execution_context(id)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
            .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
                run_id: id.to_string(),
            })?;
        self.reserve_context(runtime, &context).map(drop)
    }

    /// Acquires exclusive recovery permission before the live rollback plan is recalculated.
    pub(super) fn reserve_recovery(
        &self,
        pool: &RepositoryPool,
        runtime: &AgentRuntimeManager,
        id: &WorkflowRunId,
    ) -> Result<(ExclusiveTicket, Holder), BackendError> {
        let context = SqliteWorkflowRunEngineRepository::new(pool.clone())
            .find_execution_context(id)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
            .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
                run_id: id.to_string(),
            })?;
        let path = runtime.workspace_cwd(&context.workspace.id)?;
        let region = WorktreeRegion::resolve(&path).map_err(|error| {
            BackendError::internal("cannot verify recovery worktree identity", error)
        })?;
        let holder = Holder {
            kind: "run",
            id: id.to_string(),
            name: context.run.name,
            status: "recovering",
        };
        Ok((
            self.admission.try_exclusive(region, holder.clone())?,
            holder,
        ))
    }

    /// Installs the shared generation immediately after the rollback transaction commits and before
    /// scheduling. The physical coordinator downgrades under one table lock.
    pub(super) fn resume_committed(
        &self,
        id: WorkflowRunId,
        exclusive: ExclusiveTicket,
        mut holder: Holder,
    ) {
        holder.status = "running";
        let mut eligible = self.eligible.lock().unwrap_or_else(PoisonError::into_inner);
        eligible.insert(id, Arc::new(exclusive.downgrade(holder)));
    }

    /// A node receives an owned reference before its task is spawned, so terminal DB state alone
    /// cannot release the generation while a process can still use the workspace.
    pub(super) fn reserve_context(
        &self,
        runtime: &AgentRuntimeManager,
        context: &ExecutionContext,
    ) -> Result<Arc<SharedTicket>, BackendError> {
        let path = runtime.workspace_cwd(&context.workspace.id)?;
        let region = WorktreeRegion::resolve(&path).map_err(|error| {
            BackendError::internal("cannot verify workflow worktree identity", error)
        })?;
        let mut eligible = self.eligible.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ticket) = eligible.get(&context.run.id) {
            if !ticket.matches_region(&region) {
                return Err(BackendError::internal(
                    "workflow worktree identity changed",
                    std::io::Error::other("admitted worktree no longer matches workspace"),
                ));
            }
            return Ok(ticket.clone());
        }
        let ticket = Arc::new(self.admission.try_shared(
            region,
            Holder {
                kind: "run",
                id: context.run.id.to_string(),
                name: context.run.name.clone(),
                status: "running",
            },
        )?);
        eligible.insert(context.run.id.clone(), ticket.clone());
        Ok(ticket)
    }

    /// A stopped run cannot schedule again without a new admitted generation. Actual node drivers
    /// retain their Arc until they have separately observed execution teardown.
    pub(super) fn end(&self, id: &WorkflowRunId) {
        self.eligible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// When a start or resume fails before committing Running, release the unused eligibility.
    pub(crate) fn release_if_inactive(&self, pool: &RepositoryPool, id: &WorkflowRunId) {
        if let Ok(context) =
            SqliteWorkflowRunEngineRepository::new(pool.clone()).find_execution_context(id)
            && context.is_none_or(|context| context.run.status != WorkflowRunStatus::Running)
        {
            self.end(id);
        }
    }

    /// A failed teardown may continue touching files; its reservation remains until reliable
    /// evidence (or process restart cleanup) is available.
    pub(super) fn retain_unconfirmed(&self, ticket: Arc<SharedTicket>) {
        ticket.set_status("stop_unconfirmed");
        self.unconfirmed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(ticket);
    }
}
