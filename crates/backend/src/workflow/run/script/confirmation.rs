//! Cryptographic confirmation binding and persistent execution gate for script nodes in
//! non-local workflows (ADR `20261208-script-execution-node.md` D4 / Invariant 3).
//!
//! Every script node in a non-local (or unknown-provenance) workflow must be explicitly reviewed
//! and confirmed before execution. Each confirmation row binds `(workflow_id, node_id, fingerprint)`
//! where `fingerprint` is a SHA-256 digest over the exact script content (`inline` text or
//! `workspaceFile` path + full file bytes) and all execution-affecting configuration (`runtime`,
//! `args`, `workingDir`, `env`, `timeoutMs`, `retry`, `executionProfile`).

mod resume;

use super::adapter::{AdapterError, resolve_workspace_file};
use super::super::rollback::PreparedRollback;
pub(in crate::workflow::run) use resume::ensure_rollback_scripts_confirmed;
use resume::{capture_planned_source, origin_blocked, preview_sources, resume_plan_fingerprint};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use ora_application::{
    ApplicationError, ExecutionContext, NodeFailure, NodeFailureKind, NodeType, ScriptConfig,
    ScriptExecutionGate, ScriptSource, WorkflowGraph, WorkflowGraphNode, WorkflowRepository,
    WorkflowRunEngineRepository, script_origin_blocked_message, validate_script_environment,
};
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, ConfirmWorkflowRunScriptsResponse,
    PreviewWorkflowRunScriptConfirmationRequest, PreviewWorkflowRunScriptConfirmationResponse,
    ResumeRollbackMode, WorkflowRunScriptConfirmationIntent, WorkflowScriptConfirmationItem,
};
use ora_db::workflow_debug::{EffectiveScriptEntry, WorkflowDebugStore};
use ora_db::{
    RepositoryPool, SqliteWorkflowRepository, SqliteWorkflowRunEngineRepository,
    SqliteWorkflowScriptConfirmationRepository,
};
use ora_domain::{
    WorkflowId, WorkflowOrigin, WorkflowRunId, WorkflowRunStatus, WorkflowSnapshotId,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum bytes read into memory for UI preview of a `workspaceFile` target (64 KiB).
/// The limit also bounds the bytes captured for one dispatch.
const MAX_PREVIEW_FILE_BYTES: usize = 64 * 1024;

/// Why a script node's live fingerprint could not be computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScriptFingerprintError {
    MissingConfig,
    MissingWorkspaceRoot,
    FileMissing(String),
    FileInvalidPath(String),
    FileReadFailed,
    FileTooLarge,
    FileNotUtf8,
    FileRestoreUnreviewable,
}

/// Persistent [`ScriptExecutionGate`] consulted by `WorkflowRunEngine` on every script dispatch.
///
/// Permits `WorkflowOrigin::Local` unconditionally and requires an exact matching confirmation row
/// in `workflow_script_confirmations` for every non-local (including `unknown`) workflow.
#[derive(Clone, Debug)]
pub(crate) struct ConfirmedScriptExecutionGate {
    pool: RepositoryPool,
}

impl ConfirmedScriptExecutionGate {
    /// Creates a gate backed by the shared SQLite repository pool.
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }
}

impl ScriptExecutionGate for ConfirmedScriptExecutionGate {
    fn check_dispatch(
        &self,
        context: &ExecutionContext,
        node: &WorkflowGraphNode,
    ) -> Result<(), Box<NodeFailure>> {
        if context.workflow_origin.is_local() {
            return Ok(());
        }
        let config = node.script_config.as_ref().ok_or_else(|| {
            Box::new(NodeFailure::new(
                NodeFailureKind::ScriptOriginBlocked,
                script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin),
            ))
        })?;
        validate_script_environment(context.workflow_origin, &node.id, &node.title, &config.env)
            .map_err(NodeFailure::from)?;

        // The executor checks workspace files against the very bytes it gives the interpreter.
        // This gate also runs on every scheduling pass, including passes after a node has finished.
        if matches!(config.source, ScriptSource::WorkspaceFile { .. }) {
            return Ok(());
        }
        verify_fingerprint(&self.pool, context, node, config, None).map_err(|message| {
            Box::new(NodeFailure::new(
                NodeFailureKind::ScriptOriginBlocked,
                message,
            ))
        })
    }

    fn check_run_wave(
        &self,
        context: &ExecutionContext,
        graph: &WorkflowGraph,
    ) -> Result<Option<()>, Box<NodeFailure>> {
        if context.workflow_origin.is_local() || collect_script_nodes(graph).is_empty() {
            return Ok(Some(()));
        }
        let store = WorkflowDebugStore::new(self.pool.clone());
        // Recovery may retain settled positions even with no debug revisions, so every
        // wave must inspect the still-dispatchable scope of the current snapshot.
        let entries = store
            .effective_scripts_for_run_wave(context.run.id.as_ref())
            .map_err(|error| {
                Box::new(NodeFailure::new(
                    NodeFailureKind::ScriptOriginBlocked,
                    format!(
                        "{} (failed to resolve effective script configurations: {error})",
                        script_origin_blocked_message(
                            &context.run.workflow_id,
                            context.workflow_origin,
                        )
                    ),
                ))
            })?;
        for entry in &entries {
            self.check_dispatch(context, &entry.node)?;
        }
        Ok(Some(()))
    }
}

/// Holds a bounded, reviewable copy of the script and the original path for diagnostics.
pub(in crate::workflow::run) struct WorkspaceScriptSnapshot {
    pub(super) original_path: PathBuf,
    pub(super) content: String,
}

/// Checks the exact proposed execution and returns the bytes to use for this attempt.
pub(in crate::workflow::run) fn prepare_confirmed_script(
    pool: &RepositoryPool,
    context: &ExecutionContext,
    node: &WorkflowGraphNode,
    config: &ScriptConfig,
    workspace_root: &Path,
) -> Result<Option<WorkspaceScriptSnapshot>, Box<NodeFailure>> {
    if context.workflow_origin.is_local() {
        return Ok(None);
    }
    validate_script_environment(context.workflow_origin, &node.id, &node.title, &config.env)
        .map_err(NodeFailure::from)?;
    let snapshot = capture_source(config, Some(workspace_root)).map_err(|error| {
        NodeFailure::new(
            NodeFailureKind::ScriptOriginBlocked,
            format!(
                "{} ({error:?})",
                script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin),
            ),
        )
    })?;
    verify_fingerprint(pool, context, node, config, snapshot.as_ref())
        .map_err(|message| NodeFailure::new(NodeFailureKind::ScriptOriginBlocked, message))?;
    Ok(snapshot)
}

/// Verifies a snapshot against the row for this workflow and this exact node.
fn verify_fingerprint(
    pool: &RepositoryPool,
    context: &ExecutionContext,
    node: &WorkflowGraphNode,
    config: &ScriptConfig,
    snapshot: Option<&WorkspaceScriptSnapshot>,
) -> Result<(), String> {
    let blocked =
        || script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin);
    let fingerprint =
        compute_config_fingerprint(&node.id, config, snapshot).map_err(|_| blocked())?;
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    match repo.is_confirmed(&context.run.workflow_id, &node.id, &fingerprint) {
        Ok(true) => Ok(()),
        Ok(false) => Err(blocked()),
        Err(error) => Err(format!(
            "{} (failed to verify script confirmation: {error})",
            blocked()
        )),
    }
}

/// Uses a single bounded read for both the contents presented to the user and their fingerprint.
fn capture_source(
    config: &ScriptConfig,
    workspace_root: Option<&Path>,
) -> Result<Option<WorkspaceScriptSnapshot>, ScriptFingerprintError> {
    let ScriptSource::WorkspaceFile { path, .. } = &config.source else {
        return Ok(None);
    };
    let root = workspace_root.ok_or(ScriptFingerprintError::MissingWorkspaceRoot)?;
    let original_path = resolve_workspace_file(root, path).map_err(|error| match error {
        AdapterError::FileNotFound { path } => ScriptFingerprintError::FileMissing(path),
        AdapterError::FileEscapesWorkspace { path } => {
            ScriptFingerprintError::FileInvalidPath(path)
        }
        AdapterError::InterpreterNotFound { .. } | AdapterError::TempIo(_) => {
            ScriptFingerprintError::FileReadFailed
        }
    })?;
    let file =
        std::fs::File::open(&original_path).map_err(|_| ScriptFingerprintError::FileReadFailed)?;
    let mut bytes = Vec::new();
    file.take((MAX_PREVIEW_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ScriptFingerprintError::FileReadFailed)?;
    if bytes.len() > MAX_PREVIEW_FILE_BYTES {
        return Err(ScriptFingerprintError::FileTooLarge);
    }
    let content = String::from_utf8(bytes).map_err(|_| ScriptFingerprintError::FileNotUtf8)?;
    Ok(Some(WorkspaceScriptSnapshot {
        original_path,
        content,
    }))
}

/// Collects every `NodeType::Script` node in `graph` (including nested Loop subgraphs) in
/// deterministic `node.id` order.
pub(crate) fn collect_script_nodes(graph: &WorkflowGraph) -> Vec<&WorkflowGraphNode> {
    let mut nodes = Vec::new();
    collect_script_nodes_inner(graph, &mut nodes);
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    nodes
}

fn collect_script_nodes_inner<'a>(graph: &'a WorkflowGraph, out: &mut Vec<&'a WorkflowGraphNode>) {
    for node in graph.nodes() {
        if node.node_type == NodeType::Script {
            out.push(node);
        }
        if let Some((_, body)) = graph.loop_body(&node.id) {
            collect_script_nodes_inner(body, out);
        }
    }
}

/// Computes the canonical SHA-256 fingerprint binding `node`'s exact script content and execution
/// configuration.
pub(crate) fn compute_node_fingerprint(
    node: &WorkflowGraphNode,
    workspace_root: Option<&Path>,
) -> Result<String, ScriptFingerprintError> {
    let config = node
        .script_config
        .as_ref()
        .ok_or(ScriptFingerprintError::MissingConfig)?;
    let snapshot = capture_source(config, workspace_root)?;
    compute_config_fingerprint(&node.id, config, snapshot.as_ref())
}

/// Computes the canonical SHA-256 fingerprint for one script node id and configuration.
fn compute_config_fingerprint(
    node_id: &str,
    config: &ScriptConfig,
    snapshot: Option<&WorkspaceScriptSnapshot>,
) -> Result<String, ScriptFingerprintError> {
    let source_json = match &config.source {
        ScriptSource::Inline { code } => json!({
            "kind": "inline",
            "code": code,
        }),
        ScriptSource::WorkspaceFile { path, args } => {
            let snapshot = snapshot.ok_or(ScriptFingerprintError::FileReadFailed)?;
            let file_sha256 = ora_utils::hash::sha256_hex(snapshot.content.as_bytes());
            json!({
                "kind": "workspaceFile",
                "path": path,
                "args": args,
                "fileSha256": file_sha256,
            })
        }
    };
    let canonical_profile = config
        .execution_profile
        .as_ref()
        .map(canonicalize_json_value);
    let payload = json!({
        "version": "v2",
        "nodeId": node_id,
        "runtime": config.runtime.as_str(),
        "source": source_json,
        "inputs": input_entries(config),
        "workingDir": config.working_dir,
        "env": config.env,
        "timeoutMs": config.timeout_ms,
        "retry": {
            "enabled": config.retry.enabled,
            "maxRetries": config.retry.max_retries,
            "initialDelaySeconds": config.retry.initial_delay_seconds,
        },
        "executionProfile": canonical_profile,
    });
    let bytes = serde_json::to_vec(&payload).map_err(|_| ScriptFingerprintError::FileReadFailed)?;
    Ok(ora_utils::hash::sha256_hex(&bytes))
}

/// Ensures every script node in `graph` is confirmed for `(workflow_id, workflow_origin)` before
/// scheduling begins (`start`, `restart`, `resume_from_failure`, or `debug_commit`).
///
/// Local workflows and workflows containing no script nodes pass unconditionally.
pub(crate) fn ensure_scripts_confirmed(
    pool: &RepositoryPool,
    workflow_id: &WorkflowId,
    workflow_origin: WorkflowOrigin,
    graph: &WorkflowGraph,
    workspace_root: Option<&Path>,
) -> Result<(), BackendError> {
    if workflow_origin.is_local() {
        return Ok(());
    }
    let script_nodes = collect_script_nodes(graph);
    if script_nodes.is_empty() {
        return Ok(());
    }
    check_script_environments(workflow_origin, &script_nodes)?;
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    for node in script_nodes {
        let Ok(fingerprint) = compute_node_fingerprint(node, workspace_root) else {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: script_origin_blocked_message(workflow_id, workflow_origin),
            }
            .into());
        };
        let confirmed = repo
            .is_confirmed(workflow_id, &node.id, &fingerprint)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
        if !confirmed {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: script_origin_blocked_message(workflow_id, workflow_origin),
            }
            .into());
        }
    }
    Ok(())
}

/// Verifies every effective script entry is permitted by origin policy and explicitly confirmed.
pub(crate) fn ensure_effective_scripts_confirmed(
    pool: &RepositoryPool,
    workflow_id: &WorkflowId,
    workflow_origin: WorkflowOrigin,
    entries: &[EffectiveScriptEntry],
    workspace_root: Option<&Path>,
) -> Result<(), BackendError> {
    if workflow_origin.is_local() || entries.is_empty() {
        return Ok(());
    }
    let nodes: Vec<&WorkflowGraphNode> = entries.iter().map(|entry| &entry.node).collect();
    check_script_environments(workflow_origin, &nodes)?;
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    for entry in entries {
        let Ok(fingerprint) = compute_node_fingerprint(&entry.node, workspace_root) else {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: script_origin_blocked_message(workflow_id, workflow_origin),
            }
            .into());
        };
        let confirmed = repo
            .is_confirmed(workflow_id, &entry.node.id, &fingerprint)
            .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
        if !confirmed {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: script_origin_blocked_message(workflow_id, workflow_origin),
            }
            .into());
        }
    }
    Ok(())
}

/// Loads `run_id` (or its target `snapshot_id` for resume-with-switch) and ensures every
/// dispatchable effective script configuration is confirmed before scheduling or rollback begins.
pub(crate) fn ensure_run_scripts_confirmed(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    run_id: &str,
    entries: &[EffectiveScriptEntry],
) -> Result<(), BackendError> {
    let context = load_run_context(pool, run_id)?;
    ensure_effective_scripts_confirmed(
        pool,
        &context.run.workflow_id,
        context.workflow_origin,
        entries,
        agent_runtime
            .workspace_cwd(&context.workspace.id)
            .ok()
            .as_deref(),
    )
}

/// Resolves the effective script entries for a preview/confirm request:
/// - `preview_id`: candidate recompute scope (D2), verifying preview validity;
/// - `snapshot_id`: target snapshot switch scope (D4);
/// - otherwise, the operation's effective recovery or restart scope (D4).
fn resolve_request_script_entries(
    pool: &RepositoryPool,
    context: &ExecutionContext,
    snapshot_id: Option<&str>,
    preview_id: Option<&str>,
    intent: Option<WorkflowRunScriptConfirmationIntent>,
) -> Result<Vec<EffectiveScriptEntry>, BackendError> {
    let store = WorkflowDebugStore::new(pool.clone());
    if let Some(preview_id) = preview_id {
        return store
            .effective_scripts_for_preview(context.run.id.as_ref(), preview_id)
            .map_err(BackendError::from_debug_store);
    }
    if matches!(
        context.run.status,
        WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled
    ) && !matches!(
        intent,
        Some(
            WorkflowRunScriptConfirmationIntent::Restart
                | WorkflowRunScriptConfirmationIntent::Start
        )
    ) {
        return crate::workflow::run::snapshot_switch::preview_resume_scripts(
            pool,
            &context.run.id,
            snapshot_id,
        );
    }
    if let Some(snapshot_id) = snapshot_id {
        // Validate the snapshot belongs to this workflow before loading it.
        let loaded = load_target_graph(pool, context.run.id.as_ref(), Some(snapshot_id))?;
        let nodes = collect_script_nodes(&loaded.graph);
        return Ok(nodes
            .into_iter()
            .map(|node| EffectiveScriptEntry {
                node: node.clone(),
                applicable_scope: None,
            })
            .collect());
    }
    let restart = match intent {
        Some(WorkflowRunScriptConfirmationIntent::Restart) => true,
        Some(
            WorkflowRunScriptConfirmationIntent::Start
            | WorkflowRunScriptConfirmationIntent::Resume,
        ) => false,
        None => context.run.status == WorkflowRunStatus::Succeeded,
    };
    if restart {
        store
            .effective_scripts_for_restart(context.run.id.as_ref())
            .map_err(BackendError::from_debug_store)
    } else {
        store
            .effective_scripts_for_recovery(context.run.id.as_ref(), None)
            .map_err(BackendError::from_debug_store)
    }
}

/// Builds the UI preview of script nodes in a run, debug candidate, or target resume snapshot so
/// the user can review exact script content and execution configuration before confirming.
pub(crate) fn preview_script_confirmation(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    request: PreviewWorkflowRunScriptConfirmationRequest,
) -> Result<PreviewWorkflowRunScriptConfirmationResponse, BackendError> {
    let context = load_run_context(pool, &request.run_id)?;
    if request.rollback.is_some() && (request.preview_id.is_some() || matches!(request.intent, Some(WorkflowRunScriptConfirmationIntent::Start | WorkflowRunScriptConfirmationIntent::Restart))) {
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
    let sources = preview_sources(pool, &request.run_id, workspace_root.as_deref(), request.rollback, &context)?;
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
            fingerprints.push((entry.node.id.clone(), fp.clone(), entry.applicable_scope.clone()));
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
        || request.rollback.is_some_and(|mode| mode != ResumeRollbackMode::Keep)
        || (request.rollback.is_some() && request.snapshot_id.is_some());
    let resume_plan_fingerprint = if let Some(sources) = &sources && complete {
        Some(resume_plan_fingerprint(pool, &context, request.snapshot_id.as_deref(), sources, &fingerprints)?)
    } else { None };
    Ok(PreviewWorkflowRunScriptConfirmationResponse {
        resume_plan_fingerprint: None,

        run_id: request.run_id,
        workflow_id: context.run.workflow_id.to_string(),
        workflow_origin: context.workflow_origin.as_str().to_string(),
        requires_confirmation,
        scripts: items,
        resume_plan_fingerprint,
    })
}

/// Validates submitted `(node_id, fingerprint)` confirmations against the live candidate/run and
/// workspace files, then persists them atomically.
pub(crate) fn confirm_script_execution(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    now_millis: i64,
    request: ConfirmWorkflowRunScriptsRequest,
) -> Result<ConfirmWorkflowRunScriptsResponse, BackendError> {
    let context = load_run_context(pool, &request.run_id)?;
    if request.rollback.is_some() && (request.preview_id.is_some() || matches!(request.intent, Some(WorkflowRunScriptConfirmationIntent::Start | WorkflowRunScriptConfirmationIntent::Restart))) {
        return Err(origin_blocked(&context));
    }
    let entries = resolve_request_script_entries(
        pool,
        &context,
        request.snapshot_id.as_deref(),
        request.preview_id.as_deref(),
        request.intent,
    )?;
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    if context.workflow_origin.is_local() || entries.is_empty() {
        repo.confirm_all(&context.run.workflow_id, &request.run_id, &[], now_millis)
            .map_err(|error| {
                BackendError::from_debug_repository("failed to confirm workflow scripts", error)
            })?;
        return Ok(ConfirmWorkflowRunScriptsResponse { confirmed_count: 0 });
    }
    let nodes: Vec<&WorkflowGraphNode> = entries.iter().map(|entry| &entry.node).collect();
    check_script_environments(context.workflow_origin, &nodes)?;
    // A single node can have multiple effective fingerprints across container breakpoints.
    let submitted: HashSet<(&str, &str)> = request
        .confirmations
        .iter()
        .map(|entry| (entry.node_id.as_str(), entry.fingerprint.as_str()))
        .collect();
    let workspace_root = agent_runtime.workspace_cwd(&context.workspace.id).ok();
    let sources = preview_sources(pool, &request.run_id, workspace_root.as_deref(), request.rollback, &context)?;
    let mut fingerprints = Vec::with_capacity(entries.len());
    let mut seen_pairs = HashSet::new();
    let mut to_persist = Vec::with_capacity(entries.len());
    for entry in &entries {
        let config = entry.node.script_config.as_ref().ok_or_else(|| origin_blocked(&context))?;
        let snapshot = capture_planned_source(config, workspace_root.as_deref(), sources.as_ref())
            .map_err(|_| origin_blocked(&context))?;
        let live_fp = compute_config_fingerprint(&entry.node.id, config, snapshot.as_ref())
            .map_err(|_| origin_blocked(&context))?;
        fingerprints.push((entry.node.id.clone(), live_fp.clone(), entry.applicable_scope.clone()));
        if !submitted.contains(&(entry.node.id.as_str(), live_fp.as_str())) {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: format!(
                    "script confirmation for workflow `{}` node `{}` does not match the current \
                     script content or execution configuration; review and confirm again",
                    context.run.workflow_id, entry.node.id
                ),
            }
            .into());
        }
        if seen_pairs.insert((entry.node.id.clone(), live_fp.clone())) {
            to_persist.push((entry.node.id.clone(), live_fp));
        }
    }
    if let Some(sources) = &sources {
        let expected = resume_plan_fingerprint(pool, &context, request.snapshot_id.as_deref(), sources, &fingerprints)?;
        if request.resume_plan_fingerprint.as_deref() != Some(expected.as_str()) {
            return Err(origin_blocked(&context));
        }
    }
    let count = repo
        .confirm_all(
            &context.run.workflow_id,
            &request.run_id,
            &to_persist,
            now_millis,
        )
        .map_err(|error| {
            BackendError::from_debug_repository("failed to confirm workflow scripts", error)
        })?;
    Ok(ConfirmWorkflowRunScriptsResponse {
        confirmed_count: u32::try_from(count).unwrap_or(u32::MAX),
    })
}

/// Checks all nodes before fingerprint checks so a confirmation cannot mask an invalid config.
fn check_script_environments(
    origin: WorkflowOrigin,
    nodes: &[&WorkflowGraphNode],
) -> Result<(), ApplicationError> {
    for node in nodes {
        if let Some(config) = &node.script_config {
            validate_script_environment(origin, &node.id, &node.title, &config.env)?;
        }
    }
    Ok(())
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
                Err(ScriptFingerprintError::FileRestoreUnreviewable) => (None, false, "restore_unreviewable"),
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

struct LoadedTargetGraph {
    graph: WorkflowGraph,
    target_fingerprint: String,
}

/// Reads provenance and the workspace from the currently selected execution context.
fn load_run_context(pool: &RepositoryPool, run_id: &str) -> Result<ExecutionContext, BackendError> {
    let run_id_domain = WorkflowRunId::new(run_id);
    let engine_repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
    engine_repo
        .find_execution_context(&run_id_domain)
        .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
        .ok_or_else(|| {
            ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            }
            .into()
        })
}

/// Verifies confirmations and interpreter availability for the effective script configurations
/// in the debug preview's recompute scope while the caller holds the run gate (D2–D3).
pub(crate) fn ensure_debug_scripts_confirmed(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    run_id: &str,
    preview_id: &str,
    interpreter_probe: super::super::precheck::InterpreterProbe,
) -> Result<(), BackendError> {
    let context = load_run_context(pool, run_id)?;
    let store = WorkflowDebugStore::new(pool.clone());
    let entries = store
        .effective_scripts_for_preview(run_id, preview_id)
        .map_err(BackendError::from_debug_store)?;
    ensure_effective_scripts_confirmed(
        pool,
        &context.run.workflow_id,
        context.workflow_origin,
        &entries,
        agent_runtime
            .workspace_cwd(&context.workspace.id)
            .ok()
            .as_deref(),
    )?;
    // An interpreter can disappear after preview, so recheck before claiming the edit.
    super::super::precheck::validate_effective_script_prerequisites(
        &entries,
        /*workspace_root*/ None,
        interpreter_probe,
    )
}

/// Loads the execution graph and provenance for `run_id`, optionally substituting a target
/// `snapshot_id` when previewing or confirming a resume-with-snapshot-switch.
fn load_target_graph(
    pool: &RepositoryPool,
    run_id: &str,
    snapshot_id: Option<&str>,
) -> Result<LoadedTargetGraph, BackendError> {
    let context = load_run_context(pool, run_id)?;
    let graph_json = match snapshot_id {
        Some(target_snapshot_id) => {
            let wf_repo = SqliteWorkflowRepository::new(pool.clone());
            let snapshot = wf_repo
                .find_snapshot_by_id(
                    &context.run.workflow_id,
                    &WorkflowSnapshotId::new(target_snapshot_id),
                )
                .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
                .ok_or_else(|| ApplicationError::WorkflowSnapshotNotFoundById {
                    snapshot_id: target_snapshot_id.to_string(),
                })?;
            snapshot.graph
        }
        None => context.graph_json,
    };
    let graph = WorkflowGraph::parse(&graph_json).map_err(ApplicationError::from)?;
    let target_fingerprint = ora_utils::hash::sha256_hex(json!({"snapshot": snapshot_id.unwrap_or(context.run.snapshot_id.as_ref()), "graph": graph_json}).to_string().as_bytes());
    Ok(LoadedTargetGraph { graph, target_fingerprint })
}

/// Represents input bindings with their complete structured selectors in both preview and digest.
fn input_entries(config: &ScriptConfig) -> Vec<ora_contracts::WorkflowScriptInputEntry> {
    config
        .inputs
        .iter()
        .map(|input| {
            let selector = &input.variable_selector;
            let parts = [&selector.node_id, &selector.root]
                .into_iter()
                .chain(selector.nested.iter())
                .cloned()
                .collect();
            ora_contracts::WorkflowScriptInputEntry {
                name: input.name.clone(),
                selector: parts,
            }
        })
        .collect()
}

/// Recursively sorts JSON object keys so semantically identical `executionProfile` objects always
/// hash to the exact same fingerprint.
fn canonicalize_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map
                .iter()
                .map(|(k, v)| (k, canonicalize_json_value(v)))
                .collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}
