//! Covers where a Workspace on a server is allowed to resolve to.
//!
//! The project path used here also exists on this computer, so a resolution that ignored the
//! server and used the path locally would succeed instead of being refused.

use super::{RemoteWorkspace, WorkspaceExecution};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::ProjectRepository;
use ora_contracts::{
    CommitWorkspaceChangesRequest, EmptyErrorParams, GetWorkspaceDiffRequest,
    GetWorkspaceStatusRequest, PublicError, PushWorkspaceBranchRequest,
    StageWorkspaceChangesRequest, UnstageWorkspaceChangesRequest, WorkspaceDiffScope,
    WorkspaceDiffSelection,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteProjectRepository,
    SqliteWorkspaceRepository, default_migration_catalog,
};
use ora_domain::{
    AuditFields, Project, ProjectId, RemoteConnectionId, RemotePath, WorkspaceId, WorkspaceLocation,
};
use pretty_assertions::assert_eq;
use std::path::Path;
use tempfile::TempDir;

/// Opens a second pool on the database a test Backend uses, to seed rows no public API writes yet.
pub(crate) fn seeding_pool(root: &Path) -> RepositoryPool {
    DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(root.join("ora.sqlite3")),
            &default_migration_catalog().expect("build migration catalog"),
        )
        .expect("create repository pool")
}

/// Stores a project at a location and returns its main Workspace.
pub(crate) fn seed_project(
    pool: &RepositoryPool,
    project_id: &str,
    location: WorkspaceLocation,
) -> WorkspaceId {
    let project_id = ProjectId::new(project_id);
    SqliteProjectRepository::new(pool.clone())
        .create_project(
            Project::new(project_id.clone(), "Demo", AuditFields::new(1, 1, false)),
            location,
        )
        .expect("create project");
    SqliteWorkspaceRepository::new(pool.clone())
        .find_main_workspace(&project_id)
        .expect("query main workspace")
        .expect("main workspace")
        .id
}

/// Builds a server location.
pub(crate) fn ssh_location(path: &str) -> WorkspaceLocation {
    WorkspaceLocation::Ssh {
        connection_id: RemoteConnectionId::new("connection-1"),
        path: RemotePath::parse(path).expect("absolute server path"),
    }
}

/// A server Workspace names its server, and every local-directory or Git entry refuses it.
#[test]
fn a_server_workspace_never_resolves_to_a_local_directory() {
    let temporary = TempDir::new().expect("create backend directory");
    let pool = seeding_pool(temporary.path());
    // `/` exists on every Unix test host and resolves to the current drive on Windows.
    let workspace_id = seed_project(&pool, "project-1", ssh_location("/"));
    let backend = Backend::open(backend_paths(temporary.path(), temporary.path()))
        .expect("open backend composition");
    let workspaces = backend.workspaces();
    let id = workspace_id.to_string();

    assert_eq!(
        workspaces.execution(&id).expect("resolve execution"),
        WorkspaceExecution::Remote(RemoteWorkspace {
            connection_id: RemoteConnectionId::new("connection-1"),
            root: RemotePath::parse("/").expect("absolute server path"),
        }),
    );

    let refusals = [
        workspaces.resolve_workspace_cwd(&id).err(),
        workspaces.resolve_project_cwd("project-1").err(),
        workspaces
            .get_diff(GetWorkspaceDiffRequest {
                workspace_id: id.clone(),
                scope: WorkspaceDiffScope::Branch,
                selection: WorkspaceDiffSelection::Patch,
            })
            .err(),
        workspaces
            .get_status(GetWorkspaceStatusRequest {
                workspace_id: id.clone(),
            })
            .err(),
        workspaces
            .stage_changes(StageWorkspaceChangesRequest {
                workspace_id: id.clone(),
                paths: vec!["file".to_string()],
            })
            .err(),
        workspaces
            .unstage_changes(UnstageWorkspaceChangesRequest {
                workspace_id: id.clone(),
                paths: vec!["file".to_string()],
            })
            .err(),
        workspaces
            .commit_changes(CommitWorkspaceChangesRequest {
                workspace_id: id.clone(),
                message: "message".to_string(),
            })
            .err(),
        workspaces
            .push_branch(PushWorkspaceBranchRequest { workspace_id: id })
            .err(),
    ]
    .map(|error| error.map(|error| error.public_error().clone()));
    assert_eq!(
        refusals,
        std::array::from_fn(|_| Some(PublicError::WorkspaceLocationUnsupported(
            EmptyErrorParams {}
        ))),
    );
}
