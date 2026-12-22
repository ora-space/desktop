use super::backend::{ScriptBackendError, ScriptExecutionBackend};
use super::dry_run_registry::{RegistrationError, ScriptDryRunRegistry};
use super::{
    ScriptExecutionFailure, ScriptLaunch, ScriptProcessAttempt, map_backend_error,
    run_script_process,
};
use ora_application::{
    NodeFailureKind, ScriptDryRunFieldStatus as DomainFieldStatus, ScriptDryRunSchemaReport,
    ScriptDryRunSchemaStatus as DomainSchemaStatus, ScriptSource, inspect_script_output_schema,
    parse_script_config_for_dry_run, validate_script_environment,
};
use ora_contracts::{
    DryRunWorkflowScriptRequest, DryRunWorkflowScriptResponse, ScriptDryRunFieldStatus,
    ScriptDryRunOutputFieldCheck, ScriptDryRunSchemaStatus, ScriptDryRunSchemaValidation,
    ScriptDryRunStatus,
};
use ora_domain::WorkflowOrigin;
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// Executes one stateless single-node script dry-run against `backend`, preserving raw
/// `ORA_OUTPUT_FILE` JSON even when declared output Schema validation fails.
#[cfg(test)]
pub(crate) async fn execute_script_dry_run(
    request: DryRunWorkflowScriptRequest,
    origin: WorkflowOrigin,
    workspace_cwd: Option<Result<PathBuf, String>>,
    backend: &dyn ScriptExecutionBackend,
    registry: &Arc<ScriptDryRunRegistry>,
) -> DryRunWorkflowScriptResponse {
    execute_script_dry_run_admitted(
        request,
        origin,
        workspace_cwd,
        backend,
        registry,
        None,
        None,
    )
    .await
}

/// A physical dry-run reservation is released only after the actual script process settles.
struct DryRunAdmission {
    reservations: Option<super::ScriptReservations>,
    unscoped: Option<crate::worktree_admission::UnscopedUpdateWork>,
    started: bool,
    confirmed: bool,
}

impl Drop for DryRunAdmission {
    fn drop(&mut self) {
        if self.started && !self.confirmed {
            if let Some(reservations) = self.reservations.take() {
                reservations.retain(None);
            }
            if let Some(unscoped) = self.unscoped.take() {
                unscoped.retain_until_confirmed(None);
            }
        }
    }
}

pub(in crate::workflow::run) async fn execute_script_dry_run_admitted(
    request: DryRunWorkflowScriptRequest,
    origin: WorkflowOrigin,
    workspace_cwd: Option<Result<PathBuf, String>>,
    backend: &dyn ScriptExecutionBackend,
    registry: &Arc<ScriptDryRunRegistry>,
    reservation: Option<super::ScriptReservations>,
    unscoped: Option<crate::worktree_admission::UnscopedUpdateWork>,
) -> DryRunWorkflowScriptResponse {
    let mut reservation = Some(DryRunAdmission {
        reservations: reservation,
        unscoped,
        started: false,
        confirmed: false,
    });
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
            return map_attempt_failure(
                dry_run_id,
                map_backend_error(ScriptBackendError::Cancelled),
            );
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

    if !origin.is_local() && matches!(config.source, ScriptSource::WorkspaceFile { .. }) {
        return failed_response(
            dry_run_id,
            NodeFailureKind::ScriptInvalidConfig,
            "Imported workflows and workflows with unknown origin can only dry-run inline scripts. Workspace file contents are not previewed and confirmed.".to_owned(),
        );
    }
    // The editor operates on an unsaved draft and identifies the node in the surrounding panel.
    if let Err(error) =
        validate_script_environment(origin, &dry_run_id, "Mock dry-run", &config.env)
    {
        return failed_response(
            dry_run_id,
            NodeFailureKind::ScriptInvalidConfig,
            error.to_string(),
        );
    }

    let inputs = match parse_mock_inputs(&request.mock_inputs) {
        Ok(map) => map,
        Err(msg) => {
            return failed_response(dry_run_id, NodeFailureKind::ScriptInvalidConfig, msg);
        }
    };

    let workspace_root = match workspace_cwd {
        Some(Ok(root)) => Some(root),
        Some(Err(err)) => {
            return failed_response(dry_run_id, NodeFailureKind::ScriptFileNotFound, err);
        }
        None if matches!(config.source, ScriptSource::WorkspaceFile { .. })
            || config.working_dir.is_some() =>
        {
            return failed_response(
                dry_run_id,
                NodeFailureKind::ScriptInvalidConfig,
                "workspaceId is required when running workspaceFile scripts or specifying workingDir"
                    .to_owned(),
            );
        }
        None => None,
    };
    let launch = if origin.is_local() {
        ScriptLaunch::Local {
            workspace_root: workspace_root.as_deref(),
        }
    } else {
        ScriptLaunch::Restricted {
            workspace_root: workspace_root.as_deref(),
            snapshot: None,
        }
    };
    if let Some(reservation) = &mut reservation {
        reservation.started = true;
    }
    let (physical, pathless) = reservation.as_mut().map_or((None, None), |guard| {
        (guard.reservations.as_mut(), guard.unscoped.as_ref())
    });
    let ScriptProcessAttempt { raw, output } = match run_script_process(
        &config,
        &inputs,
        launch,
        backend,
        guard.cancel_token(),
        physical,
        pathless,
    )
    .await
    {
        Ok(attempt) => attempt,
        Err(failure) => {
            if let Some(reservation) = &mut reservation {
                reservation.confirmed = !failure.stop_unconfirmed;
                if let Some(confirmation) = failure.stop_confirmation.clone()
                    && let Some(reservations) = reservation.reservations.take()
                {
                    reservations.retain(Some(confirmation));
                }
                if let Some(confirmation) = failure.stop_confirmation.clone()
                    && let Some(unscoped) = reservation.unscoped.take()
                {
                    unscoped.retain_until_confirmed(Some(confirmation));
                }
            }
            return map_attempt_failure(dry_run_id, failure);
        }
    };
    if let Some(reservation) = &mut reservation {
        reservation.confirmed = true;
    }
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

    let raw_output = match output {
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

/// Translates shared attempt failures into editor-facing statuses.
fn map_attempt_failure(
    dry_run_id: String,
    failure: ScriptExecutionFailure,
) -> DryRunWorkflowScriptResponse {
    let (status, failure_kind, failure_message) = if failure.cancelled {
        (
            ScriptDryRunStatus::Cancelled,
            None,
            "script dry-run was cancelled".to_owned(),
        )
    } else if failure.kind == NodeFailureKind::ScriptTimeout {
        (
            ScriptDryRunStatus::TimedOut,
            Some(failure_kind_wire(failure.kind)),
            failure.message,
        )
    } else {
        (
            ScriptDryRunStatus::Failed,
            Some(failure_kind_wire(failure.kind)),
            failure.message,
        )
    };
    DryRunWorkflowScriptResponse {
        dry_run_id,
        status,
        failure_kind,
        failure_message: Some(failure_message),
        stdout: failure.stdout,
        stderr: failure.stderr,
        stdout_truncated: false,
        stderr_truncated: false,
        exit_code: failure.exit_code,
        duration_ms: i64::try_from(failure.duration_ms).unwrap_or(i64::MAX),
        raw_output: None,
        schema_validation: empty_schema_validation(ScriptDryRunSchemaStatus::NotDeclared, None),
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
    use crate::workflow::run::script::{
        LocalProcessBackend, RawProcessOutput, ScriptBackendRequest, probe_interpreter,
    };
    use ora_application::ScriptRuntime;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::future::Future;
    use std::pin::Pin;
    use tokio_util::sync::CancellationToken;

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
    async fn dry_run_rejects_blank_id_and_custom_cwd_without_workspace() {
        let backend = FakeBackend {
            handler: Box::new(|_, _| panic!("invalid requests must not start a process")),
        };
        let registry = Arc::new(ScriptDryRunRegistry::default());
        for (id, expected_message) in [
            (" \t ", "dryRunId must not be blank"),
            ("custom-cwd", "workspaceId is required"),
        ] {
            let response = execute_script_dry_run(
                DryRunWorkflowScriptRequest {
                    dry_run_id: id.to_owned(),
                    workflow_id: None,
                    workspace_id: None,
                    script_config: json!({
                        "runtime": "javascript",
                        "source": { "kind": "inline", "code": "function main() { return {}; }" },
                        "workingDir": "subdir"
                    })
                    .to_string(),
                    mock_inputs: "{}".to_owned(),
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
            assert!(response.failure_message.unwrap().contains(expected_message));
        }
    }

    #[tokio::test]
    async fn dry_run_can_be_cancelled_via_registry() {
        let started = Arc::new(tokio::sync::Notify::new());
        let started_for_backend = started.clone();
        let finish_teardown = Arc::new(tokio::sync::Notify::new());
        let finish_for_backend = finish_teardown.clone();
        let backend = FakeBackend {
            handler: Box::new(move |_req, cancel| {
                let started = started_for_backend.clone();
                let finish_teardown = finish_for_backend.clone();
                Box::pin(async move {
                    started.notify_one();
                    cancel.cancelled().await;
                    finish_teardown.notified().await;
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
        let mut cancellation = std::pin::pin!(registry_for_cancel.cancel_and_wait("dry-cancel"));
        assert!(
            std::future::poll_fn(|cx| {
                std::task::Poll::Ready(cancellation.as_mut().poll(cx).is_pending())
            })
            .await
        );
        finish_teardown.notify_one();
        assert!(cancellation.await);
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
                    json!({ "APP_MODE": "demo", "REPORT_FORMAT": "csv" }),
                    "APP_MODE",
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
                let message = response.failure_message.unwrap();
                assert!(message.contains(expected));
                if expected == "APP_MODE" {
                    assert!(message.contains("REPORT_FORMAT"));
                }
            }
        }
    }

    /// Restricted-origin inline dry-runs keep the host-injected allowlisted `PATH` when the node
    /// itself does not configure a custom `PATH` in `scriptConfig.env`.
    #[tokio::test]
    async fn dry_run_preserves_host_path_for_restricted_inline_script() {
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let backend = FakeBackend {
            handler: Box::new(|req, _| {
                Box::pin(async move {
                    let spec = LocalProcessBackend::build_spec_with_host_env(
                        &req,
                        [
                            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                            ("SECRET_TOKEN".to_owned(), "do-not-leak".to_owned()),
                        ],
                    );
                    let envs: std::collections::BTreeMap<String, String> = spec
                        .envs()
                        .map(|(k, v)| {
                            (
                                k.to_string_lossy().into_owned(),
                                v.to_string_lossy().into_owned(),
                            )
                        })
                        .collect();
                    assert_eq!(envs.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
                    assert!(!envs.contains_key("SECRET_TOKEN"));
                    assert!(!envs.contains_key("APP_MODE"));
                    std::fs::write(&req.invocation.output_file, r#"{"ok": true}"#)
                        .expect("write output");
                    Ok(RawProcessOutput {
                        stdout: String::new(),
                        stderr: String::new(),
                        stdout_truncated: false,
                        stderr_truncated: false,
                        exit_code: 0,
                        duration_ms: 1,
                    })
                })
            }),
        };
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "host-path".to_owned(),
                workflow_id: None,
                workspace_id: None,
                script_config: json!({
                    "runtime": "javascript",
                    "source": { "kind": "inline", "code": "function main() { return { ok: true }; }" }
                })
                .to_string(),
                mock_inputs: "{}".to_owned(),
            },
            WorkflowOrigin::FileImport,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;
        assert_eq!(response.status, ScriptDryRunStatus::Succeeded);
    }

    /// Local workflows pass their declared custom `env` through to the script backend.
    #[tokio::test]
    async fn dry_run_passes_custom_env_for_local_workflow() {
        let registry = Arc::new(ScriptDryRunRegistry::default());
        let backend = FakeBackend {
            handler: Box::new(|req, _| {
                Box::pin(async move {
                    assert_eq!(
                        req.explicit_env.get("APP_MODE").map(String::as_str),
                        Some("demo")
                    );
                    std::fs::write(&req.invocation.output_file, r#"{"ok": true}"#)
                        .expect("write output");
                    Ok(RawProcessOutput {
                        stdout: String::new(),
                        stderr: String::new(),
                        stdout_truncated: false,
                        stderr_truncated: false,
                        exit_code: 0,
                        duration_ms: 1,
                    })
                })
            }),
        };
        let response = execute_script_dry_run(
            DryRunWorkflowScriptRequest {
                dry_run_id: "local-custom-env".to_owned(),
                workflow_id: Some("local-workflow".to_owned()),
                workspace_id: None,
                script_config: json!({
                    "runtime": "javascript",
                    "source": { "kind": "inline", "code": "function main() { return { ok: true }; }" },
                    "env": { "APP_MODE": "demo" }
                })
                .to_string(),
                mock_inputs: "{}".to_owned(),
            },
            WorkflowOrigin::Local,
            /*workspace_cwd*/ None,
            &backend,
            &registry,
        )
        .await;
        assert_eq!(response.status, ScriptDryRunStatus::Succeeded);
    }

    /// Uses the same interpreter isolation as formal runs for restricted origins only.
    #[tokio::test]
    async fn dry_run_isolates_python_for_restricted_origins() {
        if probe_interpreter(ScriptRuntime::Python).is_err() {
            return;
        }
        let registry = Arc::new(ScriptDryRunRegistry::default());
        for origin in [
            WorkflowOrigin::Unknown,
            WorkflowOrigin::FileImport,
            WorkflowOrigin::Local,
        ] {
            let isolated = !origin.is_local();
            let backend = FakeBackend {
                handler: Box::new(move |req, _| {
                    Box::pin(async move {
                        assert_eq!(req.invocation.args.iter().any(|arg| arg == "-I"), isolated);
                        Ok(RawProcessOutput {
                            stdout: String::new(),
                            stderr: String::new(),
                            stdout_truncated: false,
                            stderr_truncated: false,
                            exit_code: 0,
                            duration_ms: 1,
                        })
                    })
                }),
            };
            let response = execute_script_dry_run(
                DryRunWorkflowScriptRequest {
                    dry_run_id: "python-isolation".to_owned(),
                    workflow_id: None,
                    workspace_id: None,
                    script_config: json!({
                        "runtime": "python",
                        "source": { "kind": "inline", "code": "def main(inputs): return {}" }
                    })
                    .to_string(),
                    mock_inputs: "{}".to_owned(),
                },
                origin,
                /*workspace_cwd*/ None,
                &backend,
                &registry,
            )
            .await;
            assert_eq!(response.status, ScriptDryRunStatus::Succeeded);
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
