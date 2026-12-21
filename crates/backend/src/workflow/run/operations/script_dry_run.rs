use super::WorkflowRuns;
use crate::error::BackendError;
use crate::repository_work::spawn_repository_work;
use ora_application::WorkflowRepository;
use ora_contracts::{
    CancelWorkflowScriptDryRunRequest, CancelWorkflowScriptDryRunResponse,
    DryRunWorkflowScriptRequest, DryRunWorkflowScriptResponse,
};
use ora_db::SqliteWorkflowRepository;
use ora_domain::{WorkflowId, WorkflowOrigin};

impl WorkflowRuns {
    /// Runs an unsaved script node configuration against mock inputs without persisting a run.
    pub async fn dry_run_script(
        &self,
        request: DryRunWorkflowScriptRequest,
    ) -> Result<DryRunWorkflowScriptResponse, BackendError> {
        let origin = match request.workflow_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => {
                let repository = SqliteWorkflowRepository::new(self.pool.clone());
                let id = WorkflowId::new(id.to_owned());
                spawn_repository_work(move || {
                    repository
                        .find_workflow(&id)
                        .map(|workflow| {
                            workflow.map_or(WorkflowOrigin::Unknown, |workflow| workflow.origin)
                        })
                        .map_err(|err| {
                            BackendError::internal("failed to load dry-run workflow origin", err)
                        })
                })
                .await?
            }
            None => WorkflowOrigin::Unknown,
        };
        let workspace_cwd = request
            .workspace_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| {
                let workspace_id = ora_domain::WorkspaceId::new(id.to_string());
                self.agent_runtime
                    .workspace_cwd(&workspace_id)
                    .map_err(|err| format!("could not resolve workspace `{id}`: {err}"))
            });
        let backend = crate::workflow::run::script::LocalProcessBackend;
        let admission = if let Some(Ok(path)) = &workspace_cwd {
            let ticket = self.run_admissions.reserve_operation(
                path,
                crate::worktree_admission::Holder {
                    kind: "script_dry_run",
                    id: request.dry_run_id.clone(),
                    name: "Script dry run".into(),
                    status: "running",
                },
            )?;
            Some((self.run_admissions.clone(), ticket))
        } else {
            None
        };
        Ok(
            crate::workflow::run::script::execute_script_dry_run_admitted(
                request,
                origin,
                workspace_cwd,
                &backend,
                &self.script_dry_runs,
                admission,
            )
            .await,
        )
    }

    /// Cancels a dry-run before registration or waits for its active process tree to exit.
    pub async fn cancel_script_dry_run(
        &self,
        request: CancelWorkflowScriptDryRunRequest,
    ) -> Result<CancelWorkflowScriptDryRunResponse, BackendError> {
        let cancelled = self
            .script_dry_runs
            .cancel_and_wait(request.dry_run_id.trim())
            .await;
        Ok(CancelWorkflowScriptDryRunResponse { cancelled })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Backend, test_backend::backend_paths, workflow::run::test_fixture::seeded_workflow,
    };
    use ora_contracts::ScriptDryRunStatus;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// Resolves the source from persisted workflow data and restricts even unknown IDs.
    #[tokio::test]
    async fn dry_run_script_resolves_stored_workflow_origin() {
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let local = seeded_workflow(
            &temp,
            &runs.pool,
            r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#,
        );
        let script_config = json!({
            "runtime": "javascript",
            "source": { "kind": "workspaceFile", "path": "script.js" },
        })
        .to_string();
        for (workflow_id, expected_message) in [
            (Some(local.workflow_id), "workspaceId is required"),
            (
                Some("unknown-workflow".to_owned()),
                "only dry-run inline scripts",
            ),
            (None, "only dry-run inline scripts"),
        ] {
            let result = runs
                .dry_run_script(DryRunWorkflowScriptRequest {
                    dry_run_id: "check-origin".to_owned(),
                    workflow_id,
                    workspace_id: None,
                    script_config: script_config.clone(),
                    mock_inputs: "{}".to_owned(),
                })
                .await
                .unwrap();
            assert_eq!(result.status, ScriptDryRunStatus::Failed);
            assert_eq!(
                result.failure_kind.as_deref(),
                Some("script_invalid_config")
            );
            assert!(result.failure_message.unwrap().contains(expected_message));
        }
    }

    /// Verifies that dry-running a failing local script with retry enabled executes only once and
    /// writes nothing to `workflow_runs`, `workflow_node_runs`, or `sessions`.
    #[tokio::test]
    async fn dry_run_script_writes_no_tables_and_ignores_retry() {
        if crate::workflow::run::script::probe_interpreter(
            ora_application::ScriptRuntime::JavaScript,
        )
        .is_err()
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let local = seeded_workflow(
            &temp,
            &runs.pool,
            r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#,
        );
        let db_path = temp.path().join("ora.sqlite3");
        let table_counts = || -> (i64, i64, i64) {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let workflow_runs: i64 = conn
                .query_row("SELECT COUNT(*) FROM workflow_runs", [], |row| row.get(0))
                .unwrap();
            let workflow_node_runs: i64 = conn
                .query_row("SELECT COUNT(*) FROM workflow_node_runs", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let sessions: i64 = conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            (workflow_runs, workflow_node_runs, sessions)
        };
        let before = table_counts();
        let attempts_file = temp.path().join("dry-run-attempts.txt");
        let script_config = json!({
            "runtime": "javascript",
            "source": {
                "kind": "inline",
                "code": "const fs = require('fs');\nfunction main(inputs) {\n  fs.appendFileSync(inputs.attemptsPath, 'attempt\\n');\n  process.exit(7);\n}\n"
            },
            "retry": {
                "enabled": true,
                "maxRetries": 3,
                "initialDelaySeconds": 1
            }
        })
        .to_string();

        let result = runs
            .dry_run_script(DryRunWorkflowScriptRequest {
                dry_run_id: "no-persist-no-retry".to_owned(),
                workflow_id: Some(local.workflow_id),
                workspace_id: None,
                script_config,
                mock_inputs: json!({
                    "attemptsPath": attempts_file.to_string_lossy()
                })
                .to_string(),
            })
            .await
            .unwrap();

        assert_eq!(result.status, ScriptDryRunStatus::Failed);
        assert_eq!(result.failure_kind.as_deref(), Some("script_non_zero_exit"));
        assert_eq!(result.exit_code, Some(7));
        let recorded = std::fs::read_to_string(&attempts_file).unwrap();
        assert_eq!(recorded.lines().count(), 1);
        assert_eq!(table_counts(), before);
    }
}
