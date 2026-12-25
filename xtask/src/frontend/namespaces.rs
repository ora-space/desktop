//! Namespace-scoped endpoint declarations for the generated frontend SDK.

mod agent;
mod agent_import;
mod agent_runtime;
mod app_events;
mod cloud_connection;
mod developer_mode;
mod file_system;
mod git;
mod native_session;
mod notification_preferences;
mod plugin;
mod project;
mod proxy;
mod remote_connection;
mod remote_operation;
mod remote_project;
mod runtime_log_level;
mod scheduled_task;
mod session;
mod skill;
mod skill_import;
mod task;
mod workflow;
mod workflow_run;
mod workspace;

use super::FrontendEndpoint;

/// Builds one ordered catalog by flattening the namespace-owned endpoint slices.
///
/// Keeping the slices separate makes additions visible in the namespace that owns the generated
/// client surface; the exporter only needs a temporary flat view while rendering TypeScript.
pub(super) fn frontend_endpoints() -> Vec<FrontendEndpoint> {
    [
        project::ENDPOINTS,
        developer_mode::ENDPOINTS,
        notification_preferences::ENDPOINTS,
        remote_connection::ENDPOINTS,
        remote_operation::ENDPOINTS,
        remote_project::ENDPOINTS,
        runtime_log_level::ENDPOINTS,
        task::ENDPOINTS,
        scheduled_task::ENDPOINTS,
        session::ENDPOINTS,
        agent_runtime::ENDPOINTS,
        app_events::ENDPOINTS,
        skill::ENDPOINTS,
        skill_import::ENDPOINTS,
        agent::ENDPOINTS,
        agent_import::ENDPOINTS,
        plugin::ENDPOINTS,
        proxy::ENDPOINTS,
        cloud_connection::ENDPOINTS,
        file_system::ENDPOINTS,
        git::ENDPOINTS,
        native_session::ENDPOINTS,
        workflow::ENDPOINTS,
        workflow_run::ENDPOINTS,
        workspace::ENDPOINTS,
    ]
    .into_iter()
    .flat_map(|endpoints| endpoints.iter().copied())
    .collect()
}
