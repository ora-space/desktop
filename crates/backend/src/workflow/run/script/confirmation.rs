//! Cryptographic confirmation binding and persistent execution gate for script nodes in
//! non-local workflows (ADR `20261208-script-execution-node.md` D4 / Invariant 3).
//!
//! Every script node in a non-local (or unknown-provenance) workflow must be explicitly reviewed
//! and confirmed before execution. Each confirmation row binds `(workflow_id, node_id, fingerprint)`
//! where `fingerprint` is a SHA-256 digest over the exact script content (`inline` text or
//! `workspaceFile` path + full file bytes) and all execution-affecting configuration (`runtime`,
//! `args`, `workingDir`, `env`, `timeoutMs`, `retry`, `executionProfile`).

use super::adapter::{AdapterError, resolve_workspace_file};
use crate::agent_runtime::AgentRuntimeManager;
use crate::error::BackendError;
use ora_application::{
    ApplicationError, ExecutionContext, NodeType, ScriptConfig, ScriptExecutionGate, ScriptSource,
    WorkflowGraph, WorkflowGraphNode, WorkflowRepository, WorkflowRunEngineRepository,
    script_origin_blocked_message,
};
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, ConfirmWorkflowRunScriptsResponse,
    PreviewWorkflowRunScriptConfirmationRequest, PreviewWorkflowRunScriptConfirmationResponse,
    WorkflowScriptConfirmationItem, WorkflowScriptEnvEntry,
};
use ora_db::{
    RepositoryPool, SqliteWorkflowRepository, SqliteWorkflowRunEngineRepository,
    SqliteWorkflowScriptConfirmationRepository,
};
use ora_domain::{WorkflowId, WorkflowOrigin, WorkflowRunId, WorkflowSnapshotId, WorkspaceId};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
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
    RestrictedEnvironment(String),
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
    ) -> Result<(), String> {
        if context.workflow_origin.is_local() {
            return Ok(());
        }
        let blocked =
            || script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin);
        let config = node.script_config.as_ref().ok_or_else(blocked)?;
        check_environment(config).map_err(|error| format!("{} ({error:?})", blocked()))?;

        // The executor checks workspace files against the very bytes it gives the interpreter.
        // This gate also runs on every scheduling pass, including passes after a node has finished.
        if matches!(config.source, ScriptSource::WorkspaceFile { .. }) {
            return Ok(());
        }
        verify_fingerprint(&self.pool, context, node, config, None)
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
) -> Result<Option<WorkspaceScriptSnapshot>, String> {
    if context.workflow_origin.is_local() {
        return Ok(None);
    }
    let snapshot = capture_source(config, Some(workspace_root)).map_err(|error| {
        format!(
            "{} ({error:?})",
            script_origin_blocked_message(&context.run.workflow_id, context.workflow_origin,)
        )
    })?;
    verify_fingerprint(pool, context, node, config, snapshot.as_ref())?;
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

/// Rejects interpreter and process loader overrides in externally supplied environment entries.
fn check_environment(config: &ScriptConfig) -> Result<(), ScriptFingerprintError> {
    for key in config.env.keys() {
        let normalized = key.to_ascii_uppercase();
        if matches!(
            normalized.as_str(),
            "BASH_ENV"
                | "ENV"
                | "SHELLOPTS"
                | "BASHOPTS"
                | "NODE_OPTIONS"
                | "NODE_PATH"
                | "PYTHONPATH"
                | "PYTHONHOME"
                | "PYTHONSTARTUP"
                | "PYTHONUSERBASE"
                | "PYTHONPLATLIBDIR"
                | "PYTHONEXECUTABLE"
                | "PYTHONINSPECT"
                | "__PYVENV_LAUNCHER__"
                | "PSEXECUTIONPOLICYPREFERENCE"
                | "PATH"
                | "PATHEXT"
                | "PERL5OPT"
                | "PERL5LIB"
                | "PSMODULEPATH"
                | "GCONV_PATH"
                | "GLIBC_TUNABLES"
                | "COMSPEC"
                | "SYSTEMROOT"
                | "WINDIR"
                | "HOME"
                | "USERPROFILE"
                | "APPDATA"
                | "LOCALAPPDATA"
                | "DOTNET_STARTUP_HOOKS"
                | "DOTNET_ADDITIONAL_DEPS"
                | "ORA_SCRIPT_PATH"
                | "ORA_INPUTS_FILE"
                | "ORA_OUTPUT_FILE"
        ) || [
            "BASH_FUNC_",
            "LD_",
            "DYLD_",
            "XDG_",
            "GIT_",
            "CORECLR_",
            "COR_",
        ]
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
            || normalized.ends_with("_ASKPASS")
        {
            return Err(ScriptFingerprintError::RestrictedEnvironment(key.clone()));
        }
    }
    Ok(())
}

/// Uses a single bounded read for both the contents presented to the user and their fingerprint.
fn capture_source(
    config: &ScriptConfig,
    workspace_root: Option<&Path>,
) -> Result<Option<WorkspaceScriptSnapshot>, ScriptFingerprintError> {
    check_environment(config)?;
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

/// Loads `run_id` (or its target `snapshot_id` for resume-with-switch) and ensures every script
/// node in the graph is confirmed before scheduling or worktree rollback begins.
pub(crate) fn ensure_run_scripts_confirmed(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    run_id: &str,
    snapshot_id: Option<&str>,
) -> Result<(), BackendError> {
    let loaded = load_target_graph(pool, run_id, snapshot_id)?;
    ensure_scripts_confirmed(
        pool,
        &loaded.workflow_id,
        loaded.workflow_origin,
        &loaded.graph,
        agent_runtime
            .workspace_cwd(&loaded.workspace_id)
            .ok()
            .as_deref(),
    )
}

/// Builds the UI preview of script nodes in a run (or target resume snapshot) so the user can
/// review exact script content and execution configuration before confirming.
pub(crate) fn preview_script_confirmation(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    request: PreviewWorkflowRunScriptConfirmationRequest,
) -> Result<PreviewWorkflowRunScriptConfirmationResponse, BackendError> {
    let loaded = load_target_graph(pool, &request.run_id, request.snapshot_id.as_deref())?;
    let script_nodes = collect_script_nodes(&loaded.graph);
    if loaded.workflow_origin.is_local() || script_nodes.is_empty() {
        return Ok(PreviewWorkflowRunScriptConfirmationResponse {
            run_id: request.run_id,
            workflow_id: loaded.workflow_id.to_string(),
            workflow_origin: loaded.workflow_origin.as_str().to_string(),
            requires_confirmation: false,
            scripts: Vec::new(),
        });
    }
    let workspace_root = agent_runtime.workspace_cwd(&loaded.workspace_id).ok();
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    let mut items = Vec::with_capacity(script_nodes.len());
    for node in script_nodes {
        let Some(config) = node.script_config.as_ref() else {
            continue;
        };
        let item = build_preview_item(
            &repo,
            &loaded.workflow_id,
            node,
            config,
            workspace_root.as_deref(),
        )?;
        items.push(item);
    }
    let requires_confirmation = items.iter().any(|item| !item.confirmed);
    Ok(PreviewWorkflowRunScriptConfirmationResponse {
        run_id: request.run_id,
        workflow_id: loaded.workflow_id.to_string(),
        workflow_origin: loaded.workflow_origin.as_str().to_string(),
        requires_confirmation,
        scripts: items,
    })
}

/// Validates submitted `(node_id, fingerprint)` confirmations against the live graph and workspace
/// files, then persists them atomically.
pub(crate) fn confirm_script_execution(
    pool: &RepositoryPool,
    agent_runtime: &AgentRuntimeManager,
    now_millis: i64,
    request: ConfirmWorkflowRunScriptsRequest,
) -> Result<ConfirmWorkflowRunScriptsResponse, BackendError> {
    let loaded = load_target_graph(pool, &request.run_id, request.snapshot_id.as_deref())?;
    let script_nodes = collect_script_nodes(&loaded.graph);
    if loaded.workflow_origin.is_local() || script_nodes.is_empty() {
        return Ok(ConfirmWorkflowRunScriptsResponse { confirmed_count: 0 });
    }
    let submitted: HashMap<&str, &str> = request
        .confirmations
        .iter()
        .map(|entry| (entry.node_id.as_str(), entry.fingerprint.as_str()))
        .collect();
    let workspace_root = agent_runtime.workspace_cwd(&loaded.workspace_id).ok();
    let mut to_persist = Vec::with_capacity(script_nodes.len());
    for node in script_nodes {
        let live_fp = compute_node_fingerprint(node, workspace_root.as_deref()).map_err(|_| {
            ApplicationError::WorkflowScriptOriginBlocked {
                message: script_origin_blocked_message(&loaded.workflow_id, loaded.workflow_origin),
            }
        })?;
        let matches = submitted
            .get(node.id.as_str())
            .is_some_and(|submitted_fp| *submitted_fp == live_fp);
        if !matches {
            return Err(ApplicationError::WorkflowScriptOriginBlocked {
                message: format!(
                    "script confirmation for workflow `{}` node `{}` does not match the current \
                     script content or execution configuration; review and confirm again",
                    loaded.workflow_id, node.id
                ),
            }
            .into());
        }
        to_persist.push((node.id.clone(), live_fp));
    }
    let repo = SqliteWorkflowScriptConfirmationRepository::new(pool.clone());
    let count = repo
        .confirm_all(&loaded.workflow_id, &to_persist, now_millis)
        .map_err(|source| ApplicationError::WorkflowRunRepository { source })?;
    Ok(ConfirmWorkflowRunScriptsResponse {
        confirmed_count: u32::try_from(count).unwrap_or(u32::MAX),
    })
}

/// Builds one UI preview item for a script node, including bounded file content preview.
fn build_preview_item(
    repo: &SqliteWorkflowScriptConfirmationRepository,
    workflow_id: &WorkflowId,
    node: &WorkflowGraphNode,
    config: &ScriptConfig,
    workspace_root: Option<&Path>,
) -> Result<WorkflowScriptConfirmationItem, BackendError> {
    let snapshot = capture_source(config, workspace_root);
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
                Err(ScriptFingerprintError::RestrictedEnvironment(_)) => (None, false, "blocked"),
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
    let env = config
        .env
        .iter()
        .map(|(key, value)| WorkflowScriptEnvEntry {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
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
        restricted_environment_key: match snapshot {
            Err(ScriptFingerprintError::RestrictedEnvironment(key)) => Some(key),
            _ => None,
        },
        working_dir: config.working_dir.clone(),
        env,
        timeout_ms: u32::try_from(config.timeout_ms).unwrap_or(u32::MAX),
        fingerprint,
        confirmed,
    })
}

struct LoadedTargetGraph {
    workflow_id: WorkflowId,
    workflow_origin: WorkflowOrigin,
    workspace_id: WorkspaceId,
    graph: WorkflowGraph,
}

/// Loads the execution graph and provenance for `run_id`, optionally substituting a target
/// `snapshot_id` when previewing or confirming a resume-with-snapshot-switch.
fn load_target_graph(
    pool: &RepositoryPool,
    run_id: &str,
    snapshot_id: Option<&str>,
) -> Result<LoadedTargetGraph, BackendError> {
    let run_id_domain = WorkflowRunId::new(run_id);
    let engine_repo = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let context = engine_repo
        .find_execution_context(&run_id_domain)
        .map_err(|source| ApplicationError::WorkflowRunRepository { source })?
        .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
            run_id: run_id.to_string(),
        })?;
    let (graph_json, workflow_origin) = match snapshot_id {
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
            (snapshot.graph, context.workflow_origin)
        }
        None => (context.graph_json, context.workflow_origin),
    };
    let graph = WorkflowGraph::parse(&graph_json).map_err(ApplicationError::from)?;
    Ok(LoadedTargetGraph {
        workflow_id: context.run.workflow_id,
        workflow_origin,
        workspace_id: context.workspace.id,
        graph,
    })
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
