//! Loads, validates, and applies a published-snapshot switch before a failed run resumes.

use crate::error::BackendError;
use ora_application::{
    ApplicationError, SnapshotIncompatibility, WorkflowGraph, WorkflowRepository,
    WorkflowRunPayload, WorkflowRunRepository, WorkflowSkillReceipt,
};
use ora_db::{
    RepositoryPool, SnapshotResumeBasis, SqliteWorkflowRepository,
    SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository,
};
use ora_domain::{Workflow, WorkflowRun, WorkflowRunId, WorkflowSnapshot, WorkflowSnapshotId};
use ora_logging::ora_info;

const DRAFT_VERSION: &str = "draft";

/// Run, workflow, and snapshot rows needed to decide whether a resume can switch versions.
pub(super) struct SnapshotSwitchContext {
    pub run: WorkflowRun,
    pub workflow: Workflow,
    pub current: WorkflowSnapshot,
    pub published: Option<WorkflowSnapshot>,
}

/// Reads the run, its workflow, the snapshot the run currently pins, and the published snapshot.
pub(super) fn load_context(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
) -> Result<SnapshotSwitchContext, BackendError> {
    let run = SqliteWorkflowRunRepository::new(pool.clone())
        .find_run(run_id)
        .map_err(|error| BackendError::internal("failed to load workflow run", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            })
        })?;
    let workflow_repo = SqliteWorkflowRepository::new(pool.clone());
    let workflow = workflow_repo
        .find_workflow(&run.workflow_id)
        .map_err(|error| BackendError::internal("failed to load workflow for resume", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowNotFound {
                workflow_id: run.workflow_id.to_string(),
            })
        })?;
    let current = workflow_repo
        .find_snapshot_by_id(&run.workflow_id, &run.snapshot_id)
        .map_err(|error| BackendError::internal("failed to load run snapshot", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowSnapshotNotFoundById {
                snapshot_id: run.snapshot_id.to_string(),
            })
        })?;
    let published = match workflow.published_snapshot_id.as_ref() {
        Some(published_id) => workflow_repo
            .find_snapshot_by_id(&run.workflow_id, published_id)
            .map_err(|error| {
                BackendError::internal("failed to load published workflow snapshot", error)
            })?,
        None => None,
    };
    Ok(SnapshotSwitchContext {
        run,
        workflow,
        current,
        published,
    })
}

/// Parses both graphs, lists live node runs, and dry-runs the snapshot-switch plan.
pub(super) fn check_switch(
    pool: &RepositoryPool,
    context: &SnapshotSwitchContext,
    target: &WorkflowSnapshot,
) -> Result<SnapshotResumeBasis, BackendError> {
    WorkflowGraph::parse(&context.current.graph).map_err(ApplicationError::from)?;
    WorkflowGraph::parse(&target.graph).map_err(ApplicationError::from)?;
    if let Some(raw) = context.run.payload.as_deref() {
        serde_json::from_str::<WorkflowRunPayload>(raw).map_err(|error| {
            ApplicationError::WorkflowRunStartFailed {
                message: format!("failed to parse frozen workflow run payload: {error}"),
            }
        })?;
    }
    SqliteWorkflowRunEngineRepository::new(pool.clone())
        .snapshot_resume(
            &context.run,
            &context.current,
            target,
            /*commit*/ None,
            /*now*/ 0,
        )
        .map_err(|error| {
            BackendError::from_debug_repository("failed to preview snapshot resume", error)
        })?
        .map_err(|SnapshotIncompatibility { reason }| {
            BackendError::from(ApplicationError::WorkflowSnapshotIncompatibleWithResume { reason })
        })
}

/// The exact validated snapshot and receipt that may be committed after rollback succeeds.
pub(super) struct PreparedSwitch {
    context: SnapshotSwitchContext,
    target: WorkflowSnapshot,
    basis: SnapshotResumeBasis,
    receipt: WorkflowSkillReceipt,
}

impl PreparedSwitch {
    /// Replans and atomically commits recovery without re-reading plugins after the worktree changes.
    pub(super) fn apply(self, pool: &RepositoryPool, now: i64) -> Result<(), BackendError> {
        SqliteWorkflowRunEngineRepository::new(pool.clone())
            .snapshot_resume(
                &self.context.run,
                &self.context.current,
                &self.target,
                Some((&self.basis, &self.receipt)),
                now,
            )
            .map_err(|error| {
                BackendError::from_debug_repository("failed to switch workflow run snapshot", error)
            })?
            .map_err(|error| incompatible(&error.reason))?;
        ora_info!(
            run_id = %self.context.run.id,
            old_snapshot_id = %self.context.current.id,
            old_version = %self.context.current.version,
            new_snapshot_id = %self.target.id,
            new_version = %self.target.version,
            "switched workflow run snapshot for resume"
        );
        Ok(())
    }
}

/// Validates the graph the resume will dispatch and prepares a switch only when its pin changes.
pub(super) fn prepare_resume(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    snapshot_id: Option<&str>,
    resolve: impl FnOnce(
        &WorkflowGraph,
        Option<&WorkflowSkillReceipt>,
    ) -> Result<WorkflowSkillReceipt, BackendError>,
) -> Result<Option<PreparedSwitch>, BackendError> {
    let context = load_context(pool, run_id)?;
    let Some(snapshot_id) = snapshot_id.filter(|id| *id != context.run.snapshot_id.as_ref()) else {
        let graph = WorkflowGraph::parse(&context.current.graph).map_err(ApplicationError::from)?;
        let frozen = match context.run.payload.as_deref() {
            Some(raw) => Some(
                serde_json::from_str::<WorkflowRunPayload>(raw)
                    .map_err(|error| ApplicationError::WorkflowRunStartFailed {
                        message: format!("failed to parse frozen workflow run payload: {error}"),
                    })?
                    .skill_receipt,
            ),
            None => None,
        };
        resolve(&graph, frozen.as_ref())?;
        return Ok(None);
    };
    let target = SqliteWorkflowRepository::new(pool.clone())
        .find_snapshot_by_id(&context.workflow.id, &WorkflowSnapshotId::new(snapshot_id))
        .map_err(|error| BackendError::internal("failed to load target snapshot", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowSnapshotNotFoundById {
                snapshot_id: snapshot_id.to_string(),
            })
        })?;
    if target.version == DRAFT_VERSION {
        return Err(incompatible("draft_snapshot"));
    }
    if target.workflow_id != context.workflow.id {
        return Err(incompatible("snapshot_not_in_workflow"));
    }
    let basis = check_switch(pool, &context, &target)?;
    let new_graph = WorkflowGraph::parse(&target.graph).map_err(ApplicationError::from)?;
    let receipt = resolve(&new_graph, /*frozen_receipt*/ None)?;
    Ok(Some(PreparedSwitch {
        context,
        target,
        basis,
        receipt,
    }))
}

fn incompatible(reason: &str) -> BackendError {
    BackendError::from(ApplicationError::WorkflowSnapshotIncompatibleWithResume {
        reason: reason.to_string(),
    })
}
