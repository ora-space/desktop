//! Covers creating and deleting server projects and what the file panel is told about them.

use super::RemoteProjects;
use crate::remote_connection::{RemoteConnectionSetup, RemoteConnections};
use crate::test_backend::backend_paths;
use crate::workspace::execution_tests::{seed_project, seeding_pool, ssh_location};
use crate::workspace::{
    BrowsedDirectory, ConfirmedDirectory, FoundProjects, RemoteDirectory, RemoteEntry,
    RemoteEntryKind, RemoteExecutionError, RemoteExecutor, RemoteFuture, RemoteSearchMatch,
    RemoteSearchQuery, RemoteSearchResults, RemoteTextFile, RemoteWorkspace,
};
use crate::{Backend, CredentialStore, CredentialStoreError};
use ora_contracts::{
    CreateRemoteProjectRequest, DeleteProjectRequest, DeleteRemoteConnectionRequest,
    DraftRemoteConnectionRequest, EmptyErrorParams, ListProjectsRequest,
    ListWorkspaceDirectoryResponse, ListWorkspacesRequest, PublicError, RemoteLoginMethod,
    SearchWorkspaceResponse, WorkspaceDirectory, WorkspaceEntry, WorkspaceEntryKind,
    WorkspaceEntryProblem, WorkspaceSearchKind, WorkspaceSearchResult,
};
use ora_domain::{RemoteConnectionId, RemotePath, WorkspaceId};
use ora_remote::{AskpassProgram, HelperPackages, Secret, SshClient, Timing};
use pretty_assertions::assert_eq;
use std::sync::Arc;
use tempfile::TempDir;

/// A server where only `/srv/app`, the root and a link to the root can be opened.
struct OneDirectory;

/// Answers without waiting.
fn ready<'a, T: Send + 'a>(result: Result<T, RemoteExecutionError>) -> RemoteFuture<'a, T> {
    Box::pin(std::future::ready(result))
}

impl RemoteExecutor for OneDirectory {
    fn resolve_directory<'a>(
        &'a self,
        _connection_id: &'a RemoteConnectionId,
        path: &'a str,
    ) -> RemoteFuture<'a, ConfirmedDirectory> {
        let confirmed = |real_path: &str| {
            Ok(ConfirmedDirectory {
                path: RemotePath::parse(path).expect("server path"),
                real_path: RemotePath::parse(real_path).expect("server path"),
            })
        };
        ready(match path {
            "/srv/app" => confirmed(path),
            "/" | "/srv/everything" => confirmed("/"),
            "/srv/secret" => Err(RemoteExecutionError::PermissionDenied),
            "/srv/file" => Err(RemoteExecutionError::NotDirectory),
            _ => Err(RemoteExecutionError::NotFound),
        })
    }

    fn browse_directories<'a>(
        &'a self,
        _connection_id: &'a RemoteConnectionId,
        _path: &'a str,
        _name_prefix: &'a str,
    ) -> RemoteFuture<'a, BrowsedDirectory> {
        ready(Err(RemoteExecutionError::Disconnected))
    }

    fn find_projects<'a>(
        &'a self,
        _connection_id: &'a RemoteConnectionId,
    ) -> RemoteFuture<'a, FoundProjects> {
        ready(Err(RemoteExecutionError::Disconnected))
    }

    fn list_directory<'a>(
        &'a self,
        _workspace: &'a RemoteWorkspace,
        _relative_path: &'a str,
    ) -> RemoteFuture<'a, RemoteDirectory> {
        let entry = |name: &str, kind| RemoteEntry {
            name: name.to_owned(),
            kind,
            is_symbolic_link: false,
        };
        ready(Ok(RemoteDirectory {
            entries: vec![
                entry("a.txt", RemoteEntryKind::File),
                entry("etc", RemoteEntryKind::OutsideWorkspace),
                entry("secret", RemoteEntryKind::InaccessibleDirectory),
            ],
            omitted: 4,
        }))
    }

    fn read_text_file<'a>(
        &'a self,
        _workspace: &'a RemoteWorkspace,
        relative_path: &'a str,
        _max_bytes: u64,
    ) -> RemoteFuture<'a, RemoteTextFile> {
        ready(Err(match relative_path {
            "large" => RemoteExecutionError::TooLarge,
            "binary" => RemoteExecutionError::NotText,
            "link" => RemoteExecutionError::OutsideWorkspace,
            _ => RemoteExecutionError::Disconnected,
        }))
    }

    fn search<'a>(
        &'a self,
        _workspace: &'a RemoteWorkspace,
        query: &'a RemoteSearchQuery,
    ) -> RemoteFuture<'a, RemoteSearchResults> {
        let line = |line, text: String| RemoteSearchMatch::Line {
            path: "a.txt".to_owned(),
            line,
            text,
        };
        ready(Ok(RemoteSearchResults {
            matches: match query.text.as_str() {
                "needle" | "Needle" => long_lines()
                    .into_iter()
                    .zip(1..)
                    .map(|(text, number)| line(number, text))
                    .collect(),
                _ => vec![line(2, "let Total = 1;".to_owned())],
            },
            incomplete: true,
        }))
    }
}

/// What arrives of lines that are longer than what the server sends of one.
fn long_lines() -> [String; 5] {
    /// What the server sends of a line at most.
    const SENT_BYTES: usize = 2_000;
    [
        // It follows only after the part that was sent.
        "x".repeat(SENT_BYTES),
        // The cut goes through it.
        format!("{}need", "x".repeat(SENT_BYTES - 4)),
        // It was sent, and only what follows is missing.
        format!("{}Needle{}", "x".repeat(100), "x".repeat(SENT_BYTES - 106)),
        // Lower-casing makes the first letter longer, so positions after it move.
        format!("\u{130}Needle{}", "x".repeat(SENT_BYTES - 8)),
        // Another spelling was sent; the one that is written like the text may follow later.
        format!("needle{}", "x".repeat(SENT_BYTES - 6)),
    ]
}

/// No login of these tests gets as far as a secret.
struct NoStore;

impl CredentialStore for NoStore {
    fn load(&self, _id: &str) -> Result<Option<Secret>, CredentialStoreError> {
        Ok(None)
    }

    fn save(&self, _id: &str, _secret: &Secret) -> Result<(), CredentialStoreError> {
        Ok(())
    }

    fn delete(&self, _id: &str) -> Result<(), CredentialStoreError> {
        Ok(())
    }
}

fn draft(host: &str) -> DraftRemoteConnectionRequest {
    DraftRemoteConnectionRequest {
        replaces: None,
        name: "Build".to_owned(),
        host: host.to_owned(),
        port: None,
        user: "alice".to_owned(),
        login: RemoteLoginMethod::Password,
        ssh_program: None,
    }
}

struct Fixture {
    backend: Backend,
    connections: RemoteConnections,
    projects: RemoteProjects,
    connection_id: String,
    directory: TempDir,
}

impl Fixture {
    /// Opens a Backend with one saved connection whose server is `OneDirectory`.
    async fn new() -> Self {
        let directory = TempDir::new().expect("create backend directory");
        let backend = Backend::open(backend_paths(directory.path(), directory.path()))
            .expect("open backend composition");
        let connections = backend.open_remote_connections(RemoteConnectionSetup {
            credential_store: Arc::new(NoStore),
            client: SshClient::new(AskpassProgram::new(b"", Vec::new())),
            packages: HelperPackages::default(),
            timing: Timing::default(),
        });
        let connection_id = connections
            .draft(draft("build.invalid"))
            .await
            .expect("draft connection")
            .id;
        connections
            .keep_draft(&connection_id)
            .await
            .expect("save connection");
        let projects = RemoteProjects {
            executor: Arc::new(OneDirectory),
            ..backend.remote_projects(connections.clone())
        };
        Self {
            backend,
            connections,
            projects,
            connection_id,
            directory,
        }
    }

    fn request(&self, path: &str) -> CreateRemoteProjectRequest {
        CreateRemoteProjectRequest {
            name: "App".to_owned(),
            connection_id: self.connection_id.clone(),
            path: path.to_owned(),
        }
    }

    /// Creates the project the server allows and returns its id and Workspace id.
    async fn create(&self) -> (String, String) {
        let project = self
            .projects
            .create(self.request("/srv/app"))
            .await
            .expect("create project")
            .project;
        let workspaces = self
            .backend
            .workspaces()
            .list(ListWorkspacesRequest {})
            .expect("list workspaces")
            .workspaces;
        assert_eq!(
            workspaces
                .iter()
                .map(|workspace| (&workspace.project_id, workspace.directory.clone()))
                .collect::<Vec<_>>(),
            vec![(
                &project.id,
                WorkspaceDirectory::Ssh {
                    connection_id: self.connection_id.clone(),
                    path: "/srv/app".to_owned(),
                }
            )],
        );
        (project.id, workspaces[0].id.clone())
    }
}

/// A directory that could not be confirmed leaves no project, and each cause has its own error.
#[tokio::test]
async fn a_project_is_stored_only_for_a_confirmed_directory() {
    let fixture = Fixture::new().await;
    let mut errors = Vec::new();
    for path in [
        "/srv/missing",
        "/srv/secret",
        "/srv/file",
        "/",
        "/srv/everything",
    ] {
        let error = fixture.projects.create(fixture.request(path)).await;
        errors.push(error.expect_err("refused").public_error().clone());
    }
    // The real connections: nobody has logged in, so nothing can be confirmed.
    let disconnected = fixture
        .backend
        .remote_projects(fixture.connections.clone())
        .create(fixture.request("/srv/app"))
        .await;
    errors.push(disconnected.expect_err("refused").public_error().clone());

    let empty = EmptyErrorParams {};
    assert_eq!(
        errors,
        vec![
            PublicError::FileSystemPathNotFound(empty),
            PublicError::FileSystemPathPermissionDenied(empty),
            PublicError::ProjectWorkspaceNotDirectory(empty),
            PublicError::ProjectWorkspaceNotDirectory(empty),
            PublicError::ProjectWorkspaceNotDirectory(empty),
            PublicError::RemoteConnectionUnavailable(empty),
        ],
    );
    let projects = fixture.backend.projects().list(ListProjectsRequest {});
    assert_eq!(projects.expect("list projects").projects, Vec::new());

    fixture.create().await;
}

/// A server that is only being added may be gone the next moment, together with what the login left
/// there.
#[tokio::test]
async fn a_server_that_is_not_added_yet_gets_no_project() {
    let mut fixture = Fixture::new().await;
    fixture.connection_id = fixture
        .connections
        .draft(draft("new.invalid"))
        .await
        .expect("draft connection")
        .id;
    let refused = fixture.projects.create(fixture.request("/srv/app")).await;
    assert_eq!(
        refused.expect_err("refused").public_error(),
        &PublicError::InvalidRequest(EmptyErrorParams {})
    );
    let projects = fixture.backend.projects().list(ListProjectsRequest {});
    assert_eq!(projects.expect("list projects").projects, Vec::new());
}

/// Deleting a server project tells where files of its Agent remain, and takes an empty directory
/// along.
#[tokio::test]
async fn deleting_a_project_reports_files_its_agent_left() {
    let fixture = Fixture::new().await;
    let agents = fixture.directory.path().join("remote-agent-directories");
    let mut kept = Vec::new();
    for leaves_files in [false, true] {
        let (project_id, workspace_id) = fixture.create().await;
        let directory = agents.join(WorkspaceId::new(workspace_id).as_ref());
        std::fs::create_dir_all(&directory).expect("start agent directory");
        if leaves_files {
            std::fs::write(directory.join("note"), "kept").expect("write note");
        }
        let response = fixture
            .backend
            .projects()
            .delete(DeleteProjectRequest { project_id })
            .await
            .expect("delete project");
        kept.push((
            response.kept_agent_directory
                == leaves_files.then(|| directory.to_string_lossy().into_owned()),
            directory.exists(),
        ));
    }
    assert_eq!(kept, vec![(true, false), (true, true)]);
}

/// The panel learns why an entry cannot be opened and that a listing is not complete.
#[tokio::test]
async fn the_panel_is_told_what_it_does_not_show() {
    let fixture = Fixture::new().await;
    let (project_id, _) = fixture.create().await;
    let workspace = fixture
        .projects
        .project_workspace(&project_id)
        .await
        .expect("project location")
        .expect("server project");

    let entry = |name: &str, kind, problem| WorkspaceEntry {
        name: name.to_owned(),
        path: format!("src/{name}"),
        kind,
        is_symbolic_link: false,
        problem,
    };
    assert_eq!(
        fixture
            .projects
            .list_directory(&workspace, "src")
            .await
            .expect("list directory"),
        ListWorkspaceDirectoryResponse {
            path: "src".to_owned(),
            entries: vec![
                entry(
                    "secret",
                    WorkspaceEntryKind::Directory,
                    Some(WorkspaceEntryProblem::NoPermission),
                ),
                entry("a.txt", WorkspaceEntryKind::File, None),
                entry(
                    "etc",
                    WorkspaceEntryKind::File,
                    Some(WorkspaceEntryProblem::OutsideProject),
                ),
            ],
            omitted: Some(4),
        },
    );
    assert_eq!(
        fixture
            .projects
            .search(&workspace, "total", WorkspaceSearchKind::Content)
            .await
            .expect("search"),
        SearchWorkspaceResponse {
            results: vec![WorkspaceSearchResult::Match {
                path: "a.txt".to_owned(),
                line: 2,
                column: 5,
                matched_text: "Total".to_owned(),
                preview: "let Total = 1;".to_owned(),
            }],
            truncated: true,
        },
    );

    let mut errors = Vec::new();
    for path in ["large", "binary", "link", "other"] {
        let error = fixture.projects.read_file(&workspace, path).await;
        errors.push(error.expect_err("refused").public_error().clone());
    }
    let empty = EmptyErrorParams {};
    assert_eq!(
        errors,
        vec![
            PublicError::FileSystemFileTooLarge(empty),
            PublicError::FileSystemFileNotText(empty),
            PublicError::FileSystemPathOutsideWorkspace(empty),
            PublicError::RemoteConnectionUnavailable(empty),
        ],
    );

    // The project stays when its connection is deleted, and then there is nothing to connect.
    let deletion = DeleteRemoteConnectionRequest {
        id: fixture.connection_id.clone(),
        clean_server: false,
        even_if_in_use: true,
    };
    fixture
        .connections
        .delete(deletion)
        .await
        .expect("delete the connection");
    let error = fixture.projects.read_file(&workspace, "other").await;
    assert_eq!(
        error.expect_err("refused").public_error(),
        &PublicError::RemoteConnectionDeleted(empty)
    );
}

/// A long line arrives cut. Its match is highlighted only when it can be located in what arrived;
/// otherwise the result leads to the line without claiming that other text matched.
#[tokio::test]
async fn a_match_that_cannot_be_located_names_only_its_line() {
    let fixture = Fixture::new().await;
    let (project_id, _) = fixture.create().await;
    let workspace = fixture
        .projects
        .project_workspace(&project_id)
        .await
        .expect("project location")
        .expect("server project");

    let [beyond, divided, sent, shifted, other] = long_lines();
    let result = |line, column, matched_text: &str, preview| WorkspaceSearchResult::Match {
        path: "a.txt".to_owned(),
        line,
        column,
        matched_text: matched_text.to_owned(),
        preview,
    };
    // Upper case in the text asks for exactly that, so another spelling is not the match.
    for (text, shifted_match, other_match) in [
        ("needle", (1, ""), (1, "needle")),
        ("Needle", (3, "Needle"), (1, "")),
    ] {
        assert_eq!(
            fixture
                .projects
                .search(&workspace, text, WorkspaceSearchKind::Content)
                .await
                .expect("search"),
            SearchWorkspaceResponse {
                results: vec![
                    result(1, 1, "", beyond.clone()),
                    result(2, 1, "", divided.clone()),
                    result(3, 101, "Needle", sent.clone()),
                    result(4, shifted_match.0, shifted_match.1, shifted.clone()),
                    result(5, other_match.0, other_match.1, other.clone()),
                ],
                truncated: true,
            },
        );
    }
}

/// A local project is not handed to a server, whatever its path looks like.
#[tokio::test]
async fn a_local_project_has_no_server_workspace() {
    let fixture = Fixture::new().await;
    let pool = seeding_pool(fixture.directory.path());
    seed_project(
        &pool,
        "local",
        ora_domain::WorkspaceLocation::local_filesystem("/srv/app"),
    );
    seed_project(&pool, "server", ssh_location("/srv/app"));
    let mut remote = Vec::new();
    for project_id in ["local", "server"] {
        let workspace = fixture.projects.project_workspace(project_id).await;
        remote.push(workspace.expect("project location").is_some());
    }
    assert_eq!(remote, vec![false, true]);
}
