//! Re-validates a frozen run's declared dependencies before scheduling starts.
//!
//! A run freezes its graph, and the skill placements it deploys with, when it is created. Nothing
//! in that frozen state notices a dependency that disappears afterwards: uninstalling the plugin
//! that provided a bound Skill removes its catalog row and its package, but the run still holds a
//! receipt naming a worktree path that will never be materialized again. Starting such a run would
//! dispatch a prompt that says `/skill` while the package is absent, so the node silently runs
//! without the declared capability.
//!
//! Every operation that begins scheduling therefore re-resolves the graph's declared dependencies
//! against the live catalog and plugin host first, and refuses to start with the node and the
//! dependency named. The frozen receipt itself stays authoritative for execution: this module only
//! proves that its dependencies are still installable, so re-installing the dependency makes the
//! same run startable again without rewriting the run.
//!
//! Agent availability is deliberately not part of this check. Which agents exist depends on
//! installed plugins, and the runtime resolves the frozen agent identity when it starts the node
//! session and fails closed with `agent_not_installed`; rejecting an identity here would also
//! reject the portable identities the runtime deliberately accepts.

use super::prerequisites::SkillRoleWorkspaceInitializer;
use super::script::{AdapterError, ResolvedInterpreter};
use crate::error::BackendError;
use ora_application::{
    ApplicationError, ExecutionContext, NodeType, ScriptRuntime, StartPrerequisitesError,
    WorkflowGraph, WorkflowGraphNode, WorkflowRunEngineRepository, WorkflowRunPayload,
    WorkflowSkillReceipt,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowRunId, WorkflowRunStatus};
use std::path::Path;
use std::sync::Arc;

/// Which scheduling operation the dependency precheck guards.
///
/// The gate follows the transition the engine will attempt: a start that is already a no-op must
/// stay a no-op instead of turning into a dependency error, while a restart and a resume really do
/// schedule again and must never skip validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartOperation {
    /// A `Pending` run begins scheduling; every other status leaves the run unchanged.
    Start,
    /// Any non-`Running` run is reset and re-executes from its Start node.
    Restart,
}

impl StartOperation {
    /// Reports whether the operation actually schedules work in this run status.
    fn schedules(self, status: WorkflowRunStatus) -> bool {
        match self {
            Self::Start => status == WorkflowRunStatus::Pending,
            Self::Restart => status != WorkflowRunStatus::Running,
        }
    }
}

/// Function pointer that probes whether a host interpreter is available for a script runtime.
pub(super) type InterpreterProbe = fn(ScriptRuntime) -> Result<ResolvedInterpreter, AdapterError>;

/// The live sources every dependency precheck resolves against.
///
/// All live sources travel together because they answer one question: what is installed right now.
/// Passing them as one value keeps the scheduling entry points from threading positional parameters
/// through each layer.
#[derive(Clone, Copy)]
pub(super) struct DependencySources<'a> {
    pub pool: &'a RepositoryPool,
    agent_runtime: &'a crate::agent_runtime::AgentRuntimeManager,
    pub skills_root: &'a Path,
    pub plugin_api: &'a Arc<crate::plugin::PluginApi>,
    pub interpreter_probe: InterpreterProbe,
}

impl<'a> DependencySources<'a> {
    /// Groups the repository, skill catalog root, and plugin host one precheck reads.
    pub(super) fn new(
        pool: &'a RepositoryPool,
        agent_runtime: &'a crate::agent_runtime::AgentRuntimeManager,
        skills_root: &'a Path,
        plugin_api: &'a Arc<crate::plugin::PluginApi>,
    ) -> Self {
        Self {
            pool,
            agent_runtime,
            skills_root,
            plugin_api,
            interpreter_probe: super::script::probe_interpreter,
        }
    }

    /// Overrides the host interpreter probe for deterministic tests without mutating `PATH`.
    #[cfg(test)]
    pub(super) fn with_interpreter_probe(mut self, probe: InterpreterProbe) -> Self {
        self.interpreter_probe = probe;
        self
    }
}

/// Refuses to begin scheduling when a dependency the frozen graph declares is no longer available.
///
/// A run that will not schedule keeps its current state and reports no error, so idempotent
/// commands (starting an already running run, restarting one that is still running) still answer
/// with the run instead of a dependency failure.
pub(super) fn ensure_dependencies_available(
    dependencies: DependencySources<'_>,
    run_id: &WorkflowRunId,
    operation: StartOperation,
) -> Result<(), BackendError> {
    let context = load_context(dependencies.pool, run_id)?;
    if !operation.schedules(context.run.status) {
        return Ok(());
    }
    let graph = WorkflowGraph::parse(&context.graph_json).map_err(ApplicationError::from)?;
    let restart_graph;
    let dispatch_graph = if operation == StartOperation::Restart {
        restart_graph = ora_db::workflow_debug::WorkflowDebugStore::new(dependencies.pool.clone())
            .effective_graph_for_restart(run_id.as_ref())
            .map_err(BackendError::from_debug_store)?;
        &restart_graph
    } else {
        &graph
    };
    validate_executors(
        dispatch_graph
            .execution_scopes()
            .into_iter()
            .flat_map(WorkflowGraph::nodes),
    )?;
    let mut payload = match context.run.payload.as_deref() {
        Some(raw) => {
            let payload: WorkflowRunPayload = serde_json::from_str(raw).map_err(|error| {
                ApplicationError::WorkflowRunStartFailed {
                    message: format!("failed to parse frozen workflow run payload: {error}"),
                }
            })?;
            Some(payload)
        }
        None => None,
    };
    let receipt = match payload.as_ref() {
        Some(payload) => dependencies.validate_frozen_graph(&graph, &payload.skill_receipt)?,
        None => dependencies.resolve_graph(&graph)?,
    };
    let workspace_root = dependencies
        .agent_runtime
        .workspace_cwd(&context.workspace.id)
        .ok();
    if operation == StartOperation::Restart {
        let store = ora_db::workflow_debug::WorkflowDebugStore::new(dependencies.pool.clone());
        let entries = store
            .effective_scripts_for_restart(run_id.as_ref())
            .map_err(BackendError::from_debug_store)?;
        super::script::ensure_effective_scripts_confirmed(
            dependencies.pool,
            &context.run.workflow_id,
            context.workflow_origin,
            &entries,
            workspace_root.as_deref(),
        )?;
        validate_effective_script_prerequisites(
            &entries,
            workspace_root.as_deref(),
            dependencies.interpreter_probe,
        )?;
    } else {
        super::script::ensure_scripts_confirmed(
            dependencies.pool,
            &context.run.workflow_id,
            context.workflow_origin,
            &graph,
            workspace_root.as_deref(),
        )?;
        validate_script_prerequisites(
            &graph,
            workspace_root.as_deref(),
            dependencies.interpreter_probe,
        )?;
    }
    // A switched snapshot may have deferred binding a Skill used only by retained history.
    // Full scheduling must freeze those missing identities before dispatch.
    if let (Some(raw), Some(payload)) = (context.run.payload.as_deref(), payload.as_mut())
        && payload.skill_receipt.add_missing_bindings(receipt)
    {
        let serialized = serde_json::to_string(payload).map_err(|error| {
            ApplicationError::WorkflowRunStartFailed {
                message: error.to_string(),
            }
        })?;
        let refreshed = SqliteWorkflowRunEngineRepository::new(dependencies.pool.clone())
            .refresh_prechecked_payload(run_id, context.run.status, Some(raw), &serialized)
            .map_err(|error| {
                BackendError::from_debug_repository(
                    "failed to freeze scheduling dependencies",
                    error,
                )
            })?;
        if !refreshed {
            return Err(ApplicationError::WorkflowRunStartFailed {
                message: "run changed during dependency precheck".to_string(),
            }
            .into());
        }
    }
    Ok(())
}

/// Verifies that every effective script entry in scope has an executable host interpreter.
pub(super) fn validate_effective_script_prerequisites(
    entries: &[ora_db::workflow_debug::EffectiveScriptEntry],
    workspace_root: Option<&Path>,
    probe: InterpreterProbe,
) -> Result<(), BackendError> {
    for entry in entries {
        let node = &entry.node;
        if node.node_type == NodeType::Script
            && let Some(config) = node.script_config.as_ref()
        {
            if let Err(err) = probe(config.runtime) {
                return Err(match err {
                    AdapterError::InterpreterNotFound { runtime } => {
                        ApplicationError::WorkflowScriptInterpreterNotFound {
                            node_id: node.id.clone(),
                            node_title: super::prerequisites::node_display_name(node),
                            runtime: runtime.to_string(),
                        }
                    }
                    other => ApplicationError::WorkflowRunStartFailed {
                        message: format!("script node `{}` precheck failed: {other}", node.id),
                    },
                }
                .into());
            }
            if let Some(workspace_root) = workspace_root
                && let ora_application::ScriptSource::WorkspaceFile { path, .. } = &config.source
                && let Err(err) = super::script::resolve_workspace_file(workspace_root, path)
            {
                ora_logging::ora_warn!(
                    node_id = %node.id,
                    path = %path,
                    error = %err,
                    "script node workspaceFile does not exist yet at preflight; will re-verify at dispatch"
                );
            }
        }
    }
    Ok(())
}

/// Verifies that every Script node in `graph` has an executable host interpreter.
///
/// When `workspace_root` is provided, missing `workspaceFile` targets are logged as a non-blocking
/// hint during preflight because an upstream node may generate the script file before dispatch;
/// dispatch performs the authoritative file existence and workspace-boundary check.
fn validate_script_prerequisites(
    graph: &WorkflowGraph,
    workspace_root: Option<&Path>,
    probe: InterpreterProbe,
) -> Result<(), BackendError> {
    let nodes: Vec<_> = graph
        .execution_scopes()
        .into_iter()
        .flat_map(WorkflowGraph::nodes)
        .collect();
    validate_script_nodes(&nodes, workspace_root, probe)
}

/// Checks interpreters for the selected scheduling obligations.
fn validate_script_nodes(
    nodes: &[&WorkflowGraphNode],
    workspace_root: Option<&Path>,
    probe: InterpreterProbe,
) -> Result<(), BackendError> {
    for node in nodes {
        if node.node_type == NodeType::Script
            && let Some(config) = node.script_config.as_ref()
        {
            if let Err(err) = probe(config.runtime) {
                return Err(match err {
                    AdapterError::InterpreterNotFound { runtime } => {
                        ApplicationError::WorkflowScriptInterpreterNotFound {
                            node_id: node.id.clone(),
                            node_title: super::prerequisites::node_display_name(node),
                            runtime: runtime.to_string(),
                        }
                    }
                    other => ApplicationError::WorkflowRunStartFailed {
                        message: format!("script node `{}` precheck failed: {other}", node.id),
                    },
                }
                .into());
            }
            if let Some(workspace_root) = workspace_root
                && let ora_application::ScriptSource::WorkspaceFile { path, .. } = &config.source
                && let Err(err) = super::script::resolve_workspace_file(workspace_root, path)
            {
                ora_logging::ora_warn!(
                    node_id = %node.id,
                    path = %path,
                    error = %err,
                    "script node workspaceFile does not exist yet at preflight; will re-verify at dispatch"
                );
            }
        }
    }
    Ok(())
}

impl DependencySources<'_> {
    /// Resolves all scheduling dependencies and returns the Skill receipt to freeze on a switch.
    pub(super) fn resolve_graph(
        &self,
        graph: &WorkflowGraph,
    ) -> Result<WorkflowSkillReceipt, BackendError> {
        let receipt =
            SkillRoleWorkspaceInitializer::new(self.skills_root.to_path_buf(), self.pool.clone())
                .resolve_graph(graph)
                .map_err(ApplicationError::from_start_prerequisites_error)?;
        validate_mcp_bindings(self.plugin_api, graph)
            .map_err(ApplicationError::from_start_prerequisites_error)?;
        Ok(receipt)
    }

    /// Re-validates a frozen run's dependencies against any already-frozen exact catalog skill IDs.
    pub(super) fn validate_frozen_graph(
        &self,
        graph: &WorkflowGraph,
        frozen_receipt: &WorkflowSkillReceipt,
    ) -> Result<WorkflowSkillReceipt, BackendError> {
        let receipt =
            SkillRoleWorkspaceInitializer::new(self.skills_root.to_path_buf(), self.pool.clone())
                .validate_frozen_graph(graph, frozen_receipt)
                .map_err(ApplicationError::from_start_prerequisites_error)?;
        validate_mcp_bindings(self.plugin_api, graph)
            .map_err(ApplicationError::from_start_prerequisites_error)?;
        Ok(receipt)
    }

    /// Validates the shared dispatch subset before resuming a failed run.
    pub(super) fn resolve_resume_nodes(
        &self,
        nodes: &[&WorkflowGraphNode],
        frozen_receipt: Option<&WorkflowSkillReceipt>,
    ) -> Result<WorkflowSkillReceipt, BackendError> {
        validate_executors(nodes.iter().copied())?;
        let receipt =
            SkillRoleWorkspaceInitializer::new(self.skills_root.to_path_buf(), self.pool.clone())
                .resolve_nodes(nodes, frozen_receipt)
                .map_err(ApplicationError::from_start_prerequisites_error)?;
        validate_mcp_nodes(self.plugin_api, nodes)
            .map_err(ApplicationError::from_start_prerequisites_error)?;
        Ok(receipt)
    }
}

/// Validate only the dispatch scope. Never require the author's plugins locally.
pub(super) fn validate_executors<'a>(
    nodes: impl Iterator<Item = &'a WorkflowGraphNode>,
) -> Result<(), BackendError> {
    let missing: Vec<_> = nodes
        .filter(|node| node.node_type == NodeType::Agent)
        .filter(|node| {
            !node
                .agent_config
                .as_ref()
                .is_some_and(|c| c.executor.is_explicit())
        })
        .map(super::prerequisites::node_display_name)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(BackendError::new(
        crate::error::ErrorClassification::InvalidRequest,
        ora_contracts::PublicError::WorkflowExecutorRequired(
            ora_contracts::WorkflowExecutorRequiredParams {
                nodes: missing.join(", "),
            },
        ),
        "workflow nodes require an explicit Agent and model",
    ))
}

/// Rejects every enabled MCP binding whose plugin is no longer installed.
///
/// MCP bindings are plugin installation dependencies: the node's frozen allowlist only becomes a
/// session selection after a session starts, so without this check an uninstalled MCP plugin keeps
/// a run startable until the owning node fails. Discovery reads the installed tree directly, the
/// same catalog session setup resolves a selection against, so the check cannot pass on a cached
/// snapshot of a package that is already gone. Configuration completeness is not checked here — an
/// installed but unconfigured MCP is a configuration problem the settings surface owns, and session
/// setup already refuses to deliver it.
fn validate_mcp_bindings(
    plugin_api: &crate::plugin::PluginApi,
    graph: &WorkflowGraph,
) -> Result<(), StartPrerequisitesError> {
    let nodes: Vec<_> = graph
        .execution_scopes()
        .into_iter()
        .flat_map(WorkflowGraph::nodes)
        .collect();
    validate_mcp_nodes(plugin_api, &nodes)
}

/// Checks installed MCP identities for the selected nodes.
fn validate_mcp_nodes(
    plugin_api: &crate::plugin::PluginApi,
    nodes: &[&WorkflowGraphNode],
) -> Result<(), StartPrerequisitesError> {
    let manager = ora_plugin_manager::PluginManager::discover(plugin_api.home_directory());
    let installed = manager.installed_plugins();
    for node in nodes
        .iter()
        .filter(|node| node.node_type == NodeType::Agent)
    {
        let Some(config) = &node.agent_config else {
            continue;
        };
        for binding in config.mcps.iter().filter(|binding| binding.enabled) {
            let installed_mcp = installed.iter().any(|plugin| {
                plugin.id == binding.mcp_id
                    && matches!(
                        plugin.contributes,
                        ora_plugin_manager::PluginContribution::Mcp(_)
                    )
            });
            if !installed_mcp {
                return Err(StartPrerequisitesError::WorkflowMcpNotFound {
                    node_id: node.id.clone(),
                    node_title: super::prerequisites::node_display_name(node),
                    mcp_id: binding.mcp_id.canonical(),
                });
            }
        }
    }
    Ok(())
}

/// Reads the run's frozen graph and workspace, or reports the run as missing.
fn load_context(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
) -> Result<ExecutionContext, BackendError> {
    SqliteWorkflowRunEngineRepository::new(pool.clone())
        .find_execution_context(run_id)
        .map_err(|error| BackendError::internal("failed to load workflow run dependencies", error))?
        .ok_or_else(|| {
            BackendError::from(ApplicationError::WorkflowRunNotFound {
                run_id: run_id.to_string(),
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// A start only schedules when the run is `Pending`; every other status is an idempotent
    /// answer, so a dependency that disappeared must not turn it into an error.
    #[test]
    fn start_operation_only_validates_a_pending_run() {
        assert_eq!(
            [
                WorkflowRunStatus::Pending,
                WorkflowRunStatus::Running,
                WorkflowRunStatus::Succeeded,
                WorkflowRunStatus::Failed,
                WorkflowRunStatus::Cancelled,
            ]
            .map(|status| StartOperation::Start.schedules(status)),
            [true, false, false, false, false]
        );
    }

    /// A restart resets every non-running status and therefore always re-executes.
    #[test]
    fn restart_operation_validates_every_resettable_status() {
        assert_eq!(
            [
                WorkflowRunStatus::Pending,
                WorkflowRunStatus::Running,
                WorkflowRunStatus::Succeeded,
                WorkflowRunStatus::Failed,
                WorkflowRunStatus::Cancelled,
            ]
            .map(|status| StartOperation::Restart.schedules(status)),
            [true, false, true, true, true]
        );
    }

    fn missing_probe(runtime: ScriptRuntime) -> Result<ResolvedInterpreter, AdapterError> {
        Err(AdapterError::InterpreterNotFound {
            runtime: runtime.as_str(),
        })
    }

    /// Preflight returns a dedicated parameterized error naming the node title (or ID fallback)
    /// and missing runtime for both top-level and nested-loop script nodes.
    #[test]
    fn validate_script_prerequisites_reports_node_and_runtime_for_missing_interpreter() {
        let titled_graph = WorkflowGraph::parse(
            r#"{"nodes":[
                {"id":"start","data":{"kind":"start"}},
                {"id":"lint","data":{"kind":"script","title":"Run linter","scriptConfig":{
                    "runtime":"python",
                    "source":{"kind":"inline","code":"def main(i):\n  return {}"},
                    "outputs":[],
                    "timeoutMs":5000,
                    "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                }}}
            ],"edges":[{"source":"start","target":"lint"}]}"#,
        )
        .expect("parse titled script graph");

        let titled_err = validate_script_prerequisites(
            &titled_graph,
            /*workspace_root*/ None,
            missing_probe,
        )
        .expect_err("missing interpreter must fail precheck");
        assert_eq!(
            titled_err.public_error(),
            &ora_contracts::PublicError::WorkflowScriptInterpreterNotFound(Box::new(
                ora_contracts::WorkflowScriptInterpreterNotFoundParams {
                    node_id: "lint".to_string(),
                    node_title: "Run linter".to_string(),
                    runtime: "python".to_string(),
                }
            ))
        );

        let untitled_loop_graph = WorkflowGraph::parse(
            r#"{"schemaVersion":2,"nodes":[
                {"id":"start","data":{"kind":"start"}},
                {"id":"loop1","data":{
                    "kind":"loop",
                    "loopConfig":{
                        "maxIterations":2,
                        "maxIterationsBehavior":"succeed",
                        "variables":[],
                        "until":{"logic":"and","conditions":[]},
                        "outputs":[]
                    }
                }},
                {"id":"l_start","data":{"kind":"start","containerId":"loop1"}},
                {"id":"inner","data":{"kind":"script","containerId":"loop1","scriptConfig":{
                    "runtime":"powershell",
                    "source":{"kind":"inline","code":"Write-Output 'hi'"},
                    "outputs":[],
                    "timeoutMs":5000,
                    "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
                }}}
            ],"edges":[
                {"source":"start","target":"loop1"},
                {"source":"l_start","target":"inner"}
            ]}"#,
        )
        .expect("parse loop script graph");

        let nested_err = validate_script_prerequisites(
            &untitled_loop_graph,
            /*workspace_root*/ None,
            missing_probe,
        )
        .expect_err("missing interpreter inside loop body must fail precheck");
        assert_eq!(
            nested_err.public_error(),
            &ora_contracts::PublicError::WorkflowScriptInterpreterNotFound(Box::new(
                ora_contracts::WorkflowScriptInterpreterNotFoundParams {
                    node_id: "inner".to_string(),
                    node_title: "inner".to_string(),
                    runtime: "powershell".to_string(),
                }
            ))
        );
    }
}
