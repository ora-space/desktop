//! Run eligibility is an owned reservation. Active node drivers retain the same generation even
//! after the persisted run becomes terminal, until the relevant execution has stopped.

use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use crate::worktree_admission::{
    ExclusiveTicket, Holder, SharedTicket, UnknownTicket, WorktreeAdmission, WorktreeRegion,
};
use ora_application::{ApplicationError, ExecutionContext, WorkflowRunEngineRepository};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) struct RunAdmissions {
    admission: WorktreeAdmission,
    eligible: Mutex<HashMap<WorkflowRunId, Arc<SharedTicket>>>,
    unconfirmed: Mutex<Vec<Arc<SharedTicket>>>,
    unknown: Mutex<HashMap<WorkflowRunId, UnknownTicket>>,
}

/// Exclusive authorization carried through planning and the transaction, then consumed by the
/// atomic downgrade before resumed scheduling.
pub(super) struct RecoveryReservation {
    ticket: ExclusiveTicket,
    holder: Holder,
}

impl RecoveryReservation {
    pub(super) fn verify(&self, root: &std::path::Path) -> Result<(), BackendError> {
        let region = WorktreeRegion::resolve(root).map_err(|error| {
            BackendError::internal("cannot verify recovery worktree identity", error)
        })?;
        if !self.ticket.matches_region(&region) {
            return Err(BackendError::internal(
                "recovery worktree identity changed",
                std::io::Error::other("worktree no longer matches the exclusive reservation"),
            ));
        }
        Ok(())
    }
}

impl RunAdmissions {
    /// Prevents a fresh node attempt from borrowing an old run ticket during installation.
    pub(super) fn check_update_admission(&self) -> Result<(), BackendError> {
        self.admission
            .check_update_admission()
            .map_err(BackendError::from)
    }

    /// Tracks a dry-run that does not use a physical worktree.
    pub(super) fn reserve_unscoped_work(
        &self,
        holder: Holder,
    ) -> Result<crate::worktree_admission::UnscopedUpdateWork, BackendError> {
        self.admission
            .reserve_unscoped_work(holder)
            .map_err(BackendError::from)
    }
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
            unknown: Mutex::default(),
        }
    }

    /// Reserves an independent workspace script or auxiliary operation through the same gate.
    pub(super) fn reserve_operation(
        &self,
        path: &std::path::Path,
        holder: Holder,
    ) -> Result<Arc<SharedTicket>, BackendError> {
        let region = WorktreeRegion::resolve_shared(path).map_err(|error| {
            BackendError::internal("cannot verify operation worktree identity", error)
        })?;
        self.reserve_region(region, holder)
    }

    pub(super) fn reserve_region(
        &self,
        region: WorktreeRegion,
        holder: Holder,
    ) -> Result<Arc<SharedTicket>, BackendError> {
        Ok(Arc::new(self.admission.try_shared(region, holder)?))
    }

    /// A secondary physical script reservation shares the same visible work identity.
    pub(super) fn reserve_region_under(
        &self,
        region: WorktreeRegion,
        parent: &SharedTicket,
    ) -> Result<Arc<SharedTicket>, BackendError> {
        Ok(Arc::new(
            self.admission.try_shared_under_ticket(region, parent)?,
        ))
    }

    /// Restores persisted eligibility before the boot sweep can dispatch or expose destructive
    /// operations. A subsequent sweep releases rows it finalized.
    pub(crate) fn restore_running(
        &self,
        pool: &RepositoryPool,
        runtime: &AgentRuntimeManager,
    ) -> Result<Vec<WorkflowRunId>, BackendError> {
        let ids = match SqliteWorkflowRunEngineRepository::new(pool.clone()).list_recoverable_runs()
        {
            Ok(ids) => ids,
            Err(source) => {
                self.retain_unknown(&WorkflowRunId::new("startup"));
                return Err(ApplicationError::WorkflowRunRepository { source }.into());
            }
        };
        for id in &ids {
            if let Err(error) = self.reserve(pool, runtime, id) {
                self.retain_unknown(id);
                ora_logging::ora_warn!(run_id = %id, error = %error, "could not restore worktree eligibility");
            }
        }
        Ok(ids)
    }

    /// Holds an unresolved persisted obligation until it has either ended or acquired a real root.
    fn retain_unknown(&self, id: &WorkflowRunId) {
        self.unknown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.clone())
            .or_insert_with(|| {
                self.admission.reserve_unknown(Holder {
                    kind: "run",
                    id: id.to_string(),
                    name: id.to_string(),
                    status: "stop_unconfirmed",
                })
            });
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
    ) -> Result<RecoveryReservation, BackendError> {
        let context = SqliteWorkflowRunEngineRepository::new(pool.clone())
            .find_execution_context(id)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
            .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
                run_id: id.to_string(),
            })?;
        if !matches!(
            context.run.status,
            WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
        ) {
            return Err(super::rollback::not_resumable());
        }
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
        Ok(RecoveryReservation {
            ticket: self.admission.try_exclusive(region, holder.clone())?,
            holder,
        })
    }

    /// Installs the shared generation immediately after the rollback transaction commits and before
    /// scheduling. The physical coordinator downgrades under one table lock.
    pub(super) fn resume_committed(&self, id: WorkflowRunId, reservation: RecoveryReservation) {
        let RecoveryReservation {
            ticket: exclusive,
            mut holder,
        } = reservation;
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
        let region = WorktreeRegion::resolve_shared(&path).map_err(|error| {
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
        self.unknown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&context.run.id);
        Ok(ticket)
    }

    /// A stopped run cannot schedule again without a new admitted generation. Actual node drivers
    /// retain their Arc until they have separately observed execution teardown.
    pub(super) fn end(&self, id: &WorkflowRunId) {
        self.eligible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        self.unknown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    /// Refreshes the visible holder state from committed node transitions.
    pub(super) fn refresh_status(&self, pool: &RepositoryPool, id: &WorkflowRunId) {
        let ticket = self
            .eligible
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned();
        let Some(ticket) = ticket else { return };
        let Ok(nodes) = SqliteWorkflowRunEngineRepository::new(pool.clone()).list_node_runs(id)
        else {
            return;
        };
        let status = if nodes
            .iter()
            .any(|node| node.status == WorkflowNodeStatus::Pending)
        {
            "waiting_input"
        } else if nodes
            .iter()
            .any(super::recovery::is_scheduled_script_retry_wait)
        {
            "waiting_retry"
        } else {
            "running"
        };
        ticket.refresh_status(status);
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

    /// A stop timeout remains a holder while the original process proves its eventual exit.
    pub(super) fn retain_until_confirmed(
        self: &Arc<Self>,
        ticket: Arc<SharedTicket>,
        mut confirmation: tokio::sync::watch::Receiver<bool>,
    ) {
        ticket.set_status("stop_unconfirmed");
        let owner = self.clone();
        tokio::spawn(async move {
            loop {
                if *confirmation.borrow() {
                    return;
                }
                if confirmation.changed().await.is_err() {
                    owner.retain_unconfirmed(ticket);
                    return;
                }
            }
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn late_script_stop_releases_only_its_reservation() {
        let root = tempfile::tempdir().unwrap();
        let region = WorktreeRegion::resolve(root.path()).unwrap();
        let gate = WorktreeAdmission::default();
        let owner = Arc::new(RunAdmissions::new(gate.clone()));
        let holder = |id: &str| Holder {
            kind: "run",
            id: id.into(),
            name: id.into(),
            status: "running",
        };
        let stopped = Arc::new(gate.try_shared(region.clone(), holder("stopping")).unwrap());
        let other = gate.try_shared(region.clone(), holder("other")).unwrap();
        let (confirmed, evidence) = tokio::sync::watch::channel(false);
        owner.retain_until_confirmed(stopped, evidence);
        let conflict = gate
            .try_exclusive(region.clone(), holder("recovery"))
            .unwrap_err();
        assert!(
            conflict
                .holders
                .iter()
                .any(|h| h.id == "stopping" && h.status == "stop_unconfirmed")
        );
        confirmed.send_replace(true);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let conflict = gate
                    .try_exclusive(region.clone(), holder("recovery"))
                    .unwrap_err();
                if conflict.holders.iter().all(|h| h.id == "other") {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(other);
        assert!(gate.try_exclusive(region, holder("recovery")).is_ok());
    }
}
