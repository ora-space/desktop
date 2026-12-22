use super::WorkflowRuns;
use crate::clock::SystemClock;
use crate::error::BackendError;
use ora_application::Clock;
use ora_contracts::{
    CommitWorkflowDebugRequest, ConfirmWorkflowRunScriptsRequest,
    ConfirmWorkflowRunScriptsResponse, PreviewWorkflowRunScriptConfirmationRequest,
    PreviewWorkflowRunScriptConfirmationResponse, WorkflowDebugOperation,
};

impl WorkflowRuns {
    /// Confirms a debug preview and carries it through quiescence to the new dispatch.
    ///
    /// The coordinator checks script confirmations for new requests under the run gate.
    pub async fn debug_commit(
        &self,
        request: CommitWorkflowDebugRequest,
    ) -> Result<WorkflowDebugOperation, BackendError> {
        self.ensure_workflow_live(&request.run_id)?;
        let run_id = request.run_id.clone();
        let preview_id = request.preview_id.clone();
        let result = self
            .debug
            .commit_checked(request, |_graph| {
                self.run_admissions.check_update_admission()?;
                crate::workflow::run::script::ensure_debug_scripts_confirmed(
                    &self.pool,
                    &self.agent_runtime,
                    &run_id,
                    &preview_id,
                    self.dependency_sources().interpreter_probe,
                )?;
                self.run_admissions.reserve(
                    &self.pool,
                    &self.agent_runtime,
                    &ora_domain::WorkflowRunId::new(&run_id),
                )
            })
            .await;
        self.run_admissions
            .release_if_inactive(&self.pool, &ora_domain::WorkflowRunId::new(&run_id));
        result
    }

    /// Previews every script node in a non-local workflow run that requires explicit confirmation.
    pub fn preview_script_confirmation(
        &self,
        request: PreviewWorkflowRunScriptConfirmationRequest,
    ) -> Result<PreviewWorkflowRunScriptConfirmationResponse, BackendError> {
        let _gate = self.run_locks.acquire_shared(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        crate::workflow::run::script::preview_script_confirmation(
            &self.pool,
            &self.agent_runtime,
            request,
        )
    }

    /// Persists explicit user confirmations pinned to the exact reviewed script fingerprints.
    pub fn confirm_scripts(
        &self,
        request: ConfirmWorkflowRunScriptsRequest,
    ) -> Result<ConfirmWorkflowRunScriptsResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        crate::workflow::run::script::confirm_script_execution(
            &self.pool,
            &self.agent_runtime,
            SystemClock.now_timestamp_millis(),
            request,
        )
    }
}
