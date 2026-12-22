//! Plans and applies worktree rollback before a failed workflow run is resumed.

use super::checkpoint::changes_since_checkpoint;
use super::engine::ConcreteWorkflowRunControl;
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::{BackendError, ErrorClassification};
use gitlancer::git::checkpoint_confirmation::ConfirmedRestorePath;
use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{CliGitRunner, Git, GitlancerError, RepoRoot};
use ora_application::{
    ApplicationError, BlockedTaskVerdict, FileChange, NodeType, WorkflowGraph,
    WorkflowRunEngineRepository, WorkflowRunRepository, resume_unit_member_ids,
    resume_unit_owner_id, running_row_blocks_resume,
};
use ora_contracts::{
    PreviewWorkflowRunResumeRequest, PreviewWorkflowRunResumeResponse, PublicError,
    ResumeFailedNodePreview, ResumeRollbackMode, ResumeWorkflowRunRequest,
    ResumeWorkflowRunResponse, WorkflowFileChange,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
use ora_domain::{
    WorkflowNodeRun, WorkflowNodeStatus, WorkflowRunId, WorkflowRunStatus, WorkspaceId,
};
use ora_logging::ora_info;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

mod backup;
mod chain;
mod ordering;
mod prepared;
pub(super) mod recovery;
pub(super) use prepared::{PreparedRollback, prepare_rollback};
#[cfg(test)]
thread_local! {
    static AFTER_ROLLBACK_PATH_FOR_TEST: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static AFTER_ROLLBACK_FOR_TEST: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Injects a deterministic competing database write at the actual resume boundary.
#[cfg(test)]
pub(super) fn with_after_rollback_for_test<T: std::fmt::Debug>(
    hook: impl FnOnce() + 'static,
    action: impl FnOnce() -> T,
) -> T {
    AFTER_ROLLBACK_FOR_TEST.with(|slot| {
        assert!(slot.replace(Some(Box::new(hook))).is_none());
    });
    let result = action();
    AFTER_ROLLBACK_FOR_TEST.with(|slot| {
        assert!(
            slot.take().is_none(),
            "resume never reached the post-rollback boundary: {result:?}"
        )
    });
    result
}

/// Injects an external file change after the first completed and observed rollback path.
#[cfg(test)]
pub(super) fn with_after_rollback_path_for_test<T>(
    hook: impl FnOnce() + 'static,
    action: impl FnOnce() -> T,
) -> T {
    AFTER_ROLLBACK_PATH_FOR_TEST.with(|slot| assert!(slot.replace(Some(Box::new(hook))).is_none()));
    let result = action();
    AFTER_ROLLBACK_PATH_FOR_TEST
        .with(|slot| assert!(slot.take().is_none(), "no rollback path was written"));
    result
}

/// One failed or cancelled node together with the checkpoint recorded on its payload.
///
/// For a row an automatic retry started, the start, checkpoint, and file changes are those of
/// its whole retry chain (see `chain`), so every availability check and restore uses the
/// worktree as it was before the chain's first attempt.
pub(super) struct FailedNodeCheckpoint {
    pub node_id: String,
    pub node_run_id: String,
    pub started_at: Option<i64>,
    pub checkpoint_attempt_finished_at: Option<i64>,
    pub checkpoint: Option<String>,
    pub checkpoint_error: Option<String>,
    pub node_file_changes: Vec<FileChange>,
    /// `node_file_changes` covers everything the node (every attempt of its chain) changed.
    pub node_file_changes_complete: bool,
    pub resume_unit_node_id: Option<String>,
}

/// Derived rollback availability for one run, with failed nodes ordered by `started_at` ascending
/// and missing timestamps last so a later restore can let the earliest checkpoint win.
pub(super) struct RollbackPlan {
    pub run_status: WorkflowRunStatus,
    /// Durable execution identity: restart replaces the root scope, resume replaces live attempt IDs.
    pub recovery_generation: String,
    pub has_running_node: bool,
    pub failed: Vec<FailedNodeCheckpoint>,
    pub checkpoint_available: bool,
    pub checkpoint_unavailable_reason: Option<&'static str>,
    pub node_files_unavailable_reason: Option<&'static str>,
    /// Commit oid used by `checkpoint` rollback (composite pre-loop checkpoint when applicable).
    pub checkpoint_oid: Option<String>,
}

impl RollbackPlan {
    /// A run can resume when it is failed or cancelled, idle, and has at least one failed node.
    pub(super) fn resumable(&self) -> bool {
        matches!(
            self.run_status,
            WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
        ) && !self.has_running_node
            && !self.failed.is_empty()
    }

    /// Node-file rollback needs a checkpoint on every failed node and is unavailable inside a region.
    pub(super) fn node_files_available(&self) -> bool {
        self.resumable()
            && self.node_files_unavailable_reason.is_none()
            && self
                .failed
                .iter()
                .all(|node| node.node_file_changes_complete)
    }
}

/// Reads the live run and node rows and classifies which rollback modes are available.
pub(super) fn plan_rollback(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    workspace_root: Option<&Path>,
) -> Result<RollbackPlan, BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let context = repository
        .find_execution_context(run_id)
        .map_err(|error| BackendError::internal("failed to load workflow run for rollback", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            })
        })?;
    let node_runs = repository
        .list_node_runs(run_id)
        .map_err(|error| BackendError::internal("failed to list node runs for rollback", error))?;
    let has_running_node = node_runs.iter().any(|node_run| {
        node_run.status == WorkflowNodeStatus::Running
            && running_row_blocks_resume(&node_run.node_type)
    });
    let graph = WorkflowGraph::parse(context.graph_json.as_str()).ok();
    let failed_rows: Vec<&WorkflowNodeRun> = node_runs
        .iter()
        .filter(|node_run| {
            matches!(
                node_run.status,
                WorkflowNodeStatus::Failed | WorkflowNodeStatus::Cancelled
            )
        })
        .collect();
    // A whole composite rewind includes all its live members, including earlier successful
    // rounds and successful manual retries. Their retired task verdicts may contain files
    // from a different run sharing this workspace, so they also activate the ownership guard.
    let mut unit_ids = std::collections::HashSet::new();
    for row in &failed_rows {
        if let Some(graph) = graph.as_ref()
            && let Some(owner) = resume_unit_owner_id(graph, &row.node_id)
        {
            unit_ids.extend(resume_unit_member_ids(graph, &owner));
            unit_ids.insert(owner);
        } else {
            unit_ids.insert(row.node_id.clone());
        }
    }
    let rollback_rows: Vec<_> = node_runs
        .iter()
        .filter(|row| unit_ids.contains(&row.node_id))
        .collect();
    let earlier_attempts = load_earlier_attempts(pool, run_id, &rollback_rows)?;
    let blocked_agent_rollback = rollback_rows
        .iter()
        .copied()
        .chain(
            chain::chain_ids(rollback_rows.iter().copied())
                .iter()
                .filter_map(|id| earlier_attempts.get(id)),
        )
        .any(|row| {
            row.node_type == "agent"
                && BlockedTaskVerdict::from_payload(row.payload.as_deref()).is_some()
        });
    let mut failed: Vec<FailedNodeCheckpoint> = failed_rows
        .into_iter()
        .map(|node_run| {
            let baseline = chain::chain_baseline(node_run, &earlier_attempts);
            FailedNodeCheckpoint {
                node_id: node_run.node_id.clone(),
                node_run_id: node_run.id.to_string(),
                started_at: baseline.started_at,
                checkpoint_attempt_finished_at: baseline.checkpoint_attempt_finished_at,
                checkpoint: baseline.checkpoint,
                checkpoint_error: baseline.checkpoint_error,
                node_file_changes: baseline.file_changes,
                node_file_changes_complete: baseline.file_changes_complete,
                resume_unit_node_id: graph
                    .as_ref()
                    .and_then(|graph| resume_unit_owner_id(graph, &node_run.node_id)),
            }
        })
        .collect();
    failed.sort_by(|left, right| match (left.started_at, right.started_at) {
        (Some(left_at), Some(right_at)) => left_at.cmp(&right_at),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
    let resumable = matches!(
        context.run.status,
        WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
    ) && !has_running_node
        && !failed.is_empty();
    let composite_unit = failed.iter().any(|node| node.resume_unit_node_id.is_some());
    // A composite unit starts with its own row; an ordinary node starts with the first attempt
    // of its retry chain (its own row when it has no chain).
    let unit_started_at =
        failed
            .iter()
            .find_map(|node| match node.resume_unit_node_id.as_deref() {
                Some(owner) => node_runs
                    .iter()
                    .find(|row| row.node_id == owner && row.iteration.is_none())
                    .and_then(|row| row.started_at)
                    .or(node.started_at),
                None => node.started_at,
            });
    // Checkpoint restore rewinds the whole worktree, so a sibling that was still running (or
    // that finished after this unit started) would lose files it wrote after the checkpoint.
    // Re-plan on every apply so a stale preview cannot bypass this check.
    let siblings_ran_after = unit_started_at.is_some_and(|earliest| {
        node_runs.iter().any(|node_run| {
            // Millisecond timestamps cannot order two writers at the checkpoint boundary.
            let may_have_written_at_checkpoint = blocked_agent_rollback
                && node_run.finished_at == Some(earliest)
                && !matches!(
                    node_run.node_type.parse::<NodeType>(),
                    Ok(NodeType::Start | NodeType::Condition | NodeType::Output)
                );
            !unit_ids.contains(&node_run.node_id)
                && (sibling_was_active_after(node_run, earliest) || may_have_written_at_checkpoint)
        })
    });
    // A parked verdict's diff can also contain changes from a different run sharing the same
    // workspace. Finished runs must count: their output is still present in the worktree.
    let another_run_ran_after =
        if let (true, Some(earliest)) = (blocked_agent_rollback, unit_started_at) {
            SqliteWorkflowRunRepository::new(pool.clone())
                .other_run_ran_since(&context.workspace.id, run_id, earliest)
                .map_err(|error| {
                    BackendError::internal("failed to check shared workflow rollback", error)
                })?
        } else {
            false
        };
    let unit_checkpoint =
        failed
            .iter()
            .find_map(|node| match node.resume_unit_node_id.as_deref() {
                Some(owner) => node_runs
                    .iter()
                    .find(|row| row.node_id == owner && row.iteration.is_none())
                    .and_then(|row| parse_node_payload(row.payload.as_deref()).checkpoint)
                    .or_else(|| node.checkpoint.clone()),
                None => node.checkpoint.clone(),
            });
    let node_files_unavailable_reason = if !resumable {
        None
    } else if composite_unit {
        Some("composite_region")
    } else if blocked_agent_rollback
        && (siblings_ran_after
            || another_run_ran_after
            || ordering::ambiguous_blocked_checkpoint_order(&failed, &node_runs))
    {
        // The blocked candidate is a shared-worktree diff. A successfully completed sibling
        // can have contributed paths to it, and resume will not rerun that sibling.
        Some("ambiguous_parallel_file_changes")
    } else if failed.iter().any(|node| !node.node_file_changes_complete) {
        Some("no_file_changes")
    } else {
        None
    };
    let (checkpoint_available, checkpoint_unavailable_reason) = if !resumable {
        (false, Some("not_resumable"))
    } else if unit_checkpoint.is_none() {
        (false, Some("no_checkpoint"))
    } else if siblings_ran_after || another_run_ran_after {
        (false, Some("siblings_ran_after_checkpoint"))
    } else if unit_checkpoint.as_deref().is_some_and(|oid| {
        ordering::ambiguous_whole_checkpoint_order(&failed, &node_runs, oid, workspace_root)
    }) {
        (false, Some("ambiguous_checkpoint_order"))
    } else {
        (true, None)
    };
    let mut node_attempts = node_runs
        .iter()
        .map(|node| node.id.to_string())
        .collect::<Vec<_>>();
    node_attempts.sort();
    let generation = serde_json::to_vec(&(
        &context.run.workspace_id,
        &context.root_scope_id,
        context.run.status,
        node_attempts,
    ))
    .map_err(|error| BackendError::internal("failed to identify rollback generation", error))?;
    let generation = ora_utils::hash::sha256_hex(&generation);
    Ok(RollbackPlan {
        run_status: context.run.status,
        recovery_generation: generation,
        has_running_node,
        failed,
        checkpoint_available,
        checkpoint_unavailable_reason,
        node_files_unavailable_reason,
        checkpoint_oid: unit_checkpoint,
    })
}

/// Reads the earlier attempts the rollback unit's retry chains refer to, keyed by node-run id.
///
/// Every attempt an automatic retry replaced stays as a soft-deleted `Failed` row, so the run's
/// failed-attempt history holds all of them.
fn load_earlier_attempts(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    rollback_rows: &[&WorkflowNodeRun],
) -> Result<HashMap<String, WorkflowNodeRun>, BackendError> {
    if chain::chain_ids(rollback_rows.iter().copied()).is_empty() {
        return Ok(HashMap::new());
    }
    let detail = SqliteWorkflowRunRepository::new(pool.clone())
        .get_run_detail(run_id)
        .map_err(|error| {
            BackendError::internal("failed to load earlier attempts for rollback", error)
        })?;
    Ok(detail
        .map(|detail| detail.failed_attempts)
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.id.to_string(), row))
        .collect())
}

/// Builds the public resume preview, including a live diff against each failed node's checkpoint.
pub(super) fn preview(
    pool: &RepositoryPool,
    workspace_root: &Path,
    run_id: &WorkflowRunId,
) -> Result<PreviewWorkflowRunResumeResponse, BackendError> {
    let plan = plan_rollback(pool, run_id, Some(workspace_root))?;
    let failed_nodes = plan
        .failed
        .iter()
        .map(|node| ResumeFailedNodePreview {
            node_id: node.node_id.clone(),
            node_run_id: node.node_run_id.clone(),
            started_at: node.started_at,
            checkpoint: node.checkpoint.clone(),
            checkpoint_error: node.checkpoint_error.clone(),
            node_file_changes: node
                .node_file_changes
                .iter()
                .cloned()
                .map(to_contract_change)
                .collect(),
            changed_since_checkpoint: node
                .checkpoint
                .as_deref()
                .map(|oid| changes_since_checkpoint(workspace_root, oid))
                .unwrap_or_default()
                .into_iter()
                .map(to_contract_change)
                .collect(),
            resume_unit_node_id: node.resume_unit_node_id.clone(),
        })
        .collect();
    let confirmation = |mode| match prepare_rollback(Some(workspace_root), &plan, mode)
        .and_then(|prepared| prepared.confirm_files(run_id, &plan.recovery_generation))
    {
        Ok(confirmed) => (Some(confirmed.preview), None),
        Err(error) => {
            ora_logging::ora_warn!(run_id = %run_id, error = %error, "rollback preview could not confirm worktree files");
            let path = match error.public_error() {
                PublicError::InternalError(params) => params.unbacked_path.clone(),
                _ => None,
            };
            (None, path)
        }
    };
    let (node_files_confirmation, node_files_unbacked_path) = if plan.node_files_available() {
        confirmation(ResumeRollbackMode::NodeFiles)
    } else {
        (None, None)
    };
    let (checkpoint_confirmation, checkpoint_unbacked_path) = if plan.checkpoint_available {
        confirmation(ResumeRollbackMode::Checkpoint)
    } else {
        (None, None)
    };
    Ok(PreviewWorkflowRunResumeResponse {
        resumable: plan.resumable(),
        failed_nodes,
        node_files_available: node_files_confirmation.is_some(),
        node_files_unavailable_reason: plan
            .node_files_unavailable_reason
            .or_else(|| {
                (plan.node_files_available() && node_files_confirmation.is_none())
                    .then_some("files_unconfirmed")
            })
            .map(str::to_string),
        checkpoint_available: checkpoint_confirmation.is_some(),
        checkpoint_unavailable_reason: plan
            .checkpoint_unavailable_reason
            .or_else(|| {
                (plan.checkpoint_available && checkpoint_confirmation.is_none())
                    .then_some("files_unconfirmed")
            })
            .map(str::to_string),
        node_files_unbacked_path,
        checkpoint_unbacked_path,
        node_files_confirmation,
        checkpoint_confirmation,
        current_snapshot_id: String::new(),
        current_snapshot_version: String::new(),
        published_snapshot_id: None,
        published_snapshot_version: None,
        published_snapshot_switchable: false,
        published_snapshot_incompatible_reason: None,
    })
}

/// Plans then applies a rollback using the same steps exposed to admission.
#[cfg(test)]
pub(super) fn apply_rollback(
    workspace_root: &Path,
    plan: &RollbackPlan,
    mode: ResumeRollbackMode,
    run_id: &WorkflowRunId,
    now: i64,
) -> Result<Option<String>, BackendError> {
    let prepared = prepare_rollback(Some(workspace_root), plan, mode)?;
    let confirmation = if mode == ResumeRollbackMode::Keep {
        None
    } else {
        Some(prepared.confirm_files(run_id, &plan.recovery_generation)?)
    };
    apply_prepared_rollback(
        &prepared,
        run_id,
        &plan.recovery_generation,
        now,
        confirmation,
    )
}

/// Applies exactly the validated restore steps. The recovery ref is written only after admission.
fn apply_prepared_rollback(
    prepared: &PreparedRollback,
    run_id: &WorkflowRunId,
    generation: &str,
    now: i64,
    confirmation: Option<prepared::FileConfirmation>,
) -> Result<Option<String>, BackendError> {
    let Some(git) = prepared.git.as_ref() else {
        return Ok(None);
    };
    let confirmation = confirmation.ok_or_else(not_resumable)?;
    if confirmation.paths.is_empty() {
        return Ok(None);
    }
    let (candidate, pre_rollback) =
        backup::candidate(git, run_id, now, &prepared.steps, &confirmation.paths)?;
    let after_snapshot = prepared.confirm_files(run_id, generation)?;
    if after_snapshot.preview.confirmation != confirmation.preview.confirmation {
        return Err(not_resumable());
    }
    let mut published = None;
    let mut states = confirmation.paths;
    let mut restored = 0usize;
    let mut deleted = 0usize;
    for (checkpoint, paths) in &prepared.steps {
        for path in paths {
            let current =
                ora_utils::path::PhysicalDirectory::open(git.worktree.worktree_root().as_path())
                    .map_err(|error| {
                        git_failure(error.to_string())
                            .with_pre_rollback_checkpoint(published.clone())
                    })?;
            if current != confirmation.physical {
                return Err(not_resumable().with_pre_rollback_checkpoint(published));
            }
            let state = states.get(path).ok_or_else(not_resumable)?.clone();
            if prepared::capture_rollback_path(git, path)
                .map_err(|error| error.with_pre_rollback_checkpoint(published.clone()))?
                != state
            {
                return Err(not_resumable().with_pre_rollback_checkpoint(published));
            }
            if published.is_none() {
                // All paths and the first write have been revalidated. Publish the immutable
                // checkpoint and its scope atomically at the last pre-write boundary.
                git.git
                    .set_checkpoint_alias(
                        &git.worktree,
                        &latest_recovery_ref(git, run_id, generation)?,
                        &candidate,
                    )
                    .map_err(|error| {
                        git_failure(format!(
                            "failed to publish verified rollback checkpoint: {error}"
                        ))
                    })?;
                published = Some(pre_rollback.clone());
            }
            let response = git
                .git
                .restore_confirmed_paths(
                    &git.worktree,
                    checkpoint,
                    &[ConfirmedRestorePath {
                        path: path.clone(),
                        state,
                    }],
                )
                .map_err(|error| {
                    git_failure(format!(
                        "failed to restore checkpoint files for run {run_id}: {error}"
                    ))
                    .with_pre_rollback_checkpoint(published.clone())
                })?;
            restored += response.restored.len();
            deleted += response.deleted.len();
            states.insert(
                path.clone(),
                prepared::capture_rollback_path(git, path)
                    .map_err(|error| error.with_pre_rollback_checkpoint(published.clone()))?,
            );

            #[cfg(test)]
            if let Some(hook) = AFTER_ROLLBACK_PATH_FOR_TEST.with(std::cell::RefCell::take) {
                hook();
            }
        }
    }
    ora_info!(
        run_id = %run_id,
        pre_rollback_oid = %pre_rollback,
        restored,
        deleted,
        "applied workflow resume rollback"
    );
    Ok(published)
}
/// Plans and applies rollback, then optionally switches snapshot, then resumes through the engine.
///
/// A resume checks dependencies for the target snapshot's remaining dispatch obligations.
/// The precheck runs before any worktree mutation.
#[allow(clippy::too_many_arguments)]
pub(super) fn resume_from_failure(
    dependencies: super::precheck::DependencySources<'_>,
    agent_runtime: &AgentRuntimeManager,
    engine: &ConcreteWorkflowRunControl,
    transitions: &super::transitions::WorkflowRunTransitions,
    request: ResumeWorkflowRunRequest,
    now: i64,
    admissions: &super::admission::RunAdmissions,
    recovery: Option<super::admission::RecoveryReservation>,
) -> Result<ResumeWorkflowRunResponse, BackendError> {
    let mode = request.rollback.unwrap_or(ResumeRollbackMode::Keep);
    let run_id = WorkflowRunId::new(&request.run_id);
    let pool = dependencies.pool;
    // Re-plan from live rows for every mode, including Keep, so a concurrent or stale
    // resume cannot bypass availability (a running sibling, already-resumed run, etc.).
    let workspace_root = (mode != ResumeRollbackMode::Keep)
        .then(|| {
            load_workspace_id(pool, &run_id).and_then(|id| Ok(agent_runtime.workspace_cwd(&id)?))
        })
        .transpose()?;
    let plan = plan_rollback(pool, &run_id, workspace_root.as_deref())?;
    if !plan.resumable() {
        return Err(not_resumable());
    }
    let rollback = prepare_rollback(workspace_root.as_deref(), &plan, mode)?;
    let prepared = super::snapshot_switch::prepare_resume(
        pool,
        &run_id,
        request.snapshot_id.as_deref(),
        |nodes, frozen| dependencies.resolve_resume_nodes(nodes, frozen),
    )?;
    super::precheck::validate_effective_script_prerequisites(
        prepared.effective_scripts(),
        None,
        dependencies.interpreter_probe,
    )?;
    super::script::ensure_rollback_scripts_confirmed(
        pool,
        agent_runtime,
        &request,
        prepared.effective_scripts(),
        &rollback,
    )?;
    if let (Some(root), Some(recovery)) = (workspace_root.as_deref(), recovery.as_ref()) {
        recovery.verify(root)?;
    }
    let confirmation = if mode == ResumeRollbackMode::Keep {
        None
    } else {
        let confirmed = rollback.confirm_files(&run_id, &plan.recovery_generation)?;
        if Some(confirmed.preview.confirmation.as_str()) != request.rollback_confirmation.as_deref()
        {
            return Err(not_resumable());
        }
        Some(confirmed)
    };
    let pre_rollback_checkpoint = workspace_root
        .as_deref()
        .map(|_| {
            apply_prepared_rollback(
                &rollback,
                &run_id,
                &plan.recovery_generation,
                now,
                confirmation,
            )
        })
        .transpose()?
        .flatten();
    #[cfg(test)]
    if let Some(hook) = AFTER_ROLLBACK_FOR_TEST.with(std::cell::RefCell::take) {
        hook();
    }
    apply_resume_after_rollback(prepared, pool, now, &pre_rollback_checkpoint)?;
    if let Some(recovery) = recovery {
        admissions.resume_committed(run_id.clone(), recovery);
    }
    transitions.publish_run_invalidated(&run_id);
    let resumed = engine.schedule_resumed_run(&run_id);
    let ResumeWorkflowRunResponse { run, .. } = resumed
        .map_err(BackendError::from_run_use_case)
        .map_err(|error| error.with_pre_rollback_checkpoint(pre_rollback_checkpoint.clone()))?;
    Ok(ResumeWorkflowRunResponse {
        run,
        pre_rollback_checkpoint,
    })
}

/// Commits the prepared resume after rollback and preserves its recovery checkpoint on rejection.
pub(super) fn apply_resume_after_rollback(
    prepared: super::snapshot_switch::PreparedResume,
    pool: &RepositoryPool,
    now: i64,
    checkpoint: &Option<String>,
) -> Result<(), BackendError> {
    prepared
        .apply(pool, now)
        .map_err(|error| error.with_pre_rollback_checkpoint(checkpoint.clone()))
}

/// Resolves the run's worktree and returns the live rollback preview.
pub(super) fn preview_resume(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    request: PreviewWorkflowRunResumeRequest,
) -> Result<PreviewWorkflowRunResumeResponse, BackendError> {
    let run_id = WorkflowRunId::new(&request.run_id);
    let workspace_id = load_workspace_id(pool, &run_id)?;
    let workspace_root = agent_runtime.workspace_cwd(&workspace_id)?;
    let mut response = preview(pool, &workspace_root, &run_id)?;
    fill_snapshot_preview(pool, &run_id, &mut response)?;
    Ok(response)
}

pub(super) fn fill_snapshot_preview(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    response: &mut PreviewWorkflowRunResumeResponse,
) -> Result<(), BackendError> {
    let context = super::snapshot_switch::load_context(pool, run_id)?;
    response.current_snapshot_id = context.current.id.to_string();
    response.current_snapshot_version = context.current.version.clone();
    let Some(published) = context.published.as_ref() else {
        return Ok(());
    };
    response.published_snapshot_id = Some(published.id.to_string());
    response.published_snapshot_version = Some(published.version.clone());
    if published.id == context.current.id {
        response.published_snapshot_switchable = false;
        response.published_snapshot_incompatible_reason = None;
        return Ok(());
    }
    match super::snapshot_switch::check_switch(pool, &context, published) {
        Ok(_) => {
            response.published_snapshot_switchable = true;
            response.published_snapshot_incompatible_reason = None;
        }
        Err(error) => {
            if let PublicError::WorkflowSnapshotIncompatibleWithResume(params) =
                error.public_error()
            {
                response.published_snapshot_switchable = false;
                response.published_snapshot_incompatible_reason = Some(params.reason.clone());
            } else {
                return Err(error);
            }
        }
    }
    Ok(())
}

struct ParsedPayload {
    checkpoint: Option<String>,
    checkpoint_error: Option<String>,
    file_changes: Vec<FileChange>,
}

#[derive(serde::Deserialize)]
struct PayloadView {
    checkpoint: Option<String>,
    checkpoint_error: Option<String>,
    #[serde(default)]
    file_changes: Vec<FileChangeView>,
}

#[derive(serde::Deserialize)]
struct FileChangeView {
    path: String,
    #[serde(default)]
    additions: u64,
    #[serde(default)]
    deletions: u64,
}

/// Reads checkpoint provenance and recorded file changes out of a node-run payload blob.
fn parse_node_payload(payload: Option<&str>) -> ParsedPayload {
    let Some(payload) = payload else {
        return ParsedPayload {
            checkpoint: None,
            checkpoint_error: None,
            file_changes: Vec::new(),
        };
    };
    let Ok(view) = serde_json::from_str::<PayloadView>(payload) else {
        return ParsedPayload {
            checkpoint: None,
            checkpoint_error: None,
            file_changes: Vec::new(),
        };
    };
    ParsedPayload {
        checkpoint: view.checkpoint,
        checkpoint_error: view.checkpoint_error,
        file_changes: view
            .file_changes
            .into_iter()
            .map(|change| FileChange {
                path: change.path,
                additions: change.additions,
                deletions: change.deletions,
            })
            .collect(),
    }
}

fn to_contract_change(change: FileChange) -> WorkflowFileChange {
    WorkflowFileChange {
        path: change.path,
        additions: change.additions,
        deletions: change.deletions,
    }
}

/// True when a live row outside the resume unit was still in flight or finished after `earliest`.
///
/// Start/Condition/Output rows that already finished before that instant opened the wave and must
/// not block checkpoint restore; a sibling agent that kept running (D2) would lose its files.
fn sibling_was_active_after(node_run: &WorkflowNodeRun, earliest: i64) -> bool {
    let is_control = matches!(
        node_run.node_type.parse::<NodeType>(),
        Ok(NodeType::Start | NodeType::Condition | NodeType::Output)
    );
    if is_control
        && node_run
            .finished_at
            .is_some_and(|finished_at| finished_at < earliest)
    {
        return false;
    }
    node_run.finished_at.is_none()
        || node_run
            .finished_at
            .is_some_and(|finished_at| finished_at > earliest)
        || node_run
            .started_at
            .is_some_and(|started_at| started_at > earliest)
}

pub(super) fn not_resumable() -> BackendError {
    BackendError::from(ApplicationError::WorkflowRunNotResumable)
}

fn git_failure(message: String) -> BackendError {
    BackendError::new(
        ErrorClassification::Internal,
        PublicError::InternalError(Box::default()),
        message,
    )
}

fn load_workspace_id(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
) -> Result<WorkspaceId, BackendError> {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let context = repository
        .find_execution_context(run_id)
        .map_err(|error| BackendError::internal("failed to load workflow run workspace", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            })
        })?;
    Ok(context.run.workspace_id)
}

struct OpenGit {
    git: Git<CliGitRunner>,
    worktree: gitlancer::WorktreeHandle,
}

fn open_git(workspace_root: &Path) -> Result<OpenGit, BackendError> {
    discover_git(workspace_root).map_err(|error| {
        git_failure(format!(
            "failed to open git worktree at {}: {error}",
            workspace_root.display()
        ))
    })
}

fn discover_git(workspace_root: &Path) -> Result<OpenGit, GitlancerError> {
    let git = Git::new(CliGitRunner);
    let repository = git.discover_repository(RepoRoot::new(workspace_root))?;
    let worktree = git.find_worktree(FindWorktreeRequest {
        repository: &repository,
        candidate_path: workspace_root,
    })?;
    Ok(OpenGit { git, worktree })
}

fn latest_recovery_ref(
    git: &OpenGit,
    run_id: &WorkflowRunId,
    generation: &str,
) -> Result<String, BackendError> {
    let root = git
        .worktree
        .worktree_root()
        .as_path()
        .canonicalize()
        .map_err(|error| BackendError::internal("failed to identify recovery worktree", error))?;
    let worktree = ora_utils::hash::sha256_hex(root.as_os_str().as_encoded_bytes());
    let source =
        ora_utils::hash::sha256_hex(format!("{run_id}:{generation}:{worktree}").as_bytes());
    Ok(format!("rollback-recovery-latest-{source}"))
}
