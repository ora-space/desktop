use crate::{DomainModelError, PluginId};
use serde::{Deserialize, Serialize};

/// Identifies one agent provider Ora can bind a session to.
///
/// The value is the provider's namespaced package id, which is exactly what persistence has
/// always stored. It is deliberately an open string rather than a closed set: agents arrive with
/// installed plugins, so a reference Ora does not recognize means "that provider is not installed
/// right now", which is an ordinary runtime state rather than corrupt data.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AgentRef(String);

impl AgentRef {
    /// Qualifies only first-party providers known to the task-era catalog.
    /// Third-party and already qualified identities must never be rebound.
    pub fn legacy_identity(value: &str) -> String {
        match value {
            "ora-space.codeagentcli" => "official/ora-space.codeagent".to_owned(),
            "ora-space.opencode" | "ora-space.codex" | "ora-space.claude" | "ora-space.nga" => {
                format!("official/{value}")
            }
            _ => value.to_owned(),
        }
    }

    /// Converts a validated task-era reference while preserving unknown providers.
    pub fn qualify_legacy(&mut self) {
        self.0 = Self::legacy_identity(&self.0);
    }

    /// Validates an agent identity before it crosses the domain boundary.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, DomainModelError> {
        let normalized = value.as_ref().trim();
        if normalized.is_empty() {
            return Err(DomainModelError::InvalidAgentRef(value.as_ref().to_owned()));
        }
        Ok(Self(normalized.to_owned()))
    }

    /// Names the agent one installed package supplies.
    ///
    /// The identity is the package's whole canonical plugin id rather than its bare name, so two
    /// marketplace sources publishing the same identifier stay separately selectable instead of
    /// collapsing onto one. Every side that has to agree on what an agent is called derives it
    /// here: the supervised set, the session row, the pickers, and the lookups that map a session
    /// back to the package behind it. Spelling the rule out again at any of those is what lets
    /// two halves of Ora disagree about an agent that is plainly installed.
    pub fn for_plugin(plugin_id: &PluginId) -> Self {
        Self(plugin_id.canonical())
    }

    /// Returns the namespaced identity used for persistence and contract mapping.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AgentRef {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TryFrom<String> for AgentRef {
    type Error = DomainModelError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<AgentRef> for String {
    fn from(value: AgentRef) -> Self {
        value.0
    }
}
