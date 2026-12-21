//! Run-level dispatch wave gates and per-attempt effective-revision dispatch backstop.

use super::WorkflowRunEngine;
use crate::project::Clock;
use crate::workflow_run::engine::failure::NodeFailure;
use crate::workflow_run::engine::graph::{WorkflowGraph, WorkflowGraphNode};
use crate::workflow_run::engine::node_executor::EngineError;
use crate::workflow_run::engine::node_runtime::{AsyncNodeRuntime, RegisteredNodeRuntime};
use crate::workflow_run::engine::node_type::NodeType;
use crate::workflow_run::engine::ports::{
    ExecutionContext, FailurePropagation, WorkflowNodeRunIdGenerator, WorkflowRunEngineRepository,
};
use crate::workflow_run::engine::run_end::EndingNodeRun;
use crate::workflow_run::engine::skill_delivery::WorkflowRunWavePayload;
use crate::workflow_run::engine::variable_pool::WorkflowVariablePool;
use ora_domain::WorkflowNodeRunId;
use std::sync::Arc;

impl<R, G, C> WorkflowRunEngine<R, G, C>
where
    R: WorkflowRunEngineRepository,
    G: WorkflowNodeRunIdGenerator,
    C: Clock,
{
    /// Evaluates async-runtime dispatch gates across the full graph (including nested Loop bodies)
    /// so gated runs fail closed once at run level before any wave dispatches.
    pub(super) fn check_run_dispatch_gate(
        &self,
        graph: &WorkflowGraph,
        context: &ExecutionContext,
        payload: &WorkflowRunWavePayload<'_>,
    ) -> Option<Box<NodeFailure>> {
        let mut script_wave_handled = false;
        if let Some(RegisteredNodeRuntime::Async(script_rt)) =
            self.runtimes.runtime(NodeType::Script)
        {
            match script_rt.check_run_wave(graph, context, payload) {
                Ok(Some(())) => script_wave_handled = true,
                Ok(None) => {}
                Err(failure) => return Some(failure),
            }
        }
        self.check_run_dispatch_gate_nodes(graph, context, script_wave_handled)
    }

    fn check_run_dispatch_gate_nodes(
        &self,
        graph: &WorkflowGraph,
        context: &ExecutionContext,
        skip_scripts: bool,
    ) -> Option<Box<NodeFailure>> {
        for node in graph.nodes() {
            if skip_scripts && node.node_type == NodeType::Script {
                continue;
            }
            if let Some(RegisteredNodeRuntime::Async(runtime)) =
                self.runtimes.runtime(node.node_type)
                && let Err(failure) = runtime.check_dispatch(node, context)
            {
                return Some(failure);
            }
            if let Some((_, body)) = graph.loop_body(&node.id)
                && let Some(failure) =
                    self.check_run_dispatch_gate_nodes(body, context, skip_scripts)
            {
                return Some(failure);
            }
        }
        None
    }

    /// Consults the async runtime's dispatch gate as a per-attempt backstop before handing the
    /// attempt to the executor.
    ///
    /// Returns `Ok(true)` when dispatched and `Ok(false)` when refused. Refusal fails the node and
    /// run atomically with `FailurePropagation::Run` without re-entering `run_schedule`, so
    /// composite `continue` strategies can never absorb a policy refusal and dispatch never
    /// recurses.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_async_node(
        &self,
        runtime: &Arc<dyn AsyncNodeRuntime>,
        node_run_id: &WorkflowNodeRunId,
        node: &WorkflowGraphNode,
        context: &ExecutionContext,
        graph: &WorkflowGraph,
        scope_id: &ora_domain::WorkflowScopeId,
        pool: &WorkflowVariablePool,
    ) -> Result<bool, EngineError> {
        let revised = self
            .repository
            .revised_graph(&context.run.id, node_run_id)?;
        let effective_node = revised
            .as_ref()
            .and_then(|revised_graph| revised_graph.execution_node(&node.id))
            .unwrap_or(node);
        if let Err(failure) = runtime.check_dispatch(effective_node, context) {
            let now = self.clock.now_timestamp_millis();
            let advanced =
                self.repository
                    .fail_node(node_run_id, *failure, FailurePropagation::Run, now)?;
            if advanced.committed() {
                self.run_events.publish_run_invalidated(&context.run.id);
            }
            self.report_failed_advance(
                &context.run.id,
                advanced,
                EndingNodeRun {
                    node_id: effective_node.id.clone(),
                    node_run_id: node_run_id.clone(),
                },
                now,
            );
            return Ok(false);
        }
        // The caller supplies the scope-local topology; revisions replace node configuration.
        runtime.dispatch(node_run_id, effective_node, context, graph, scope_id, pool);
        Ok(true)
    }
}
