use super::WorkflowRuns;
use crate::error::BackendError;
use crate::workflow::run::prerequisites::{node_display_name, resolve_graph_ref_skill_entry};
use ora_application::{
    ApplicationError, ExecutionContext, WorkflowGraph, WorkflowRunEngineRepository,
    WorkflowRunPayload,
};
use ora_contracts::{
    GetWorkflowAssetImpactRequest, GetWorkflowAssetImpactResponse, WorkflowAssetRunImpact,
};
use ora_db::{SqliteSkillRepository, SqliteWorkflowRunEngineRepository};
use ora_domain::{AgentRef, WorkflowRunStatus};

impl WorkflowRuns {
    /// Checks nonterminal runs against their own frozen graph and Skill receipt.
    pub fn asset_impact(
        &self,
        request: GetWorkflowAssetImpactRequest,
    ) -> Result<GetWorkflowAssetImpactResponse, BackendError> {
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        let run_ids = repository.list_active_runs().map_err(|error| {
            BackendError::internal("failed to list active workflow runs", error)
        })?;
        let mut response = GetWorkflowAssetImpactResponse {
            runs: Vec::new(),
            unreadable: 0,
        };
        for id in run_ids {
            match repository.find_execution_context(&id) {
                Ok(Some(context))
                    if matches!(
                        context.run.status,
                        WorkflowRunStatus::Pending | WorkflowRunStatus::Running
                    ) =>
                {
                    match self.affected_nodes(&context, &request) {
                        Ok((node_titles, incomplete)) => {
                            if incomplete {
                                response.unreadable += 1;
                            }
                            if !node_titles.is_empty() {
                                response.runs.push(WorkflowAssetRunImpact {
                                    run_id: id.to_string(),
                                    name: context.run.name,
                                    node_titles,
                                });
                            }
                        }
                        Err(_) => response.unreadable += 1,
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => response.unreadable += 1,
            }
        }
        Ok(response)
    }

    /// Matches enabled bindings, honoring frozen identities before any legacy reference lookup.
    fn affected_nodes(
        &self,
        context: &ExecutionContext,
        request: &GetWorkflowAssetImpactRequest,
    ) -> Result<(Vec<String>, bool), BackendError> {
        let graph = WorkflowGraph::parse(&context.graph_json).map_err(ApplicationError::from)?;
        let payload = if request.skill_ids.is_empty() {
            Ok(None)
        } else {
            context
                .run
                .payload
                .as_deref()
                .map(serde_json::from_str::<WorkflowRunPayload>)
                .transpose()
        };
        let mut incomplete = payload.is_err();
        let skills = SqliteSkillRepository::new(self.pool.clone());
        let mut titles = Vec::new();
        let bindings = if request.plugin_ids.is_empty() {
            Vec::new()
        } else {
            SqliteWorkflowRunEngineRepository::new(self.pool.clone())
                .list_node_runs(&context.run.id)
                .map_err(|source| {
                    BackendError::internal("failed to read workflow agent bindings", source)
                })?
                .into_iter()
                .filter_map(|row| {
                    let executor =
                        ora_application::AgentExecutor::from_attempt(row.payload.as_deref())?;
                    Some((row.node_id, executor.agent_cli))
                })
                .collect()
        };
        for node in graph
            .execution_scopes()
            .into_iter()
            .flat_map(WorkflowGraph::nodes)
        {
            let Some(config) = node.agent_config.as_ref() else {
                continue;
            };
            let mut bound = bindings.iter().filter(|(id, _)| id == &node.id).peekable();
            let plugin_affected = if bound.peek().is_some() {
                bound.any(|(_, agent)| request.plugin_ids.contains(agent))
            } else {
                config.executor.is_explicit()
                    && AgentRef::parse(&config.executor.agent_cli)
                        .is_ok_and(|agent| request.plugin_ids.iter().any(|id| id == agent.as_str()))
            } || config.mcps.iter().any(|binding| {
                binding.enabled && request.plugin_ids.contains(&binding.mcp_id.canonical())
            });
            let mut skill_affected = false;
            if !request.skill_ids.is_empty()
                && let Ok(payload) = &payload
            {
                for binding in config.skills.iter().filter(|binding| binding.enabled) {
                    let frozen_id = payload
                        .as_ref()
                        .and_then(|payload| {
                            payload
                                .skill_receipt
                                .bindings_for_node(&node.id)
                                .into_iter()
                                .find(|frozen| frozen.skill_id == binding.skill_id)
                        })
                        .and_then(|frozen| frozen.catalog_skill_id.as_deref());
                    skill_affected |= match frozen_id {
                        Some(id) => request.skill_ids.iter().any(|target| target == id),
                        None => match resolve_graph_ref_skill_entry(
                            &self.skills_root,
                            &skills,
                            &binding.skill_id,
                        ) {
                            Ok(Some(resolved)) => {
                                request.skill_ids.contains(&resolved.catalog_skill_id)
                            }
                            Ok(None) => false,
                            Err(_) => {
                                incomplete = true;
                                false
                            }
                        },
                    };
                }
            }
            if plugin_affected || skill_affected {
                let title = node_display_name(node);
                if !titles.contains(&title) {
                    titles.push(title);
                }
            }
        }
        Ok((titles, incomplete))
    }
}
