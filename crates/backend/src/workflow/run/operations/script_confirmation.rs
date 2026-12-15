use super::WorkflowRuns;
use crate::clock::SystemClock;
use crate::error::BackendError;
use ora_application::Clock;
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, ConfirmWorkflowRunScriptsResponse,
    PreviewWorkflowRunScriptConfirmationRequest, PreviewWorkflowRunScriptConfirmationResponse,
};

impl WorkflowRuns {
    /// Previews every script node in a non-local workflow run that requires explicit confirmation.
    pub fn preview_script_confirmation(
        &self,
        request: PreviewWorkflowRunScriptConfirmationRequest,
    ) -> Result<PreviewWorkflowRunScriptConfirmationResponse, BackendError> {
        let _gate = self.run_locks.acquire_shared(request.run_id.clone());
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
        crate::workflow::run::script::confirm_script_execution(
            &self.pool,
            &self.agent_runtime,
            SystemClock.now_timestamp_millis(),
            request,
        )
    }
}
