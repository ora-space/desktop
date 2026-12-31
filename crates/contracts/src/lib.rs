pub mod app_event;

pub mod agent;
pub mod agent_import;
pub mod cloud_connection;
pub mod developer_mode;
pub mod error;
pub mod file_system;
pub mod git;
pub mod mcp_health;
pub mod native_session;
pub mod notification_preferences;
pub mod plugin;
pub mod project;
pub mod proxy;
pub mod remote_connection;
pub mod remote_operation;
pub mod remote_project;
pub mod runtime_log_level;
pub mod scheduled_task;
pub mod session;
pub mod session_branch;
pub mod session_diagnostics;
pub mod skill;
pub mod skill_import;
pub mod task;
pub mod workflow;
pub mod workflow_debug;
pub mod workflow_run;
pub mod workspace;
pub mod workspace_diff;
pub use agent_import::*;
pub use app_event::*;
pub use cloud_connection::*;

pub use agent::*;
pub use developer_mode::*;
pub use error::*;
pub use file_system::*;
pub use git::*;
pub use mcp_health::*;
pub use native_session::*;
pub use notification_preferences::*;
pub use plugin::*;
pub use project::*;
pub use proxy::*;
pub use remote_connection::*;
pub use remote_operation::*;
pub use remote_project::*;
pub use runtime_log_level::*;
pub use scheduled_task::*;
pub use session::*;
pub use session_branch::*;
pub use session_diagnostics::*;
pub use skill::*;
pub use skill_import::*;
use std::path::Path;
pub use task::*;
use ts_rs::{Config, ExportError};
pub use workflow::*;
pub use workflow_debug::*;
pub use workflow_run::*;
pub use workspace::*;
pub use workspace_diff::*;

/// Exports every contract DTO family into the shared TypeScript package for frontend consumers.
///
/// Each module owns the exhaustive list of its own TypeScript bindings, so adding a new contract
/// type only requires registering it next to its definition rather than in this aggregation point.
pub fn export_typescript_bindings_to(
    output_directory: impl AsRef<Path>,
) -> Result<(), ExportError> {
    let config = Config::new().with_out_dir(output_directory.as_ref());
    agent_import::export(&config)?;

    app_event::export(&config)?;
    agent::export(&config)?;
    cloud_connection::export(&config)?;
    developer_mode::export(&config)?;
    error::export(&config)?;
    file_system::export(&config)?;
    git::export(&config)?;
    mcp_health::export(&config)?;
    native_session::export(&config)?;
    notification_preferences::export(&config)?;
    plugin::export(&config)?;
    project::export(&config)?;
    proxy::export(&config)?;
    remote_connection::export(&config)?;
    remote_operation::export(&config)?;
    remote_project::export(&config)?;
    runtime_log_level::export(&config)?;
    scheduled_task::export(&config)?;
    session::export(&config)?;
    session_branch::export(&config)?;
    session_diagnostics::export(&config)?;
    skill::export(&config)?;
    skill_import::export(&config)?;
    task::export(&config)?;
    workflow::export(&config)?;
    workflow_debug::export(&config)?;
    workflow_run::export(&config)?;
    workspace::export(&config)?;
    workspace_diff::export(&config)?;

    Ok(())
}
