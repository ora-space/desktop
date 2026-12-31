//! Catalog and configuration ports for Session MCP resolution.

use crate::plugin::PluginApi;
use agent_client_protocol_schema::v1::McpServer;
use ora_contracts::ListInstalledPluginsRequest;
use ora_domain::{AgentRef, PluginId};
use ora_plugin_config::{ConfigurationCompleteness, ConfigurationSummary};
use ora_plugin_manager::{PluginContribution, PluginManager};
use std::sync::Arc;

use ora_agent_runtime::SessionDirectory;

use super::{McpHealthStore, SessionMcpError, SessionMcpSelection};

pub(crate) use ora_agent_runtime::{
    InstalledMcpCandidate, McpConfigurationEligibility, SessionMcpCatalog,
    SessionMcpConfigurationSource,
};

/// Tells whether a session's project files are on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectDirectoryAccess {
    Local,
    Elsewhere,
}

/// Host-backed catalog and configuration source shared by every Session setup path.
#[derive(Clone)]
pub(crate) struct SessionMcpHost {
    plugin_host: Arc<PluginApi>,
    pub(crate) selection: SessionMcpSelection,
    /// Whether plugins that take the project directory as an argument can be served.
    project_directory: ProjectDirectoryAccess,
    /// Host-owned ACP servers injected beside the selected plugin servers.
    host_servers: Vec<McpServer>,
    task_verdict_server: Option<McpServer>,
    handoff_server: Option<McpServer>,
    checklist_server: Option<McpServer>,
}

impl SessionMcpHost {
    pub(crate) fn new(plugin_host: Arc<PluginApi>) -> Self {
        Self {
            plugin_host,
            selection: SessionMcpSelection::Automatic,
            project_directory: ProjectDirectoryAccess::Local,
            host_servers: Vec::new(),
            task_verdict_server: None,
            handoff_server: None,
            checklist_server: None,
        }
    }

    /// Creates a session-local view without mutating the shared installed plugin source.
    pub(crate) fn with_selection(&self, selection: SessionMcpSelection) -> Self {
        Self {
            plugin_host: self.plugin_host.clone(),
            selection,
            project_directory: self.project_directory,
            // Ordinary sessions never receive workflow capabilities.
            host_servers: Vec::new(),
            task_verdict_server: None,
            handoff_server: None,
            checklist_server: None,
        }
    }

    /// Drops plugins that need the project directory when the Agent runs outside the project.
    ///
    /// They would otherwise receive the Agent's empty local directory and report a project with
    /// nothing in it. The narrowing sits in the catalog, so delivery, revision comparison, and
    /// health all see the same set.
    pub(crate) fn for_directory(&self, directory: &SessionDirectory) -> Self {
        Self {
            project_directory: match directory {
                SessionDirectory::Project(_) => ProjectDirectoryAccess::Local,
                SessionDirectory::AgentOnly(_) => ProjectDirectoryAccess::Elsewhere,
            },
            ..self.clone()
        }
    }

    /// Creates a workflow-owned session view that carries the host completion capability.
    pub(crate) fn workflow_view(&self, selection: SessionMcpSelection) -> Self {
        Self {
            plugin_host: self.plugin_host.clone(),
            selection,
            project_directory: self.project_directory,
            host_servers: self.host_servers.clone(),
            task_verdict_server: None,
            handoff_server: None,
            checklist_server: None,
        }
    }

    /// Returns a copy carrying host-owned servers for this runtime composition.
    pub(crate) fn with_host_servers(
        mut self,
        host_servers: Vec<McpServer>,
        task_verdict_server: Option<McpServer>,
        handoff_server: Option<McpServer>,
        checklist_server: Option<McpServer>,
    ) -> Self {
        self.host_servers = host_servers;
        self.task_verdict_server = task_verdict_server;
        self.handoff_server = handoff_server;
        self.checklist_server = checklist_server;
        self
    }

    /// Isolates the task-verdict tool from the interactive completion tool.
    pub(crate) fn task_verdict_view(&self, selection: SessionMcpSelection) -> Self {
        let mut view = self.with_selection(selection);
        view.host_servers.extend(self.task_verdict_server.clone());
        view.task_verdict_server = self.task_verdict_server.clone();
        view
    }

    /// Isolates the node-handoff tool from the completion and verdict endpoints.
    pub(crate) fn handoff_view(&self, selection: SessionMcpSelection) -> Self {
        let mut view = self.with_selection(selection);
        view.host_servers.extend(self.handoff_server.clone());
        view.handoff_server = self.handoff_server.clone();
        view
    }

    /// Isolates the runtime checklist tool from completion, verdict and handoff endpoints.
    pub(crate) fn checklist_view(&self, selection: SessionMcpSelection) -> Self {
        let mut view = self.with_selection(selection);
        view.host_servers.extend(self.checklist_server.clone());
        view.checklist_server = self.checklist_server.clone();
        view
    }

    /// Composes the host routes implied by a composable capability set.
    pub(crate) fn for_capabilities(
        &self,
        selection: SessionMcpSelection,
        capabilities: ora_domain::SessionHostCapabilities,
    ) -> Self {
        let mut view = self.with_selection(selection);
        if capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowCompletion) {
            view.host_servers.extend(self.host_servers.clone());
        }
        if capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowTaskVerdict) {
            view.host_servers.extend(self.task_verdict_server.clone());
            view.task_verdict_server = self.task_verdict_server.clone();
        }
        if capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowHandoff) {
            view.host_servers.extend(self.handoff_server.clone());
            view.handoff_server = self.handoff_server.clone();
        }
        if capabilities.contains(ora_domain::SessionHostCapabilities::WorkflowChecklist) {
            view.host_servers.extend(self.checklist_server.clone());
            view.checklist_server = self.checklist_server.clone();
        }
        view
    }

    /// Host-owned servers delivered beside plugin MCP servers.
    pub(crate) fn host_mcp_servers(&self) -> Vec<McpServer> {
        self.host_servers.clone()
    }

    /// Reports whether the host route list already carries the named HTTP server.
    fn has_named_http_server(&self, name: &str) -> bool {
        self.host_servers
            .iter()
            .any(|server| matches!(server, McpServer::Http(http) if http.name == name))
    }

    /// Reports whether the configured host routes cover every requested capability member.
    pub(crate) fn supports_capability(
        &self,
        capability: ora_domain::SessionHostCapabilities,
    ) -> bool {
        let mut supported = true;
        if capability.contains(ora_domain::SessionHostCapabilities::WorkflowCompletion) {
            supported &= !self.host_servers.is_empty();
        }
        if capability.contains(ora_domain::SessionHostCapabilities::WorkflowTaskVerdict) {
            supported = supported
                && (self.task_verdict_server.is_some()
                    || self.has_named_http_server("ora-workflow-task-verdict"));
        }
        if capability.contains(ora_domain::SessionHostCapabilities::WorkflowHandoff) {
            supported = supported
                && (self.handoff_server.is_some()
                    || self.has_named_http_server("ora-workflow-handoff"));
        }
        if capability.contains(ora_domain::SessionHostCapabilities::WorkflowChecklist) {
            supported = supported
                && (self.checklist_server.is_some()
                    || self.has_named_http_server("ora-workflow-checklist"));
        }
        supported
    }

    /// Translates a Session's persisted agent identity into the plugin that owns its barrier.
    ///
    /// The identity is derived from each package the same way the runtime derives the one it
    /// supervises and the one a session persists, so the two sides cannot disagree about the
    /// spelling and answer "no such plugin" for an agent that is installed and running.
    pub(crate) fn plugin_id_for_agent(&self, agent_ref: &AgentRef) -> Option<PluginId> {
        self.plugin_host
            .list(ListInstalledPluginsRequest {})
            .plugins
            .into_iter()
            .find_map(|plugin| {
                let plugin_id = PluginId::parse(&plugin.id).ok()?;
                (AgentRef::for_plugin(&plugin_id) == *agent_ref).then_some(plugin_id)
            })
    }

    /// Returns the process-local Host MCP health store owned by this host's plugin API.
    ///
    /// Probe results are a third, delivery-independent fact, so every consumer shares the one
    /// store rather than keeping a copy that could disagree about what was observed.
    pub(crate) fn mcp_health(&self) -> McpHealthStore {
        self.plugin_host.mcp_health()
    }
}

impl SessionMcpCatalog for SessionMcpHost {
    fn installed_mcps(&self) -> Result<Vec<InstalledMcpCandidate>, SessionMcpError> {
        let manager = PluginManager::discover(self.plugin_host.home_directory());
        Ok(manager
            .installed_plugins()
            .iter()
            .filter_map(|plugin| {
                let PluginContribution::Mcp(descriptor) = &plugin.contributes else {
                    return None;
                };
                if self.project_directory == ProjectDirectoryAccess::Elsewhere
                    && descriptor.configuration.needs_workspace_context()
                {
                    return None;
                }
                Some(InstalledMcpCandidate {
                    plugin_id: plugin.id.clone(),
                    version: plugin.version.clone(),
                    package_root: plugin.package_root.clone(),
                    configuration: descriptor.configuration.clone(),
                })
            })
            .collect())
    }
}

impl SessionMcpConfigurationSource for SessionMcpHost {
    fn eligibility(
        &self,
        candidate: &InstalledMcpCandidate,
    ) -> Result<McpConfigurationEligibility, SessionMcpError> {
        if candidate.configuration.settings.is_none() {
            return Ok(McpConfigurationEligibility::NoSettings);
        }
        match self
            .plugin_host
            .configuration
            .get(&candidate.plugin_id.canonical(), &candidate.package_root)
        {
            Ok(Some(details)) => match details.summary {
                ConfigurationSummary::Available {
                    completeness: ConfigurationCompleteness::Complete,
                } => Ok(McpConfigurationEligibility::Complete {
                    revision: details.revision,
                    values: details
                        .settings
                        .into_iter()
                        .filter_map(|setting| {
                            setting
                                .effective_value
                                .map(|value| (setting.declaration.id, value))
                        })
                        .collect(),
                }),
                ConfigurationSummary::Available {
                    completeness: ConfigurationCompleteness::Incomplete,
                } => Ok(McpConfigurationEligibility::Incomplete),
                ConfigurationSummary::Unavailable { .. } | ConfigurationSummary::NotDeclared => {
                    Ok(McpConfigurationEligibility::Unavailable)
                }
            },
            Ok(None) | Err(_) => Ok(McpConfigurationEligibility::Unavailable),
        }
    }
}
