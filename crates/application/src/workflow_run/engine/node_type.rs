use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Identifies the executable kind of one workflow node.
///
/// Naming mirrors the backend column `workflow_node_runs.node_type`; the wire field that produces
/// this value is React Flow's `data.kind`. `Start`, `Agent`, `Condition`, `Output`, and
/// `Iteration` are executable; the remaining variants are recognized so the parser can reject
/// graphs that contain them instead of silently skipping or downgrading them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeType {
    Start,
    Agent,
    Prompt,
    Condition,
    /// The ordered variable pass-through: passes the first assigned declared selector's value
    /// through as `{id}.output` (V1 contract; see `aggregator.rs`).
    Aggregator,
    Tool,
    Output,
    Loop,
    /// Ends the owning feedback loop through its scoped scheduler.
    LoopExit,
    /// The foreach composite runtime: drives its region once per array element
    /// (ADR "iteration composite runtime" D1).
    Iteration,
    /// Runs a user-defined local script (Python, JavaScript, Bash, or PowerShell) asynchronously.
    Script,
}

/// Returned when a wire node-type string has no registered variant.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown node type: {0}")]
pub struct UnknownNodeType(pub String);

impl NodeType {
    /// Returns the stable string form persisted in `workflow_node_runs.node_type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Agent => "agent",
            Self::Prompt => "prompt",
            Self::Condition => "condition",
            Self::Aggregator => "aggregator",
            Self::Tool => "tool",
            Self::Output => "output",
            Self::Loop => "loop",
            Self::LoopExit => "loopExit",
            Self::Iteration => "iteration",
            Self::Script => "script",
        }
    }

    /// Returns whether the production scheduler can execute this node type.
    ///
    /// Known-but-unsupported types stay recognized so workflow start rejects them explicitly
    /// rather than skipping or degrading them.
    pub fn supported(self) -> bool {
        matches!(
            self,
            Self::Start
                | Self::Agent
                | Self::Condition
                | Self::Aggregator
                | Self::Output
                | Self::Loop
                | Self::LoopExit
                | Self::Iteration
                | Self::Script
        )
    }

    /// Returns whether this node type owns a composite region whose rows a restart must hand
    /// back to its runtime instead of failing them (ADR "node runtime orchestration" D4).
    ///
    /// Only composite kinds answer `true`; the boot sweep and reconcile logic use this instead
    /// of node-type literals so new composite runtimes extend recovery by their kind alone.
    pub fn is_composite(self) -> bool {
        matches!(self, Self::Iteration)
    }

    /// Whether the node kind registers an executor that can settle execution failures on an edge.
    pub fn supports_failure_route(self) -> bool {
        match self {
            Self::Agent => super::node_runtime::AGENT_SUPPORTS_FAILURE_ROUTE,
            Self::Script => super::node_runtime::SCRIPT_SUPPORTS_FAILURE_ROUTE,
            _ => false,
        }
    }
}

impl FromStr for NodeType {
    type Err = UnknownNodeType;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "start" => Ok(Self::Start),
            "agent" => Ok(Self::Agent),
            "prompt" => Ok(Self::Prompt),
            "condition" => Ok(Self::Condition),
            "aggregator" => Ok(Self::Aggregator),
            "tool" => Ok(Self::Tool),
            "output" => Ok(Self::Output),
            "loop" => Ok(Self::Loop),
            "loopExit" => Ok(Self::LoopExit),
            "iteration" => Ok(Self::Iteration),
            "script" => Ok(Self::Script),
            _ => Err(UnknownNodeType(value.to_string())),
        }
    }
}

impl fmt::Display for NodeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
