mod agent_definition;
mod cascade;
mod connection;
mod git_cleanup_job;
mod marketplace_source;
mod pack_installation;
mod project;
mod remote_connection;
mod remote_missed_call;
mod remote_operation;
mod scheduled_approval;
mod scheduled_artifact;
mod scheduled_run;
mod scheduled_task;
mod session;
mod skill;
mod source_namespace;
mod task;
mod task_workspace;
mod user_config;
mod workflow;
mod workflow_document_import;
mod workflow_rewrite;
mod workflow_run;
pub(crate) use workflow_run::{ensure_workflow_live, list_node_runs};
mod workflow_run_engine;
mod workflow_scope;
pub(crate) use workflow_scope::list_rounds;
mod workflow_script_confirmation;
mod workspace;
mod worktree;
mod worktree_provisioning_lease;

/// Shared with the migration that indexes it, so its query-plan test checks the SQL that runs.
#[cfg(test)]
pub(crate) use session::SESSION_OWNER_SQL;

pub use agent_definition::SqliteAgentDefinitionRepository;
pub use cascade::{CascadeDeleteOutcome, SqliteCascadeRepository};
pub use connection::RepositoryPool;
pub use git_cleanup_job::SqliteGitCleanupJobRepository;
pub use marketplace_source::{
    PluginMarketplaceSourceRecord, SqlitePluginMarketplaceSourceRepository,
};
pub use pack_installation::{
    PackInstallationMemberRecord, PackInstallationRecord, PackMemberOwnership,
    SqlitePackInstallationRepository,
};
pub use project::SqliteProjectRepository;
pub use remote_connection::{DeleteRemoteConnection, SqliteRemoteConnectionRepository};
pub use remote_missed_call::SqliteRemoteMissedCallRepository;
pub use remote_operation::{
    RemoteOperationFindings, RemoteRecordSetback, SqliteRemoteOperationRepository,
};
pub use scheduled_run::SqliteScheduledRunRepository;
pub use scheduled_task::SqliteScheduledTaskRepository;
pub use session::SqliteSessionRepository;
pub use skill::{PluginSkillProjection, SqliteSkillRepository};
pub use source_namespace::{PluginSourceNamespaceBinding, SqlitePluginSourceNamespaceRepository};
pub use task::SqliteTaskRepository;
pub use task_workspace::SqliteTaskWorkspaceRepository;
pub use user_config::SqliteUserConfigRepository;
pub use workflow::SqliteWorkflowRepository;
pub use workflow_document_import::SqliteWorkflowDocumentSourceRepository;
pub use workflow_rewrite::RewriteAndPublishResult;
pub use workflow_run::SqliteWorkflowRunRepository;
pub use workflow_run_engine::{SnapshotResumeBasis, SqliteWorkflowRunEngineRepository};
pub use workflow_script_confirmation::SqliteWorkflowScriptConfirmationRepository;
pub use workspace::{ManagedChat, SqliteWorkspaceRepository};
pub use worktree::SqliteWorktreeRepository;
pub use worktree_provisioning_lease::SqliteWorktreeProvisioningLeaseRepository;
