//! Maps Agent session failures to workflow attempt reports.

use crate::error::BackendError;
use ora_agent_runtime::RuntimeError;
use ora_application::{
    NodeFailure, NodeFailureKind, RepositoryError, StructuredOutputError, VariableTemplateError,
};
use thiserror::Error;

/// Failures raised while driving one agent node's session.
#[derive(Debug, Error)]
pub enum NodeExecutionError {
    #[error("agent node names no agent")]
    MissingAgentRef,
    #[error("Model stopped. Check completed actions and credentials or quota before resuming.")]
    ModelStopped,
    #[error("model {model_id} is not advertised by agent {agent_ref}")]
    WorkflowModelNotFound { agent_ref: String, model_id: String },
    #[error("agent node {node_id} has no agent configuration")]
    MissingAgentConfig { node_id: String },
    #[error("workflow run has invalid frozen execution metadata")]
    InvalidRunPayload,
    #[error("agent node {node_id} prompt template cannot be rendered: {source}")]
    PromptTemplate {
        node_id: String,
        #[source]
        source: VariableTemplateError,
    },
    #[error("agent node {node_id} structured output failed: {source}")]
    StructuredOutput {
        node_id: String,
        #[source]
        source: StructuredOutputError,
        /// Retained so a schema failure does not erase the Agent's auditable final response.
        output: Option<String>,
    },
    #[error("node {node_id} is missing required skill {skill_id}")]
    MissingRequiredSkill { node_id: String, skill_id: String },
    #[error("prompt session ended without a stop reason")]
    SessionEndedWithoutStopReason,
    #[error("workflow node stopped before its session became visible")]
    SessionBindingRejected,
    #[error("failed to persist worktree baseline for node {node_id}: {source}")]
    BaselinePersist {
        node_id: String,
        #[source]
        source: std::io::Error,
    },
    #[error("workflow run repository operation failed")]
    Repository(#[from] RepositoryError),
    #[error("session failed: {0}")]
    Session(#[from] BackendError),
}

impl From<RuntimeError> for NodeExecutionError {
    /// Runtime failures reach a node exactly as the Desktop session API reports them.
    fn from(error: RuntimeError) -> Self {
        if std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<Self>())
            .is_some_and(|source| matches!(source, Self::SessionBindingRejected))
        {
            return Self::SessionBindingRejected;
        }
        Self::Session(error.into())
    }
}

impl NodeExecutionError {
    /// A failed credential cannot be recovered by replaying the same prompt.
    pub(super) fn prompt_failure(error: RuntimeError) -> Self {
        if matches!(
            error.public_error(),
            ora_contracts::PublicError::AgentAuthenticationRequired(_)
        ) {
            Self::ModelStopped
        } else {
            error.into()
        }
    }

    /// Classifies a terminal failure into the structured report persisted on the node run.
    pub(super) fn into_failure_report(self) -> NodeFailure {
        let mut source_chain = Vec::new();
        let mut current = std::error::Error::source(&self);
        while let Some(source) = current {
            source_chain.push(source.to_string());
            current = source.source();
        }
        let kind = match &self {
            Self::MissingAgentRef => NodeFailureKind::MissingAgentRef,
            Self::ModelStopped | Self::WorkflowModelNotFound { .. } => {
                NodeFailureKind::WorkflowModelNotFound
            }
            Self::MissingAgentConfig { .. } => NodeFailureKind::MissingAgentConfig,
            Self::InvalidRunPayload => NodeFailureKind::InvalidRunPayload,
            Self::PromptTemplate { .. } => NodeFailureKind::PromptTemplate,
            Self::StructuredOutput { .. } => NodeFailureKind::StructuredOutput,
            Self::MissingRequiredSkill { .. } => NodeFailureKind::MissingRequiredSkill,
            Self::SessionEndedWithoutStopReason => NodeFailureKind::SessionEndedWithoutStopReason,
            Self::SessionBindingRejected => NodeFailureKind::SessionBindingRejected,
            Self::BaselinePersist { .. } => NodeFailureKind::BaselinePersist,
            Self::Repository(_) => NodeFailureKind::Repository,
            Self::Session(_) => NodeFailureKind::Session,
        };
        let output = match &self {
            Self::StructuredOutput { output, .. } => output.clone(),
            Self::MissingAgentRef
            | Self::ModelStopped
            | Self::WorkflowModelNotFound { .. }
            | Self::MissingAgentConfig { .. }
            | Self::InvalidRunPayload
            | Self::PromptTemplate { .. }
            | Self::MissingRequiredSkill { .. }
            | Self::SessionEndedWithoutStopReason
            | Self::SessionBindingRejected
            | Self::BaselinePersist { .. }
            | Self::Repository(_)
            | Self::Session(_) => None,
        };
        NodeFailure::new(kind, self.to_string())
            .with_output(output)
            .with_source_chain(source_chain)
    }
}
