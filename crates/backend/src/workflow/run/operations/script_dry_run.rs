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
        Ok(crate::workflow::run::script::execute_script_dry_run(
            request,
            origin,
            workspace_cwd,
            &backend,
            &self.script_dry_runs,
        )
        .await)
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
}
