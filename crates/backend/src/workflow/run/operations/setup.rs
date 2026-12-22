use super::super::engine::{ConcreteWorkflowRunControl, ConcreteWorkflowRunEngine};
use super::super::interactive::AgentSignalStore;
#[cfg(feature = "test-support")]
use super::super::owner_stream_drop::OwnerStreamDropControl;
use super::super::transitions::WorkflowRunTransitions;
use crate::agent_runtime::AgentRuntimeManager;
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use ora_db::RepositoryPool;
use std::path::PathBuf;
use std::sync::Arc;

/// Injects the existing engine, runtime, and coordination state without creating another owner.
pub(crate) struct WorkflowRunSetup {
    pub pool: RepositoryPool,
    pub skills_root: PathBuf,
    pub sessions_root: PathBuf,
    pub baselines_root: PathBuf,
    pub agent_runtime: Arc<AgentRuntimeManager>,
    pub engine: Arc<ConcreteWorkflowRunControl>,
    /// The raw engine, used by the debug coordinator to re-dispatch after a revision applies.
    pub raw_engine: Arc<ConcreteWorkflowRunEngine>,
    pub run_locks: Arc<KeyedResourceLocks>,
    pub transitions: Arc<WorkflowRunTransitions>,
    pub plugin_api: Arc<crate::plugin::PluginApi>,
    pub clock: SystemClock,
    /// E2E-only owner-stream drop control shared with the node executor.
    #[cfg(feature = "test-support")]
    pub owner_stream_drop: Arc<OwnerStreamDropControl>,
    /// Per-attempt tokens and accepted agent completion signals shared with the MCP server.
    pub agent_signals: Arc<AgentSignalStore>,
    /// Active script attempts shared with the node executor for run cancel and debug stop.
    pub script_attempts: Arc<super::super::script::ScriptAttemptRegistry>,
    /// The same execution drivers observed by Loop and debug quiescence.
    pub driver_tasks: Arc<super::super::executor::LoopExitTasks>,
    pub run_admissions: Arc<super::super::admission::RunAdmissions>,
}
