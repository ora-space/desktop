use super::{SkillRoleWorkspaceInitializer, node_display_name, resolve_graph_ref_skill_entry};
use crate::BackendError;
use crate::clock::SystemClock;
use crate::plugin_origins::SourceNamespaceOrigins;
use crate::skill_catalog::{ResolvedSkill, resolve_cataloged_skill};
use ora_application::{
    ApplicationError, Clock, NodeType, SkillRepository, StartPrerequisitesError,
    UuidWorkflowIdGenerator, WorkflowGraph, WorkflowIdGenerator, WorkflowRepository,
    collect_group_old_references, graphs_equal_ignoring_viewport, plugin_origin_contract,
    rewrite_graph_skill_references,
};
use ora_contracts::{
    InspectWorkflowSkillAmbiguitiesRequest, InspectWorkflowSkillAmbiguitiesResponse,
    RewriteWorkflowSkillReferencesRequest, RewriteWorkflowSkillReferencesResponse,
    RewriteWorkflowSkillReferencesStatus, SkillAvailability, SkillSource,
    WorkflowSkillAmbiguityCandidate, WorkflowSkillAmbiguityGroup, WorkflowSkillAmbiguityNode,
    WorkflowSkillRewriteValidation, WorkflowSnapshot as ContractWorkflowSnapshot,
    WorkflowStaleLocalSkillGroup,
};
use ora_db::{
    RepositoryPool, RewriteAndPublishResult, SqlitePluginSourceNamespaceRepository,
    SqliteSkillRepository, SqliteWorkflowRepository,
};
use ora_domain::{
    PluginOriginCatalog, PluginOriginSource, Skill, SkillId, SkillOrigin, WorkflowId,
    WorkflowSnapshot, WorkflowSnapshotId,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Inspects a target workflow snapshot across the whole executable graph and returns every
/// ambiguous bare-name (or historical `ns:name`) skill group together with all distinct raw
/// reference spellings (including disabled bindings) and candidate availabilities.
pub(crate) fn inspect_workflow_skill_ambiguities(
    skills_root: &Path,
    pool: &RepositoryPool,
    request: InspectWorkflowSkillAmbiguitiesRequest,
) -> Result<InspectWorkflowSkillAmbiguitiesResponse, BackendError> {
    let workflow_repo = SqliteWorkflowRepository::new(pool.clone());
    let workflow_id = WorkflowId::new(request.workflow_id);
    let detail = workflow_repo
        .get_workflow_detail(&workflow_id)
        .map_err(|source| ApplicationError::WorkflowRepository { source })?
        .ok_or_else(|| ApplicationError::WorkflowNotFound {
            workflow_id: workflow_id.to_string(),
        })?;

    let target_snapshot =
        match request.snapshot_id.as_deref() {
            Some(raw_id) => {
                let snapshot_id = WorkflowSnapshotId::new(raw_id);
                workflow_repo
                    .find_snapshot_by_id(&workflow_id, &snapshot_id)
                    .map_err(|source| ApplicationError::WorkflowRepository { source })?
                    .ok_or_else(|| ApplicationError::WorkflowSnapshotNotFound {
                        workflow_id: workflow_id.to_string(),
                        version: raw_id.to_string(),
                    })?
            }
            None => detail.published.clone().ok_or_else(|| {
                ApplicationError::WorkflowSnapshotNotFound {
                    workflow_id: workflow_id.to_string(),
                    version: "published".to_string(),
                }
            })?,
        };

    let is_current_published = detail
        .published
        .as_ref()
        .is_some_and(|published| published.id == target_snapshot.id);
    let draft_matches_published = detail.published.as_ref().is_some_and(|published| {
        graphs_equal_ignoring_viewport(&detail.draft.graph, &published.graph).unwrap_or(false)
    });

    let graph = WorkflowGraph::parse(&target_snapshot.graph)
        .map_err(ApplicationError::WorkflowRunGraphParse)?;
    let skill_repo = SqliteSkillRepository::new(pool.clone());
    let active_skills = skill_repo
        .list_skills()
        .map_err(|source| ApplicationError::WorkflowRepository { source })?;
    let origins =
        SourceNamespaceOrigins::new(SqlitePluginSourceNamespaceRepository::new(pool.clone()))
            .plugin_origins();

    let mut exact_catalog_ids = HashSet::new();
    let mut groups_by_key: HashMap<String, WorkflowSkillAmbiguityGroup> = HashMap::new();
    let mut group_order: Vec<String> = Vec::new();
    let mut blocking_nodes = Vec::new();

    for node in graph
        .execution_scopes()
        .into_iter()
        .flat_map(WorkflowGraph::nodes)
        .filter(|node| node.node_type == NodeType::Agent)
    {
        let Some(config) = &node.agent_config else {
            continue;
        };
        let mut seen_refs = HashSet::new();
        for binding in config.skills.iter().filter(|skill| skill.enabled) {
            if !seen_refs.insert(binding.skill_id.clone()) {
                continue;
            }
            if binding.skill_id.trim().is_empty()
                || binding.skill_id.starts_with("plugin:")
                || binding.skill_id.starts_with("local:")
            {
                continue;
            }
            if skill_repo
                .find_skill_including_deleted(&SkillId::new(&binding.skill_id))
                .map_err(|source| ApplicationError::WorkflowRepository { source })?
                .is_some()
            {
                exact_catalog_ids.insert(binding.skill_id.clone());
                continue;
            }
            // `<ns>/<id>` resolves by plugin namespace and never joins bare-name disambiguation.
            let plugin_reference =
                !binding.skill_id.contains(':') && binding.skill_id.matches('/').count() == 1;
            if plugin_reference {
                // Disabled bindings never enter this scan and must not block rewriting.
                if active_skills
                    .iter()
                    .filter(|skill| skill.namespace.as_ref() == binding.skill_id)
                    .count()
                    > 1
                    && !blocking_nodes
                        .iter()
                        .any(|item: &WorkflowSkillAmbiguityNode| item.node_id == node.id)
                {
                    blocking_nodes.push(WorkflowSkillAmbiguityNode {
                        node_id: node.id.clone(),
                        node_title: node_display_name(node),
                    });
                }
                continue;
            }
            let candidate_name = binding
                .skill_id
                .rsplit(':')
                .next()
                .unwrap_or(&binding.skill_id);
            let mut matching: Vec<&Skill> = active_skills
                .iter()
                .filter(|skill| skill.name.eq_ignore_ascii_case(candidate_name))
                .collect();
            if matching.len() <= 1 {
                continue;
            }
            matching.sort_by(|a, b| a.id.as_ref().cmp(b.id.as_ref()));
            let group_key = candidate_name.to_ascii_lowercase();
            let node_entry = WorkflowSkillAmbiguityNode {
                node_id: node.id.clone(),
                node_title: node_display_name(node),
            };
            if let Some(existing) = groups_by_key.get_mut(&group_key) {
                if !existing
                    .affected_nodes
                    .iter()
                    .any(|item| item.node_id == node_entry.node_id)
                {
                    existing.affected_nodes.push(node_entry);
                }
            } else {
                let candidates = matching
                    .iter()
                    .map(|skill| map_candidate(skills_root, &origins, skill))
                    .collect();
                group_order.push(group_key.clone());
                groups_by_key.insert(
                    group_key.clone(),
                    WorkflowSkillAmbiguityGroup {
                        group_key,
                        display_name: candidate_name.to_string(),
                        old_references: Vec::new(),
                        affected_nodes: vec![node_entry],
                        candidates,
                    },
                );
            }
        }
    }

    if !group_order.is_empty() {
        let group_keys: HashSet<String> = group_order.iter().cloned().collect();
        // Exclude active catalog IDs before collecting old references, including disabled bindings.
        for skill in &active_skills {
            exact_catalog_ids.insert(skill.id.to_string());
        }
        let old_refs_map =
            collect_group_old_references(&target_snapshot.graph, &group_keys, &exact_catalog_ids)
                .map_err(|_| {
                ApplicationError::WorkflowRunGraphParse(ora_application::GraphError::InvalidJson)
            })?;
        for key in &group_order {
            if let Some(group) = groups_by_key.get_mut(key)
                && let Some(refs) = old_refs_map.get(key)
            {
                for reference in refs {
                    // Soft-deleted exact IDs can occur in disabled or unreachable bindings.
                    if skill_repo
                        .find_skill_including_deleted(&SkillId::new(reference))
                        .map_err(|source| ApplicationError::WorkflowRepository { source })?
                        .is_none()
                    {
                        group.old_references.push(reference.clone());
                    }
                }
            }
        }
    }

    let groups = group_order
        .into_iter()
        .filter_map(|key| groups_by_key.remove(&key))
        .collect();

    // Collect retired local Skill IDs across the whole authoring document, including disabled
    // bindings and nodes unreachable from Start, so a stale local binding never surfaces as a raw
    // UUID or is omitted from auto-repair baseline checks.
    let mut raw_document: serde_json::Value = serde_json::from_str(&target_snapshot.graph)
        .map_err(|_| {
            ApplicationError::WorkflowRunGraphParse(ora_application::GraphError::InvalidJson)
        })?;
    let raw_graph = WorkflowGraph::document_graph_mut(&mut raw_document)
        .map_err(ApplicationError::WorkflowRunGraphParse)?;
    let raw_agent_nodes = raw_graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| {
            node.get("data")
                .and_then(|data| data.get("kind"))
                .and_then(serde_json::Value::as_str)
                == Some("agent")
        });
    let mut stale_local_skills: Vec<WorkflowStaleLocalSkillGroup> = Vec::new();
    let mut stale_index_by_ref: HashMap<String, usize> = HashMap::new();
    for node in raw_agent_nodes {
        let Some(node_id) = node.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(skills) = node
            .get("data")
            .and_then(|data| data.get("agentConfig"))
            .and_then(|config| config.get("skills"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        let node_title = node
            .get("data")
            .and_then(|data| data.get("title"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(node_id)
            .to_string();
        let mut seen_refs = HashSet::new();
        for entry in skills {
            let Some(reference) = entry.get("skillId").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if reference.trim().is_empty() || !seen_refs.insert(reference.to_string()) {
                continue;
            }
            let Some(retired) = skill_repo
                .find_skill_including_deleted(&SkillId::new(reference))
                .map_err(|source| ApplicationError::WorkflowRepository { source })?
                .filter(|skill| {
                    skill.audit_fields.is_deleted && matches!(skill.origin, SkillOrigin::Local)
                })
            else {
                continue;
            };
            let node_entry = WorkflowSkillAmbiguityNode {
                node_id: node_id.to_string(),
                node_title: node_title.clone(),
            };
            if let Some(index) = stale_index_by_ref.get(reference).copied() {
                let group = &mut stale_local_skills[index];
                if !group
                    .affected_nodes
                    .iter()
                    .any(|item| item.node_id == node_entry.node_id)
                {
                    group.affected_nodes.push(node_entry);
                }
                continue;
            }
            let candidate = active_skills
                .iter()
                .filter(|skill| {
                    matches!(skill.origin, SkillOrigin::Local)
                        && skill.name.eq_ignore_ascii_case(&retired.name)
                })
                .min_by(|left, right| left.id.as_ref().cmp(right.id.as_ref()))
                .map(|skill| map_candidate(skills_root, &origins, skill));
            stale_index_by_ref.insert(reference.to_string(), stale_local_skills.len());
            stale_local_skills.push(WorkflowStaleLocalSkillGroup {
                old_reference: reference.to_string(),
                local_skill_name: retired.name,
                affected_nodes: vec![node_entry],
                candidate,
            });
        }
    }

    Ok(InspectWorkflowSkillAmbiguitiesResponse {
        snapshot_id: target_snapshot.id.to_string(),
        is_current_published,
        draft_matches_published,
        groups,
        blocking_nodes,
        stale_local_skills,
    })
}

/// Shared atomic operation that verifies the expected published baseline, rewrites matching skill
/// references in the draft without altering unrelated numeric literals, runs pre-publish skill
/// validation, and updates the draft + publishes a new snapshot inside a single SQLite transaction.
pub(crate) fn rewrite_workflow_skill_references(
    skills_root: &Path,
    pool: &RepositoryPool,
    clock: SystemClock,
    request: RewriteWorkflowSkillReferencesRequest,
) -> Result<RewriteWorkflowSkillReferencesResponse, BackendError> {
    let workflow_repo = SqliteWorkflowRepository::new(pool.clone());
    let workflow_id = WorkflowId::new(request.workflow_id);
    let expected_snapshot_id = WorkflowSnapshotId::new(request.expected_published_snapshot_id);

    let detail = workflow_repo
        .get_workflow_detail(&workflow_id)
        .map_err(|source| ApplicationError::WorkflowRepository { source })?
        .ok_or_else(|| ApplicationError::WorkflowNotFound {
            workflow_id: workflow_id.to_string(),
        })?;

    let Some(published) = detail.published.as_ref() else {
        return Ok(status_response(
            RewriteWorkflowSkillReferencesStatus::BaselineConflict,
        ));
    };
    if published.id != expected_snapshot_id
        || !graphs_equal_ignoring_viewport(&detail.draft.graph, &published.graph).unwrap_or(false)
    {
        return Ok(status_response(
            RewriteWorkflowSkillReferencesStatus::BaselineConflict,
        ));
    }

    let replacements: Vec<(String, String)> = request
        .replacements
        .into_iter()
        .map(|item| (item.old_reference, item.new_reference))
        .collect();
    let (rewritten_graph, changed) =
        match rewrite_graph_skill_references(&detail.draft.graph, &replacements) {
            Ok(outcome) => outcome,
            Err(_) => {
                return Ok(RewriteWorkflowSkillReferencesResponse {
                    status: RewriteWorkflowSkillReferencesStatus::PreflightFailed,
                    snapshot: None,
                    error_code: Some("workflow_run_graph_parse".to_string()),
                    error_message: Some("workflow graph is not valid JSON".to_string()),
                });
            }
        };
    if !changed {
        return Ok(status_response(
            RewriteWorkflowSkillReferencesStatus::NoMatches,
        ));
    }

    let parsed_graph = match WorkflowGraph::parse(&rewritten_graph) {
        Ok(graph) => graph,
        Err(error) => {
            return Ok(RewriteWorkflowSkillReferencesResponse {
                status: RewriteWorkflowSkillReferencesStatus::PreflightFailed,
                snapshot: None,
                error_code: Some("workflow_run_graph_parse".to_string()),
                error_message: Some(error.to_string()),
            });
        }
    };

    let skill_repo = SqliteSkillRepository::new(pool.clone());
    let mut checked_targets = HashSet::new();
    for (_, new_ref) in &replacements {
        if !checked_targets.insert(new_ref.clone()) {
            continue;
        }
        match resolve_graph_ref_skill_entry(skills_root, &skill_repo, new_ref) {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {
                return Ok(status_response(
                    RewriteWorkflowSkillReferencesStatus::CandidateUnavailable,
                ));
            }
        }
    }

    if request.validation == WorkflowSkillRewriteValidation::FullSkillPreflight {
        let initializer =
            SkillRoleWorkspaceInitializer::new(skills_root.to_path_buf(), pool.clone());
        if let Err(error) = initializer.resolve_graph(&parsed_graph) {
            let (code, message) = preflight_error_summary(&error);
            return Ok(RewriteWorkflowSkillReferencesResponse {
                status: RewriteWorkflowSkillReferencesStatus::PreflightFailed,
                snapshot: None,
                error_code: Some(code),
                error_message: Some(message),
            });
        }
    }

    let now = clock.now_timestamp_millis();
    let new_snapshot_id = UuidWorkflowIdGenerator::new().generate_snapshot_id();
    let outcome = workflow_repo
        .rewrite_draft_and_publish_snapshot(
            &workflow_id,
            &expected_snapshot_id,
            &replacements,
            &rewritten_graph,
            new_snapshot_id,
            now,
        )
        .map_err(|source| ApplicationError::WorkflowRepository { source })?;

    match outcome {
        RewriteAndPublishResult::Published(snapshot) => {
            Ok(RewriteWorkflowSkillReferencesResponse {
                status: RewriteWorkflowSkillReferencesStatus::Published,
                snapshot: Some(map_contract_snapshot(snapshot)),
                error_code: None,
                error_message: None,
            })
        }
        RewriteAndPublishResult::WorkflowNotFound => Err(ApplicationError::WorkflowNotFound {
            workflow_id: workflow_id.to_string(),
        }
        .into()),
        RewriteAndPublishResult::DraftNotFound => Err(ApplicationError::WorkflowSnapshotNotFound {
            workflow_id: workflow_id.to_string(),
            version: "draft".to_string(),
        }
        .into()),
        RewriteAndPublishResult::BaselineConflict => Ok(status_response(
            RewriteWorkflowSkillReferencesStatus::BaselineConflict,
        )),
        RewriteAndPublishResult::NoMatches => Ok(status_response(
            RewriteWorkflowSkillReferencesStatus::NoMatches,
        )),
        RewriteAndPublishResult::VersionExhausted => {
            Err(ApplicationError::WorkflowVersionAlreadyExists {
                workflow_id: workflow_id.to_string(),
                version: format!("v{now}"),
            }
            .into())
        }
    }
}

fn map_candidate(
    skills_root: &Path,
    origins: &PluginOriginCatalog,
    skill: &Skill,
) -> WorkflowSkillAmbiguityCandidate {
    let availability = match resolve_cataloged_skill(skills_root, skill.clone()) {
        ResolvedSkill::Usable { .. } => SkillAvailability::Available,
        ResolvedSkill::Unusable => SkillAvailability::Unavailable,
        ResolvedSkill::Unreadable { .. } => SkillAvailability::Unknown,
    };
    let (source, target_reference) = match &skill.origin {
        SkillOrigin::Local => (SkillSource::Local, format!("local:{}", skill.name)),
        SkillOrigin::Plugin { plugin_id, .. } => {
            let canonical_plugin_id = plugin_id.canonical();
            let target = skill.id.to_string();
            (
                SkillSource::Plugin {
                    plugin_id: canonical_plugin_id,
                    origin: plugin_origin_contract(origins, plugin_id.namespace()),
                },
                target,
            )
        }
    };
    WorkflowSkillAmbiguityCandidate {
        catalog_skill_id: skill.id.to_string(),
        name: skill.name.clone(),
        source,
        availability,
        target_reference,
    }
}

fn status_response(
    status: RewriteWorkflowSkillReferencesStatus,
) -> RewriteWorkflowSkillReferencesResponse {
    RewriteWorkflowSkillReferencesResponse {
        status,
        snapshot: None,
        error_code: None,
        error_message: None,
    }
}

fn preflight_error_summary(error: &StartPrerequisitesError) -> (String, String) {
    let code = match error {
        StartPrerequisitesError::WorkflowRoleNotFound { .. } => "workflow_role_not_found",
        StartPrerequisitesError::WorkflowSkillNotFound { .. } => "workflow_skill_not_found",
        StartPrerequisitesError::WorkflowSkillAmbiguous { .. } => "workflow_skill_ambiguous",
        StartPrerequisitesError::WorkflowMcpNotFound { .. } => "workflow_mcp_not_found",
        StartPrerequisitesError::WorkflowLocalSkillReadFailed { .. } => {
            "workflow_local_skill_read_failed"
        }
        StartPrerequisitesError::SkillDependencyError { .. } => "skill_dependency_error",
        StartPrerequisitesError::Repository(_) => "internal_error",
    };
    (code.to_string(), error.to_string())
}

fn map_contract_snapshot(snapshot: WorkflowSnapshot) -> ContractWorkflowSnapshot {
    ContractWorkflowSnapshot {
        id: snapshot.id.to_string(),
        workflow_id: snapshot.workflow_id.to_string(),
        version: snapshot.version,
        graph: snapshot.graph,
        created_at: snapshot.created_at,
        updated_at: snapshot.updated_at,
    }
}

#[cfg(test)]
#[path = "disambiguation_tests.rs"]
mod tests;
