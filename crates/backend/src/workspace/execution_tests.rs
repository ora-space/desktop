//! Covers where a Workspace on a server is allowed to resolve to.
//!
//! The project path used here also exists on this computer, so a resolution that ignored the
//! server and used the path locally would succeed instead of being refused.

use super::{RemoteWorkspace, WorkspaceExecution};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::ProjectRepository;
use ora_contracts::{
    CommitWorkspaceChangesRequest, CreateScheduledTaskRequest, CreateTaskRequest,
    CreateWorkflowRunRequest, DryRunWorkflowScriptRequest, EmptyErrorParams,
    GetWorkspaceDiffRequest, GetWorkspaceStatusRequest, ListProjectBranchesRequest,
    ListTasksRequest, PublicError, PushWorkspaceBranchRequest, ScheduledTaskExecutionLocation,
    ScheduledTaskSchedule, StageWorkspaceChangesRequest, UnstageWorkspaceChangesRequest,
    WorkflowRunLocale, WorkspaceDiffScope, WorkspaceDiffSelection,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, RepositoryPool, SqliteProjectRepository,
    SqliteRemoteConnectionRepository, SqliteWorkspaceRepository, default_migration_catalog,
};
use ora_domain::{
    AuditFields, Project, ProjectId, RemoteAddress, RemoteConnection, RemoteConnectionId,
    RemoteCredential, RemoteHostKey, RemoteLogin, RemotePath, WorkspaceId, WorkspaceLocation,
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
    if let WorkspaceLocation::Ssh { connection_id, .. } = &location {
        seed_connection(pool, connection_id);
    }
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

/// Stores the saved connection a server project refers to, unless it is there already.
pub(crate) fn seed_connection(pool: &RepositoryPool, id: &RemoteConnectionId) {
    let connections = SqliteRemoteConnectionRepository::new(pool.clone());
    if connections.find(id).expect("query connection").is_some() {
        return;
    }
    connections
        .insert(&RemoteConnection {
            id: id.clone(),
            name: "Build server".to_string(),
            address: RemoteAddress {
                host: "build.invalid".to_string(),
                port: None,
            },
            user: "alice".to_string(),
            login: RemoteLogin::Password,
            ssh_program: None,
            host_key: RemoteHostKey::Unconfirmed,
            credential: RemoteCredential::None,
            known_epoch: 0,
            is_draft: false,
            audit_fields: AuditFields::new(1, 1, false),
        })
        .expect("store connection");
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

/// Everything that needs a local project is refused as unsupported, without leaving a trace.
#[tokio::test]
async fn a_server_project_refuses_worktrees_workflows_and_scheduled_tasks() {
    let temporary = TempDir::new().expect("create backend directory");
    let pool = seeding_pool(temporary.path());
    let workspace_id = seed_project(&pool, "server", ssh_location("/")).to_string();
    let workflow_id = crate::workflow::run::test_fixture::seeded_workflow(
        &temporary,
        &pool,
        r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#,
    )
    .workflow_id;
    let backend = Backend::open(backend_paths(temporary.path(), temporary.path()))
        .expect("open backend composition");

    let refusals = [
        backend
            .projects()
            .list_branches(ListProjectBranchesRequest {
                project_id: "server".to_string(),
            })
            .err(),
        backend
            .tasks()
            .create(CreateTaskRequest {
                project_id: "server".to_string(),
                title: "Task".to_string(),
                base_branch: Some("main".to_string()),
            })
            .err(),
        backend
            .workflow_runs()
            .create(CreateWorkflowRunRequest {
                workspace_id: workspace_id.clone(),
                workflow_id,
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                inject_last_failure: None,
                allow_agent_switch: None,
                preferred_agent: None,
            })
            .err(),
        backend
            .workflow_runs()
            .dry_run_script(DryRunWorkflowScriptRequest {
                dry_run_id: "dry-run".to_string(),
                workflow_id: None,
                workspace_id: Some(workspace_id),
                script_config: "{}".to_string(),
                mock_inputs: "{}".to_string(),
            })
            .await
            .err(),
        backend
            .scheduled_tasks()
            .create(CreateScheduledTaskRequest {
                name: "Nightly".to_string(),
                enabled: false,
                schedule: ScheduledTaskSchedule::EveryHours { interval: 1 },
                execution_location: ScheduledTaskExecutionLocation::Local,
                project_id: "server".to_string(),
                agent_ref: "official/claude".to_string(),
                model: None,
                prompt: "Check".to_string(),
                approval_policy: None,
            })
            .await
            .err(),
    ]
    .map(|error| error.map(|error| error.public_error().clone()));
    assert_eq!(
        refusals,
        std::array::from_fn(|_| Some(PublicError::WorkspaceLocationUnsupported(
            EmptyErrorParams {}
        ))),
    );
    assert_eq!(
        backend
            .tasks()
            .list(ListTasksRequest {})
            .expect("list tasks")
            .tasks,
        Vec::new(),
    );
}
