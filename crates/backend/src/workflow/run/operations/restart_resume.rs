//! Run-owned restart, resume, and explicit rollback recovery entry points.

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
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        self.run_admissions
            .reserve(&self.pool, &self.agent_runtime, &run_id)?;
        let result = self
            .engine
            .restart(request)
            .map_err(BackendError::from_run_use_case);
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        result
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
        let run_id = ora_domain::WorkflowRunId::new(&request.run_id);
        let recovery = if matches!(
            request.rollback,
            Some(ResumeRollbackMode::Checkpoint | ResumeRollbackMode::NodeFiles)
        ) {
            Some(
                self.run_admissions
                    .reserve_recovery(&self.pool, &self.agent_runtime, &run_id)?,
            )
        } else {
            self.run_admissions
                .reserve(&self.pool, &self.agent_runtime, &run_id)?;
            None
        };
        let result = super::super::rollback::resume_from_failure(
            self.dependency_sources(),
            &self.agent_runtime,
            &self.engine,
            &self.transitions,
            request,
            SystemClock.now_timestamp_millis(),
            &self.run_admissions,
            recovery,
        );
        self.run_admissions.release_if_inactive(&self.pool, &run_id);
        result
    }

    /// Previews explicit file recovery for a rejected rollback, including archived runs.
    pub fn preview_rollback_recovery(
        &self,
        request: PreviewRollbackRecoveryRequest,
    ) -> Result<PreviewRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        super::super::rollback::recovery::preview(&self.pool, &self.agent_runtime, request)
    }

    /// Restores only the confirmed files after checkpoint provenance and activity are revalidated.
    pub fn restore_rollback_recovery(
        &self,
        request: RestoreRollbackRecoveryRequest,
    ) -> Result<RestoreRollbackRecoveryResponse, BackendError> {
        let _gate = self.run_locks.acquire_exclusive(request.run_id.clone());
        self.ensure_no_cancel_fence(&request.run_id)?;
        self.debug.ensure_no_fence(&request.run_id)?;
        let reservation = self.run_admissions.reserve_recovery(
            &self.pool,
            &self.agent_runtime,
            &ora_domain::WorkflowRunId::new(&request.run_id),
        )?;
        super::super::rollback::recovery::restore(
            &self.pool,
            &self.agent_runtime,
            request,
            &reservation,
        )
    }
    #[cfg(test)]
    pub(in crate::workflow::run) fn confirm_resume_for_test(
        &self,
        run_id: &str,
        mode: ResumeRollbackMode,
    ) -> Option<String> {
        let preview = self
            .preview_resume(PreviewWorkflowRunResumeRequest {
                run_id: run_id.to_string(),
            })
            .ok()?;
        match mode {
            ResumeRollbackMode::Keep => None,
            ResumeRollbackMode::NodeFiles => preview
                .node_files_confirmation
                .map(|value| value.confirmation),
            ResumeRollbackMode::Checkpoint => preview
                .checkpoint_confirmation
                .map(|value| value.confirmation),
        }
    }

    /// Reads rollback availability and live worktree diffs without mutating the run.
    pub fn preview_resume(
        &self,
        request: PreviewWorkflowRunResumeRequest,
    ) -> Result<PreviewWorkflowRunResumeResponse, BackendError> {
        let _gate = self.run_locks.acquire_shared(request.run_id.clone());
        self.ensure_workflow_live(&request.run_id)?;
        super::super::rollback::preview_resume(&self.pool, &self.agent_runtime, request)
    }
}
