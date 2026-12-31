//! Covers which directory an Agent process runs in for local and server Workspaces.

use super::DesktopWorkspaceDirectory;
use crate::workspace::AgentDirectories;
use crate::workspace::execution_tests::{seed_project, seeding_pool, ssh_location};
use ora_agent_runtime::{SessionDirectory, WorkspaceDirectory};
use ora_domain::WorkspaceLocation;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

/// A local session runs inside the project; a server session runs in a directory of its own that
/// the project-directory lookup never returns.
#[test]
fn only_local_sessions_run_inside_the_project() {
    let temporary = TempDir::new().expect("create application directory");
    let pool = seeding_pool(temporary.path());
    let project = temporary.path().join("project");
    std::fs::create_dir(&project).expect("create project directory");
    let local = seed_project(
        &pool,
        "local",
        WorkspaceLocation::local_filesystem(project.to_string_lossy()),
    );
    let remote = seed_project(&pool, "remote", ssh_location("/srv/project"));
    let agents = temporary.path().join("agents");
    let directory = DesktopWorkspaceDirectory {
        chats_root: temporary.path().join("chats"),
        pool,
        relative_path_base: temporary.path().to_path_buf(),
        agent_directories: AgentDirectories::new(agents.clone()),
        admission: Default::default(),
    };

    assert_eq!(
        [&local, &remote].map(|id| directory.session_directory(id).expect("session directory")),
        [
            SessionDirectory::Project(project.clone()),
            SessionDirectory::AgentOnly(agents.join(remote.to_string())),
        ],
    );
    assert_eq!(
        directory.workspace_cwd(&local).expect("project directory"),
        project,
    );
    directory
        .workspace_cwd(&remote)
        .expect_err("a server project has no local project directory");
}
