//! Presents effective script configurations and exact worktree or planned restore bytes.

use super::super::super::rollback::PreparedRollback;
use super::resume::{
    capture_planned_source, origin_blocked, preview_sources, resume_plan_fingerprint,
};
use super::{
    ScriptFingerprintError, check_script_environments, compute_config_fingerprint, input_entries,
    load_run_context, resolve_request_script_entries,
};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use ora_application::{ApplicationError, ScriptConfig, ScriptSource, WorkflowGraphNode};
use ora_contracts::{
    PreviewWorkflowRunScriptConfirmationRequest, PreviewWorkflowRunScriptConfirmationResponse,
    ResumeRollbackMode, WorkflowRunScriptConfirmationIntent, WorkflowScriptConfirmationItem,
};
use ora_db::{RepositoryPool, SqliteWorkflowScriptConfirmationRepository};
use ora_domain::WorkflowId;
use std::path::Path;

/// Builds the UI preview of script nodes in a run, debug candidate, or target resume snapshot so
/// the user can review exact script content and execution configuration before confirming.
pub(crate) fn preview_script_confirmation(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    request: PreviewWorkflowRunScriptConfirmationRequest,
) -> Result<PreviewWorkflowRunScriptConfirmationResponse, BackendError> {
    let context = load_run_context(pool, &request.run_id)?;
    if request.rollback.is_some()
        && (request.preview_id.is_some()
            || matches!(
                request.intent,
                Some(
                    WorkflowRunScriptConfirmationIntent::Start
                        | WorkflowRunScriptConfirmationIntent::Restart
                )
            ))
    {
        return Err(origin_blocked(&context));
    }
    let entries = resolve_request_script_entries(
        pool,
        &context,
        request.snapshot_id.as_deref(),
        request.preview_id.as_deref(),
        request.intent,
    )?;
    if context.workflow_origin.is_local() || entries.is_empty() {
        return Ok(PreviewWorkflowRunScriptConfirmationResponse {
            run_id: request.run_id,
            workflow_id: context.run.workflow_id.to_string(),
            workflow_origin: context.workflow_origin.as_str().to_string(),
            requires_confirmation: false,
            scripts: Vec::new(),
            resume_plan_fingerprint: None,
        });
    }
    let nodes: Vec<&WorkflowGraphNode> = entries.iter().map(|entry| &entry.node).collect();
    check_script_environments(context.workflow_origin, &nodes)?;
    let workspace_root = agent_runtime.workspace_cwd(&context.workspace.id).ok();
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    let sources = preview_sources(
        pool,
        &request.run_id,
        workspace_root.as_deref(),
        request.rollback,
        &context,
    )?;
    let mut fingerprints = Vec::with_capacity(entries.len());
    let mut complete = true;
    let mut items: Vec<WorkflowScriptConfirmationItem> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let Some(config) = entry.node.script_config.as_ref() else {
            continue;
        };
        let item = build_preview_item(
            &repo,
            &context.run.workflow_id,
            &entry.node,
            config,
            workspace_root.as_deref(),
            entry.applicable_scope.clone(),
            sources.as_ref(),
        )?;
        if let Some(fp) = &item.fingerprint {
            fingerprints.push((
                entry.node.id.clone(),
                fp.clone(),
                entry.applicable_scope.clone(),
            ));
        } else {
            complete = false;
        }
        // Deduplicate by `(node_id, fingerprint)` while merging applicable scope ranges (D2).
        if let Some(fp) = &item.fingerprint
            && let Some(existing) = items
                .iter_mut()
                .find(|prev| prev.node_id == item.node_id && prev.fingerprint.as_ref() == Some(fp))
        {
            if let Some(scope) = item.applicable_scope {
                match &mut existing.applicable_scope {
                    Some(prev_scope) if !prev_scope.split(", ").any(|part| part == scope) => {
                        prev_scope.push_str(", ");
                        prev_scope.push_str(&scope);
                    }
                    None => existing.applicable_scope = Some(scope),
                    _ => {}
                }
            }
            continue;
        }
        items.push(item);
    }
    let requires_confirmation = items.iter().any(|item| !item.confirmed)
        || request
            .rollback
            .is_some_and(|mode| mode != ResumeRollbackMode::Keep)
        || (request.rollback.is_some() && request.snapshot_id.is_some());
    let resume_plan_fingerprint = if let Some(sources) = &sources
        && complete
    {
        Some(resume_plan_fingerprint(
            pool,
            &context,
            request.snapshot_id.as_deref(),
            sources,
            &fingerprints,
        )?)
    } else {
        None
    };
    Ok(PreviewWorkflowRunScriptConfirmationResponse {
        run_id: request.run_id,
        workflow_id: context.run.workflow_id.to_string(),
        workflow_origin: context.workflow_origin.as_str().to_string(),
        requires_confirmation,
        scripts: items,
        resume_plan_fingerprint,
    })
}

/// Builds one UI preview item for a script node, including bounded file content preview.
fn build_preview_item(
    repo: &SqliteWorkflowScriptConfirmationRepository,
    workflow_id: &WorkflowId,
    node: &WorkflowGraphNode,
    config: &ScriptConfig,
    workspace_root: Option<&Path>,
    applicable_scope: Option<String>,
    sources: Option<&PreparedRollback>,
) -> Result<WorkflowScriptConfirmationItem, BackendError> {
    let snapshot = capture_planned_source(config, workspace_root, sources);
    let fingerprint = snapshot
        .as_ref()
        .ok()
        .and_then(|snapshot| compute_config_fingerprint(&node.id, config, snapshot.as_ref()).ok());
    let (
        source_kind,
        inline_code,
        file_path,
        file_content,
        file_content_truncated,
        file_status,
        args,
    ) = match &config.source {
        ScriptSource::Inline { code } => (
            "inline".to_string(),
            Some(code.clone()),
            None,
            None,
            false,
            "inline".to_string(),
            Vec::new(),
        ),
        ScriptSource::WorkspaceFile { path, args } => {
            let (content, truncated, status) = match &snapshot {
                Ok(Some(file)) => (Some(file.content.clone()), false, "present"),
                Err(ScriptFingerprintError::FileInvalidPath(_)) => (None, false, "invalid_path"),
                Err(ScriptFingerprintError::FileTooLarge) => (None, true, "too_large"),
                Err(ScriptFingerprintError::FileNotUtf8) => (None, false, "invalid_encoding"),
                Err(ScriptFingerprintError::FileRestoreUnreviewable) => {
                    (None, false, "restore_unreviewable")
                }
                _ => (None, false, "missing"),
            };
            (
                "workspace_file".to_string(),
                None,
                Some(path.clone()),
                content,
                truncated,
                status.to_string(),
                args.clone(),
            )
        }
    };
    let confirmed = match fingerprint.as_deref() {
        Some(fp) => repo
            .is_confirmed(workflow_id, &node.id, fp)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?,
        None => false,
    };
    let node_title = if node.title.trim().is_empty() {
        node.id.clone()
    } else {
        node.title.trim().to_string()
    };
    Ok(WorkflowScriptConfirmationItem {
        node_id: node.id.clone(),
        node_title,
        runtime: config.runtime.as_str().to_string(),
        source_kind,
        inline_code,
        file_path,
        file_content,
        file_content_truncated,
        file_status,
        args,
        inputs: input_entries(config),
        retry: ora_contracts::WorkflowScriptRetry {
            enabled: config.retry.enabled,
            max_retries: config.retry.max_retries,
            initial_delay_seconds: config.retry.initial_delay_seconds,
        },
        execution_profile: config.execution_profile.clone(),
        working_dir: config.working_dir.clone(),
        timeout_ms: u32::try_from(config.timeout_ms).unwrap_or(u32::MAX),
        fingerprint,
        confirmed,
        applicable_scope,
    })
}
