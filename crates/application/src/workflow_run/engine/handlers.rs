use crate::workflow_run::mapper::map_run;
use crate::workflow_run::{
    CancelWorkflowRunResult, FileChange, RestartWorkflowRunResult, ResumeWorkflowRunResult,
    UpdateWorkflowRunInputResult, WorkflowNodeRunIdGenerator, WorkflowRunEngine,
    WorkflowRunEngineRepository, WorkflowRunRepository,
};
use crate::{ApplicationError, Clock};
use ora_contracts::{
    CancelWorkflowRunRequest, CancelWorkflowRunResponse, CompleteWorkflowNodeResponse,
    RestartWorkflowRunRequest, RestartWorkflowRunResponse, ResumeWorkflowRunRequest,
    ResumeWorkflowRunResponse, StartWorkflowRunRequest, StartWorkflowRunResponse,
    UpdateWorkflowRunInputRequest, UpdateWorkflowRunInputResponse,
};
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowRun, WorkflowRunId};
use std::sync::Arc;

/// Exposes the engine's start/cancel/restart operations as application handlers.
///
/// Each command runs the engine, then returns the run's current state for the transport layer.
pub struct WorkflowRunControlHandler<R, G, C, RunRepo> {
    engine: WorkflowRunEngine<R, G, C>,
    run_repository: Arc<RunRepo>,
}

impl<R, G, C, RunRepo> WorkflowRunControlHandler<R, G, C, RunRepo>
where
    R: WorkflowRunEngineRepository,
    G: WorkflowNodeRunIdGenerator,
    C: Clock,
    RunRepo: WorkflowRunRepository,
{
    /// Builds a control handler from the run engine and the run read repository.
    pub fn new(engine: WorkflowRunEngine<R, G, C>, run_repository: Arc<RunRepo>) -> Self {
        Self {
            engine,
            run_repository,
        }
    }

    /// Continues the run through the exact replacement attempt committed by a task retry.
    pub fn dispatch_blocked_retry(&self, row: &WorkflowNodeRun) -> Result<(), ApplicationError> {
        self.engine
            .dispatch_blocked_retry(&row.run_id, row)
            .map_err(ApplicationError::from_workflow_engine_error)
    }

    /// Starts a run, returning the run in its current state (idempotent when already started).
    pub fn start(
        &self,
        request: StartWorkflowRunRequest,
    ) -> Result<StartWorkflowRunResponse, ApplicationError> {
        let run_id = WorkflowRunId::new(&request.run_id);
        self.engine
            .start(&run_id)
            .map_err(ApplicationError::from_workflow_engine_error)?;
        let run = self.find_run(&run_id)?;
        Ok(StartWorkflowRunResponse { run: map_run(run) })
    }

    /// Cancels a running run, returning the cancelled (or already terminal) run.
    pub fn cancel(
        &self,
        request: CancelWorkflowRunRequest,
    ) -> Result<CancelWorkflowRunResponse, ApplicationError> {
        let run_id = WorkflowRunId::new(&request.run_id);
        self.cancel_transition(&run_id)?;
        self.cancel_response(&run_id)
    }

    /// Commits cancellation before callers perform mandatory teardown of live attempts.
    pub fn cancel_transition(&self, run_id: &WorkflowRunId) -> Result<(), ApplicationError> {
        match self
            .engine
            .cancel(run_id)
            .map_err(ApplicationError::from_workflow_engine_error)?
        {
            CancelWorkflowRunResult::Cancelled
            | CancelWorkflowRunResult::DebugAbandoned
            | CancelWorkflowRunResult::NotActive => {}
            CancelWorkflowRunResult::NotFound => {
                return Err(ApplicationError::WorkflowRunNotFound {
                    run_id: run_id.to_string(),
                });
            }
        }
        Ok(())
    }

    /// Reads the response separately because a failed read cannot undo the committed transition.
    pub fn cancel_response(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<CancelWorkflowRunResponse, ApplicationError> {
        let run = self.find_run(run_id)?;
        Ok(CancelWorkflowRunResponse { run: map_run(run) })
    }

    /// Restarts a non-running run, returning the reset and re-running run.
    pub fn restart(
        &self,
        request: RestartWorkflowRunRequest,
    ) -> Result<RestartWorkflowRunResponse, ApplicationError> {
        let run_id = WorkflowRunId::new(&request.run_id);
        match self
            .engine
            .restart(&run_id)
            .map_err(ApplicationError::from_workflow_engine_error)?
        {
            RestartWorkflowRunResult::Restarted => {}
            RestartWorkflowRunResult::NotRestartable => {
                return Err(ApplicationError::WorkflowRunNotRestartable);
            }
            RestartWorkflowRunResult::NotFound => {
                return Err(ApplicationError::WorkflowRunNotFound {
                    run_id: request.run_id,
                });
            }
        }
        let run = self.find_run(&run_id)?;
        Ok(RestartWorkflowRunResponse { run: map_run(run) })
    }

    /// Resumes a failed or cancelled run from its failed nodes, returning the re-running run.
    pub fn resume_from_failure(
        &self,
        request: ResumeWorkflowRunRequest,
    ) -> Result<ResumeWorkflowRunResponse, ApplicationError> {
        let run_id = WorkflowRunId::new(&request.run_id);
        match self
            .engine
            .resume_from_failure(&run_id)
            .map_err(ApplicationError::from_workflow_engine_error)?
        {
            ResumeWorkflowRunResult::Resumed => {}
            ResumeWorkflowRunResult::NotResumable => {
                return Err(ApplicationError::WorkflowRunNotResumable);
            }
            ResumeWorkflowRunResult::NotFound => {
                return Err(ApplicationError::WorkflowRunNotFound {
                    run_id: request.run_id,
                });
            }
        }
        let run = self.find_run(&run_id)?;
        Ok(ResumeWorkflowRunResponse {
            run: map_run(run),
            pre_rollback_checkpoint: None,
        })
    }

    /// Schedules a resume whose recovery transition was already committed atomically with a
    /// snapshot switch, then returns the current run state.
    pub fn schedule_resumed_run(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<ResumeWorkflowRunResponse, ApplicationError> {
        self.engine
            .resume(run_id)
            .map_err(ApplicationError::from_workflow_engine_error)?;
        let run = self.find_run(run_id)?;
        Ok(ResumeWorkflowRunResponse {
            run: map_run(run),
            pre_rollback_checkpoint: None,
        })
    }

    /// Sets the kickoff input of a pending run.
    pub fn update_input(
        &self,
        request: UpdateWorkflowRunInputRequest,
    ) -> Result<UpdateWorkflowRunInputResponse, ApplicationError> {
        let run_id = WorkflowRunId::new(&request.run_id);
        match self
            .engine
            .update_run_input(&run_id, request.input, request.variables)
            .map_err(ApplicationError::from_workflow_engine_error)?
        {
            UpdateWorkflowRunInputResult::Updated => {}
            UpdateWorkflowRunInputResult::NotEditable => {
                return Err(ApplicationError::WorkflowRunNotEditable);
            }
            UpdateWorkflowRunInputResult::NotFound => {
                return Err(ApplicationError::WorkflowRunNotFound {
                    run_id: request.run_id,
                });
            }
            UpdateWorkflowRunInputResult::Rejected(rejection) => {
                return Err(ApplicationError::WorkflowRunInputInvalid {
                    variable: rejection.variable,
                    reason: rejection.reason.detail(),
                });
            }
        }
        let run = self.find_run(&run_id)?;
        Ok(UpdateWorkflowRunInputResponse { run: map_run(run) })
    }

    /// Completes one awaiting interactive node whose output the backend has already assembled.
    ///
    /// The engine transition is idempotent: a late call against an already-completed or cancelled
    /// node becomes a no-op and the current run is returned.
    pub fn complete_node(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        output: Option<String>,
        structured_output: Option<serde_json::Value>,
        stop_reason: Option<String>,
        file_changes: Vec<FileChange>,
    ) -> Result<CompleteWorkflowNodeResponse, ApplicationError> {
        self.complete_node_with_payload_patch(
            run_id,
            node_run_id,
            output,
            structured_output,
            stop_reason,
            file_changes,
            None,
        )
    }

    /// Completes one awaiting interactive node and merges provenance keys in the same transaction.
    ///
    /// `payload_patch` carries the forced-completion audit. It is written by the completion
    /// transaction itself rather than afterwards, so a crash between the two cannot leave a
    /// completed node with no record of how it was completed.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_node_with_payload_patch(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        output: Option<String>,
        structured_output: Option<serde_json::Value>,
        stop_reason: Option<String>,
        file_changes: Vec<FileChange>,
        payload_patch: Option<serde_json::Value>,
    ) -> Result<CompleteWorkflowNodeResponse, ApplicationError> {
        self.engine
            .complete_node_with_payload_patch(
                run_id,
                node_run_id,
                output,
                structured_output,
                stop_reason,
                file_changes,
                payload_patch,
            )
            .map_err(ApplicationError::from_workflow_engine_error)?;
        let run = self.find_run(run_id)?;
        Ok(CompleteWorkflowNodeResponse { run: map_run(run) })
    }

    /// Advances ordinary scheduling for an active run (e.g., after a compensated interactive park).
    pub fn resume(&self, run_id: &WorkflowRunId) -> Result<(), ApplicationError> {
        self.engine
            .resume(run_id)
            .map_err(ApplicationError::from_workflow_engine_error)
    }

    /// Loads one visible run or reports it missing.
    fn find_run(&self, run_id: &WorkflowRunId) -> Result<WorkflowRun, ApplicationError> {
        self.run_repository
            .find_run(run_id)
            .map_err(ApplicationError::from_workflow_run_repository_error)?
            .ok_or_else(|| ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            })
    }
}
