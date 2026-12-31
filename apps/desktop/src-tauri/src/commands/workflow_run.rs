//! Desktop workflow run operations.

use ora_contracts::*;
backend_command!(
    get_workflow_asset_impact,
    GetWorkflowAssetImpactRequest,
    GetWorkflowAssetImpactResponse,
    workflow_runs.asset_impact,
    "Checks active runs for dependencies on assets the user is about to remove."
);
backend_command!(
    get_workflow_debug_context,
    GetWorkflowDebugContextRequest,
    GetWorkflowDebugContextResponse,
    workflow_runs.debug_context,
    "Reads current configuration for editing a selected execution."
);
backend_command!(
    preview_workflow_debug,
    PreviewWorkflowDebugRequest,
    WorkflowDebugPreview,
    workflow_runs.debug_preview,
    "Plans changes from a selected execution position."
);
async_backend_command!(
    commit_workflow_debug,
    CommitWorkflowDebugRequest,
    WorkflowDebugOperation,
    workflow_runs.debug_commit,
    "Confirms a preview and resumes the workflow from the selected position."
);
backend_command!(
    get_workflow_debug_attempt,
    GetWorkflowDebugAttemptRequest,
    GetWorkflowDebugAttemptResponse,
    workflow_runs.debug_attempt,
    "Reads one physical attempt and its bound configuration."
);
backend_command!(
    get_workflow_debug_history,
    GetWorkflowDebugHistoryRequest,
    GetWorkflowDebugHistoryResponse,
    workflow_runs.debug_history,
    "Reads durable workflow debug confirmations in order."
);

backend_command!(
    create_workflow_run,
    CreateWorkflowRunRequest,
    CreateWorkflowRunResponse,
    workflow_runs.create,
    "Creates one workflow run through the shared Backend."
);
backend_command!(
    get_workflow_run,
    GetWorkflowRunRequest,
    GetWorkflowRunResponse,
    workflow_runs.get,
    "Gets one workflow run through the shared Backend."
);
backend_command!(
    list_workflow_runs,
    ListWorkflowRunsRequest,
    ListWorkflowRunsResponse,
    workflow_runs.list,
    "Lists workflow runs for one project through the shared Backend."
);
backend_command!(
    list_workflow_runs_by_workflow,
    ListWorkflowRunsByWorkflowRequest,
    ListWorkflowRunsByWorkflowResponse,
    workflow_runs.list_by_workflow,
    "Lists workflow runs for one workflow through the shared Backend."
);
backend_command!(
    list_workflow_node_runs,
    ListWorkflowNodeRunsRequest,
    ListWorkflowNodeRunsResponse,
    workflow_runs.list_node_runs,
    "Lists the node-run history of one workflow run through the shared Backend."
);
backend_command!(
    delete_workflow_run,
    DeleteWorkflowRunRequest,
    DeleteWorkflowRunResponse,
    workflow_runs.delete,
    "Deletes one workflow run through the shared Backend."
);
backend_command!(
    rename_workflow_run,
    RenameWorkflowRunRequest,
    RenameWorkflowRunResponse,
    workflow_runs.rename,
    "Renames one workflow run through the shared Backend."
);
backend_command!(
    start_workflow_run,
    StartWorkflowRunRequest,
    StartWorkflowRunResponse,
    workflow_runs.start,
    "Starts one workflow run through the shared Backend."
);
async_backend_command!(
    cancel_workflow_run,
    CancelWorkflowRunRequest,
    CancelWorkflowRunResponse,
    workflow_runs.cancel,
    "Cancels one workflow run through its owned interface."
);
backend_command!(
    restart_workflow_run,
    RestartWorkflowRunRequest,
    RestartWorkflowRunResponse,
    workflow_runs.restart,
    "Restarts one workflow run through the shared Backend."
);
backend_command!(
    resume_workflow_run_from_failure,
    ResumeWorkflowRunRequest,
    ResumeWorkflowRunResponse,
    workflow_runs.resume_from_failure,
    "Resumes one workflow run from its failed nodes through the shared Backend."
);
backend_command!(
    preview_workflow_run_resume,
    PreviewWorkflowRunResumeRequest,
    PreviewWorkflowRunResumeResponse,
    workflow_runs.preview_resume,
    "Previews rollback options before resuming a failed workflow run through the shared Backend."
);
backend_command!(
    preview_rollback_recovery,
    PreviewRollbackRecoveryRequest,
    PreviewRollbackRecoveryResponse,
    workflow_runs.preview_rollback_recovery,
    "Previews file recovery from a rejected workflow resume."
);
backend_command!(
    restore_rollback_recovery,
    RestoreRollbackRecoveryRequest,
    RestoreRollbackRecoveryResponse,
    workflow_runs.restore_rollback_recovery,
    "Restores the confirmed files after verifying the run and checkpoint."
);
backend_command!(
    preview_workflow_run_script_confirmation,
    PreviewWorkflowRunScriptConfirmationRequest,
    PreviewWorkflowRunScriptConfirmationResponse,
    workflow_runs.preview_script_confirmation,
    "Previews script nodes requiring user confirmation before executing a non-local workflow run."
);
backend_command!(
    confirm_workflow_run_scripts,
    ConfirmWorkflowRunScriptsRequest,
    ConfirmWorkflowRunScriptsResponse,
    workflow_runs.confirm_scripts,
    "Persists explicit user confirmations bound to the reviewed script fingerprints of a workflow run."
);
backend_command!(
    update_workflow_run_input,
    UpdateWorkflowRunInputRequest,
    UpdateWorkflowRunInputResponse,
    workflow_runs.update_input,
    "Updates the kickoff input of one workflow run through the shared Backend."
);
async_backend_command!(
    retry_blocked_workflow_node,
    RetryBlockedWorkflowNodeRequest,
    RetryBlockedWorkflowNodeResponse,
    workflow_runs.retry_blocked_node,
    "Starts one replacement attempt for a blocked automatic Agent node."
);
async_backend_command!(
    complete_workflow_node,
    CompleteWorkflowNodeRequest,
    CompleteWorkflowNodeResponse,
    workflow_runs.complete_node,
    "Completes one awaiting interactive workflow node through its owned interface."
);
async_backend_command!(
    confirm_workflow_node_checklist,
    ConfirmWorkflowNodeChecklistRequest,
    ConfirmWorkflowNodeChecklistResponse,
    workflow_runs.confirm_workflow_node_checklist,
    "Confirms the current runtime deliverable checklist revision of an awaiting workflow node."
);
async_backend_command!(
    diagnose_workflow_node_failure,
    DiagnoseWorkflowNodeFailureRequest,
    DiagnoseWorkflowNodeFailureResponse,
    workflow_runs.diagnose_node_failure,
    "Asks the node's own agent to guess why a failed agent node failed."
);
async_backend_command!(
    dry_run_workflow_script,
    DryRunWorkflowScriptRequest,
    DryRunWorkflowScriptResponse,
    workflow_runs.dry_run_script,
    "Executes one unsaved script node configuration against mock inputs without persisting a run."
);
async_backend_command!(
    cancel_workflow_script_dry_run,
    CancelWorkflowScriptDryRunRequest,
    CancelWorkflowScriptDryRunResponse,
    workflow_runs.cancel_script_dry_run,
    "Cancels an active editor-side script dry-run and waits for process tree teardown."
);
backend_command!(
    inspect_workflow_skill_ambiguities,
    InspectWorkflowSkillAmbiguitiesRequest,
    InspectWorkflowSkillAmbiguitiesResponse,
    workflow_runs.inspect_skill_ambiguities,
    "Inspects all bare-name skill ambiguities across a workflow snapshot."
);
