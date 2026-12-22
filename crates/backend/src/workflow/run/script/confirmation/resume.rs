//! Resolves and validates the script confirmation material for a failed-run resume.

use super::super::super::rollback::{self, PreparedRollback};
use super::super::adapter::{resolve_workspace_file, strip_windows_verbatim};
use super::{
    MAX_PREVIEW_FILE_BYTES, ScriptFingerprintError, WorkspaceScriptSnapshot, capture_source,
    check_script_environments, compute_config_fingerprint, load_run_context, load_target_graph,
};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use ora_application::{
    ApplicationError, ExecutionContext, ScriptConfig, ScriptSource, WorkflowGraphNode,
    script_origin_blocked_message,
};
use ora_contracts::{ResumeRollbackMode, ResumeWorkflowRunRequest};
use ora_db::workflow_debug::EffectiveScriptEntry;
use ora_db::{RepositoryPool, SqliteWorkflowScriptConfirmationRepository};
use ora_domain::WorkflowRunId;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Resolve an unchanged workspace alias even when its final target was deleted by the failed
/// attempt. Only a regular target restored inside the workspace may supply review bytes.
fn planned_alias_target(root: &Path, path: &str) -> Option<PathBuf> {
    if let Ok(file) = resolve_workspace_file(root, path) {
        return Some(file);
    }
    let alias = root.join(path);
    let target = std::fs::read_link(&alias).ok()?;
    let absolute = alias.parent()?.join(target);
    // Canonicalize the parent, which must still exist. This follows any directory symlinks and
    // lets the caller enforce workspace containment before consulting the restore plan.
    let parent = std::fs::canonicalize(absolute.parent()?).ok()?;
    let file = parent.join(absolute.file_name()?);
    if !matches!(std::fs::symlink_metadata(&file), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return None;
    }
    Some(strip_windows_verbatim(file))
}
/// Captures either the planned restored bytes or the unchanged workspace entry.
pub(super) fn capture_planned_source(
    config: &ScriptConfig,
    workspace_root: Option<&Path>,
    sources: Option<&PreparedRollback>,
) -> Result<Option<WorkspaceScriptSnapshot>, ScriptFingerprintError> {
    if let (ScriptSource::WorkspaceFile { path, .. }, Some(sources)) = (&config.source, sources) {
        if sources.affects_ancestor(path) {
            return Err(ScriptFingerprintError::FileRestoreUnreviewable);
        }
        let read_restored = |path: &str| {
            sources
                .read(path, MAX_PREVIEW_FILE_BYTES)
                .map_err(|error| match error {
                    gitlancer::GitlancerError::Exec(gitlancer::GitExecError::OutputTooLarge {
                        ..
                    }) => ScriptFingerprintError::FileTooLarge,
                    gitlancer::GitlancerError::Exec(
                        gitlancer::GitExecError::OutputReadFailed { source, .. },
                    ) if source.kind() == std::io::ErrorKind::InvalidData => {
                        ScriptFingerprintError::FileNotUtf8
                    }
                    gitlancer::GitlancerError::Io(source)
                        if source.kind() == std::io::ErrorKind::InvalidData =>
                    {
                        ScriptFingerprintError::FileRestoreUnreviewable
                    }
                    _ => ScriptFingerprintError::FileReadFailed,
                })
        };
        let mut restored = read_restored(path)?;
        if restored.is_none() {
            // An unchanged entry symlink can point at a file that the rollback restores.
            if let Some(root) = workspace_root
                && let Some(file) = planned_alias_target(root, path)
                && let Ok(root) = std::fs::canonicalize(root).map(strip_windows_verbatim)
                && let Ok(relative) = file.strip_prefix(root)
                && let Some(relative) = relative.to_str()
            {
                if sources.affects_ancestor(relative) {
                    return Err(ScriptFingerprintError::FileRestoreUnreviewable);
                }
                restored = read_restored(relative)?;
            }
        }
        if let Some(restored) = restored {
            let Some(content) = restored else {
                return Err(ScriptFingerprintError::FileMissing(path.clone()));
            };
            let root = workspace_root.ok_or(ScriptFingerprintError::MissingWorkspaceRoot)?;
            // Existing ancestor symlinks must not let an entry escape the workspace.
            let root = std::fs::canonicalize(root)
                .map_err(|_| ScriptFingerprintError::MissingWorkspaceRoot)?;
            let original_path = root.join(path);
            if Path::new(path).is_absolute()
                || Path::new(path).components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::Prefix(_)
                    )
                })
            {
                return Err(ScriptFingerprintError::FileInvalidPath(path.clone()));
            }
            for ancestor in original_path
                .ancestors()
                .skip(1)
                .take_while(|ancestor| *ancestor != root.as_path())
            {
                if let Ok(canonical) = std::fs::canonicalize(ancestor)
                    && !canonical.starts_with(&root)
                {
                    return Err(ScriptFingerprintError::FileInvalidPath(path.clone()));
                }
            }
            return Ok(Some(WorkspaceScriptSnapshot {
                original_path,
                content,
            }));
        }
    }
    capture_source(config, workspace_root)
}

/// Ensures the effective entries from the atomic recovery plan have confirmed restored bytes.
pub(in crate::workflow::run) fn ensure_rollback_scripts_confirmed(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    request: &ResumeWorkflowRunRequest,
    entries: &[EffectiveScriptEntry],
    sources: &PreparedRollback,
) -> Result<(), BackendError> {
    let context = load_run_context(pool, &request.run_id)?;
    let confirmation = request.script_confirmation_fingerprint.as_deref();
    if context.workflow_origin.is_local() {
        return Ok(());
    }
    if entries.is_empty() {
        if confirmation.is_some() {
            return Err(origin_blocked(&context));
        }
        return Ok(());
    }
    let root = agent_runtime.workspace_cwd(&context.workspace.id)?;
    let nodes: Vec<&WorkflowGraphNode> = entries.iter().map(|entry| &entry.node).collect();
    check_script_environments(context.workflow_origin, &nodes)?;
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    let mut fingerprints = Vec::with_capacity(entries.len());
    for entry in entries {
        let node = &entry.node;
        let Some(config) = node.script_config.as_ref() else {
            return Err(origin_blocked(&context));
        };
        let snapshot = capture_planned_source(config, Some(&root), Some(sources))
            .map_err(|_| origin_blocked(&context))?;
        let fp = compute_config_fingerprint(&node.id, config, snapshot.as_ref())
            .map_err(|_| origin_blocked(&context))?;
        if !repo
            .is_confirmed(&context.run.workflow_id, &node.id, &fp)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
        {
            return Err(origin_blocked(&context));
        }
        fingerprints.push((node.id.clone(), fp, entry.applicable_scope.clone()));
    }
    let mode = request.rollback.unwrap_or(ResumeRollbackMode::Keep);
    let snapshot_id = request.snapshot_id.as_deref();
    let expected = resume_plan_fingerprint(pool, &context, snapshot_id, sources, &fingerprints)?;
    if (mode != ResumeRollbackMode::Keep || snapshot_id.is_some() || confirmation.is_some())
        && confirmation != Some(expected.as_str())
    {
        return Err(origin_blocked(&context));
    }
    Ok(())
}

/// Binds the review to the target, restore operations, exact effective script fingerprints and scope.
pub(super) fn resume_plan_fingerprint(
    pool: &RepositoryPool,
    context: &ExecutionContext,
    snapshot_id: Option<&str>,
    sources: &PreparedRollback,
    fingerprints: &[(String, String, Option<String>)],
) -> Result<String, BackendError> {
    let loaded = load_target_graph(pool, context.run.id.as_ref(), snapshot_id)?;
    let mut fingerprints = fingerprints.to_vec();
    fingerprints.sort();
    let value = json!({"run": context.run.id.as_ref(), "target": loaded.target_fingerprint, "rollback": sources.plan_fingerprint(), "scripts": fingerprints});
    Ok(ora_utils::hash::sha256_hex(value.to_string().as_bytes()))
}

/// Returns the standard confirmation refusal when review material cannot authorize the action.
pub(super) fn origin_blocked(context: &ExecutionContext) -> BackendError {
    ApplicationError::WorkflowScriptOriginBlocked {
        message: script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin),
    }
    .into()
}

/// Resolves an optional failure-resume rollback before reviewing any file bytes.
pub(super) fn preview_sources(
    pool: &RepositoryPool,
    run_id: &str,
    root: Option<&Path>,
    mode: Option<ResumeRollbackMode>,
    context: &ExecutionContext,
) -> Result<Option<PreparedRollback>, BackendError> {
    mode.map(|mode| {
        let plan = rollback::plan_rollback(pool, &WorkflowRunId::new(run_id), root)?;
        if root.is_none() && mode != ResumeRollbackMode::Keep {
            return Err(origin_blocked(context));
        }
        rollback::prepare_rollback(root, &plan, mode)
    })
    .transpose()
}
