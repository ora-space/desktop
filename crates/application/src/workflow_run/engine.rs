//! The workflow run execution engine.
//!
//! Owns frozen-graph parsing and topology, the engine persistence port, and the run engine.
//! Agent-node execution is delegated through the `NodeExecutor` port (implemented in the backend)
//! and persistence through `WorkflowRunEngineRepository` (implemented in the database layer).

// The design places the run engine in `engine/engine.rs`, so the nested module name matches the
// containing directory on purpose.
mod agent_config;
mod completion_snapshot;
pub use completion_snapshot::{
    CompletionBlocker, CompletionBlockerKind, CompletionSnapshot, ParkKind, StopCause, TurnKey,
    TurnOrigin, parse_completion_snapshot,
};
mod task_verdict;
pub use task_verdict::{BlockedTaskOutcome, BlockedTaskVerdict};
mod aggregator;
mod branch_projection;
mod condition;
#[allow(clippy::module_inception)]
mod engine;
mod execution_document;
mod failure;
mod graph;
mod handlers;
mod handoff;
mod iteration;
mod loop_bindings;
mod loop_config;
mod loop_graph;
mod loop_round;
mod node_executor;
mod node_runtime;
mod node_type;
mod ports;
mod region;
mod retry;
mod run_end;
mod script;
mod script_dry_run;
mod skill_delivery;
mod snapshot_switch;
mod start_input;
mod structured_output;
mod unused_references;
mod variable_pool;
mod variable_template;
mod variable_value;

pub use agent_config::AgentMcp;
pub use branch_projection::{BranchProjection, ProjectedNodeState};
pub use condition::ConditionError;
pub use engine::WorkflowRunEngine;
pub use execution_document::{AuthoringParticipation, UnrecognizedAuthoringNode};
pub use failure::{NodeFailure, NodeFailureDetail, NodeFailureKind};
pub use graph::{
    AgentCompletion, AgentCompletionSignal, AgentConfig, AgentExecutor, AgentOutputContract,
    AgentSkill, CompletionFile, GraphError, StructuredTextExposure, WorkflowGraph,
    WorkflowGraphNode,
};
pub use handlers::WorkflowRunControlHandler;
pub use handoff::{
    HANDOFF_HARD_MAX_CHARS, HANDOFF_INLINE_MAX_CHARS, HANDOFF_VARIABLE_MAX_LENGTH, HandoffRecord,
    HandoffSectionError, HandoffSections, HandoffStatus, HandoffStorage, handoff_char_count,
    render_canonical_handoff, render_handoff_pointer,
};
pub use iteration::{
    CompositeRegion, IterationConfig, IterationErrorStrategy, IterationLedger, RoundOutcome,
};
pub use loop_config::{LoopConfig, LoopInitialValue, LoopMaxIterationsBehavior, LoopVariable};
pub use loop_round::{
    LoopCompletionReason, LoopExitState, LoopRoundDecision, LoopRoundError, LoopRoundExecutionState,
};
pub use node_executor::{
    EngineError, LoopExitCleanup, NodeExecutor, WorkflowRunCallback, WorkflowValidationError,
};
pub use node_type::{NodeType, UnknownNodeType};
pub use ports::{
    AdvanceWorkflowRunResult, BindWorkflowNodeSessionResult, CancelWorkflowRunResult,
    DebugDispatchFence, ExecutionContext, FailurePropagation, FileChange,
    INVALID_START_OPTION_DETAIL, IterationRoundContinuation, LoopRoundAdvance, LoopRoundToStart,
    MISSING_REQUIRED_START_DETAIL, NoRunInvalidations, NodeRunToStart, OriginScriptExecutionGate,
    RestartWorkflowRunResult, ResumeWorkflowRunResult, RunInputRejection, RunInputRejectionReason,
    ScriptExecutionGate, StartPrerequisitesError, StartWorkflowRunResult,
    UpdateWorkflowRunInputResult, WorkflowNodeRunIdGenerator, WorkflowRunEngineRepository,
    WorkflowRunInvalidationPublisher, WorkflowRunWorkspaceInitializer,
    script_origin_blocked_message,
};
pub use region::{
    dependency_node_ids_for_outer_statuses, dependency_node_ids_for_retained_rows,
    resume_clear_node_ids, resume_unit_member_ids, resume_unit_owner_id,
    resume_with_parked_foreach, running_row_blocks_resume,
};
pub use retry::{
    AUTO_RETRY_KEY, AgentRetryPolicy, BeginNodeRetryResult, NoRetryTimer, NodeAutoRetry,
    NodeRetryToSchedule, NodeRetryWait, RETRY_CHAIN_KEY, RETRY_WAIT_KEY, ScheduleNodeRetryResult,
    WorkflowRetryRepository, WorkflowRetryTimer, retry_chain_from_payload,
};
pub use run_end::{
    EndingNodeRun, RunEndingAdvanceResult, RunTransition, TransitionOrigin, WorkflowRunEndOutcome,
    WorkflowRunEnded,
};
pub use script::{
    DEFAULT_SCRIPT_TIMEOUT_MS, ScriptConfig, ScriptEnvironmentError, ScriptInputBinding,
    ScriptOutputField, ScriptRuntime, ScriptSource, parse_script_config_for_dry_run,
    validate_script_environment, validate_script_output_name, validate_workflow_script_config,
    validate_workspace_relative_path,
};
pub use script_dry_run::{
    ScriptDryRunFieldCheck, ScriptDryRunFieldStatus, ScriptDryRunSchemaReport,
    ScriptDryRunSchemaStatus, infer_script_output_type, inspect_script_output_schema,
};
pub use skill_delivery::{
    FrozenSkillBinding, WorkflowRunPayload, WorkflowRunPayloadError, WorkflowRunWavePayload,
    WorkflowSkillReceipt,
};
pub use snapshot_switch::{
    SnapshotIncompatibility, SnapshotSwitchPlan, plan_snapshot_resume_switch,
};
pub use structured_output::{StructuredOutputError, extract_json_object, validate_against_schema};
pub use variable_pool::{VariableSelector, WorkflowVariablePool, WorkflowVariablePoolError};
pub use variable_template::{VariableTemplateError, render_variable_template};

#[cfg(test)]
mod aggregator_tests;
#[cfg(test)]
mod d2_tests;
#[cfg(test)]
mod resume_tests;
#[cfg(test)]
mod script_tests;
#[cfg(test)]
mod tests;
