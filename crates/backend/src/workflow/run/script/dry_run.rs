use super::adapter::{self, AdapterError};
use super::backend::{
    ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend, resolve_working_dir,
};
use super::{TempScriptDir, read_structured_output};
use ora_application::{
    NodeFailureKind, ScriptDryRunFieldStatus as DomainFieldStatus, ScriptDryRunSchemaReport,
    ScriptDryRunSchemaStatus as DomainSchemaStatus, ScriptSource, inspect_script_output_schema,
    is_script_loader_env, parse_script_config_for_dry_run,
};
use ora_contracts::{
    DryRunWorkflowScriptRequest, DryRunWorkflowScriptResponse, ScriptDryRunFieldStatus,
    ScriptDryRunOutputFieldCheck, ScriptDryRunSchemaStatus, ScriptDryRunSchemaValidation,
    ScriptDryRunStatus,
};
use ora_domain::WorkflowOrigin;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Tracks active editor-side script dry-runs so the UI can cancel a long-running script and wait
/// until its process tree has exited, without interacting with formal run scheduling.
#[derive(Default)]
pub(crate) struct ScriptDryRunRegistry {
    entries: Mutex<HashMap<String, DryRunEntry>>,
}

enum DryRunEntry {
    Active(ActiveDryRun),
    CancelledBeforeRegistration(Instant),
}

enum RegistrationError {
    Cancelled,
    AlreadyRunning,
}

// Retain cancellation markers beyond the normal request delivery window.
const EARLY_CANCELLATION_TTL: Duration = Duration::from_secs(300);

struct ActiveDryRun {
    cancel: CancellationToken,
    done: watch::Receiver<bool>,
}

struct DryRunGuard {
    registry: Arc<ScriptDryRunRegistry>,
    dry_run_id: String,
    cancel: CancellationToken,
    done_tx: watch::Sender<bool>,
}

impl DryRunGuard {
    /// Shares cancellation with the execution backend.
    fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

impl Drop for DryRunGuard {
    fn drop(&mut self) {
        let _ = self.done_tx.send(true);
        self.registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.dry_run_id);
    }
}

impl ScriptDryRunRegistry {
    /// Serializes registration against both active and early cancellation.
    fn register(self: &Arc<Self>, dry_run_id: String) -> Result<DryRunGuard, RegistrationError> {
        let mut entries = self.live_entries();
        match entries.get(&dry_run_id) {
            Some(DryRunEntry::Active(_)) => return Err(RegistrationError::AlreadyRunning),
            Some(DryRunEntry::CancelledBeforeRegistration(_)) => {
                return Err(RegistrationError::Cancelled);
            }
            None => {}
        }
        let cancel = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(false);
        entries.insert(
            dry_run_id.clone(),
            DryRunEntry::Active(ActiveDryRun {
                cancel: cancel.clone(),
                done: done_rx,
            }),
        );
        Ok(DryRunGuard {
            registry: self.clone(),
            dry_run_id,
            cancel,
            done_tx,
        })
    }

    /// Removes expired cancellation markers without retaining an unbounded history of old runs.
    fn live_entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, DryRunEntry>> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|_, entry| match entry {
            DryRunEntry::Active(_) => true,
            DryRunEntry::CancelledBeforeRegistration(at) => at.elapsed() < EARLY_CANCELLATION_TTL,
        });
        entries
    }

    /// Records an early cancellation or waits for an active run's process teardown.
    pub(crate) async fn cancel_and_wait(&self, dry_run_id: &str) -> bool {
        if dry_run_id.is_empty() {
            return false;
        }
        let mut done = {
            let mut entries = self.live_entries();
            match entries.get(dry_run_id) {
                Some(DryRunEntry::Active(entry)) => {
                    entry.cancel.cancel();
                    entry.done.clone()
                }
                _ => {
                    entries.insert(
                        dry_run_id.to_owned(),
                        DryRunEntry::CancelledBeforeRegistration(Instant::now()),
                    );
                    return true;
                }
            }
        };
        let _ = done.wait_for(|finished| *finished).await;
        true
    }
}

/// Executes one stateless single-node script dry-run against `backend`, preserving raw
/// `ORA_OUTPUT_FILE` JSON even when declared output Schema validation fails.
pub(crate) async fn execute_script_dry_run(
    request: DryRunWorkflowScriptRequest,
    origin: WorkflowOrigin,
    workspace_cwd: Option<Result<PathBuf, String>>,
    backend: &dyn ScriptExecutionBackend,
    registry: &Arc<ScriptDryRunRegistry>,
) -> DryRunWorkflowScriptResponse {
    let dry_run_id = request.dry_run_id.trim().to_owned();
    if dry_run_id.is_empty() {
        return failed_response(
            dry_run_id,
            NodeFailureKind::ScriptInvalidConfig,
            "dryRunId must not be blank".to_owned(),
        );
    }
    let guard = match registry.register(dry_run_id.clone()) {
        Ok(guard) => guard,
        Err(RegistrationError::Cancelled) => {
            return map_backend_error_response(dry_run_id, ScriptBackendError::Cancelled);
        }
        Err(RegistrationError::AlreadyRunning) => {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptInvalidConfig,
                "dryRunId is already running".to_owned(),
            );
        }
    };

    let config = match parse_script_config_for_dry_run(&request.script_config) {
        Ok(config) => config,
        Err(err) => {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptInvalidConfig,
                err.to_string(),
            );
        }
    };

    if !origin.is_local() {
        if matches!(config.source, ScriptSource::WorkspaceFile { .. }) {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptInvalidConfig,
                "Imported workflows and workflows with unknown origin can only dry-run inline scripts. Workspace file contents are not previewed and confirmed.".to_owned(),
            );
        }
        if let Some(name) = config.env.keys().find(|name| is_script_loader_env(name)) {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptInvalidConfig,
                format!(
                    "environment variable `{name}` can load code and is not allowed for this workflow's dry-run"
                ),
            );
        }
    }

    let inputs = match parse_mock_inputs(&request.mock_inputs) {
        Ok(map) => map,
        Err(msg) => {
            return failed_response(dry_run_id, NodeFailureKind::ScriptInvalidConfig, msg);
        }
    };

    let temp_dir = match TempScriptDir::create() {
        Ok(dir) => dir,
        Err(err) => {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptRuntimeError,
                format!("failed to create temporary script directory: {err}"),
            );
        }
    };

    let (workspace_root, cwd) = match workspace_cwd {
        Some(Ok(root)) => match resolve_working_dir(&root, config.working_dir.as_deref()) {
            Ok(cwd) => (root, cwd),
            Err(err) => {
                return failed_response(
                    dry_run_id,
                    NodeFailureKind::ScriptFileNotFound,
                    err.to_string(),
                );
            }
        },
        Some(Err(err)) => {
            return failed_response(dry_run_id, NodeFailureKind::ScriptFileNotFound, err);
        }
        None => {
            if matches!(config.source, ScriptSource::WorkspaceFile { .. })
                || config.working_dir.is_some()
            {
                return failed_response(
                    dry_run_id,
                    NodeFailureKind::ScriptInvalidConfig,
                    "workspaceId is required when running workspaceFile scripts or specifying workingDir"
                        .to_string(),
                );
            }
            let temporary_cwd = temp_dir.path().join("cwd");
            if let Err(err) = std::fs::create_dir(&temporary_cwd) {
                return failed_response(
                    dry_run_id,
                    NodeFailureKind::ScriptRuntimeError,
                    format!("failed to create temporary dry-run working directory: {err}"),
                );
            }
            (temporary_cwd.clone(), temporary_cwd)
        }
    };

    let adapter = adapter::adapter_for(config.runtime);
    let invocation =
        match adapter.prepare_invocation(&config, &inputs, &workspace_root, temp_dir.path()) {
            Ok(inv) => inv,
            Err(err) => {
                let kind = match &err {
                    AdapterError::InterpreterNotFound { .. } => {
                        NodeFailureKind::ScriptInterpreterNotFound
                    }
                    AdapterError::FileNotFound { .. }
                    | AdapterError::FileEscapesWorkspace { .. } => {
                        NodeFailureKind::ScriptFileNotFound
                    }
                    AdapterError::TempIo(_) => NodeFailureKind::ScriptRuntimeError,
                };
                return failed_response(dry_run_id, kind, err.to_string());
            }
        };

    let output_file = invocation.output_file.clone();
    let backend_request = ScriptBackendRequest {
        invocation,
        cwd,
        explicit_env: config.env.clone(),
        timeout: Duration::from_millis(config.timeout_ms),
    };

    let raw = match backend.execute(backend_request, guard.cancel_token()).await {
        Ok(raw) => raw,
        Err(err) => return map_backend_error_response(dry_run_id, err),
    };
    drop(guard);

    let duration_ms = i64::try_from(raw.duration_ms).unwrap_or(i64::MAX);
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
        return DryRunWorkflowScriptResponse {
            dry_run_id,
            status: ScriptDryRunStatus::Failed,
            failure_kind: Some(failure_kind_wire(NodeFailureKind::ScriptNonZeroExit)),
            failure_message: Some(detail),
            stdout: raw.stdout,
            stderr: raw.stderr,
            stdout_truncated: raw.stdout_truncated,
            stderr_truncated: raw.stderr_truncated,
            exit_code: Some(raw.exit_code),
            duration_ms,
            raw_output: None,
            schema_validation: empty_schema_validation(ScriptDryRunSchemaStatus::NotDeclared, None),
        };
    }

    let raw_output = match read_structured_output(&output_file) {
        Ok(value) => value,
        Err(msg) => {
            return DryRunWorkflowScriptResponse {
                dry_run_id,
                status: ScriptDryRunStatus::SchemaMismatch,
                failure_kind: Some(failure_kind_wire(
                    NodeFailureKind::ScriptOutputSchemaMismatch,
                )),
                failure_message: Some(msg.clone()),
                stdout: raw.stdout,
                stderr: raw.stderr,
                stdout_truncated: raw.stdout_truncated,
                stderr_truncated: raw.stderr_truncated,
                exit_code: Some(raw.exit_code),
                duration_ms,
                raw_output: None,
                schema_validation: empty_schema_validation(
                    ScriptDryRunSchemaStatus::Invalid,
                    Some(msg),
                ),
            };
        }
    };

    let report = inspect_script_output_schema(&config, raw_output.as_ref());
    let raw_output_json = raw_output
        .as_ref()
        .and_then(|value| serde_json::to_string_pretty(value).ok());
    let schema_invalid = report.status == DomainSchemaStatus::Invalid;
    let schema_message = report.message.clone();
    let schema_validation = map_schema_report(report);

    DryRunWorkflowScriptResponse {
        dry_run_id,
        status: if schema_invalid {
            ScriptDryRunStatus::SchemaMismatch
        } else {
            ScriptDryRunStatus::Succeeded
        },
        failure_kind: schema_invalid
            .then(|| failure_kind_wire(NodeFailureKind::ScriptOutputSchemaMismatch)),
        failure_message: if schema_invalid { schema_message } else { None },
        stdout: raw.stdout,
        stderr: raw.stderr,
        stdout_truncated: raw.stdout_truncated,
        stderr_truncated: raw.stderr_truncated,
        exit_code: Some(raw.exit_code),
        duration_ms,
        raw_output: raw_output_json,
        schema_validation,
    }
}

fn parse_mock_inputs(raw: &str) -> Result<Map<String, Value>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_str(trimmed)
        .map_err(|err| format!("mockInputs is not valid JSON: {err}"))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err("mockInputs must be a JSON object".to_string()),
    }
}

fn map_backend_error_response(
    dry_run_id: String,
    err: ScriptBackendError,
) -> DryRunWorkflowScriptResponse {
    match err {
        ScriptBackendError::TimedOut {
            timeout_ms,
            stdout,
            stderr,
        } => DryRunWorkflowScriptResponse {
            dry_run_id,
            status: ScriptDryRunStatus::TimedOut,
            failure_kind: Some(failure_kind_wire(NodeFailureKind::ScriptTimeout)),
            failure_message: Some(format!("script execution timed out after {timeout_ms}ms")),
            stdout,
            stderr,
            stdout_truncated: false,
            stderr_truncated: false,
            exit_code: None,
            duration_ms: i64::try_from(timeout_ms).unwrap_or(i64::MAX),
            raw_output: None,
            schema_validation: empty_schema_validation(ScriptDryRunSchemaStatus::NotDeclared, None),
        },
        ScriptBackendError::Cancelled => DryRunWorkflowScriptResponse {
            dry_run_id,
            status: ScriptDryRunStatus::Cancelled,
            failure_kind: None,
            failure_message: Some("script dry-run was cancelled".to_string()),
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            exit_code: None,
            duration_ms: 0,
            raw_output: None,
            schema_validation: empty_schema_validation(ScriptDryRunSchemaStatus::NotDeclared, None),
        },
        ScriptBackendError::TreeTerminationUnconfirmed(msg) => {
            failed_response(dry_run_id, NodeFailureKind::ScriptStopUnconfirmed, msg)
        }
        ScriptBackendError::WorkingDirEscapesWorkspace { .. }
        | ScriptBackendError::WorkingDirNotFound { .. } => failed_response(
            dry_run_id,
            NodeFailureKind::ScriptFileNotFound,
            err.to_string(),
        ),
        ScriptBackendError::SpawnOrIo(msg) => {
            failed_response(dry_run_id, NodeFailureKind::ScriptRuntimeError, msg)
        }
    }
}

fn failed_response(
    dry_run_id: String,
    kind: NodeFailureKind,
    message: String,
) -> DryRunWorkflowScriptResponse {
    DryRunWorkflowScriptResponse {
        dry_run_id,
        status: ScriptDryRunStatus::Failed,
        failure_kind: Some(failure_kind_wire(kind)),
        failure_message: Some(message),
        stdout: String::new(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        exit_code: None,
        duration_ms: 0,
        raw_output: None,
        schema_validation: empty_schema_validation(ScriptDryRunSchemaStatus::NotDeclared, None),
    }
}

fn empty_schema_validation(
    status: ScriptDryRunSchemaStatus,
    message: Option<String>,
) -> ScriptDryRunSchemaValidation {
    ScriptDryRunSchemaValidation {
        status,
        message,
        fields: Vec::new(),
    }
}

fn map_schema_report(report: ScriptDryRunSchemaReport) -> ScriptDryRunSchemaValidation {
    ScriptDryRunSchemaValidation {
        status: match report.status {
            DomainSchemaStatus::NotDeclared => ScriptDryRunSchemaStatus::NotDeclared,
            DomainSchemaStatus::Valid => ScriptDryRunSchemaStatus::Valid,
            DomainSchemaStatus::Invalid => ScriptDryRunSchemaStatus::Invalid,
        },
        message: report.message,
        fields: report
            .fields
            .into_iter()
            .map(|field| ScriptDryRunOutputFieldCheck {
                name: field.name,
                status: match field.status {
                    DomainFieldStatus::Matched => ScriptDryRunFieldStatus::Matched,
                    DomainFieldStatus::Missing => ScriptDryRunFieldStatus::Missing,
                    DomainFieldStatus::TypeMismatch => ScriptDryRunFieldStatus::TypeMismatch,
                    DomainFieldStatus::Extra => ScriptDryRunFieldStatus::Extra,
                },
                declared_type: field.declared_type,
                inferred_type: field.inferred_type,
                syncable: field.syncable,
                skip_reason: field.skip_reason,
            })
            .collect(),
    }
}

fn failure_kind_wire(kind: NodeFailureKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "script_runtime_error".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::run::script::{LocalProcessBackend, RawProcessOutput, probe_interpreter};
    use ora_application::ScriptRuntime;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::future::Future;
    use std::pin::Pin;

    struct FakeBackend {
        handler: Box<
            dyn Fn(
                    ScriptBackendRequest,
                    CancellationToken,
                ) -> Pin<
                    Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send>,
                > + Send
                + Sync,
        >,
    }

    impl ScriptExecutionBackend for FakeBackend {
        fn execute<'a>(
            &'a self,
            request: ScriptBackendRequest,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
        {
            (self.handler)(request, cancel)
        }
    }

    #[tokio::test]
    async fn dry_run_preserves_raw_output_and_field_checks_on_schema_mismatch() {
        let backend = FakeBackend {
            handler: Box::new(|req, _cancel| {
                Box::pin(async move {
                    std::fs::write(
                        &req.invocation.output_file,
                        r#"{"result": 42, "extraTags": ["a", "b"], "stdout": "ignored"}"#,
                    )
                    .expect("write output file");
                    Ok(RawProcessOutput {
                        stdout: "debug log\n".to_string(),
                        stderr: String::new(),
                        stdout_truncated: false,
                        stderr_truncated: false,
                        exit_code: 0,
                        duration_ms: 17,
                    })
                })
            }),
        };
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "dry-1".to_string(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "python",
                    "source": { "kind": "inline", "code": "def main(inputs): return {}" },
                    "inputs": [{ "name": "q", "variableSelector": [] }],
                    "outputs": [{ "name": "result", "valueType": "string" }]
                })
                .to_string(),
                mock_inputs: r#"{"q": "hello"}"#.to_string(),
            },
            WorkflowOrigin::Unknown,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;

        assert_eq!(response.dry_run_id, "dry-1");
        assert_eq!(response.status, ScriptDryRunStatus::SchemaMismatch);
        assert_eq!(
            response.failure_kind.as_deref(),
            Some("script_output_schema_mismatch")
        );
        assert_eq!(response.stdout, "debug log\n");
        assert_eq!(response.exit_code, Some(0));
        assert_eq!(response.duration_ms, 17);
        assert!(response.raw_output.is_some());
        assert_eq!(
            response.schema_validation.status,
            ScriptDryRunSchemaStatus::Invalid
        );
        let result_field = response
            .schema_validation
            .fields
            .iter()
            .find(|f| f.name == "result")
            .expect("result field");
        assert_eq!(result_field.status, ScriptDryRunFieldStatus::TypeMismatch);
        assert_eq!(result_field.inferred_type.as_deref(), Some("number"));
        assert!(result_field.syncable);

        let extra_tags = response
            .schema_validation
            .fields
            .iter()
            .find(|f| f.name == "extraTags")
            .expect("extraTags field");
        assert_eq!(extra_tags.status, ScriptDryRunFieldStatus::Extra);
        assert_eq!(extra_tags.inferred_type.as_deref(), Some("array[string]"));
        assert!(extra_tags.syncable);

        let reserved = response
            .schema_validation
            .fields
            .iter()
            .find(|f| f.name == "stdout")
            .expect("stdout field");
        assert!(!reserved.syncable);
        assert!(reserved.skip_reason.is_some());
    }

    #[tokio::test]
    async fn dry_run_rejects_workspace_file_without_workspace_id() {
        let backend = LocalProcessBackend;
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "dry-2".to_string(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "python",
                    "source": { "kind": "workspaceFile", "path": "scripts/run.py" }
                })
                .to_string(),
                mock_inputs: "{}".to_string(),
            },
            WorkflowOrigin::Local,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;

        assert_eq!(response.status, ScriptDryRunStatus::Failed);
        assert_eq!(
            response.failure_kind.as_deref(),
            Some("script_invalid_config")
        );
    }

    #[tokio::test]
    async fn dry_run_rejects_non_object_mock_inputs() {
        let backend = LocalProcessBackend;
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "dry-3".to_string(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "python",
                    "source": { "kind": "inline", "code": "def main(inputs): return {}" }
                })
                .to_string(),
                mock_inputs: "[1, 2, 3]".to_string(),
            },
            WorkflowOrigin::Unknown,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;

        assert_eq!(response.status, ScriptDryRunStatus::Failed);
        assert_eq!(
            response.failure_kind.as_deref(),
            Some("script_invalid_config")
        );
    }

    #[tokio::test]
    async fn dry_run_can_be_cancelled_via_registry() {
        let started = Arc::new(tokio::sync::Notify::new());
        let started_for_backend = started.clone();
        let backend = FakeBackend {
            handler: Box::new(move |_req, cancel| {
                let started = started_for_backend.clone();
                Box::pin(async move {
                    started.notify_one();
                    cancel.cancelled().await;
                    Err(ScriptBackendError::Cancelled)
                })
            }),
        };
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let registry_for_cancel = registry.clone();

        let task = tokio::spawn(async move {
            execute_script_dry_run(
                DryRunWorkflowScriptRequest {
                    dry_run_id: "dry-cancel".to_string(),
                    workflow_id: None,
                    workspace_id: None,
                    script_config: json!({
                        "runtime": "python",
                        "source": { "kind": "inline", "code": "def main(inputs): return {}" }
                    })
                    .to_string(),
                    mock_inputs: "{}".to_string(),
                },
                WorkflowOrigin::Unknown,
                /*workspace_cwd*/ None,
                &backend,
                &registry,
            )
            .await
        });

        started.notified().await;
        let cancelled = registry_for_cancel.cancel_and_wait("dry-cancel").await;
        assert!(cancelled);
        let response = task.await.expect("dry run task");
        assert_eq!(response.status, ScriptDryRunStatus::Cancelled);
    }

    /// A stop request that arrives first prevents the matching run from reaching the backend.
    #[tokio::test]
    async fn dry_run_cancelled_before_registration_never_executes() {
        let registry = Arc::new(ScriptDryRunRegistry::default());
        assert!(registry.cancel_and_wait("early-stop").await);
        let backend = FakeBackend {
            handler: Box::new(|_, _| panic!("a cancelled dry-run must not start")),
        };
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "early-stop".to_owned(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "javascript",
                    "source": { "kind": "inline", "code": "function main() { return {}; }" }
                })
                .to_string(),
                mock_inputs: "{}".to_owned(),
            },
            WorkflowOrigin::Unknown,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;
        assert_eq!(response.status, ScriptDryRunStatus::Cancelled);
    }

    /// Restricted origins reject both forms of implicit code loading before invoking a process.
    #[tokio::test]
    async fn dry_run_rejects_implicit_code_loading_for_restricted_origins() {
        let workspace = tempfile::tempdir().unwrap();
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let backend = FakeBackend {
            handler: Box::new(|_, _| panic!("a restricted dry-run must not start")),
        };
        for origin in [WorkflowOrigin::Unknown, WorkflowOrigin::FileImport] {
            for (source, env, expected) in [
                (
                    json!({ "kind": "workspaceFile", "path": "script.js" }),
                    json!({}),
                    "only dry-run inline scripts",
                ),
                (
                    json!({ "kind": "inline", "code": "function main() { return {}; }" }),
                    json!({ "node_options": "blocked" }),
                    "node_options",
                ),
            ] {
                let response = execute_script_dry_run(
                    DryRunWorkflowScriptRequest {
                        dry_run_id: "restricted".to_owned(),
                        workflow_id: None,
                        workspace_id: Some("workspace".to_owned()),
                        script_config: json!({
                            "runtime": "javascript",
                            "source": source,
                            "env": env
                        })
                        .to_string(),
                        mock_inputs: "{}".to_owned(),
                    },
                    origin,
                    Some(Ok(workspace.path().to_path_buf())),
                    &backend,
                    &registry,
                )
                .await;
                assert_eq!(
                    response.failure_kind.as_deref(),
                    Some("script_invalid_config")
                );
                assert!(response.failure_message.unwrap().contains(expected));
            }
        }
    }

    #[tokio::test]
    async fn dry_run_executes_real_javascript_script_end_to_end() {
        if probe_interpreter(ScriptRuntime::JavaScript).is_err() {
            return;
        }
        let backend = LocalProcessBackend;
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "dry-js".to_string(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "javascript",
                    "source": {
                        "kind": "inline",
                        "code": "async function main(inputs) {\n  console.log('hi ' + inputs.name);\n  return { greeting: 'hello ' + inputs.name, count: 2 };\n}\n"
                    },
                    "outputs": [
                        { "name": "greeting", "valueType": "string" },
                        { "name": "count", "valueType": "number" }
                    ]
                })
                .to_string(),
                mock_inputs: r#"{"name": "ora"}"#.to_string(),
            },
            WorkflowOrigin::Unknown,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;

        assert_eq!(response.status, ScriptDryRunStatus::Succeeded);
        assert_eq!(response.exit_code, Some(0));
        assert!(response.stdout.contains("hi ora"));
        assert_eq!(
            response.schema_validation.status,
            ScriptDryRunSchemaStatus::Valid
        );
        let parsed: Value =
            serde_json::from_str(response.raw_output.as_deref().expect("raw output"))
                .expect("valid json");
        assert_eq!(parsed, json!({ "greeting": "hello ora", "count": 2 }));
    }
}
