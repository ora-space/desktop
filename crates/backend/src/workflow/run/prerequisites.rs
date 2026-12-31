pub(crate) mod disambiguation;
#[cfg(test)]
mod tests;

use crate::skill_catalog::{ResolvedSkill, resolve_cataloged_skill, resolve_exact_skill};
use ora_application::{
    AgentDefinitionRepository, FrozenSkillBinding, NodeType, RepositoryError, SkillRepository,
    StartPrerequisitesError, WorkflowGraph, WorkflowGraphNode, WorkflowRunWorkspaceInitializer,
    WorkflowSkillReceipt,
};
use ora_db::{RepositoryPool, SqliteAgentDefinitionRepository, SqliteSkillRepository};
use ora_domain::{AgentDefinitionId, Namespace, Skill, SkillId, SkillOrigin};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Live Skill catalog resolution shared between precheck/start freezing and node dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ResolvedCatalogSkill {
    pub(super) catalog_skill_id: String,
    pub(super) catalog_name: String,
    pub(super) invocation_name: String,
    pub(super) skill_md_path: PathBuf,
}

/// Validates a run's roles and skill catalog bindings before creating, starting, or resuming it.
///
/// Roles and skills are deploy hard-dependencies: every agent's role must resolve in the agents
/// catalog and every enabled skill must resolve in Ora's catalog with a usable `SKILL.md`
/// package in formal storage. No skill directories are materialized inside the workspace; runtime
/// prompt delivery points the Agent directly at the storage `SKILL.md` path.
#[derive(Clone)]
pub struct SkillRoleWorkspaceInitializer {
    skills_root: PathBuf,
    pool: RepositoryPool,
}

impl SkillRoleWorkspaceInitializer {
    /// Creates an initializer backed by Ora's formal skills root and SQLite catalog.
    pub(crate) fn new(skills_root: PathBuf, pool: RepositoryPool) -> Self {
        Self { skills_root, pool }
    }

    /// Validates all reachable roles and skills and freezes catalog bindings without touching the
    /// workspace filesystem.
    pub(super) fn resolve_graph(
        &self,
        graph: &WorkflowGraph,
    ) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
        self.resolve_graph_with_frozen(graph, /*frozen_receipt*/ None)
    }

    /// Re-validates a frozen run's graph while enforcing any already-frozen exact catalog IDs so
    /// start, restart, and same-snapshot resume never silently switch to another same-named skill.
    pub(super) fn validate_frozen_graph(
        &self,
        graph: &WorkflowGraph,
        frozen_receipt: &WorkflowSkillReceipt,
    ) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
        self.resolve_graph_with_frozen(graph, Some(frozen_receipt))
    }

    fn resolve_graph_with_frozen(
        &self,
        graph: &WorkflowGraph,
        frozen_receipt: Option<&WorkflowSkillReceipt>,
    ) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
        let nodes: Vec<_> = graph
            .execution_scopes()
            .into_iter()
            .flat_map(WorkflowGraph::nodes)
            .collect();
        self.resolve_nodes(&nodes, frozen_receipt)
    }

    /// Resolves the dependency subset chosen by the recovery plan.
    pub(super) fn resolve_nodes(
        &self,
        nodes: &[&WorkflowGraphNode],
        frozen_receipt: Option<&WorkflowSkillReceipt>,
    ) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
        let roles = collect_roles(nodes);
        let agent_repository = SqliteAgentDefinitionRepository::new(self.pool.clone());
        for role_id in &roles {
            if resolve_role(&agent_repository, role_id)?.is_none() {
                return Err(StartPrerequisitesError::WorkflowRoleNotFound {
                    role_id: role_id.clone(),
                });
            }
        }
        let skill_repository = SqliteSkillRepository::new(self.pool.clone());
        resolve_graph_skill_bindings(&self.skills_root, &skill_repository, nodes, frozen_receipt)
    }
}

impl WorkflowRunWorkspaceInitializer for SkillRoleWorkspaceInitializer {
    fn initialize_workspace(
        &self,
        graph: &WorkflowGraph,
        _workspace_root: &Path,
    ) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
        self.resolve_graph(graph)
    }
}

fn resolve_role(
    agent_repository: &SqliteAgentDefinitionRepository,
    role_id: &str,
) -> Result<Option<ora_domain::AgentDefinition>, RepositoryError> {
    let by_name = agent_repository.find_agent_definition_by_name(&Namespace::local(), role_id)?;
    if by_name.is_some() {
        return Ok(by_name);
    }
    agent_repository.find_agent_definition(&AgentDefinitionId::new(role_id))
}

/// Collects the distinct role ids declared across all agent nodes.
fn collect_roles(nodes: &[&WorkflowGraphNode]) -> Vec<String> {
    let mut roles = Vec::new();
    for node in nodes {
        if node.node_type != NodeType::Agent {
            continue;
        }
        if let Some(config) = &node.agent_config
            && let Some(role_id) = &config.role_id
            && !role_id.trim().is_empty()
            && !roles.contains(role_id)
        {
            roles.push(role_id.clone());
        }
    }
    roles
}

/// Validates every enabled skill in reachable agent nodes against the live catalog and freezes
/// immutable `{ node_id, skill_id, catalog_skill_id, invocation_name }` bindings.
fn resolve_graph_skill_bindings(
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    nodes: &[&WorkflowGraphNode],
    frozen_receipt: Option<&WorkflowSkillReceipt>,
) -> Result<WorkflowSkillReceipt, StartPrerequisitesError> {
    let mut receipt = WorkflowSkillReceipt::default();
    let mut resolved_invocations = HashMap::<String, (String, String)>::new();
    for node in nodes
        .iter()
        .filter(|node| node.node_type == NodeType::Agent)
    {
        let Some(config) = &node.agent_config else {
            continue;
        };
        let frozen_node_bindings =
            frozen_receipt.map(|existing| existing.bindings_for_node(&node.id));
        let mut seen_skill_ids = HashSet::new();
        for skill in config.skills.iter().filter(|skill| skill.enabled) {
            if !seen_skill_ids.insert(skill.skill_id.clone()) {
                continue;
            }
            if skill.skill_id.trim().is_empty() {
                return Err(StartPrerequisitesError::WorkflowSkillNotFound {
                    node_id: node.id.clone(),
                    node_title: node_display_name(node),
                    skill_id: skill.skill_id.clone(),
                    local_skill_name: None,
                });
            }
            let frozen_catalog_id = frozen_node_bindings.as_ref().and_then(|bindings| {
                bindings
                    .iter()
                    .find(|binding| binding.skill_id == skill.skill_id)
                    .and_then(|binding| binding.catalog_skill_id.as_deref())
            });
            let resolution_reference = frozen_catalog_id.unwrap_or(skill.skill_id.as_str());
            let resolved = match frozen_catalog_id {
                Some(catalog_skill_id) => resolve_exact_catalog_skill_entry(
                    skills_root,
                    skill_repository,
                    catalog_skill_id,
                ),
                None => {
                    resolve_graph_ref_skill_entry(skills_root, skill_repository, &skill.skill_id)
                }
            }
            .map_err(|error| match error {
                StartPrerequisitesError::WorkflowSkillAmbiguous {
                    skill_ref,
                    candidates,
                    ..
                } => StartPrerequisitesError::WorkflowSkillAmbiguous {
                    node_id: node.id.clone(),
                    node_title: node_display_name(node),
                    skill_ref,
                    candidates,
                },
                StartPrerequisitesError::WorkflowLocalSkillReadFailed {
                    local_skill_name,
                    message,
                    ..
                } => StartPrerequisitesError::WorkflowLocalSkillReadFailed {
                    node_id: node.id.clone(),
                    node_title: node_display_name(node),
                    local_skill_name,
                    message,
                },
                StartPrerequisitesError::SkillDependencyError { message }
                    if frozen_catalog_id.is_none() =>
                {
                    StartPrerequisitesError::SkillDependencyError {
                        message: format!(
                            "node {} ({}): {message}",
                            node_display_name(node),
                            node.id
                        ),
                    }
                }
                other => other,
            })?;
            let Some(resolved) = resolved else {
                let local_skill_name =
                    missing_local_skill_name(skill_repository, resolution_reference)
                        .or_else(|| missing_local_skill_name(skill_repository, &skill.skill_id));
                return Err(StartPrerequisitesError::WorkflowSkillNotFound {
                    node_id: node.id.clone(),
                    node_title: node_display_name(node),
                    // Local recovery compares this ID with catalog rows. Keep the graph
                    // reference for plugin guidance and for receipts without a frozen ID.
                    skill_id: if local_skill_name.is_some() {
                        resolution_reference.to_owned()
                    } else {
                        skill.skill_id.clone()
                    },
                    local_skill_name,
                });
            };
            if let Some((existing_id, existing_name)) =
                resolved_invocations.get(&resolved.invocation_name)
                && existing_id != &resolved.catalog_skill_id
            {
                return Err(StartPrerequisitesError::SkillDependencyError {
                    message: format!(
                        "skills {existing_name} ({existing_id}) and {} ({}) resolve to the same prompt invocation /{}",
                        resolved.catalog_name, resolved.catalog_skill_id, resolved.invocation_name
                    ),
                });
            }
            resolved_invocations
                .entry(resolved.invocation_name.clone())
                .or_insert_with(|| {
                    (
                        resolved.catalog_skill_id.clone(),
                        resolved.catalog_name.clone(),
                    )
                });
            receipt.bindings.push(FrozenSkillBinding {
                node_id: node.id.clone(),
                skill_id: skill.skill_id.clone(),
                catalog_skill_id: Some(resolved.catalog_skill_id),
                invocation_name: resolved.invocation_name,
            });
        }
    }
    Ok(receipt)
}

/// Resolves one frozen `FrozenSkillBinding` for node dispatch.
///
/// Bindings that froze `catalog_skill_id` resolve strictly by that exact ID so an uninstalled
/// skill never falls back to a same-named skill. Legacy pre-Effect-retirement receipts without
/// `catalog_skill_id` resolve through the graph-reference compatibility path.
pub(super) fn resolve_binding_skill_entry(
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    binding: &FrozenSkillBinding,
) -> Result<Option<ResolvedCatalogSkill>, StartPrerequisitesError> {
    match binding.catalog_skill_id.as_deref() {
        Some(catalog_skill_id) => {
            resolve_exact_catalog_skill_entry(skills_root, skill_repository, catalog_skill_id)
        }
        None => resolve_graph_ref_skill_entry(skills_root, skill_repository, &binding.skill_id),
    }
}

/// Resolves one frozen catalog skill strictly by its exact catalog ID without name fallback.
///
/// Uninstalled, soft-deleted, or corrupt catalog entries return `Ok(None)` even if another active
/// skill shares the same name.
pub(super) fn resolve_exact_catalog_skill_entry(
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    catalog_skill_id: &str,
) -> Result<Option<ResolvedCatalogSkill>, StartPrerequisitesError> {
    usable_entry(resolve_exact_skill(
        skills_root,
        skill_repository,
        catalog_skill_id,
    )?)
}

/// Resolves a graph-declared skill reference or legacy binding lacking `catalog_skill_id`.
///
/// Exact catalog `id` matches (including soft-deleted rows) and `plugin:` canonical IDs never fall
/// back to matching another skill by name. `local:<name>` is how an exported workflow names a local
/// skill, so it matches only this machine's local library and never a same-named plugin skill.
/// Plugin IDs resolve only their own namespace; portable bare names and historical non-plugin
/// `ns:name` suffixes match active catalog rows by name.
pub(super) fn resolve_graph_ref_skill_entry(
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    skill_id: &str,
) -> Result<Option<ResolvedCatalogSkill>, StartPrerequisitesError> {
    if let Some(exact) = skill_repository
        .find_skill_including_deleted(&SkillId::new(skill_id))
        .map_err(StartPrerequisitesError::Repository)?
    {
        if exact.audit_fields.is_deleted {
            return Ok(None);
        }
        return usable_entry(resolve_cataloged_skill(skills_root, exact));
    }

    if skill_id.starts_with("plugin:") {
        return Ok(None);
    }

    let skills = skill_repository
        .list_skills()
        .map_err(StartPrerequisitesError::Repository)?;
    if let Some(local_name) = skill_id.strip_prefix("local:") {
        // Active local names are unique ignoring ASCII case, so at most one row matches. A name
        // the catalog could never store (empty, or containing `/` or `:`) simply matches nothing.
        return match skills.iter().find(|skill| {
            matches!(skill.origin, SkillOrigin::Local)
                && skill.name.eq_ignore_ascii_case(local_name)
        }) {
            Some(skill) => usable_entry(resolve_cataloged_skill(skills_root, skill.clone())),
            None => Ok(None),
        };
    }

    let candidate = skill_id.rsplit(':').next().unwrap_or(skill_id);
    let plugin_reference = !skill_id.contains(':') && skill_id.matches('/').count() == 1;
    let mut matching: Vec<&Skill> = skills
        .iter()
        .filter(|skill| {
            if plugin_reference {
                skill.namespace.as_ref() == skill_id
            } else {
                skill.name.eq_ignore_ascii_case(candidate)
            }
        })
        .collect();
    if matching.len() > 1 {
        matching.sort_by(|a, b| a.id.as_ref().cmp(b.id.as_ref()));
        let candidates = matching
            .iter()
            .map(|skill| format!("{} ({})", skill.id, skill.namespace))
            .collect();
        return Err(StartPrerequisitesError::WorkflowSkillAmbiguous {
            node_id: String::new(),
            node_title: String::new(),
            skill_ref: skill_id.to_string(),
            candidates,
        });
    }
    match matching.into_iter().next() {
        Some(skill) => usable_entry(resolve_cataloged_skill(skills_root, skill.clone())),
        None => Ok(None),
    }
}

/// Names a missing or unavailable local Skill without exposing its raw catalog UUID.
///
/// `local:<name>` references already carry the display name; exact catalog IDs may belong to a
/// retired or active local row whose package is gone.
fn missing_local_skill_name(
    skill_repository: &SqliteSkillRepository,
    skill_ref: &str,
) -> Option<String> {
    if let Some(name) = skill_ref.strip_prefix("local:")
        && !name.trim().is_empty()
    {
        return Some(name.to_string());
    }
    skill_repository
        .find_skill_including_deleted(&SkillId::new(skill_ref))
        .ok()
        .flatten()
        .filter(|skill| matches!(skill.origin, SkillOrigin::Local))
        .map(|skill| skill.name)
}

/// Reads a resolved Skill as a workflow dependency, where an unreadable package blocks the run.
fn usable_entry(
    resolved: ResolvedSkill,
) -> Result<Option<ResolvedCatalogSkill>, StartPrerequisitesError> {
    match resolved {
        ResolvedSkill::Usable {
            skill,
            skill_md_path,
        } => Ok(Some(ResolvedCatalogSkill {
            catalog_skill_id: skill.id.to_string(),
            invocation_name: normalize_skill_name(&skill.name),
            catalog_name: skill.name,
            skill_md_path,
        })),
        ResolvedSkill::Unusable => Ok(None),
        ResolvedSkill::Unreadable { skill, error }
            if matches!(skill.origin, SkillOrigin::Local) =>
        {
            Err(StartPrerequisitesError::WorkflowLocalSkillReadFailed {
                node_id: String::new(),
                node_title: String::new(),
                local_skill_name: skill.name,
                message: error.to_string(),
            })
        }
        ResolvedSkill::Unreadable { error, .. } => {
            Err(StartPrerequisitesError::SkillDependencyError {
                message: error.to_string(),
            })
        }
    }
}

/// Returns the label a dependency failure should show for one node.
pub(super) fn node_display_name(node: &WorkflowGraphNode) -> String {
    let title = node.title.trim();
    if title.is_empty() {
        node.id.clone()
    } else {
        title.to_string()
    }
}

/// Normalizes a catalog name into its lowercase hyphenated workflow label.
fn normalize_skill_name(name: &str) -> String {
    name.to_lowercase().replace('_', "-")
}
