//! Agent execution contracts retain author intent independently of installed catalogs.
//!
//! The `agentConfig` wire shape is decoded here as well, so the graph parser only hands each
//! agent node's payload to [`WireAgentConfig::into_model`].

use super::graph::GraphError;
use super::retry::{AgentRetryPolicy, parse_retry_policy};
use ora_domain::{PluginId, PromptInactivityPolicy};
use ora_utils::path::RelativeGlob;
use serde::{Deserialize, Deserializer, de::Error};
use std::collections::HashSet;

/// Maximum number of files one node may declare in `agentConfig.completion.files`.
pub const MAX_COMPLETION_FILES: usize = 32;

/// Maximum UTF-8 byte length of one declared completion path or glob.
pub const MAX_COMPLETION_PATH_BYTES: usize = 512;

/// Whether an agent adds a structured variable beside its stable scalar `{node}.output`.
///
/// `Text` and `StructuredTextExposure` remain only to read snapshots written by the previous
/// contract shape; current graphs use `None` for text-only output and `Structured` for both.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentOutputContract {
    /// The node exposes only its stable `{node}.output` variable.
    None,
    /// Legacy spelling for a text-only node; its value is exposed as `{node}.output`.
    Text,
    /// The node exposes raw text as `{node}.output` and a validated object as
    /// `{node}.structured_output`.
    Structured {
        schema: serde_json::Value,
        text_exposure: StructuredTextExposure,
    },
}

/// Legacy structured-output text setting retained only for snapshot decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredTextExposure {
    /// Only `{node}.structured_output` is written; the raw text is withheld.
    StructuredOnly,
    /// Both `{node}.structured_output` and `{node}.text` are written.
    IncludeFinalText,
}

/// Whether an agent node requires an explicit completion signal from the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentCompletionSignal {
    /// The node completes only after the agent calls the host completion tool.
    Agent,
    /// Legacy behavior: a normal `EndTurn` with no blockers is ready.
    #[default]
    EndTurn,
}

/// The executable contract of an `agent` node.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentConfig {
    pub executor: AgentExecutor,
    pub role_id: Option<String>,
    pub skills: Vec<AgentSkill>,
    pub mcps: Vec<AgentMcp>,
    pub prompt: String,
    /// When true the node is a persistent interactive session: its first turn pauses at
    /// `Pending` (awaiting input) instead of completing, and the user drives completion.
    pub interactive: bool,
    /// Whether the node requires the agent's explicit completion signal.
    pub completion_signal: AgentCompletionSignal,
    /// Whether an accepted signal completes the node without a separate human confirmation.
    pub auto_accept_agent_completion: bool,
    /// Optional structured parsing performed in addition to persisting the raw output.
    pub output_contract: Option<AgentOutputContract>,
    /// Automatic retry of failed attempts; graphs without `agentConfig.retry` get the default
    /// policy. The Agent runtime ignores it for interactive nodes.
    pub retry: AgentRetryPolicy,
    /// Silence handling is frozen with the node so a draft edit cannot interrupt a running turn.
    pub prompt_inactivity: PromptInactivityPolicy,
    /// Optional deliverables checked against the run workspace when the node is completed.
    pub completion: Option<AgentCompletion>,
    /// Frozen success criteria for an automatic Agent's task verdict.
    pub failure_block_criteria: Option<String>,
    /// Whether the node opts into host-submitted node handoff (`{node}.handoff`).
    pub handoff: bool,
}

/// One node's declared completion deliverables, frozen with the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCompletion {
    /// Declared file paths or minimal globs, in author order.
    pub files: Vec<CompletionFile>,
    /// Whether the node opts into the host-owned runtime deliverable checklist.
    pub checklist: bool,
}

/// One declared completion file: a workspace-relative glob and whether it must change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionFile {
    /// The validated workspace-relative pattern, preserving the author's declaration.
    pub glob: RelativeGlob,
    /// Whether at least one matching existing file must differ from the node's baseline.
    pub must_change: bool,
}

impl CompletionFile {
    /// Returns the original declaration used in completion blockers and the editor.
    pub fn path(&self) -> &str {
        self.glob.as_str()
    }

    /// Returns whether one workspace-relative path is covered by this declaration.
    pub fn matches(&self, path: &str) -> bool {
        self.glob.matches(path)
    }
}

/// The preferred executor, or the effective binding recorded on a physical attempt.
///
/// `agent_cli` stays a string here; validating it as an agent identity and checking
/// runtime availability happens in the session driver (phase 4).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutor {
    pub agent_cli: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_agent: Option<bool>,
}

impl AgentExecutor {
    /// Check the saved intent only. An uninstalled Agent or a retired model is
    /// still an explicit preference and must reach runtime fallback.
    pub fn is_explicit(&self) -> bool {
        [&self.agent_cli, &self.model_id]
            .into_iter()
            .all(|id| !matches!(id.trim(), "" | "@auto"))
    }

    /// Old attempts lack this field and retain their original graph projection.
    pub fn from_attempt(payload: Option<&str>) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Binding {
            effective_executor: AgentExecutor,
        }
        serde_json::from_str::<Binding>(payload?)
            .ok()
            .map(|value| value.effective_executor)
    }
}

/// One skill an agent node requires the runtime prompt to invoke when enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSkill {
    pub skill_id: String,
    pub enabled: bool,
}

/// One node-local MCP binding; disabled bindings remain portable with the workflow.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMcp {
    pub mcp_id: PluginId,
    pub enabled: bool,
}

/// Rejects ambiguous bindings before a frozen graph can reach the session runtime.
fn deserialize_bindings<'de, D>(deserializer: D) -> Result<Vec<AgentMcp>, D::Error>
where
    D: Deserializer<'de>,
{
    let bindings = Vec::<AgentMcp>::deserialize(deserializer)?;
    let mut ids = HashSet::new();
    for binding in &bindings {
        if !ids.insert(&binding.mcp_id) {
            return Err(D::Error::custom(
                "MCP bindings require unique canonical plugin IDs",
            ));
        }
    }
    Ok(bindings)
}

/// Wire shape of a node's `data.agentConfig`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAgentConfig {
    /// Kept raw so an invalid version or a version/`completion` mismatch names the node instead of
    /// degrading the whole graph to "not valid JSON".
    #[serde(default)]
    schema_version: Option<serde_json::Value>,
    /// Kept raw so unsupported or malformed subfields (`criteria`, malformed `checklist`, typos)
    /// are rejected with the node and field in the reason rather than silently ignored by serde.
    #[serde(default)]
    completion: Option<serde_json::Value>,
    #[serde(default)]
    failure_block: Option<serde_json::Value>,
    #[serde(default)]
    executor: Option<WireAgentExecutor>,
    #[serde(default)]
    role_id: Option<String>,
    #[serde(default)]
    skills: Vec<WireAgentSkill>,
    #[serde(default, deserialize_with = "deserialize_bindings")]
    mcps: Vec<AgentMcp>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    interactive: Option<bool>,
    #[serde(default)]
    completion_signal: Option<String>,
    #[serde(default)]
    auto_accept_agent_completion: Option<bool>,
    output_contract: Option<WireOutputContract>,
    /// Kept as raw JSON so a malformed policy is rejected with a field-level reason instead of
    /// the generic "not valid JSON" a typed serde failure would produce.
    #[serde(default)]
    retry: Option<serde_json::Value>,
    /// Preserve invalid author input until it can be reported with the owning node and field.
    #[serde(default)]
    prompt_inactivity: Option<serde_json::Value>,
    /// Kept raw so any present key (including explicit `false`, `null` or a non-boolean) is
    /// judged against the version-6 gate and reported with the owning node.
    #[serde(default, deserialize_with = "deserialize_optional_json_value")]
    handoff: Option<serde_json::Value>,
}

/// Deserializes a present JSON value as `Some`, so an explicit `null` stays distinguishable
/// from an omitted field at the version gate.
fn deserialize_optional_json_value<'de, D>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error>
where
    D: Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireOutputContract {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    text_exposure: Option<String>,
    #[serde(default)]
    schema: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAgentExecutor {
    #[serde(default)]
    agent_cli: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    only_agent: Option<bool>,
}

/// Wire shape of `agentConfig.completion`; unknown subfields are rejected, never dropped.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireAgentCompletion {
    /// Presence-preserving so an explicit `null` fails the field type instead of reading as omitted.
    #[serde(default, deserialize_with = "deserialize_present_completion_files")]
    files: Option<Vec<WireCompletionFile>>,
    /// Kept raw so explicit `false`, `null` and non-booleans are rejected distinctly from omission.
    #[serde(default, deserialize_with = "deserialize_optional_json_value")]
    checklist: Option<serde_json::Value>,
}

/// Deserializes a present `files` value as `Some`, so `files: null` is rejected instead of
/// silently reading as an omitted declaration.
fn deserialize_present_completion_files<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<WireCompletionFile>>, D::Error>
where
    D: Deserializer<'de>,
{
    Vec::<WireCompletionFile>::deserialize(deserializer).map(Some)
}

/// Wire shape of one `completion.files` entry; `path` stays optional so its own error is readable.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireCompletionFile {
    #[serde(default)]
    path: Option<String>,
    /// The custom deserializer distinguishes an omitted field from an explicit `null`, so a null
    /// declaration is rejected instead of being treated as the default `false`.
    #[serde(default, deserialize_with = "deserialize_optional_bool")]
    must_change: Option<Option<bool>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAgentSkill {
    #[serde(default)]
    skill_id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

/// Identifies where an Agent node sits in the workflow graph for schema-version gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AgentConfigScope {
    Root,
    Iteration,
    Loop,
}

impl WireAgentConfig {
    /// Decodes the executable agent contract while rejecting invalid execution policies.
    pub(super) fn into_model(
        self,
        node_id: &str,
        is_agent: bool,
        scope: AgentConfigScope,
    ) -> Result<AgentConfig, GraphError> {
        let schema_version = parse_schema_version(node_id, self.schema_version.as_ref())?;
        let handoff = match self.handoff {
            None => false,
            Some(value) => {
                if schema_version.unwrap_or_default() < 6 {
                    return Err(GraphError::InvalidNode {
                        reason: format!(
                            "node {node_id} declares agentConfig.handoff, which requires agentConfig.schemaVersion 6 (found {})",
                            schema_version.map_or_else(
                                || "no version".to_string(),
                                |version| version.to_string()
                            )
                        ),
                    });
                }
                if !is_agent {
                    return Err(GraphError::InvalidNode {
                        reason: format!(
                            "node {node_id} agentConfig.handoff is only supported on Agent nodes"
                        ),
                    });
                }
                match value {
                    serde_json::Value::Bool(enabled) => enabled,
                    _ => {
                        return Err(GraphError::InvalidNode {
                            reason: format!("node {node_id} agentConfig.handoff must be a boolean"),
                        });
                    }
                }
            }
        };
        let completion = self
            .completion
            .as_ref()
            .map(|value| {
                parse_completion(
                    node_id,
                    value,
                    CompletionRules {
                        schema_version: schema_version.unwrap_or_default(),
                        scope,
                        is_agent,
                        interactive: self.interactive == Some(true),
                        completion_signal: self.completion_signal.as_deref(),
                    },
                )
            })
            .transpose()?;
        // The version-4 shape spans completion files, the completion policy and its auto-accept
        // flag; all three follow the same schema boundary as the editor and the TS validator.
        let has_version_4_field = completion.is_some()
            || self.completion_signal.is_some()
            || self.auto_accept_agent_completion.is_some();
        if has_version_4_field && schema_version.unwrap_or_default() < 4 {
            return Err(GraphError::InvalidNode {
                reason: format!(
                    "node {node_id} declares a version-4 agent completion field, which requires agentConfig.schemaVersion 4 (found {})",
                    schema_version
                        .map_or_else(|| "no version".to_string(), |version| version.to_string())
                ),
            });
        }
        if scope == AgentConfigScope::Iteration
            && self.interactive == Some(true)
            && schema_version.unwrap_or_default() < 9
        {
            return Err(GraphError::InvalidNode {
                reason: format!(
                    "node {node_id} interactive Agent inside foreach requires agentConfig.schemaVersion 9"
                ),
            });
        }
        let failure_block_criteria = self
            .failure_block
            .map(|value| {
                let required_version = match (scope, self.interactive == Some(true)) {
                    (AgentConfigScope::Root, false) => 5,
                    (AgentConfigScope::Root, true) => 7,
                    (AgentConfigScope::Iteration | AgentConfigScope::Loop, false) => 8,
                    (AgentConfigScope::Iteration | AgentConfigScope::Loop, true) => 9,
                };
                if schema_version.unwrap_or_default() < required_version {
                    return Err(GraphError::InvalidNode {
                        reason: format!(
                            "node {node_id} failureBlock requires agentConfig.schemaVersion {required_version}"
                        ),
                    });
                }
                if self.interactive == Some(true)
                    && self.completion_signal.as_deref() != Some("agent")
                {
                    return Err(GraphError::InvalidNode {
                        reason: format!(
                            "node {node_id} failureBlock on an interactive Agent requires completionSignal agent"
                        ),
                    });
                }
                parse_failure_block(node_id, value)
            })
            .transpose()?;
        let prompt_inactivity = self
            .prompt_inactivity
            .map(|value| {
                serde_json::from_value::<PromptInactivityPolicy>(value).map_err(|source| {
                    GraphError::InvalidNode {
                        reason: format!("node {node_id} has invalid promptInactivity: {source}"),
                    }
                })
            })
            .transpose()?
            .unwrap_or_default();
        let completion_signal = match self.completion_signal.as_deref() {
            // The graph vocabulary is `end_turn` (see the editor and TS graph types); a missing
            // field is the legacy default, never a new policy.
            None | Some("end_turn") => AgentCompletionSignal::EndTurn,
            Some("agent") => AgentCompletionSignal::Agent,
            Some(other) => {
                return Err(GraphError::InvalidNode {
                    reason: format!("node {node_id} has invalid completionSignal: {other}"),
                });
            }
        };
        Ok(AgentConfig {
            executor: AgentExecutor {
                only_agent: self.executor.as_ref().and_then(|value| value.only_agent),
                agent_cli: self
                    .executor
                    .as_ref()
                    .and_then(|executor| executor.agent_cli.clone())
                    .unwrap_or_default(),
                model_id: self
                    .executor
                    .as_ref()
                    .and_then(|executor| executor.model_id.clone())
                    .unwrap_or_default(),
            },
            role_id: self.role_id,
            mcps: self.mcps,
            skills: self
                .skills
                .into_iter()
                .map(WireAgentSkill::into_model)
                .collect(),
            prompt: self.prompt.unwrap_or_default(),
            // Missing `interactive` defaults to false so existing graphs stay fully automatic.
            interactive: self.interactive.unwrap_or(false),
            completion_signal,
            auto_accept_agent_completion: self.auto_accept_agent_completion.unwrap_or(false),
            output_contract: self
                .output_contract
                .and_then(WireOutputContract::into_model),
            retry: parse_retry_policy(node_id, self.retry.as_ref())?,
            prompt_inactivity,
            completion,
            failure_block_criteria,
            handoff,
        })
    }
}

/// Validates task-verdict configuration without discarding malformed author input.
fn parse_failure_block(node_id: &str, value: serde_json::Value) -> Result<String, GraphError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FailureBlock {
        criteria: String,
    }

    let block: FailureBlock =
        serde_json::from_value(value).map_err(|source| GraphError::InvalidNode {
            reason: format!("node {node_id} has invalid failureBlock: {source}"),
        })?;
    let criteria = block.criteria.trim();
    if criteria.is_empty() || criteria.chars().count() > 4000 {
        return Err(GraphError::InvalidNode {
            reason: format!(
                "node {node_id} failureBlock.criteria must contain 1 to 4000 characters"
            ),
        });
    }
    Ok(criteria.to_owned())
}

/// Deserializes a present boolean/null into `Some(value)` while leaving an absent field to
/// `#[serde(default)]`, so the caller can reject an explicit `null` separately from omission.
fn deserialize_optional_bool<'de, D>(deserializer: D) -> Result<Option<Option<bool>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<bool>::deserialize(deserializer).map(Some)
}

/// Validates the optional `agentConfig.schemaVersion` against the versions this Desktop reads.
///
/// A missing version stays the legacy shape. Versions below 3 or above 10 are refused instead of
/// being treated as the nearest known shape: a declaration must never run under semantics it was
/// not written for.
fn parse_schema_version(
    node_id: &str,
    value: Option<&serde_json::Value>,
) -> Result<Option<u32>, GraphError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let version = value.as_u64().ok_or_else(|| GraphError::InvalidNode {
        reason: format!("node {node_id} has a non-integer agentConfig.schemaVersion"),
    })?;
    let version = u32::try_from(version).map_err(|_| GraphError::InvalidNode {
        reason: format!(
            "node {node_id} has unsupported agentConfig.schemaVersion {version}; supported versions are 3 through 10"
        ),
    })?;
    if !(3..=10).contains(&version) {
        return Err(GraphError::InvalidNode {
            reason: format!(
                "node {node_id} has unsupported agentConfig.schemaVersion {version}; supported versions are 3 through 10"
            ),
        });
    }
    Ok(Some(version))
}

/// Context needed to enforce the schema-version and scope gates on `agentConfig.completion`.
#[derive(Debug, Clone, Copy)]
struct CompletionRules<'a> {
    schema_version: u32,
    scope: AgentConfigScope,
    is_agent: bool,
    interactive: bool,
    completion_signal: Option<&'a str>,
}

/// Decodes and validates `agentConfig.completion`, rejecting unsupported or malformed fields.
fn parse_completion(
    node_id: &str,
    value: &serde_json::Value,
    rules: CompletionRules<'_>,
) -> Result<AgentCompletion, GraphError> {
    let wire: WireAgentCompletion =
        serde_json::from_value(value.clone()).map_err(|source| GraphError::InvalidNode {
            reason: format!("node {node_id} has invalid completion: {source}"),
        })?;
    let checklist = match wire.checklist {
        None => false,
        Some(serde_json::Value::Bool(true)) => {
            if rules.schema_version < 10 {
                return Err(GraphError::InvalidNode {
                    reason: format!(
                        "node {node_id} declares agentConfig.completion.checklist, which requires agentConfig.schemaVersion 10 (found {})",
                        rules.schema_version
                    ),
                });
            }
            if !rules.is_agent {
                return Err(GraphError::InvalidNode {
                    reason: format!(
                        "node {node_id} completion.checklist is only supported on Agent nodes"
                    ),
                });
            }
            if rules.scope != AgentConfigScope::Root || !rules.interactive {
                return Err(GraphError::InvalidNode {
                    reason: format!(
                        "node {node_id} completion.checklist is only supported on root-level interactive Agent nodes"
                    ),
                });
            }
            if rules.completion_signal != Some("agent") {
                return Err(GraphError::InvalidNode {
                    reason: format!(
                        "node {node_id} completion.checklist requires completionSignal agent"
                    ),
                });
            }
            true
        }
        Some(_) => {
            return Err(GraphError::InvalidNode {
                reason: format!("node {node_id} completion.checklist must be the boolean true"),
            });
        }
    };
    let files_present = wire.files.is_some();
    let wire_files = wire.files.unwrap_or_default();
    if files_present && (wire_files.is_empty() || wire_files.len() > MAX_COMPLETION_FILES) {
        return Err(GraphError::InvalidNode {
            reason: format!(
                "node {node_id} must declare between 1 and {MAX_COMPLETION_FILES} completion.files entries"
            ),
        });
    }
    if !files_present && wire_files.is_empty() && !checklist {
        return Err(GraphError::InvalidNode {
            reason: format!(
                "node {node_id} must declare completion.files or completion.checklist true"
            ),
        });
    }
    let mut files = Vec::with_capacity(wire_files.len());
    for (index, file) in wire_files.into_iter().enumerate() {
        let path = file.path.ok_or_else(|| GraphError::InvalidNode {
            reason: format!("node {node_id} completion.files[{index}].path is required"),
        })?;
        if path.is_empty() {
            return Err(GraphError::InvalidNode {
                reason: format!("node {node_id} completion.files[{index}].path must not be empty"),
            });
        }
        if path.len() > MAX_COMPLETION_PATH_BYTES {
            return Err(GraphError::InvalidNode {
                reason: format!(
                    "node {node_id} completion.files[{index}].path must not exceed {MAX_COMPLETION_PATH_BYTES} UTF-8 bytes"
                ),
            });
        }
        let glob = RelativeGlob::parse(&path).map_err(|source| GraphError::InvalidNode {
            reason: format!(
                "node {node_id} completion.files[{index}].path {path:?} is invalid: {source}"
            ),
        })?;
        let must_change = match file.must_change {
            // Missing `mustChange` defaults to false so a declaration only checks existence.
            None => false,
            Some(Some(value)) => value,
            Some(None) => {
                return Err(GraphError::InvalidNode {
                    reason: format!(
                        "node {node_id} completion.files[{index}].mustChange must be a boolean"
                    ),
                });
            }
        };
        files.push(CompletionFile { glob, must_change });
    }
    Ok(AgentCompletion { files, checklist })
}

impl WireOutputContract {
    /// Maps the wire contract to the domain model; unknown kinds are ignored so future contract
    /// values parse as no contract on older Ora versions.
    fn into_model(self) -> Option<AgentOutputContract> {
        match self.kind.as_deref() {
            Some("none") => Some(AgentOutputContract::None),
            Some("text") => Some(AgentOutputContract::Text),
            Some("structured") => Some(AgentOutputContract::Structured {
                schema: self.schema.unwrap_or_default(),
                // Missing `textExposure` defaults to structured-only so the parsed object is the
                // authoritative variable unless the author opts the raw text back in.
                text_exposure: match self.text_exposure.as_deref() {
                    Some("includeFinalText") => StructuredTextExposure::IncludeFinalText,
                    _ => StructuredTextExposure::StructuredOnly,
                },
            }),
            _ => None,
        }
    }
}

impl WireAgentSkill {
    fn into_model(self) -> AgentSkill {
        AgentSkill {
            skill_id: self.skill_id.unwrap_or_default(),
            // Missing `enabled` defaults to false so skills are never materialized by surprise.
            enabled: self.enabled.unwrap_or(false),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::AgentMcp;
    use crate::WorkflowGraph;
    use ora_domain::{PluginId, PromptInactivityPolicy};
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    /// Parses the same wire envelope that publish and import/export persist.
    fn parse_config(config: Value) -> Result<WorkflowGraph, crate::GraphError> {
        WorkflowGraph::parse(&json!({"nodes": [{"id": "agent", "data": {"kind": "agent", "agentConfig": config}}], "edges": []}).to_string())
    }

    /// Both enabled and disabled bindings survive parsing; legacy drafts default to no MCPs.
    #[test]
    fn retains_bindings_and_defaults_legacy_graphs_to_empty() {
        let bindings = json!([{"mcpId": "official/tools", "enabled": true}, {"mcpId": "local/tools", "enabled": false}]);
        let graph = parse_config(json!({"mcps": bindings})).unwrap();
        assert_eq!(
            graph
                .node("agent")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .mcps,
            vec![
                AgentMcp {
                    mcp_id: PluginId::parse("official/tools").unwrap(),
                    enabled: true
                },
                AgentMcp {
                    mcp_id: PluginId::parse("local/tools").unwrap(),
                    enabled: false
                },
            ]
        );
        let legacy = parse_config(json!({})).unwrap();
        assert_eq!(
            legacy
                .node("agent")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .mcps,
            Vec::<AgentMcp>::new()
        );
    }

    /// Bad author intent is rejected instead of being silently replaced with an empty allowlist.
    #[test]
    fn rejects_ambiguous_or_malformed_bindings() {
        for bindings in [
            json!(null),
            json!({}),
            json!([{"mcpId": " ", "enabled": true}]),
            json!([{"mcpId": "github", "enabled": true}]),
            json!([{"mcpId": "a", "enabled": true}, {"mcpId": "a", "enabled": false}]),
            json!([{"mcpId": 12, "enabled": true}]),
            json!([{"mcpId": "a", "enabled": "true"}]),
            json!([{"mcpId": "a"}]),
        ] {
            assert!(parse_config(json!({"mcps": bindings})).is_err());
        }
    }

    /// Older snapshots keep timeout semantics while explicit node author intent survives parsing.
    #[test]
    fn prompt_inactivity_defaults_and_explicit_policies_survive_graph_parsing() {
        let legacy = parse_config(json!({})).unwrap();
        let legacy = legacy.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert_eq!(legacy.prompt_inactivity, PromptInactivityPolicy::Timeout);
        for (value, policy) in [
            (json!(null), PromptInactivityPolicy::Timeout),
            (json!("timeout"), PromptInactivityPolicy::Timeout),
            (json!("wait"), PromptInactivityPolicy::Wait),
            (json!("unbounded"), PromptInactivityPolicy::Unbounded),
        ] {
            let graph = parse_config(json!({"promptInactivity": value})).unwrap();
            assert_eq!(
                graph.node("agent").unwrap().agent_config.as_ref().unwrap(),
                &super::AgentConfig {
                    prompt_inactivity: policy,
                    ..legacy.clone()
                },
            );
        }
    }

    /// Missing completion policy keeps legacy end-turn semantics; both explicit values parse.
    #[test]
    fn completion_signal_defaults_to_end_turn_and_parses_both_policies() {
        let legacy = parse_config(json!({})).unwrap();
        let config = legacy.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert_eq!(
            config.completion_signal,
            super::AgentCompletionSignal::EndTurn
        );
        assert!(!config.auto_accept_agent_completion);

        let explicit_end_turn =
            parse_config(json!({"schemaVersion": 4, "completionSignal": "end_turn"})).unwrap();
        let config = explicit_end_turn
            .node("agent")
            .unwrap()
            .agent_config
            .as_ref()
            .unwrap();
        assert_eq!(
            config.completion_signal,
            super::AgentCompletionSignal::EndTurn
        );

        let graph =
            parse_config(json!({"schemaVersion": 4, "completionSignal": "agent", "autoAcceptAgentCompletion": true}))
                .unwrap();
        let config = graph.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert_eq!(
            config.completion_signal,
            super::AgentCompletionSignal::Agent
        );
        assert!(config.auto_accept_agent_completion);
    }

    /// An unknown completion policy is rejected with the node and field context.
    #[test]
    fn rejects_invalid_completion_signal_with_node_context() {
        let error =
            parse_config(json!({"schemaVersion": 4, "completionSignal": "human"})).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("invalid node: node agent has invalid completionSignal: human")
        );
    }

    /// Invalid silence handling cannot be silently replaced by a different execution policy.
    #[test]
    fn rejects_invalid_prompt_inactivity_with_node_and_field_context() {
        for value in [
            json!("disabled"),
            json!({"waitMinutes":75}),
            json!({"waitMinutes":65536}),
            json!(true),
            json!(45),
            json!({}),
            json!([]),
        ] {
            let error = parse_config(json!({"promptInactivity": value})).unwrap_err();
            assert!(
                error
                    .to_string()
                    .starts_with("invalid node: node agent has invalid promptInactivity: ")
            );
        }
    }
    /// A version-4 declaration parses into the execution model without depending on display data.
    #[test]
    fn parses_declared_completion_files_with_their_must_change_flags() {
        let graph = parse_config(json!({
            "schemaVersion": 4,
            "completion": { "files": [
                { "path": "reports/*.md" },
                { "path": "reports/final.md", "mustChange": true }
            ] }
        }))
        .unwrap();
        let completion = graph
            .node("agent")
            .unwrap()
            .agent_config
            .as_ref()
            .unwrap()
            .completion
            .as_ref()
            .unwrap();
        assert_eq!(
            completion.files,
            vec![
                super::CompletionFile {
                    glob: ora_utils::path::RelativeGlob::parse("reports/*.md").unwrap(),
                    must_change: false,
                },
                super::CompletionFile {
                    glob: ora_utils::path::RelativeGlob::parse("reports/final.md").unwrap(),
                    must_change: true,
                },
            ]
        );
        assert!(completion.files[0].matches("reports/plan.md"));
        assert!(!completion.files[0].matches("reports/nested/plan.md"));
    }

    /// The completion policy and its auto-accept flag share the version-4 boundary.
    #[test]
    fn rejects_completion_policy_without_schema_version_4() {
        for config in [
            json!({ "schemaVersion": 3, "completionSignal": "agent" }),
            json!({ "schemaVersion": 3, "autoAcceptAgentCompletion": false }),
        ] {
            let error = parse_config(config).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("requires agentConfig.schemaVersion 4"),
                "{error}"
            );
        }
    }

    /// V02: non-boolean `autoAcceptAgentCompletion` values are rejected fail-closed.
    #[test]
    fn rejects_non_boolean_auto_accept_agent_completion() {
        for version in [4, 9] {
            for valid in [json!(true), json!(false)] {
                assert!(
                    parse_config(json!({
                        "schemaVersion": version,
                        "interactive": true,
                        "completionSignal": "agent",
                        "autoAcceptAgentCompletion": valid
                    }))
                    .is_ok(),
                    "boolean {valid} at v{version} must parse"
                );
            }
            for bad_value in [json!("true"), json!(1), json!({}), json!([])] {
                let error = parse_config(json!({
                    "schemaVersion": version,
                    "interactive": true,
                    "completionSignal": "agent",
                    "autoAcceptAgentCompletion": bad_value
                }))
                .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "workflow graph is not valid JSON",
                    "expected InvalidJson for non-boolean {bad_value} at v{version}"
                );
            }
        }
    }

    /// Declaring `completion` without version 4 is illegal rather than silently downgraded.
    #[test]
    fn rejects_completion_without_schema_version_4() {
        for version in [json!(3), json!(null)] {
            let error = parse_config(json!({
                "schemaVersion": version,
                "completion": { "files": [{ "path": "report.md" }] }
            }))
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("requires agentConfig.schemaVersion 4"),
                "{error}"
            );
        }
        // An unsupported version is refused on its own before the combination is considered.
        let error = parse_config(json!({
            "schemaVersion": 2,
            "completion": { "files": [{ "path": "report.md" }] }
        }))
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported agentConfig.schemaVersion 2"),
            "{error}"
        );
    }

    /// Only v5 automatic Agents may declare nonempty task success criteria.
    #[test]
    fn parses_failure_block_without_downgrading_older_completion_fields() {
        let graph = parse_config(json!({
            "schemaVersion": 5,
            "completionSignal": "end_turn",
            "failureBlock": { "criteria": "  checks pass  " }
        }))
        .unwrap();
        let config = graph.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert_eq!(
            config.failure_block_criteria.as_deref(),
            Some("checks pass")
        );
        assert_eq!(
            config.completion_signal,
            super::AgentCompletionSignal::EndTurn
        );

        // A version-five interactive configuration without a task gate must still
        // interpret the version-four completion policies and file declarations.
        let graph = parse_config(json!({
            "schemaVersion": 5,
            "interactive": true,
            "completionSignal": "agent",
            "autoAcceptAgentCompletion": true,
            "completion": { "files": [{ "path": "report.md", "mustChange": true }] }
        }))
        .unwrap();
        let config = graph.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert_eq!(
            config.completion_signal,
            super::AgentCompletionSignal::Agent
        );
        assert!(config.auto_accept_agent_completion);
        assert!(config.interactive);
        assert_eq!(
            config.completion.as_ref().unwrap().files,
            vec![super::CompletionFile {
                glob: ora_utils::path::RelativeGlob::parse("report.md").unwrap(),
                must_change: true,
            }]
        );
        assert_eq!(config.failure_block_criteria, None);

        let graph = parse_config(json!({ "schemaVersion": 3, "failureBlock": null })).unwrap();
        assert_eq!(
            graph
                .node("agent")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .failure_block_criteria,
            None
        );

        for config in [
            json!({ "schemaVersion": 4, "failureBlock": { "criteria": "checks pass" } }),
            json!({ "schemaVersion": 5, "interactive": true, "failureBlock": { "criteria": "checks pass" } }),
            json!({ "schemaVersion": 5, "failureBlock": { "criteria": " " } }),
            json!({ "schemaVersion": 5, "failureBlock": { "criteria": "界".repeat(4001) } }),
            json!({ "schemaVersion": 5, "failureBlock": { "criteria": "checks pass", "enabled": false } }),
        ] {
            assert!(
                parse_config(config)
                    .unwrap_err()
                    .to_string()
                    .contains("failureBlock")
            );
        }
    }

    #[test]
    fn interactive_verdict_requires_v7_and_agent_signal() {
        for version in [3, 4, 5, 6] {
            assert!(parse_config(json!({"schemaVersion": version, "interactive": true, "completionSignal": "agent", "failureBlock":{"criteria":"checks"}})).is_err());
        }
        for signal in [json!(null), json!("end_turn")] {
            assert!(parse_config(json!({"schemaVersion":7,"interactive":true,"completionSignal":signal,"failureBlock":{"criteria":"checks"}})).is_err());
        }
        let graph = parse_config(json!({"schemaVersion":7, "interactive":true, "completionSignal":"agent", "handoff":true, "failureBlock":{"criteria":" checks "}})).unwrap();
        let config = graph.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert!(config.handoff);
        assert_eq!(config.failure_block_criteria.as_deref(), Some("checks"));
    }

    /// Versions this Desktop does not implement are refused even without a completion declaration.
    #[test]
    fn rejects_unsupported_agent_config_versions() {
        for version in [
            json!(0),
            json!(1),
            json!(2),
            json!(11),
            json!(99),
            json!("3"),
        ] {
            let error = parse_config(json!({ "schemaVersion": version })).unwrap_err();
            assert!(
                error.to_string().contains("agentConfig.schemaVersion"),
                "{version}: {error}"
            );
        }
        // The current version keeps parsing without rewriting legacy graphs.
        assert!(parse_config(json!({ "schemaVersion": 3 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 4 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 6 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 8 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 9 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 10 })).is_ok());
        assert!(parse_config(json!({})).is_ok());
    }

    /// Unsupported declaration fields fail with the node and field instead of being ignored.
    #[test]
    fn rejects_unsupported_completion_subfields() {
        for extra in [
            json!({ "files": [{ "path": "a.md" }], "criteria": [] }),
            json!({ "files": [{ "path": "a.md" }], "checklist": [] }),
            json!({ "files": [{ "path": "a.md" }], "checklist": null }),
            json!({ "files": null }),
            json!({ "files": [{ "path": "a.md" }], "typo": true }),
            json!({ "files": [{ "path": "a.md", "criteria": [] }] }),
            json!({ "files": [{ "path": "a.md", "must_change": true }] }),
            json!({ "files": [{ "path": "a.md", "mustChange": null }] }),
        ] {
            let error =
                parse_config(json!({ "schemaVersion": 4, "completion": extra })).unwrap_err();
            let text = error.to_string();
            assert!(text.contains("node agent"), "{text}");
            assert!(text.contains("completion"), "{text}");
        }
    }

    /// File counts, path bytes, and path/glob syntax are all bounded at graph parse.
    #[test]
    fn rejects_out_of_bounds_completion_paths_and_file_counts() {
        let cases = [
            json!({ "files": [] }),
            json!({ "files": std::iter::repeat_n(json!({"path":"a.md"}), 33).collect::<Vec<_>>() }),
            json!({ "files": [{ "path": "" }] }),
            json!({ "files": [{ "path": "\u{0}" }] }),
            json!({ "files": [{ "path": "/absolute.md" }] }),
            json!({ "files": [{ "path": "../outside.md" }] }),
            json!({ "files": [{ "path": "a//b.md" }] }),
            json!({ "files": [{ "path": "a\\b.md" }] }),
            json!({ "files": [{ "path": "a/[0-9].md" }] }),
            json!({ "files": [{ "path": "a/{b,c}.md" }] }),
            json!({ "files": [{ "path": "!reports/*.md" }] }),
            json!({ "files": [{ "path": "a/**b/c.md" }] }),
            json!({ "files": [{ "path": "CON" }] }),
            json!({ "files": [{ "path": "a/C:/b.md" }] }),
            json!({ "files": [{ "path": format!("{}/file.md", "a".repeat(256)) }] }),
            json!({ "files": [{ "path": (0..=33).map(|index| format!("d{index}")).collect::<Vec<_>>().join("/") }] }),
            json!({ "files": [{ "path": "x".repeat(super::MAX_COMPLETION_PATH_BYTES + 1) }] }),
        ];
        for completion in cases {
            assert!(
                parse_config(json!({ "schemaVersion": 4, "completion": completion })).is_err(),
                "{completion}"
            );
        }
        // A multibyte path is measured in UTF-8 bytes, not characters.
        let multibyte = "名".repeat(super::MAX_COMPLETION_PATH_BYTES / 3 + 1);
        assert!(
            parse_config(
                json!({ "schemaVersion": 4, "completion": { "files": [{ "path": multibyte }] } })
            )
            .is_err()
        );
    }

    /// Node handoff is a strict version-6 Agent-only boolean field.
    #[test]
    fn handoff_requires_version_6_and_belongs_to_agent_nodes() {
        for handoff in [true, false] {
            let graph = parse_config(json!({ "schemaVersion": 6, "handoff": handoff })).unwrap();
            assert_eq!(
                graph
                    .node("agent")
                    .unwrap()
                    .agent_config
                    .as_ref()
                    .unwrap()
                    .handoff,
                handoff
            );
        }
        let legacy = parse_config(json!({})).unwrap();
        assert!(
            !legacy
                .node("agent")
                .unwrap()
                .agent_config
                .as_ref()
                .unwrap()
                .handoff
        );
        for version in [json!(3), json!(4), json!(5), json!(null)] {
            for handoff in [json!(true), json!(false), json!(null), json!("yes")] {
                let error = parse_config(json!({ "schemaVersion": version, "handoff": handoff }))
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("requires agentConfig.schemaVersion 6"),
                    "{version} {handoff}: {error}"
                );
            }
        }
        let missing_version = parse_config(json!({ "handoff": true })).unwrap_err();
        assert!(
            missing_version
                .to_string()
                .contains("requires agentConfig.schemaVersion 6")
        );
        for handoff in [json!(null), json!("true"), json!(1), json!({})] {
            let error =
                parse_config(json!({ "schemaVersion": 6, "handoff": handoff })).unwrap_err();
            assert!(error.to_string().contains("must be a boolean"), "{error}");
        }
        // Version 6 stays a superset of v4/v5 fields, including failureBlock.
        let graph = parse_config(json!({
            "schemaVersion": 6,
            "handoff": true,
            "interactive": false,
            "completionSignal": "agent",
            "autoAcceptAgentCompletion": true,
            "completion": { "files": [{ "path": "report.md" }] },
            "failureBlock": { "criteria": "checks pass" }
        }))
        .unwrap();
        let config = graph.node("agent").unwrap().agent_config.as_ref().unwrap();
        assert!(config.handoff);
        assert_eq!(
            config.failure_block_criteria.as_deref(),
            Some("checks pass")
        );

        // Non-Agent nodes must reject any handoff key.
        for handoff in [json!(true), json!(false), json!(null)] {
            let graph = json!({
                "nodes": [{
                    "id": "start",
                    "data": {
                        "kind": "start",
                        "agentConfig": { "schemaVersion": 6, "handoff": handoff }
                    }
                }],
                "edges": []
            });
            let error = WorkflowGraph::parse(&graph.to_string()).unwrap_err();
            assert!(
                error.to_string().contains("only supported on Agent nodes"),
                "{error}"
            );
        }
        assert!(parse_config(json!({ "schemaVersion": 8 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 9 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 10 })).is_ok());
        assert!(parse_config(json!({ "schemaVersion": 11 })).is_err());
    }

    /// Only handoff-enabled Agent nodes declare `{node}.handoff` with the 1500-character bound.
    #[test]
    fn handoff_declares_a_bounded_string_variable_only_when_enabled() {
        use crate::workflow_run::engine::variable_pool::WorkflowVariablePool;
        let enabled = parse_config(json!({ "schemaVersion": 6, "handoff": true })).unwrap();
        let pool = WorkflowVariablePool::from_graph(&enabled);
        let definition = pool.catalog.get("agent.handoff").expect("handoff declared");
        assert_eq!(definition.value_type, "string");
        assert_eq!(definition.writer, "agent");
        assert_eq!(definition.max_length, Some(1500));
        assert_eq!(pool.get("agent.handoff").unwrap(), None);

        for config in [
            json!({ "schemaVersion": 6, "handoff": false }),
            json!({ "schemaVersion": 5 }),
        ] {
            let graph = parse_config(config).unwrap();
            let pool = WorkflowVariablePool::from_graph(&graph);
            assert!(!pool.catalog.contains_key("agent.handoff"));
            let error = crate::render_variable_template("{{#agent.handoff#}}", &pool).unwrap_err();
            assert!(matches!(
                error,
                crate::VariableTemplateError::Undeclared { .. }
            ));
        }
        let error = crate::render_variable_template(
            "{{#agent.handoff#}}",
            &WorkflowVariablePool::from_graph(&enabled),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            crate::VariableTemplateError::UnsetVariable { .. }
        ));
    }

    /// Runtime checklist configuration requires v10, a root-level interactive Agent and agent signal.
    #[test]
    fn runtime_checklist_requires_v10_interactive_agent_signal_and_root_scope() {
        let base = json!({
            "schemaVersion": 10,
            "interactive": true,
            "completionSignal": "agent",
            "completion": { "checklist": true }
        });
        let graph = parse_config(base.clone()).unwrap();
        let completion = graph
            .node("agent")
            .unwrap()
            .agent_config
            .as_ref()
            .unwrap()
            .completion
            .clone()
            .unwrap();
        assert!(completion.checklist);
        assert!(completion.files.is_empty());

        let mut both = base.clone();
        both["completion"] = json!({
            "checklist": true,
            "files": [{ "path": "reports/summary.md", "mustChange": true }]
        });
        let completion = parse_config(both)
            .unwrap()
            .node("agent")
            .unwrap()
            .agent_config
            .as_ref()
            .unwrap()
            .completion
            .clone()
            .unwrap();
        assert!(completion.checklist);
        assert_eq!(completion.files.len(), 1);

        for invalid in [
            {
                let mut value = base.clone();
                value["schemaVersion"] = json!(9);
                value
            },
            {
                let mut value = base.clone();
                value["interactive"] = json!(false);
                value
            },
            {
                let mut value = base.clone();
                value["completionSignal"] = json!("end_turn");
                value
            },
            {
                let mut value = base.clone();
                value.as_object_mut().unwrap().remove("completionSignal");
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": false });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": null });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": "yes" });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": true, "typo": true });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "files": [] });
                value
            },
            json!({
                "schemaVersion": 10,
                "interactive": true,
                "completionSignal": "agent",
                "completion": {}
            }),
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": true, "files": [] });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({ "checklist": true, "files": null });
                value
            },
            {
                let mut value = base.clone();
                value["completion"] = json!({
                    "files": [{ "path": "reports/summary.md" }],
                    "checklist": null
                });
                value
            },
        ] {
            assert!(
                parse_config(invalid.clone()).is_err(),
                "invalid checklist config accepted: {invalid}"
            );
        }

        // Non-Agent nodes cannot carry the checklist switch.
        let start_graph = json!({
            "nodes": [{
                "id": "start",
                "data": {
                    "kind": "start",
                    "agentConfig": {
                        "schemaVersion": 10,
                        "interactive": true,
                        "completionSignal": "agent",
                        "completion": { "checklist": true }
                    }
                }
            }],
            "edges": []
        });
        assert!(WorkflowGraph::parse(&start_graph.to_string()).is_err());

        // Container members may still write v10 without a checklist, but not enable one in v1.
        let container = |checklist: Value| {
            json!({
                "nodes": [
                    {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[object]"}]}},
                    {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","prs"],"collectSelector":["fix","output"]}}},
                    {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":{
                        "schemaVersion":10,
                        "interactive":true,
                        "completionSignal":"agent",
                        "executor":{"agentCli":"c","modelId":"m"},
                        "prompt":"fix",
                        "completion": checklist
                    }}},
                    {"id":"out","data":{"kind":"output"}}
                ],
                "edges":[
                    {"source":"start","target":"iter"},
                    {"source":"iter","target":"fix"},
                    {"source":"iter","target":"out"}
                ]
            })
        };
        assert!(WorkflowGraph::parse(&container(json!({"checklist": true})).to_string()).is_err());
        assert!(
            WorkflowGraph::parse(&container(json!({"files":[{"path":"a.md"}]})).to_string())
                .is_ok()
        );
    }
}
