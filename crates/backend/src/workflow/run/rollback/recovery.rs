//! Explicit file recovery from the latest rejected resume rollback.

use super::{
    OpenGit, git_failure, latest_recovery_ref, load_workspace_id, not_resumable, open_git,
    plan_rollback,
};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use gitlancer::git::checkpoint_confirmation::{
    ConfirmedRestorePath, RestorePathState, is_recovery_attribute_path,
};
use gitlancer::{ChangedSinceRequest, SnapshotWorktreeRequest};
use ora_contracts::{
    PreviewRollbackRecoveryRequest, PreviewRollbackRecoveryResponse,
    RestoreRollbackRecoveryRequest, RestoreRollbackRecoveryResponse, RollbackRecoveryChange,
    RollbackRecoveryOperation,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunRepository};
use ora_domain::WorkflowRunId;

#[cfg(test)]
thread_local! {
    static SNAPSHOT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(&str, bool)>>> = const { std::cell::RefCell::new(None) };
}

/// Runs a test action around the actual snapshot, including the generated ref name.
#[cfg(test)]
pub(in crate::workflow::run) fn with_snapshot_hook<T>(
    hook: impl FnMut(&str, bool) + 'static,
    action: impl FnOnce() -> T,
) -> T {
    SNAPSHOT_HOOK.with(|slot| assert!(slot.replace(Some(Box::new(hook))).is_none()));
    let result = action();
    SNAPSHOT_HOOK.with(|slot| {
        slot.take();
    });
    result
}

#[cfg(test)]
pub(super) fn notify_snapshot_hook(name: &str, after: bool) {
    SNAPSHOT_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(name, after);
        }
    });
}

struct RecoveryPlan {
    git: OpenGit,
    preview: PreviewRollbackRecoveryResponse,
    confirmed: Vec<ConfirmedRestorePath>,
    scope: Option<Vec<super::backup::VerifiedPath>>,
}

/// Called under the exclusive run gate by both preview and restore.
fn prepare(
    pool: &RepositoryPool,
    runtime: &AgentRuntimeManager,
    run_id: &WorkflowRunId,
    checkpoint: &str,
) -> Result<RecoveryPlan, BackendError> {
    let plan = plan_rollback(pool, run_id, /*workspace_root*/ None)?;
    if !plan.resumable()
        || SqliteWorkflowRunRepository::new(pool.clone())
            .has_active_worktree_users(run_id)
            .map_err(|error| BackendError::internal("failed to verify recovery activity", error))?
    {
        return Err(not_resumable());
    }
    let workspace = runtime.workspace_cwd(&load_workspace_id(pool, run_id)?)?;
    let git = open_git(&workspace)?;
    let alias = latest_recovery_ref(&git, run_id, &plan.recovery_generation)?;
    let source = git
        .git
        .checkpoint_alias_target(&git.worktree, &alias)
        .map_err(|error| {
            super::backup::recovery_capability_error(&error, None).unwrap_or_else(not_resumable)
        })?;
    if !source.starts_with(&format!("pre-rollback-{run_id}-")) {
        return Err(not_resumable());
    }
    let latest = git
        .git
        .read_checkpoint_ref(&git.worktree, &source)
        .map_err(|_| not_resumable())?;
    if latest != checkpoint {
        return Err(not_resumable());
    }
    let scope = super::backup::read_scope(&git, run_id, &source, &latest)?;
    let mut paths = if let Some(scope) = &scope {
        scope.iter().map(|entry| entry.path.clone()).collect()
    } else {
        git.git
            .restore_all_paths(ChangedSinceRequest {
                worktree: &git.worktree,
                commit_oid: &latest,
            })
            .map_err(|error| git_failure(format!("failed to compute recovery paths: {error}")))?
    };
    paths.sort();
    paths.dedup();
    let mut changes = Vec::with_capacity(paths.len());
    let mut confirmed = Vec::with_capacity(paths.len());
    let mut fingerprints = Vec::with_capacity(paths.len());
    for path in paths {
        let state = super::prepared::capture_rollback_path(&git, &path)?;
        if let Some(scope) = &scope {
            let entry = scope
                .binary_search_by(|entry| entry.path.cmp(&path))
                .ok()
                .and_then(|index| scope.get(index))
                .ok_or_else(not_resumable)?;
            if entry.matches(&state) {
                continue;
            }
            // A later Git configuration change must not make an originally verified source
            // silently restore different raw bytes.
            let expected = match &entry.sha256 {
                Some(sha256) => RestorePathState::File {
                    sha256: sha256.clone(),
                    readonly: false,
                },
                None => RestorePathState::Missing,
            };
            super::backup::verify_path(&git, &latest, &[], &path, &expected)?;
        }
        let restore = git
            .git
            .checkpoint_regular_file(&git.worktree, &latest, &path)
            .map_err(|error| git_failure(error.to_string()))?;
        let operation = if restore {
            RollbackRecoveryOperation::Restore
        } else {
            RollbackRecoveryOperation::Delete
        };
        let fingerprint = match &state {
            RestorePathState::Missing => (None, None),
            RestorePathState::File { sha256, readonly } => (Some(sha256.clone()), Some(*readonly)),
        };
        fingerprints.push((path.clone(), operation, fingerprint));
        changes.push(RollbackRecoveryChange {
            path: path.clone(),
            operation,
        });
        confirmed.push(ConfirmedRestorePath { path, state });
    }
    let identity = ora_utils::path::PhysicalDirectory::open(git.worktree.worktree_root().as_path())
        .map_err(|error| git_failure(error.to_string()))?
        .confirmation_identity();
    let data = serde_json::to_vec(&(run_id, latest, identity, fingerprints))
        .map_err(|error| BackendError::internal("failed to encode recovery confirmation", error))?;
    Ok(RecoveryPlan {
        git,
        preview: PreviewRollbackRecoveryResponse {
            changes,
            confirmation: ora_utils::hash::sha256_hex(&data),
        },
        confirmed,
        scope,
    })
}

pub(in crate::workflow::run) fn preview(
    pool: &RepositoryPool,
    runtime: &AgentRuntimeManager,
    request: PreviewRollbackRecoveryRequest,
) -> Result<PreviewRollbackRecoveryResponse, BackendError> {
    Ok(prepare(
        pool,
        runtime,
        &WorkflowRunId::new(request.run_id),
        &request.checkpoint,
    )?
    .preview)
}

pub(in crate::workflow::run) fn restore(
    pool: &RepositoryPool,
    runtime: &AgentRuntimeManager,
    request: RestoreRollbackRecoveryRequest,
    reservation: &super::super::admission::RecoveryReservation,
) -> Result<RestoreRollbackRecoveryResponse, BackendError> {
    let run_id = WorkflowRunId::new(request.run_id);
    let plan = prepare(pool, runtime, &run_id, &request.checkpoint)?;
    reservation.verify(plan.git.worktree.worktree_root().as_path())?;
    if plan.preview.confirmation != request.confirmation {
        return Err(not_resumable());
    }
    let mut changed_attributes = Vec::new();
    for item in &plan.confirmed {
        if is_recovery_attribute_path(&item.path)
            .map_err(|error| git_failure(error.to_string()).with_unbacked_path(item.path.clone()))?
        {
            // A differently spelled attribute key in a checkpoint cannot stand in for the
            // path Git actually opens on Windows, even if that file does not exist yet.
            if item.path.rsplit('/').next() != Some(".gitattributes") {
                return Err(git_failure(format!(
                    "attribute path {} has a checkout alias",
                    item.path
                ))
                .with_unbacked_path(item.path.clone()));
            }
            changed_attributes.push(item.path.as_str());
        }
    }
    if let Some(attribute) = changed_attributes.first() {
        super::backup::require_attribute_source(&plan.git, &request.checkpoint, attribute)?;
    }
    let attempt = uuid::Uuid::new_v4();
    let name = format!("pre-restore-{run_id}-{attempt}");
    #[cfg(test)]
    notify_snapshot_hook(&name, false);
    let checkpoint = plan
        .git
        .git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &plan.git.worktree,
            name: &name,
            message: &format!("ora pre-restore checkpoint: run {run_id}, attempt {attempt}"),
        })
        .map_err(|error| git_failure(format!("failed to save pre-restore checkpoint: {error}")))?
        .commit_oid;
    // The same byte and attribute proof protects both kinds of destructive recovery.
    for item in &plan.confirmed {
        let changes_context = super::backup::verify_path(
            &plan.git,
            &checkpoint,
            &[(request.checkpoint.as_str(), &changed_attributes)],
            &item.path,
            &item.state,
        )?;
        if let Some(scope) = &plan.scope {
            let entry = scope
                .binary_search_by(|entry| entry.path.cmp(&item.path))
                .ok()
                .and_then(|index| scope.get(index))
                .ok_or_else(not_resumable)?;
            // A missing current file needs no backup bytes, but a file we will create still
            // needs proof under the attributes that will govern it after recovery.
            let restores_missing_file =
                matches!(&item.state, RestorePathState::Missing) && entry.sha256.is_some();
            let changes_context = if restores_missing_file {
                plan.git
                    .git
                    .verify_recovery_attributes(
                        &plan.git.worktree,
                        &request.checkpoint,
                        &checkpoint,
                        &item.path,
                        &changed_attributes,
                    )
                    .map_err(|error| {
                        super::backup::unbacked(
                            &item.path,
                            ora_contracts::RollbackBackupFailureReason::AttributeContext,
                            error,
                        )
                    })?
            } else {
                changes_context
            };
            let mut sources = vec![None];
            if changes_context {
                sources.extend([Some(request.checkpoint.as_str()), Some(checkpoint.as_str())]);
            }
            // The current pre-restore backup and the original recovery source both have to be
            // recoverable under the checked contexts. External Git settings may have changed.
            super::backup::verify_checkout_bytes(
                &plan.git,
                &request.checkpoint,
                &item.path,
                entry.sha256.as_deref(),
                &sources,
            )?;
        }
    }
    #[cfg(test)]
    notify_snapshot_hook(&name, true);
    reservation.verify(plan.git.worktree.worktree_root().as_path())?;
    plan.git
        .git
        .restore_confirmed_paths(&plan.git.worktree, &request.checkpoint, &plan.confirmed)
        .map_err(|error| {
            git_failure(error.to_string()).with_pre_restore_checkpoint(checkpoint.clone())
        })?;
    Ok(RestoreRollbackRecoveryResponse {
        pre_restore_checkpoint: checkpoint,
    })
}
