use super::WorkflowRuns;
use crate::error::BackendError;
use ora_contracts::{
    CancelWorkflowScriptDryRunRequest, CancelWorkflowScriptDryRunResponse,
    DryRunWorkflowScriptRequest, DryRunWorkflowScriptResponse,
};

impl WorkflowRuns {
    /// Runs an unsaved script node configuration against mock inputs without persisting a run.
    pub async fn dry_run_script(
        &self,
        request: DryRunWorkflowScriptRequest,
    ) -> Result<DryRunWorkflowScriptResponse, BackendError> {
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
            workspace_cwd,
            &backend,
            &self.script_dry_runs,
        )
        .await)
    }

    /// Cancels an active editor-side script dry-run and waits for its process tree to exit.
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
