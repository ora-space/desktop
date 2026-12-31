//! Projects on servers: choosing a directory, creating the project, and reading its files.
//!
//! Every operation goes over a connection that is already open. Nothing here logs in or asks for
//! input, except that opening a project may start a login that needs none.

mod executor;

use crate::remote_connection::RemoteConnections;
use crate::repository_work::spawn_repository_work;
use crate::workspace::{
    RemoteEntryKind, RemoteExecutionError, RemoteExecutor, RemoteSearchMatch, RemoteSearchQuery,
    RemoteSearchTarget, RemoteWorkspace, WorkspaceExecution, connection_deleted,
};
use crate::{BackendError, ErrorClassification, ProjectApi, WorkspaceApi};
use executor::ServerExecutor;
use ora_contracts::{
    CreateProjectResponse, CreateRemoteProjectRequest, EmptyErrorParams, FindRemoteProjectsRequest,
    FindRemoteProjectsResponse, ListRemoteDirectoriesRequest, ListRemoteDirectoriesResponse,
    ListWorkspaceDirectoryResponse, OpenRemoteWorkspaceRequest, OpenRemoteWorkspaceResponse,
    PublicError, ReadWorkspaceFileResponse, RemoteDirectoryChoice, SearchWorkspaceResponse,
    WorkspaceEntry, WorkspaceEntryKind, WorkspaceEntryProblem, WorkspaceSearchKind,
    WorkspaceSearchResult,
};
use ora_domain::RemoteConnectionId;
use std::sync::Arc;

/// Largest file the panel opens, the same as for local projects.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Most results one search returns. Fewer than for local projects, because they cross the network.
const MAX_SEARCH_RESULTS: usize = 1_000;

/// Serves projects whose files are on a server.
#[derive(Clone)]
pub struct RemoteProjects {
    projects: Arc<ProjectApi>,
    workspaces: WorkspaceApi,
    connections: RemoteConnections,
    executor: Arc<dyn RemoteExecutor>,
}

impl RemoteProjects {
    /// Works over the application's shared connections.
    pub(crate) fn new(
        projects: Arc<ProjectApi>,
        workspaces: WorkspaceApi,
        connections: RemoteConnections,
    ) -> Self {
        let executor = Arc::new(ServerExecutor(connections.clone()));
        Self {
            projects,
            workspaces,
            connections,
            executor,
        }
    }

    /// Confirms the directory on the server, then stores the project. Nothing is stored for a
    /// directory that could not be confirmed, or on a server that is only being added.
    pub async fn create(
        &self,
        request: CreateRemoteProjectRequest,
    ) -> Result<CreateProjectResponse, BackendError> {
        let connection_id = RemoteConnectionId::new(request.connection_id);
        self.connections.expect_saved(&connection_id).await?;
        let directory = self
            .executor
            .resolve_directory(&connection_id, request.path.trim())
            .await
            .map_err(execution_failed)?;
        // The file system root is not a project, and an Agent told to work there would treat the
        // whole server as its own. A link that leads there is the same directory.
        if directory.real_path.file_name().is_none() {
            return Err(directory_refused());
        }
        let projects = self.projects.clone();
        spawn_repository_work(move || {
            projects.create_confirmed_remote(request.name, connection_id, directory.path)
        })
        .await
    }

    /// Lists directories to choose a project from.
    pub async fn list_directories(
        &self,
        request: ListRemoteDirectoriesRequest,
    ) -> Result<ListRemoteDirectoriesResponse, BackendError> {
        let connection_id = RemoteConnectionId::new(request.connection_id);
        let found = self
            .executor
            .browse_directories(&connection_id, &request.path, &request.name_prefix)
            .await
            .map_err(execution_failed)?;
        Ok(ListRemoteDirectoriesResponse {
            path: found.path.to_string(),
            directories: found
                .directories
                .into_iter()
                .map(|(name, accessible)| RemoteDirectoryChoice { name, accessible })
                .collect(),
            truncated: found.omitted > 0,
        })
    }

    /// Looks for projects in the usual places of a server.
    pub async fn find_projects(
        &self,
        request: FindRemoteProjectsRequest,
    ) -> Result<FindRemoteProjectsResponse, BackendError> {
        let connection_id = RemoteConnectionId::new(request.connection_id);
        let found = self
            .executor
            .find_projects(&connection_id)
            .await
            .map_err(execution_failed)?;
        Ok(FindRemoteProjectsResponse {
            paths: found.paths.iter().map(ToString::to_string).collect(),
            incomplete: found.incomplete,
        })
    }

    /// Connects because the user opened the Workspace. Does nothing for a local one.
    pub async fn open_workspace(
        &self,
        request: OpenRemoteWorkspaceRequest,
    ) -> Result<OpenRemoteWorkspaceResponse, BackendError> {
        let workspaces = self.workspaces.clone();
        let execution =
            spawn_repository_work(move || workspaces.execution(&request.workspace_id)).await?;
        match execution {
            WorkspaceExecution::Local(_) => {}
            WorkspaceExecution::Remote(workspace) => {
                self.connections
                    .open_for_use(&workspace.connection_id)
                    .await?;
            }
        }
        Ok(OpenRemoteWorkspaceResponse {})
    }

    /// Returns the server directory of a project, or `None` when its files are on this computer.
    pub async fn project_workspace(
        &self,
        project_id: &str,
    ) -> Result<Option<RemoteWorkspace>, BackendError> {
        let (workspaces, project_id) = (self.workspaces.clone(), project_id.to_owned());
        spawn_repository_work(move || workspaces.project_execution(&project_id))
            .await
            .map(|execution| match execution {
                WorkspaceExecution::Local(_) => None,
                WorkspaceExecution::Remote(workspace) => Some(workspace),
            })
    }

    /// Tells a project whose connection was deleted from one that waits for its connection. Only
    /// a project can outlive its connection, so nothing else asks.
    async fn in_project<T>(
        &self,
        workspace: &RemoteWorkspace,
        result: Result<T, RemoteExecutionError>,
    ) -> Result<T, BackendError> {
        let error = match result {
            Ok(done) => return Ok(done),
            Err(error) => error,
        };
        if matches!(error, RemoteExecutionError::Disconnected) {
            let id = workspace.connection_id.as_ref();
            if let Err(error) = self.connections.get(id).await
                && error.classification() == ErrorClassification::NotFound
            {
                return Err(connection_deleted());
            }
        }
        Err(execution_failed(error))
    }

    /// Lists one directory of a project for the file panel.
    pub async fn list_directory(
        &self,
        workspace: &RemoteWorkspace,
        path: &str,
    ) -> Result<ListWorkspaceDirectoryResponse, BackendError> {
        let listed = self.executor.list_directory(workspace, path).await;
        let listed = self.in_project(workspace, listed).await?;
        let mut entries: Vec<WorkspaceEntry> = listed
            .entries
            .into_iter()
            .map(|entry| {
                let (kind, problem) = match entry.kind {
                    RemoteEntryKind::File => (WorkspaceEntryKind::File, None),
                    RemoteEntryKind::Directory => (WorkspaceEntryKind::Directory, None),
                    RemoteEntryKind::InaccessibleDirectory => (
                        WorkspaceEntryKind::Directory,
                        Some(WorkspaceEntryProblem::NoPermission),
                    ),
                    RemoteEntryKind::OutsideWorkspace => (
                        WorkspaceEntryKind::File,
                        Some(WorkspaceEntryProblem::OutsideProject),
                    ),
                    RemoteEntryKind::Other => (
                        WorkspaceEntryKind::File,
                        Some(WorkspaceEntryProblem::NotOpenable),
                    ),
                };
                WorkspaceEntry {
                    path: if path.is_empty() {
                        entry.name.clone()
                    } else {
                        format!("{path}/{}", entry.name)
                    },
                    name: entry.name,
                    kind,
                    is_symbolic_link: entry.is_symbolic_link,
                    problem,
                }
            })
            .collect();
        // Directories first, as the panel shows local projects.
        entries.sort_by_key(|entry| entry.kind != WorkspaceEntryKind::Directory);
        Ok(ListWorkspaceDirectoryResponse {
            path: path.to_owned(),
            entries,
            omitted: (listed.omitted > 0)
                .then(|| u32::try_from(listed.omitted).unwrap_or(u32::MAX)),
        })
    }

    /// Reads one text file of a project for the file panel.
    pub async fn read_file(
        &self,
        workspace: &RemoteWorkspace,
        path: &str,
    ) -> Result<ReadWorkspaceFileResponse, BackendError> {
        let file = self
            .executor
            .read_text_file(workspace, path, MAX_FILE_BYTES)
            .await;
        let file = self.in_project(workspace, file).await?;
        Ok(ReadWorkspaceFileResponse {
            path: path.to_owned(),
            content: file.content,
            version: file.version,
            size_bytes: u32::try_from(file.size_bytes).unwrap_or(u32::MAX),
        })
    }

    /// Searches a project by name or content.
    pub async fn search(
        &self,
        workspace: &RemoteWorkspace,
        query: &str,
        kind: WorkspaceSearchKind,
    ) -> Result<SearchWorkspaceResponse, BackendError> {
        let query = RemoteSearchQuery {
            text: query.trim().to_owned(),
            target: match kind {
                WorkspaceSearchKind::Files => RemoteSearchTarget::Files,
                WorkspaceSearchKind::Content => RemoteSearchTarget::Contents,
            },
            max_matches: MAX_SEARCH_RESULTS,
        };
        let found = self.executor.search(workspace, &query).await;
        let found = self.in_project(workspace, found).await?;
        Ok(SearchWorkspaceResponse {
            results: found
                .matches
                .into_iter()
                .map(|found| match found {
                    RemoteSearchMatch::File { path } => WorkspaceSearchResult::File { path },
                    RemoteSearchMatch::Line { path, line, text } => {
                        line_match(&query, path, line, text)
                    }
                })
                .collect(),
            truncated: found.incomplete,
        })
    }
}

/// Locates the text inside a matching line, which the server reports only as a whole.
///
/// The server cuts long lines, so the text may lie beyond the preview. The result then names only
/// the line: an empty `matched_text` highlights nothing, while a guessed one would highlight text
/// that does not match.
fn line_match(
    query: &RemoteSearchQuery,
    path: String,
    line: u32,
    preview: String,
) -> WorkspaceSearchResult {
    let text = query.text.as_str();
    // Another spelling is a match only when the server ignored case too.
    let located = preview
        .find(text)
        .or_else(|| {
            query
                .ignores_case()
                .then(|| preview.to_lowercase().find(text))
                .flatten()
        })
        .and_then(|start| Some((start, preview.get(start..start + text.len())?)))
        // Lower-casing can move byte positions, so what is found there has to be the text itself.
        .filter(|(_, found)| *found == text || found.to_lowercase() == text);
    let (start, matched_text) = located.unwrap_or_default();
    WorkspaceSearchResult::Match {
        path,
        line,
        column: u32::try_from(start + 1).unwrap_or(u32::MAX),
        matched_text: matched_text.to_owned(),
        preview,
    }
}

/// Reports a server directory that cannot become a project.
fn directory_refused() -> BackendError {
    BackendError::new(
        ErrorClassification::InvalidRequest,
        PublicError::ProjectWorkspaceNotDirectory(EmptyErrorParams {}),
        "the server path cannot be a project directory",
    )
}

/// Gives each cause its own public error, so the interface can say what is wrong instead of
/// showing an empty result.
fn execution_failed(error: RemoteExecutionError) -> BackendError {
    let empty = EmptyErrorParams {};
    let (classification, public_error) = match &error {
        RemoteExecutionError::Disconnected => (
            ErrorClassification::HostUnavailable,
            PublicError::RemoteConnectionUnavailable(empty),
        ),
        RemoteExecutionError::InvalidPath(_) | RemoteExecutionError::NotFile => (
            ErrorClassification::InvalidRequest,
            PublicError::InvalidRequest(empty),
        ),
        RemoteExecutionError::NotFound => (
            ErrorClassification::NotFound,
            PublicError::FileSystemPathNotFound(empty),
        ),
        RemoteExecutionError::NotDirectory => return directory_refused(),
        RemoteExecutionError::PermissionDenied => (
            ErrorClassification::Forbidden,
            PublicError::FileSystemPathPermissionDenied(empty),
        ),
        RemoteExecutionError::OutsideWorkspace => (
            ErrorClassification::InvalidRequest,
            PublicError::FileSystemPathOutsideWorkspace(empty),
        ),
        RemoteExecutionError::TooLarge => (
            ErrorClassification::PayloadTooLarge,
            PublicError::FileSystemFileTooLarge(empty),
        ),
        RemoteExecutionError::NotText => (
            ErrorClassification::InvalidRequest,
            PublicError::FileSystemFileNotText(empty),
        ),
        RemoteExecutionError::Failed(_) => (
            ErrorClassification::Internal,
            PublicError::InternalError(Box::default()),
        ),
    };
    BackendError::with_source(
        classification,
        public_error,
        "remote workspace request failed",
        error,
    )
}

#[cfg(test)]
#[path = "remote_project/tests.rs"]
mod tests;
