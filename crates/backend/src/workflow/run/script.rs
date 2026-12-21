mod adapter;
mod backend;
mod confirmation;
pub(crate) mod dry_run;
mod dry_run_registry;
#[cfg(test)]
mod tests;

pub use adapter::{AdapterError, ResolvedInterpreter, probe_interpreter, resolve_workspace_file};
#[cfg(test)]
pub use backend::RawProcessOutput;
pub use backend::{
    LocalProcessBackend, ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
    resolve_working_dir,
};
pub(super) use confirmation::ensure_rollback_scripts_confirmed;
pub(crate) use confirmation::{
    ConfirmedScriptExecutionGate, confirm_script_execution, ensure_debug_scripts_confirmed,
    ensure_effective_scripts_confirmed, ensure_scripts_confirmed, preview_script_confirmation,
};

#[cfg(test)]
pub(super) use confirmation::{compute_node_fingerprint, prepare_confirmed_script};
#[cfg(test)]
pub(crate) use dry_run::execute_script_dry_run;
pub(crate) use dry_run::execute_script_dry_run_admitted;
pub(crate) use dry_run_registry::ScriptDryRunRegistry;

use crate::agent_runtime::AgentRuntimeManager;
use ora_application::{
    ExecutionContext, NodeFailure, NodeFailureKind, ScriptConfig, StructuredOutputError,
    WorkflowGraphNode, WorkflowRunCallback, WorkflowVariablePool, validate_against_schema,
};
use ora_domain::WorkflowNodeRunId;
use ora_logging::ora_warn;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Tracks active script attempts so run cancel, loop-exit drain, and debug quiescence can stop
/// any running script attempt and wait until its process tree has exited.
#[derive(Default)]
pub(crate) struct ScriptAttemptRegistry {
    active: Mutex<HashMap<WorkflowNodeRunId, ActiveScriptAttempt>>,
    #[cfg(test)]
    backend_override: Mutex<Option<Arc<dyn ScriptExecutionBackend>>>,
}

struct ActiveScriptAttempt {
    cancel: CancellationToken,
    done: watch::Receiver<Option<Result<(), String>>>,
}

/// RAII registration for one active script attempt. Dropping it publishes the teardown outcome
/// and wakes every caller awaiting [`ScriptAttemptRegistry::stop_and_wait`].
pub(crate) struct ScriptAttemptGuard {
    registry: Arc<ScriptAttemptRegistry>,
    node_run_id: WorkflowNodeRunId,
    cancel: CancellationToken,
    done_tx: watch::Sender<Option<Result<(), String>>>,
    outcome: Option<Result<(), String>>,
    admission: Option<(
        Arc<super::admission::RunAdmissions>,
        Arc<crate::worktree_admission::SharedTicket>,
    )>,
}

impl ScriptAttemptGuard {
    /// Keeps the run's physical reservation until this attempt has confirmed its process-tree exit.
    pub(super) fn with_admission(
        mut self,
        owner: Arc<super::admission::RunAdmissions>,
        ticket: Arc<crate::worktree_admission::SharedTicket>,
    ) -> Self {
        self.admission = Some((owner, ticket));
        self
    }
    pub(crate) fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Records whether this attempt's process tree exited cleanly before releasing waiters.
    pub(crate) fn finish(mut self, outcome: Result<(), String>) {
        self.outcome = Some(outcome);
        drop(self);
    }
}

impl Drop for ScriptAttemptGuard {
    fn drop(&mut self) {
        let outcome = self.outcome.take().unwrap_or_else(|| {
            Err("script attempt driver exited without confirming process tree teardown".to_string())
        });
        if outcome.is_err()
            && let Some((owner, ticket)) = self.admission.take()
        {
            owner.retain_unconfirmed(ticket);
        }
        let _ = self.done_tx.send(Some(outcome));
        self.registry
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.node_run_id);
    }
}

impl ScriptAttemptRegistry {
    /// Overrides the [`ScriptExecutionBackend`] used by `WorkflowRunNodeExecutor` in tests.
    #[cfg(test)]
    pub(crate) fn set_backend_override(&self, backend: Option<Arc<dyn ScriptExecutionBackend>>) {
        *self
            .backend_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = backend;
    }

    /// Returns the test-injected [`ScriptExecutionBackend`] override, if any.
    #[cfg(test)]
    pub(crate) fn backend_override(&self) -> Option<Arc<dyn ScriptExecutionBackend>> {
        self.backend_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Registers one attempt synchronously before spawning so no stop request can miss it.
    pub(crate) fn register(self: &Arc<Self>, node_run_id: WorkflowNodeRunId) -> ScriptAttemptGuard {
        let cancel = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(None);
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                node_run_id.clone(),
                ActiveScriptAttempt {
                    cancel: cancel.clone(),
                    done: done_rx,
                },
            );
        ScriptAttemptGuard {
            registry: self.clone(),
            node_run_id,
            cancel,
            done_tx,
            outcome: None,
            admission: None,
        }
    }

    /// Triggers cancellation for `node_run_id` if active and waits until its process tree exit is
    /// confirmed. Returns `Err` when teardown could not prove the process tree exited.
    pub(crate) async fn stop_and_wait(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<(), String> {
        let waiter = {
            let active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.get(node_run_id).map(|attempt| {
                attempt.cancel.cancel();
                attempt.done.clone()
            })
        };
        let Some(mut done) = waiter else {
            return Ok(());
        };
        match done.wait_for(Option::is_some).await {
            Ok(state) => state.clone().unwrap_or_else(|| {
                Err("script attempt ended without teardown outcome".to_string())
            }),
            Err(_) => {
                Err("script attempt driver dropped before confirming process tree exit".to_string())
            }
        }
    }
}

/// Maximum byte size accepted for `ORA_OUTPUT_FILE` structured JSON payloads (4 MiB).
const MAX_OUTPUT_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Completed result of a single script execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptExecutionSuccess {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    /// Raw JSON object returned by the script (before filtering to declared outputs), if any.
    pub raw_output: Option<Value>,
    /// Combined structured output map written into the workflow variable pool (`stdout`, `stderr`,
    /// `exitCode`, and every declared business output field).
    pub outputs: Map<String, Value>,
    /// Primary scalar output summary persisted on the node-run row.
    pub summary: String,
}

/// Structured failure of one script execution, preserving captured stdio for diagnostics.
#[derive(Debug, Clone)]
pub struct ScriptExecutionFailure {
    pub kind: NodeFailureKind,
    pub message: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    /// True when the attempt ended because its cancellation token was triggered.
    pub cancelled: bool,
    /// True when teardown could not prove the script process tree exited.
    pub stop_unconfirmed: bool,
}

impl ScriptExecutionFailure {
    /// Converts this failure into an engine [`NodeFailure`] carrying a JSON snapshot of captured
    /// stdio so the run inspector can surface it.
    pub fn into_node_failure(self) -> NodeFailure {
        let snapshot = json!({
            "stdout": self.stdout,
            "stderr": self.stderr,
            "exitCode": self.exit_code.unwrap_or(-1),
            "durationMs": self.duration_ms,
        });
        let mut failure = NodeFailure::new(self.kind, self.message);
        failure.output = Some(snapshot.to_string());
        if self.exit_code.is_some() || self.kind == NodeFailureKind::ScriptTimeout {
            let mut outputs = serde_json::Map::from_iter([
                ("stdout".into(), snapshot["stdout"].clone()),
                ("stderr".into(), snapshot["stderr"].clone()),
            ]);
            if let Some(exit_code) = self.exit_code {
                outputs.insert("exitCode".into(), json!(exit_code));
            }
            failure.script_system_outputs = Some(outputs);
        }
        failure
    }
}

/// Resolves a Script node's declared `inputs` from `pool` into a JSON object map.
pub fn resolve_script_inputs(
    config: &ScriptConfig,
    pool: &WorkflowVariablePool,
) -> Result<Map<String, Value>, ScriptExecutionFailure> {
    let mut map = Map::new();
    for binding in &config.inputs {
        let value =
            pool.resolve(&binding.variable_selector)
                .map_err(|err| ScriptExecutionFailure {
                    kind: NodeFailureKind::ScriptInvalidConfig,
                    message: format!(
                        "failed to resolve input `{}` ({}): {err}",
                        binding.name,
                        binding.variable_selector.qualified()
                    ),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: None,
                    duration_ms: 0,
                    cancelled: false,
                    stop_unconfirmed: false,
                })?;
        map.insert(binding.name.clone(), value.cloned().unwrap_or(Value::Null));
    }
    Ok(map)
}

/// Executes one script attempt using `backend`, validating declared business outputs against the
/// node's JSON Schema and cleaning up all temporary files on exit.
#[cfg(test)]
pub async fn execute_script_once(
    config: &ScriptConfig,
    inputs: &Map<String, Value>,
    workspace_root: &Path,
    backend: &dyn ScriptExecutionBackend,
    cancel: CancellationToken,
) -> Result<ScriptExecutionSuccess, ScriptExecutionFailure> {
    execute_prepared_script(
        config,
        inputs,
        workspace_root,
        backend,
        cancel,
        /*snapshot*/ None,
        /*isolated*/ false,
    )
    .await
}

/// Executes one script attempt in non-local isolated mode for unit tests.
#[cfg(test)]
pub(super) async fn execute_script_once_isolated(
    config: &ScriptConfig,
    inputs: &Map<String, Value>,
    workspace_root: &Path,
    backend: &dyn ScriptExecutionBackend,
    cancel: CancellationToken,
) -> Result<ScriptExecutionSuccess, ScriptExecutionFailure> {
    execute_prepared_script(
        config,
        inputs,
        workspace_root,
        backend,
        cancel,
        /*snapshot*/ None,
        /*isolated*/ true,
    )
    .await
}

/// Executes the verified workspace snapshot when one is required by the workflow's origin.
async fn execute_prepared_script(
    config: &ScriptConfig,
    inputs: &Map<String, Value>,
    workspace_root: &Path,
    backend: &dyn ScriptExecutionBackend,
    cancel: CancellationToken,
    snapshot: Option<confirmation::WorkspaceScriptSnapshot>,
    isolated: bool,
) -> Result<ScriptExecutionSuccess, ScriptExecutionFailure> {
    let launch = if isolated {
        ScriptLaunch::Restricted {
            workspace_root: Some(workspace_root),
            snapshot,
        }
    } else {
        ScriptLaunch::Local {
            workspace_root: Some(workspace_root),
        }
    };
    let ScriptProcessAttempt { raw, output } =
        run_script_process(config, inputs, launch, backend, cancel).await?;

    if raw.exit_code != 0 {
        let stderr_preview = raw.stderr.trim();
        let detail = if stderr_preview.is_empty() {
            format!("script exited with status {}", raw.exit_code)
        } else {
            format!(
                "script exited with status {}: {stderr_preview}",
                raw.exit_code
            )
        };
        return Err(ScriptExecutionFailure {
            kind: NodeFailureKind::ScriptNonZeroExit,
            message: detail,
            stdout: raw.stdout,
            stderr: raw.stderr,
            exit_code: Some(raw.exit_code),
            duration_ms: raw.duration_ms,
            cancelled: false,
            stop_unconfirmed: false,
        });
    }

    let raw_output = output.map_err(|msg| ScriptExecutionFailure {
        kind: NodeFailureKind::ScriptOutputSchemaMismatch,
        message: msg,
        stdout: raw.stdout.clone(),
        stderr: raw.stderr.clone(),
        exit_code: Some(raw.exit_code),
        duration_ms: raw.duration_ms,
        cancelled: false,
        stop_unconfirmed: false,
    })?;

    let mut outputs = Map::new();
    outputs.insert("stdout".to_string(), Value::String(raw.stdout.clone()));
    outputs.insert("stderr".to_string(), Value::String(raw.stderr.clone()));
    outputs.insert("exitCode".to_string(), json!(raw.exit_code));

    if let Some(schema) = config.output_schema() {
        let Some(candidate) = raw_output.as_ref() else {
            return Err(ScriptExecutionFailure {
                kind: NodeFailureKind::ScriptOutputSchemaMismatch,
                message: "script declares output variables but produced no JSON object result"
                    .to_string(),
                stdout: raw.stdout,
                stderr: raw.stderr,
                exit_code: Some(raw.exit_code),
                duration_ms: raw.duration_ms,
                cancelled: false,
                stop_unconfirmed: false,
            });
        };
        validate_against_schema(candidate, &schema).map_err(|err: StructuredOutputError| {
            ScriptExecutionFailure {
                kind: NodeFailureKind::ScriptOutputSchemaMismatch,
                message: err.to_string(),
                stdout: raw.stdout.clone(),
                stderr: raw.stderr.clone(),
                exit_code: Some(raw.exit_code),
                duration_ms: raw.duration_ms,
                cancelled: false,
                stop_unconfirmed: false,
            }
        })?;
        if let Some(obj) = candidate.as_object() {
            for field in &config.outputs {
                if let Some(val) = obj.get(&field.name) {
                    outputs.insert(field.name.clone(), val.clone());
                }
            }
        }
    }

    let summary = if let Some(raw_obj) = raw_output.as_ref() {
        serde_json::to_string(raw_obj).unwrap_or_else(|_| raw.stdout.clone())
    } else {
        raw.stdout.clone()
    };

    Ok(ScriptExecutionSuccess {
        stdout: raw.stdout,
        stderr: raw.stderr,
        exit_code: raw.exit_code,
        duration_ms: raw.duration_ms,
        raw_output,
        outputs,
        summary,
    })
}

/// Carries the origin-specific preparation required by one script launch.
enum ScriptLaunch<'a> {
    Local {
        workspace_root: Option<&'a Path>,
    },
    Restricted {
        workspace_root: Option<&'a Path>,
        snapshot: Option<confirmation::WorkspaceScriptSnapshot>,
    },
}

struct ScriptProcessAttempt {
    raw: backend::RawProcessOutput,
    output: Result<Option<Value>, String>,
}

/// Runs one process with the same adapter, bounds, and teardown for both callers.
async fn run_script_process(
    config: &ScriptConfig,
    inputs: &Map<String, Value>,
    launch: ScriptLaunch<'_>,
    backend: &dyn ScriptExecutionBackend,
    cancel: CancellationToken,
) -> Result<ScriptProcessAttempt, ScriptExecutionFailure> {
    let (workspace_root, snapshot, isolated) = match launch {
        ScriptLaunch::Local { workspace_root } => (workspace_root, None, false),
        ScriptLaunch::Restricted {
            workspace_root,
            snapshot,
        } => (workspace_root, snapshot, true),
    };
    let workspace_cwd = workspace_root
        .map(|root| resolve_working_dir(root, config.working_dir.as_deref()))
        .transpose()
        .map_err(map_backend_error)?;
    let temp_dir = TempScriptDir::create().map_err(|err| ScriptExecutionFailure {
        kind: NodeFailureKind::ScriptRuntimeError,
        message: format!("failed to create temporary script directory: {err}"),
        stdout: String::new(),
        stderr: String::new(),
        exit_code: None,
        duration_ms: 0,
        cancelled: false,
        stop_unconfirmed: false,
    })?;

    let cwd = match workspace_cwd {
        Some(cwd) => cwd,
        None => {
            let cwd = temp_dir.path().join("cwd");
            std::fs::create_dir(&cwd).map_err(|err| {
                map_backend_error(ScriptBackendError::SpawnOrIo(format!(
                    "failed to create temporary dry-run working directory: {err}"
                )))
            })?;
            cwd
        }
    };
    let mut timeout = Duration::from_millis(config.timeout_ms);
    // Reading an external package is part of the attempt, but must not block its executor
    // thread or delay cancellation while an untrusted filesystem responds.
    let package_manifest = if let Some(source) = snapshot.as_ref()
        && config.runtime == ora_application::ScriptRuntime::JavaScript
        && source
            .original_path
            .extension()
            .and_then(|value| value.to_str())
            == Some("js")
    {
        let original = source.original_path.clone();
        let started = tokio::time::Instant::now();
        let read =
            tokio::task::spawn_blocking(move || adapter::javascript_package_manifest(&original));
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(map_backend_error(ScriptBackendError::Cancelled)),
            result = tokio::time::timeout(timeout, read) => result,
        };
        let manifest = result
            .map_err(|_| {
                map_backend_error(ScriptBackendError::TimedOut {
                    timeout_ms: config.timeout_ms,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })?
            .map_err(|error| map_backend_error(ScriptBackendError::SpawnOrIo(error.to_string())))?
            .map_err(|error| map_adapter_error(AdapterError::TempIo(error)))?;
        timeout = timeout.saturating_sub(started.elapsed());
        if timeout.is_zero() {
            return Err(map_backend_error(ScriptBackendError::TimedOut {
                timeout_ms: config.timeout_ms,
                stdout: String::new(),
                stderr: String::new(),
            }));
        }
        Some(manifest)
    } else {
        None
    };
    let prepared_path = snapshot
        .as_ref()
        .map(|snapshot| {
            // Keep the basename and extension used by the runtime. Separate the script from I/O files.
            let directory = temp_dir.path().join("source");
            std::fs::create_dir(&directory)?;
            let name = snapshot.original_path.file_name().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "missing script filename")
            })?;
            let path = directory.join(name);
            adapter::write_private_file(&path, snapshot.content.as_bytes())?;
            if let Some(manifest) = package_manifest.as_deref() {
                adapter::write_private_file(&directory.join("package.json"), manifest)?;
            }
            Ok::<_, std::io::Error>(path)
        })
        .transpose()
        .map_err(|error| map_adapter_error(AdapterError::TempIo(error)))?;
    let adapter = adapter::adapter_for(config.runtime);
    let mut invocation = adapter
        .prepare_invocation(
            config,
            inputs,
            workspace_root.unwrap_or(&cwd),
            temp_dir.path(),
            prepared_path.as_deref(),
            isolated,
        )
        .map_err(map_adapter_error)?;

    if let Some(snapshot) = snapshot {
        invocation.extra_env.insert(
            "ORA_SCRIPT_PATH".to_string(),
            snapshot.original_path.to_string_lossy().into_owned(),
        );
    }
    let output_file = invocation.output_file.clone();
    let request = ScriptBackendRequest {
        invocation,
        cwd,
        explicit_env: config.env.clone(),
        timeout,
    };
    let raw = backend
        .execute(request, cancel)
        .await
        .map_err(map_backend_error)?;
    let output = if raw.exit_code == 0 {
        read_structured_output(&output_file)
    } else {
        Ok(None)
    };
    Ok(ScriptProcessAttempt { raw, output })
}

/// Reads the structured JSON object written to `ORA_OUTPUT_FILE`.
///
/// Structured outputs strictly use `ORA_OUTPUT_FILE` with no `stdout` fallback so debug logs
/// can never alter structured results (ADR "script execution node" D3).
pub(super) fn read_structured_output(output_file: &Path) -> Result<Option<Value>, String> {
    if !output_file.is_file() {
        return Ok(None);
    }
    let metadata = std::fs::metadata(output_file)
        .map_err(|err| format!("failed to stat script output file: {err}"))?;
    if metadata.len() > MAX_OUTPUT_FILE_BYTES {
        return Err(format!(
            "script output file exceeds {MAX_OUTPUT_FILE_BYTES} bytes"
        ));
    }
    let content = std::fs::read_to_string(output_file)
        .map_err(|err| format!("failed to read script output file: {err}"))?;
    // Strip leading UTF-8 BOM (Windows PowerShell 5.1 writes BOM with `-Encoding UTF8`).
    let trimmed = content.strip_prefix('\u{feff}').unwrap_or(&content).trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: Value = serde_json::from_str(trimmed)
        .map_err(|err| format!("ORA_OUTPUT_FILE is not valid JSON: {err}"))?;
    if !parsed.is_object() {
        return Err("ORA_OUTPUT_FILE must contain a JSON object".to_string());
    }
    Ok(Some(parsed))
}

fn map_adapter_error(err: AdapterError) -> ScriptExecutionFailure {
    let kind = match &err {
        AdapterError::InterpreterNotFound { .. } => NodeFailureKind::ScriptInterpreterNotFound,
        AdapterError::FileNotFound { .. } | AdapterError::FileEscapesWorkspace { .. } => {
            NodeFailureKind::ScriptFileNotFound
        }
        AdapterError::TempIo(_) => NodeFailureKind::ScriptRuntimeError,
    };
    ScriptExecutionFailure {
        kind,
        message: err.to_string(),
        stdout: String::new(),
        stderr: String::new(),
        exit_code: None,
        duration_ms: 0,
        cancelled: false,
        stop_unconfirmed: false,
    }
}

fn map_backend_error(err: ScriptBackendError) -> ScriptExecutionFailure {
    match err {
        ScriptBackendError::TimedOut {
            timeout_ms,
            stdout,
            stderr,
        } => ScriptExecutionFailure {
            kind: NodeFailureKind::ScriptTimeout,
            message: format!("script execution timed out after {timeout_ms}ms"),
            stdout,
            stderr,
            exit_code: None,
            duration_ms: timeout_ms,
            cancelled: false,
            stop_unconfirmed: false,
        },
        ScriptBackendError::Cancelled => ScriptExecutionFailure {
            // Non-retryable kind so a cancelled attempt is never auto-retried.
            kind: NodeFailureKind::InterruptedByRestart,
            message: "script execution was cancelled".to_string(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            duration_ms: 0,
            cancelled: true,
            stop_unconfirmed: false,
        },
        ScriptBackendError::TreeTerminationUnconfirmed(msg) => ScriptExecutionFailure {
            // Non-retryable so a lingering process tree can never trigger automatic retry.
            kind: NodeFailureKind::ScriptStopUnconfirmed,
            message: msg,
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            duration_ms: 0,
            cancelled: false,
            stop_unconfirmed: true,
        },
        ScriptBackendError::WorkingDirEscapesWorkspace { .. }
        | ScriptBackendError::WorkingDirNotFound { .. } => ScriptExecutionFailure {
            kind: NodeFailureKind::ScriptFileNotFound,
            message: err.to_string(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            duration_ms: 0,
            cancelled: false,
            stop_unconfirmed: false,
        },
        ScriptBackendError::SpawnOrIo(msg) => ScriptExecutionFailure {
            kind: NodeFailureKind::ScriptRuntimeError,
            message: msg,
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            duration_ms: 0,
            cancelled: false,
            stop_unconfirmed: false,
        },
    }
}

/// Executes one dispatched Script workflow node in the background and reports its terminal
/// state back through `callback` on the blocking pool.
#[allow(clippy::too_many_arguments)]
pub(super) async fn drive_script_node(
    agent_runtime: &AgentRuntimeManager,
    pool: &ora_db::RepositoryPool,
    callback: &Arc<dyn WorkflowRunCallback>,
    node_run_id: &WorkflowNodeRunId,
    node: &WorkflowGraphNode,
    context: &ExecutionContext,
    variable_pool: &WorkflowVariablePool,
    backend: &dyn ScriptExecutionBackend,
    attempt_guard: ScriptAttemptGuard,
) {
    let debug_store = ora_db::workflow_debug::WorkflowDebugStore::new(pool.clone());
    let revised = match debug_store.revised_graph(context.run.id.as_ref(), node_run_id.as_ref()) {
        Ok(graph) => graph,
        Err(err) => {
            attempt_guard.finish(Ok(()));
            report_script_failure(
                callback,
                &context.run.id,
                node_run_id,
                NodeFailure::new(
                    NodeFailureKind::ScriptInvalidConfig,
                    format!(
                        "script node `{}` failed to resolve revised debug configuration: {err}",
                        node.id
                    ),
                ),
            )
            .await;
            return;
        }
    };
    let node = revised
        .as_ref()
        .and_then(|graph| graph.execution_node(&node.id))
        .unwrap_or(node);
    let Some(config) = node.script_config.as_ref() else {
        attempt_guard.finish(Ok(()));
        report_script_failure(
            callback,
            &context.run.id,
            node_run_id,
            NodeFailure::new(
                NodeFailureKind::ScriptInvalidConfig,
                format!("script node `{}` is missing scriptConfig", node.id),
            ),
        )
        .await;
        return;
    };

    let inputs = match resolve_script_inputs(config, variable_pool) {
        Ok(inputs) => inputs,
        Err(failure) => {
            attempt_guard.finish(Ok(()));
            report_script_failure(
                callback,
                &context.run.id,
                node_run_id,
                failure.into_node_failure(),
            )
            .await;
            return;
        }
    };

    let workspace_root = match agent_runtime.workspace_cwd(&context.workspace.id) {
        Ok(root) => root,
        Err(err) => {
            attempt_guard.finish(Ok(()));
            report_script_failure(
                callback,
                &context.run.id,
                node_run_id,
                NodeFailure::new(
                    NodeFailureKind::ScriptFileNotFound,
                    format!(
                        "script node `{}` could not resolve workspace cwd: {err}",
                        node.id
                    ),
                ),
            )
            .await;
            return;
        }
    };
    let before =
        super::worktree::capture_completion_baseline(&workspace_root, /*completion*/ None);
    let cancel = attempt_guard.cancel_token();

    let snapshot = match confirmation::prepare_confirmed_script(
        pool,
        context,
        node,
        config,
        &workspace_root,
    ) {
        Ok(snapshot) => snapshot,
        Err(failure) => {
            attempt_guard.finish(Ok(()));
            if !cancel.is_cancelled() {
                report_script_failure(callback, &context.run.id, node_run_id, *failure).await;
            }
            return;
        }
    };
    let isolated = !context.workflow_origin.is_local();
    match execute_prepared_script(
        config,
        &inputs,
        &workspace_root,
        backend,
        cancel.clone(),
        snapshot,
        isolated,
    )
    .await
    {
        Ok(success) => {
            attempt_guard.finish(Ok(()));
            if cancel.is_cancelled() {
                return;
            }
            let after = super::worktree::capture_worktree_snapshot(&workspace_root);
            let file_changes =
                super::worktree::compute_file_changes(before.as_ref(), after.as_ref());
            let callback = callback.clone();
            let run_id = context.run.id.clone();
            let node_run_id = node_run_id.clone();
            let join = tokio::task::spawn_blocking(move || {
                callback.complete_node(
                    &run_id,
                    &node_run_id,
                    Some(success.summary),
                    Some(Value::Object(success.outputs)),
                    /*stop_reason*/ None,
                    file_changes,
                    /*payload_patch*/ None,
                );
            });
            if let Err(err) = join.await {
                ora_warn!("script node completion callback panicked: {err}");
            }
        }
        Err(failure) => {
            if failure.stop_unconfirmed {
                let reason = failure.message.clone();
                attempt_guard.finish(Err(reason));
                if cancel.is_cancelled() {
                    return;
                }
                report_script_failure(
                    callback,
                    &context.run.id,
                    node_run_id,
                    failure.into_node_failure(),
                )
                .await;
                return;
            }
            attempt_guard.finish(Ok(()));
            // A cancelled attempt was already transitioned to Cancelled by the canceller;
            // never report it as a failure or schedule an automatic retry.
            if failure.cancelled || cancel.is_cancelled() {
                return;
            }
            report_script_failure(
                callback,
                &context.run.id,
                node_run_id,
                failure.into_node_failure(),
            )
            .await;
        }
    }
}

async fn report_script_failure(
    callback: &Arc<dyn WorkflowRunCallback>,
    run_id: &ora_domain::WorkflowRunId,
    node_run_id: &WorkflowNodeRunId,
    failure: NodeFailure,
) {
    let callback = callback.clone();
    let run_id = run_id.clone();
    let node_run_id = node_run_id.clone();
    let join = tokio::task::spawn_blocking(move || {
        callback.fail_node(&run_id, &node_run_id, failure);
    });
    if let Err(err) = join.await {
        ora_warn!("script node failure callback panicked: {err}");
    }
}

/// RAII temporary directory for one script attempt; always removed on drop.
pub(super) struct TempScriptDir(PathBuf);

impl TempScriptDir {
    pub(super) fn create() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ora-script-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempScriptDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
