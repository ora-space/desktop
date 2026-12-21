//! Run-owned restart, resume, and explicit rollback recovery entry points.

use super::super::rollback;
use super::*;

impl WorkflowRuns {
    /// Restarts a finished workflow run.
    ///
    /// A restart re-executes the frozen graph, so it re-validates the same dependencies a start
    /// does and cannot be used to bypass the precheck.
    pub fn restart(
        &self,
        request: RestartWorkflowRunRequest,
    ) -> Result<RestartWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        self.precheck_dependencies(&request.run_id, StartOperation::Restart)?;
        self.engine
            .restart(request)
            .map_err(BackendError::from_run_use_case)
    }

    /// Resumes a failed or cancelled workflow run from its failed nodes.
    pub fn resume_from_failure(
        &self,
        request: ResumeWorkflowRunRequest,
    ) -> Result<ResumeWorkflowRunResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        // Rollback may restore files before the repository writes the new run state.
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        rollback::resume_from_failure(
            self.dependency_sources(),
            &self.agent_runtime,
            &self.engine,
            &self.transitions,
            request,
            SystemClock.now_timestamp_millis(),
        )
    }

    /// Previews explicit file recovery for a rejected rollback, including archived runs.
    pub fn preview_rollback_recovery(
        &self,
        request: PreviewRollbackRecoveryRequest,
    ) -> Result<PreviewRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        rollback::recovery::preview(&self.pool, &self.agent_runtime, request)
    }

    /// Restores only the confirmed files after checkpoint provenance and activity are revalidated.
    pub fn restore_rollback_recovery(
        &self,
        request: RestoreRollbackRecoveryRequest,
    ) -> Result<RestoreRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        rollback::recovery::restore(&self.pool, &self.agent_runtime, request)
    }

    /// Reads rollback availability and live worktree diffs without mutating the run.
    pub fn preview_resume(
        &self,
        request: PreviewWorkflowRunResumeRequest,
    ) -> Result<PreviewWorkflowRunResumeResponse, BackendError> {
        let _gate = self.run_locks.acquire_shared(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        rollback::preview_resume(&self.pool, &self.agent_runtime, request)
    }
}
