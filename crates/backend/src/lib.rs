mod agent;
mod agent_runtime;
mod app_event;
mod bootstrap;
mod clock;
mod error;
mod git_cleanup;
mod identity;
mod managed_chat;
mod marketplace_sources;
mod native_session;
mod plugin;
mod plugin_configuration;
mod plugin_gateway;
mod plugin_origins;
mod project;
mod proxy;
mod remote_agent;
mod remote_connection;
mod remote_project;
mod repository_work;
mod request_lifecycle;
mod scheduled_task;
mod server_skills;
mod session;
mod session_history;
mod session_setup;
mod settings;
mod skill;
mod skill_catalog;
mod skill_reconciliation;
mod skill_revision;
mod source_boundary;
mod task;
#[cfg(test)]
mod test_backend;
#[cfg(test)]
mod test_clock;
mod workflow;
mod workspace;
mod worktree_admission;

pub use agent::AgentApi;
pub use agent_runtime::{AgentRuntime, SessionEventStream};
pub use app_event::AppEventHub;
pub use bootstrap::{Backend, BackendBootstrapError, BackendPaths};
pub use error::{BackendError, ErrorClassification};
pub use identity::resolve_git_identity;
pub use native_session::NativeSessions;
pub use ora_db::DatabaseOrigin;
pub use plugin::{AdmittedSync, Plugins};
pub use plugin_gateway::{GatewayError, PluginGateway};
pub use project::ProjectApi;
pub use remote_agent::RemoteAgents;
pub use remote_connection::{
    CredentialStore, CredentialStoreError, RemoteConnectionSetup, RemoteConnections,
};
pub use remote_project::RemoteProjects;
pub use request_lifecycle::{RequestIdGenerator, RequestLifecycle, UuidRequestIdGenerator};
pub use scheduled_task::ScheduledTaskApi;
pub use session::{SessionExportContext, SessionPromptInactivity, Sessions};
pub use settings::{BackendPreferredLogLevelStore, SavedCloudServer, Settings};
pub use skill::SkillApi;
pub use skill_reconciliation::SkillStorageReconciliationError;
pub use task::TaskApi;
pub use workflow::WorkflowApi;
pub use workflow::run::WorkflowRuns;
pub use workspace::{
    RemoteDirectory, RemoteEntry, RemoteEntryKind, RemoteExecutionError, RemoteExecutor,
    RemoteFuture, RemoteSearchMatch, RemoteSearchQuery, RemoteSearchResults, RemoteSearchTarget,
    RemoteTextFile, RemoteWorkspace, WorkspaceApi, WorkspaceExecution, WorkspaceFileMutation,
    WorkspaceFileMutationGuard,
};
pub use worktree_admission::{UpdateImpact, UpdateInstallAdmission, UpdateWorkItem};

#[cfg(test)]
mod local_agent_package_tests;
#[cfg(test)]
mod session_history_tests;
