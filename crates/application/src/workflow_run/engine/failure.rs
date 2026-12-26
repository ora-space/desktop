use super::handoff::HandoffRecord;
use super::node_type::NodeType;
use super::ports::FileChange;
use super::variable_pool::WorkflowVariablePool;
use serde::{Deserialize, Serialize};

/// Mechanical classification of why a node run failed. Drives the "will resuming the same
/// snapshot probably work" prediction shown in the UI; never inferred by an AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeFailureKind {
    MissingAgentRef,
    WorkflowModelNotFound,
    MissingAgentConfig,
    InvalidRunPayload,
    PromptTemplate,
    StructuredOutput,
    TaskVerdictFailed,
    TaskVerdictMissing,
    /// Preserves the persisted `"missing_skill_materialization"` wire value for compatibility
    /// with existing node-run failure records and frontend translation keys.
    #[serde(rename = "missing_skill_materialization")]
    MissingRequiredSkill,
    AgentInterrupted,
    SessionEndedWithoutStopReason,
    SessionBindingRejected,
    BaselinePersist,
    Repository,
    Session,
    AgentRefusal,
    UnknownStopReason,
    InterruptedByRestart,
    MultipleOutputs,
    ConditionEvaluation,
    AggregatorNoMatch,
    ScriptNonZeroExit,
    ScriptTimeout,
    ScriptRuntimeError,
    ScriptInterpreterNotFound,
    ScriptFileNotFound,
    ScriptOutputSchemaMismatch,
    ScriptInvalidConfig,
    ScriptStopUnconfirmed,
    ScriptOriginBlocked,
}

impl NodeFailureKind {
    /// Identifies execution failures eligible for a failure edge after the retry policy ran.
    pub const fn can_route(self) -> bool {
        matches!(
            self,
            Self::StructuredOutput
                | Self::AgentInterrupted
                | Self::SessionEndedWithoutStopReason
                | Self::Session
                | Self::AgentRefusal
                | Self::UnknownStopReason
                | Self::ScriptNonZeroExit
                | Self::ScriptTimeout
                | Self::ScriptRuntimeError
                | Self::ScriptOutputSchemaMismatch
        )
    }

    /// `true` = environment/transient: re-running the same snapshot is a sensible first move.
    /// `false` = the failure is caused by the workflow definition or the agent's behaviour, so the
    /// same snapshot will most likely fail again (the UI still allows resuming; it only warns).
    pub const fn resumable(self) -> bool {
        match self {
            Self::WorkflowModelNotFound
            | Self::MissingAgentConfig
            | Self::Session
            | Self::AgentInterrupted
            | Self::SessionEndedWithoutStopReason
            | Self::SessionBindingRejected
            | Self::InterruptedByRestart
            | Self::Repository
            | Self::BaselinePersist
            | Self::ScriptNonZeroExit
            | Self::ScriptTimeout
            | Self::ScriptRuntimeError => true,
            Self::StructuredOutput
            | Self::TaskVerdictFailed
            | Self::TaskVerdictMissing
            | Self::AgentRefusal
            | Self::PromptTemplate
            | Self::MissingAgentRef
            | Self::MissingRequiredSkill
            | Self::InvalidRunPayload
            | Self::UnknownStopReason
            | Self::MultipleOutputs
            | Self::ConditionEvaluation
            | Self::AggregatorNoMatch
            | Self::ScriptInterpreterNotFound
            | Self::ScriptFileNotFound
            | Self::ScriptOutputSchemaMismatch
            | Self::ScriptInvalidConfig
            | Self::ScriptStopUnconfirmed
            | Self::ScriptOriginBlocked => false,
        }
    }

    /// `true` = the failure came from the agent's own output/behaviour, so telling the next
    /// attempt what went wrong can change the outcome. Environment, definition and engine
    /// failures are `false`: repeating them to the agent cannot help.
    pub const fn inject_into_prompt(self) -> bool {
        match self {
            Self::StructuredOutput
            | Self::TaskVerdictFailed
            | Self::TaskVerdictMissing
            | Self::AgentRefusal
            | Self::UnknownStopReason
            | Self::MultipleOutputs => true,
            Self::MissingAgentRef
            | Self::WorkflowModelNotFound
            | Self::MissingAgentConfig
            | Self::InvalidRunPayload
            | Self::PromptTemplate
            | Self::MissingRequiredSkill
            | Self::AgentInterrupted
            | Self::SessionEndedWithoutStopReason
            | Self::SessionBindingRejected
            | Self::BaselinePersist
            | Self::Repository
            | Self::Session
            | Self::InterruptedByRestart
            | Self::ConditionEvaluation
            | Self::AggregatorNoMatch
            | Self::ScriptNonZeroExit
            | Self::ScriptTimeout
            | Self::ScriptRuntimeError
            | Self::ScriptInterpreterNotFound
            | Self::ScriptFileNotFound
            | Self::ScriptOutputSchemaMismatch
            | Self::ScriptInvalidConfig
            | Self::ScriptStopUnconfirmed
            | Self::ScriptOriginBlocked => false,
        }
    }

    /// `true` = the attempt ended in a way a fresh attempt of the same node can plausibly clear
    /// on its own: the session broke, or the agent's answer was unusable. An agent node's
    /// policy then retries it automatically (see `AgentRetryPolicy`). Definition, environment
    /// setup, and engine failures are `false`: repeating them unchanged cannot help, and an
    /// interrupted attempt belongs to the boot sweep.
    pub const fn auto_retry(self) -> bool {
        match self {
            Self::Session
            | Self::SessionEndedWithoutStopReason
            | Self::SessionBindingRejected
            | Self::StructuredOutput
            | Self::AgentRefusal
            | Self::UnknownStopReason
            | Self::ScriptNonZeroExit
            | Self::ScriptTimeout
            | Self::ScriptRuntimeError => true,
            Self::PromptTemplate
            | Self::AgentInterrupted
            | Self::TaskVerdictFailed
            | Self::TaskVerdictMissing
            | Self::MissingAgentRef
            | Self::InvalidRunPayload
            | Self::MissingRequiredSkill
            | Self::ConditionEvaluation
            | Self::MultipleOutputs
            | Self::AggregatorNoMatch
            | Self::WorkflowModelNotFound
            | Self::MissingAgentConfig
            | Self::Repository
            | Self::BaselinePersist
            | Self::InterruptedByRestart
            | Self::ScriptInterpreterNotFound
            | Self::ScriptFileNotFound
            | Self::ScriptOutputSchemaMismatch
            | Self::ScriptInvalidConfig
            | Self::ScriptStopUnconfirmed
            | Self::ScriptOriginBlocked => false,
        }
    }

    /// The serialized snake_case name (same string serde produces); used as a translation key.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingAgentRef => "missing_agent_ref",
            Self::WorkflowModelNotFound => "workflow_model_not_found",
            Self::MissingAgentConfig => "missing_agent_config",
            Self::InvalidRunPayload => "invalid_run_payload",
            Self::PromptTemplate => "prompt_template",
            Self::StructuredOutput => "structured_output",
            Self::TaskVerdictFailed => "task_verdict_failed",
            Self::TaskVerdictMissing => "task_verdict_missing",
            Self::MissingRequiredSkill => "missing_skill_materialization",
            Self::SessionEndedWithoutStopReason => "session_ended_without_stop_reason",
            Self::SessionBindingRejected => "session_binding_rejected",
            Self::BaselinePersist => "baseline_persist",
            Self::Repository => "repository",
            Self::AgentInterrupted => "agent_interrupted",
            Self::Session => "session",
            Self::AgentRefusal => "agent_refusal",
            Self::UnknownStopReason => "unknown_stop_reason",
            Self::InterruptedByRestart => "interrupted_by_restart",
            Self::MultipleOutputs => "multiple_outputs",
            Self::ConditionEvaluation => "condition_evaluation",
            Self::AggregatorNoMatch => "aggregator_no_match",
            Self::ScriptNonZeroExit => "script_non_zero_exit",
            Self::ScriptTimeout => "script_timeout",
            Self::ScriptRuntimeError => "script_runtime_error",
            Self::ScriptInterpreterNotFound => "script_interpreter_not_found",
            Self::ScriptFileNotFound => "script_file_not_found",
            Self::ScriptOutputSchemaMismatch => "script_output_schema_mismatch",
            Self::ScriptInvalidConfig => "script_invalid_config",
            Self::ScriptStopUnconfirmed => "script_stop_unconfirmed",
            Self::ScriptOriginBlocked => "script_origin_blocked",
        }
    }
}

/// What is persisted under `payload.error_detail` of a failed node run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFailureDetail {
    pub kind: NodeFailureKind,
    pub message: String,
    /// `std::error::Error::source()` chain of the originating error, outermost first; empty
    /// when the failure was raised by the engine itself.
    pub source_chain: Vec<String>,
    /// 1 for the first run of this node in this workflow run; +1 per soft-deleted predecessor
    /// row (same `run_id` + `node_id`, `is_deleted = 1`). Filled in by the repository.
    pub attempt: u32,
    pub resumable: bool,
    /// Whether a same-version rerun of this node injects this failure into the agent prompt:
    /// `NodeFailureKind::inject_into_prompt` and the run's `inject_last_failure` switch. Rows
    /// written before the switch was taken into account mirror the kind alone.
    pub injects_previous_failure: bool,
    /// Whether this kind of failure is retried automatically when the node's retry policy is on;
    /// includes the durable workflow binding and replay guard. The run view uses it to say why an agent with retry
    /// on failed at once. Absent on rows written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_retryable: Option<bool>,
    /// Unix millis, the repository's `now`.
    pub recorded_at: i64,
}

/// Failure input from the caller: the repository adds `attempt` and `recorded_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFailure {
    /// The stored attempt chain could not establish safe dispatch. Never enqueue it again.
    pub replay_blocked: bool,
    /// An explicit user stop must never start another branch.
    pub(super) user_stopped: bool,
    pub kind: NodeFailureKind,
    pub message: String,
    pub source_chain: Vec<String>,
    pub output: Option<String>,
    /// Only complete process records can expose script system outputs to the failure branch.
    pub script_system_outputs: Option<serde_json::Map<String, serde_json::Value>>,
    /// Worktree files this node touched before failing; empty when none could be recorded.
    pub file_changes: Vec<FileChange>,
    /// The pool actually read by a failed Condition evaluation, when available.
    pub condition_input: Option<WorkflowVariablePool>,
    /// Sealed per-attempt handoff observation for handoff-enabled Agent attempts.
    pub handoff: Option<HandoffRecord>,
    /// Whether this attempt's file changes were `recorded` or `unavailable`.
    pub file_changes_status: Option<String>,
}

impl NodeFailure {
    /// Classifies a swift/composite runtime failure string into a structured `NodeFailure`.
    ///
    /// Lives here rather than in the scheduling core so `engine.rs` can stay free of
    /// `NodeType::` literals (ADR "node runtime orchestration" D1).
    pub(super) fn from_runtime(
        node_type: NodeType,
        message: String,
        evaluation_pool: Option<&WorkflowVariablePool>,
    ) -> Self {
        let kind = match node_type {
            NodeType::Condition => NodeFailureKind::ConditionEvaluation,
            NodeType::Aggregator => NodeFailureKind::AggregatorNoMatch,
            NodeType::Output if message.starts_with("multiple active output nodes:") => {
                NodeFailureKind::MultipleOutputs
            }
            NodeType::Start
            | NodeType::Output
            | NodeType::Agent
            | NodeType::Prompt
            | NodeType::Tool
            | NodeType::Iteration
            | NodeType::Loop
            | NodeType::LoopExit
            | NodeType::Script => NodeFailureKind::InvalidRunPayload,
        };
        let mut failure = Self::new(kind, message);
        if kind == NodeFailureKind::ConditionEvaluation {
            failure.condition_input = evaluation_pool.cloned();
        }
        failure
    }

    /// Builds a failure without additional output, diagnostics, or input evidence.
    pub fn new(kind: NodeFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            replay_blocked: false,
            user_stopped: false,
            message: message.into(),
            source_chain: Vec::new(),
            output: None,
            file_changes: Vec::new(),
            condition_input: None,
            script_system_outputs: None,
            handoff: None,
            file_changes_status: None,
        }
    }

    /// Keep the interruption evidence while respecting an explicit stop.
    pub fn stopped_by_user(self) -> Self {
        Self {
            user_stopped: true,
            ..self
        }
    }

    /// Attaches any raw node output worth retaining alongside the failure.
    pub fn with_output(self, output: Option<String>) -> Self {
        Self { output, ..self }
    }

    /// Replaces the source chain collected from the originating error.
    pub fn with_source_chain(self, source_chain: Vec<String>) -> Self {
        Self {
            source_chain,
            ..self
        }
    }

    /// Attaches the worktree files this node touched before it failed.
    pub fn with_file_changes(self, file_changes: Vec<FileChange>) -> Self {
        Self {
            file_changes,
            ..self
        }
    }

    /// Attaches the sealed handoff observation recorded for this attempt.
    pub fn with_handoff(self, handoff: Option<HandoffRecord>) -> Self {
        Self { handoff, ..self }
    }

    /// Attaches the file-change decidability status for this attempt.
    pub fn with_file_changes_status(self, status: impl Into<String>) -> Self {
        Self {
            file_changes_status: Some(status.into()),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NodeFailureDetail, NodeFailureKind};
    use pretty_assertions::assert_eq;

    #[test]
    fn resumable_matches_the_environment_versus_definition_split() {
        assert_eq!(NodeFailureKind::MissingAgentRef.resumable(), false);
        assert_eq!(NodeFailureKind::WorkflowModelNotFound.resumable(), true);
        assert_eq!(NodeFailureKind::MissingAgentConfig.resumable(), true);
        assert_eq!(NodeFailureKind::InvalidRunPayload.resumable(), false);
        assert_eq!(NodeFailureKind::PromptTemplate.resumable(), false);
        assert_eq!(NodeFailureKind::StructuredOutput.resumable(), false);
        assert_eq!(NodeFailureKind::MissingRequiredSkill.resumable(), false);
        assert_eq!(
            NodeFailureKind::SessionEndedWithoutStopReason.resumable(),
            true
        );
        assert_eq!(NodeFailureKind::SessionBindingRejected.resumable(), true);
        assert_eq!(NodeFailureKind::BaselinePersist.resumable(), true);
        assert_eq!(NodeFailureKind::Repository.resumable(), true);
        assert_eq!(NodeFailureKind::Session.resumable(), true);
        assert_eq!(NodeFailureKind::AgentRefusal.resumable(), false);
        assert_eq!(NodeFailureKind::UnknownStopReason.resumable(), false);
        assert_eq!(NodeFailureKind::InterruptedByRestart.resumable(), true);
        assert_eq!(NodeFailureKind::MultipleOutputs.resumable(), false);
        assert_eq!(NodeFailureKind::ConditionEvaluation.resumable(), false);
        assert_eq!(NodeFailureKind::AggregatorNoMatch.resumable(), false);
    }

    #[test]
    fn inject_into_prompt_marks_only_agent_behaviour_failures() {
        assert_eq!(NodeFailureKind::StructuredOutput.inject_into_prompt(), true);
        assert_eq!(NodeFailureKind::AgentRefusal.inject_into_prompt(), true);
        assert_eq!(
            NodeFailureKind::UnknownStopReason.inject_into_prompt(),
            true
        );
        assert_eq!(NodeFailureKind::MultipleOutputs.inject_into_prompt(), true);
        assert_eq!(NodeFailureKind::MissingAgentRef.inject_into_prompt(), false);
        assert_eq!(
            NodeFailureKind::WorkflowModelNotFound.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::MissingAgentConfig.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::InvalidRunPayload.inject_into_prompt(),
            false
        );
        assert_eq!(NodeFailureKind::PromptTemplate.inject_into_prompt(), false);
        assert_eq!(
            NodeFailureKind::MissingRequiredSkill.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::SessionEndedWithoutStopReason.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::SessionBindingRejected.inject_into_prompt(),
            false
        );
        assert_eq!(NodeFailureKind::BaselinePersist.inject_into_prompt(), false);
        assert_eq!(NodeFailureKind::Repository.inject_into_prompt(), false);
        assert_eq!(NodeFailureKind::Session.inject_into_prompt(), false);
        assert_eq!(
            NodeFailureKind::InterruptedByRestart.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::ConditionEvaluation.inject_into_prompt(),
            false
        );
        assert_eq!(
            NodeFailureKind::AggregatorNoMatch.inject_into_prompt(),
            false
        );
        for script_kind in [
            NodeFailureKind::ScriptNonZeroExit,
            NodeFailureKind::ScriptTimeout,
            NodeFailureKind::ScriptRuntimeError,
            NodeFailureKind::ScriptInterpreterNotFound,
            NodeFailureKind::ScriptFileNotFound,
            NodeFailureKind::ScriptOutputSchemaMismatch,
            NodeFailureKind::ScriptInvalidConfig,
            NodeFailureKind::ScriptStopUnconfirmed,
            NodeFailureKind::ScriptOriginBlocked,
        ] {
            assert_eq!(script_kind.inject_into_prompt(), false);
        }
    }

    /// Exactly the six session-class and agent-answer kinds retry automatically; the other
    /// eleven fail the attempt for good. Listing every kind keeps a new kind from slipping in
    /// without a decision.
    #[test]
    fn auto_retry_covers_exactly_the_session_and_agent_answer_kinds() {
        let table = [
            (NodeFailureKind::Session, true),
            (NodeFailureKind::SessionEndedWithoutStopReason, true),
            (NodeFailureKind::SessionBindingRejected, true),
            (NodeFailureKind::StructuredOutput, true),
            (NodeFailureKind::AgentRefusal, true),
            (NodeFailureKind::UnknownStopReason, true),
            (NodeFailureKind::PromptTemplate, false),
            (NodeFailureKind::MissingAgentRef, false),
            (NodeFailureKind::InvalidRunPayload, false),
            (NodeFailureKind::MissingRequiredSkill, false),
            (NodeFailureKind::ConditionEvaluation, false),
            (NodeFailureKind::MultipleOutputs, false),
            (NodeFailureKind::AgentInterrupted, false),
            (NodeFailureKind::WorkflowModelNotFound, false),
            (NodeFailureKind::MissingAgentConfig, false),
            (NodeFailureKind::Repository, false),
            (NodeFailureKind::BaselinePersist, false),
            (NodeFailureKind::InterruptedByRestart, false),
        ];
        let actual: Vec<(NodeFailureKind, bool)> = table
            .iter()
            .map(|(kind, _)| (*kind, kind.auto_retry()))
            .collect();
        assert_eq!(actual, table.to_vec());
        assert_eq!(table.iter().filter(|(_, retries)| *retries).count(), 6);
    }

    #[test]
    fn as_str_matches_serde_snake_case_for_every_kind() {
        assert_eq!(
            serde_json::to_string(&NodeFailureKind::InterruptedByRestart).unwrap(),
            "\"interrupted_by_restart\""
        );
        for kind in [
            NodeFailureKind::MissingAgentRef,
            NodeFailureKind::WorkflowModelNotFound,
            NodeFailureKind::MissingAgentConfig,
            NodeFailureKind::InvalidRunPayload,
            NodeFailureKind::PromptTemplate,
            NodeFailureKind::StructuredOutput,
            NodeFailureKind::MissingRequiredSkill,
            NodeFailureKind::SessionEndedWithoutStopReason,
            NodeFailureKind::SessionBindingRejected,
            NodeFailureKind::BaselinePersist,
            NodeFailureKind::Repository,
            NodeFailureKind::AgentInterrupted,
            NodeFailureKind::Session,
            NodeFailureKind::AgentRefusal,
            NodeFailureKind::UnknownStopReason,
            NodeFailureKind::InterruptedByRestart,
            NodeFailureKind::MultipleOutputs,
            NodeFailureKind::ConditionEvaluation,
            NodeFailureKind::AggregatorNoMatch,
            NodeFailureKind::ScriptNonZeroExit,
            NodeFailureKind::ScriptTimeout,
            NodeFailureKind::ScriptRuntimeError,
            NodeFailureKind::ScriptInterpreterNotFound,
            NodeFailureKind::ScriptFileNotFound,
            NodeFailureKind::ScriptOutputSchemaMismatch,
            NodeFailureKind::ScriptInvalidConfig,
            NodeFailureKind::ScriptStopUnconfirmed,
            NodeFailureKind::ScriptOriginBlocked,
        ] {
            let name = kind.as_str();
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{name}\""));
        }
    }

    #[test]
    fn node_failure_detail_round_trips_through_json() {
        let detail = NodeFailureDetail {
            kind: NodeFailureKind::InterruptedByRestart,
            message: r#"{"reason":"interrupted_by_restart"}"#.to_string(),
            source_chain: vec!["outer".to_string(), "inner".to_string()],
            attempt: 2,
            resumable: true,
            injects_previous_failure: false,
            auto_retryable: Some(false),
            recorded_at: 1_700_000_000_000,
        };
        let json = serde_json::to_string(&detail).unwrap();
        let parsed: NodeFailureDetail = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, detail);
        assert!(json.contains(
            "\"resumable\":true,\"injects_previous_failure\":false,\"auto_retryable\":false,\"recorded_at\":1700000000000"
        ));
    }

    /// Rows written before `auto_retryable` existed still parse, and say nothing about retry.
    #[test]
    fn node_failure_detail_without_auto_retryable_parses_as_unknown() {
        let parsed: NodeFailureDetail = serde_json::from_str(
            r#"{"kind":"session","message":"m","source_chain":[],"attempt":1,"resumable":true,"injects_previous_failure":false,"recorded_at":5}"#,
        )
        .unwrap();
        assert_eq!(parsed.auto_retryable, None);
        assert!(
            !serde_json::to_string(&parsed)
                .unwrap()
                .contains("auto_retryable")
        );
    }
}
