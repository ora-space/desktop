//! Performs Workspace file requests on a server through the connection that is already open.

use crate::remote_connection::RemoteConnections;
use crate::workspace::{
    BrowsedDirectory, ConfirmedDirectory, FoundProjects, RemoteDirectory, RemoteEntry,
    RemoteEntryKind, RemoteExecutionError, RemoteExecutor, RemoteFuture, RemoteSearchMatch,
    RemoteSearchQuery, RemoteSearchResults, RemoteSearchTarget, RemoteTextFile, RemoteWorkspace,
};
use ora_domain::{RemoteConnectionId, RemotePath};
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    EntryFilter, EntryKind, ErrorCode, FileStatus, FindProjects, LinkTarget, ListDirectory, Method,
    NameQuery, NameTarget, ReadFile, ReadFrom, RemotePath as WirePath, SearchContents, SearchNames,
    SearchPattern, SearchScope, StatPaths, limits,
};
use std::future::Future;

/// Directories offered per level while choosing one; more means typing further.
const BROWSE_LIMIT: u32 = 200;
/// Entries shown per directory of a project. Far more than a person reads, and small enough for a
/// slow line.
const LIST_LIMIT: u32 = 5_000;
/// Longest a search holds up the person who started it.
const SEARCH_TIME_LIMIT_MS: u64 = 10_000;

/// Where projects usually are, besides the home directory.
const PROJECT_ROOTS: [&str; 4] = ["/data", "/srv", "/opt", "/workspace"];
/// What makes a directory look like a project.
const PROJECT_MARKERS: [&str; 3] = [".git", "AGENTS.md", "CLAUDE.md"];
const PROJECT_DEPTH: u32 = 3;
const PROJECT_LIMIT: u32 = 50;
const PROJECT_TIME_LIMIT_MS: u64 = 3_000;

/// Sends typed requests to one server. Separated from [`HelperLink`] so that tests answer them
/// without a server.
pub(super) trait ServerCalls: Send + Sync {
    /// Sends one request and waits for its reply.
    fn call<M: Method + Sync>(
        &self,
        request: &M,
    ) -> impl Future<Output = Result<M::Reply, CallError>> + Send;

    /// Returns the login user's home directory.
    fn home(&self) -> &WirePath;
}

impl ServerCalls for HelperLink {
    async fn call<M: Method + Sync>(&self, request: &M) -> Result<M::Reply, CallError> {
        HelperLink::call(self, request).await
    }

    fn home(&self) -> &WirePath {
        &self.ready().server.home
    }
}

/// Finds the open stream of a connection, if it has one. Never logs in.
pub(super) trait ServerLinks: Send + Sync + 'static {
    type Calls: ServerCalls;

    /// Returns the open stream, or `None` while the server cannot be reached.
    fn link(&self, connection_id: &RemoteConnectionId) -> Option<Self::Calls>;
}

impl ServerLinks for RemoteConnections {
    type Calls = HelperLink;

    fn link(&self, connection_id: &RemoteConnectionId) -> Option<HelperLink> {
        RemoteConnections::link(self, connection_id)
    }
}

/// Runs Workspace requests over open connections.
pub(super) struct ServerExecutor<Links>(pub(super) Links);

impl<Links: ServerLinks> ServerExecutor<Links> {
    /// Returns the open stream or the one error that means "not connected".
    fn link(&self, id: &RemoteConnectionId) -> Result<Links::Calls, RemoteExecutionError> {
        self.0.link(id).ok_or(RemoteExecutionError::Disconnected)
    }
}

/// Tells the causes a person can act on apart from everything else.
fn failure(error: CallError) -> RemoteExecutionError {
    let CallError::Remote(remote) = &error else {
        return match error {
            CallError::NotSent(_) | CallError::Lost => RemoteExecutionError::Disconnected,
            CallError::Remote(_) | CallError::UnreadableReply(_) => {
                RemoteExecutionError::Failed(Box::new(error))
            }
        };
    };
    match remote.code {
        ErrorCode::NotFound => RemoteExecutionError::NotFound,
        ErrorCode::PermissionDenied => RemoteExecutionError::PermissionDenied,
        ErrorCode::NotAFile => RemoteExecutionError::NotFile,
        ErrorCode::NotADirectory => RemoteExecutionError::NotDirectory,
        ErrorCode::OutsideDirectory => RemoteExecutionError::OutsideWorkspace,
        ErrorCode::NotText => RemoteExecutionError::NotText,
        ErrorCode::TooLarge => RemoteExecutionError::TooLarge,
        // The helper was replaced; the connection comes back with the new one.
        ErrorCode::Superseded => RemoteExecutionError::Disconnected,
        // The remaining codes belong to writes, commands and the handshake, or mean a mistake here.
        _ => RemoteExecutionError::Failed(Box::new(error)),
    }
}

/// Reports a path that cannot be sent or stored.
fn invalid(error: impl std::fmt::Display) -> RemoteExecutionError {
    RemoteExecutionError::InvalidPath(error.to_string())
}

/// Turns a path of this application into one for the wire.
fn wire(path: &RemotePath) -> Result<WirePath, RemoteExecutionError> {
    WirePath::new(path.as_str()).map_err(invalid)
}

/// Turns a path the server reported into one of this application.
fn reported(path: &WirePath) -> Result<RemotePath, RemoteExecutionError> {
    RemotePath::parse(path.as_str()).map_err(invalid)
}

/// Reads what a person entered. Only a leading `~` stands for something else.
fn entered(home: &WirePath, path: &str) -> Result<WirePath, RemoteExecutionError> {
    let below_home = match path.strip_prefix('~') {
        Some("") => Some(""),
        Some(rest) => rest.strip_prefix('/'),
        None => None,
    };
    match below_home {
        Some(rest) => WirePath::new(format!("{}/{rest}", home.as_str().trim_end_matches('/'))),
        None => WirePath::new(path),
    }
    .map_err(invalid)
}

/// Locates an entry of a project on the server.
fn below(
    workspace: &RemoteWorkspace,
    relative_path: &str,
) -> Result<WirePath, RemoteExecutionError> {
    wire(&workspace.root.join(relative_path).map_err(invalid)?)
}

/// Describes a listed entry the way the file panel distinguishes them.
fn entry(name: String, kind: &EntryKind) -> RemoteEntry {
    let (kind, is_symbolic_link) = match kind {
        EntryKind::File { .. } => (RemoteEntryKind::File, false),
        EntryKind::Directory { accessible: true } => (RemoteEntryKind::Directory, false),
        EntryKind::Directory { accessible: false } => {
            (RemoteEntryKind::InaccessibleDirectory, false)
        }
        EntryKind::Link(LinkTarget::File) => (RemoteEntryKind::File, true),
        EntryKind::Link(LinkTarget::Directory) => (RemoteEntryKind::Directory, true),
        EntryKind::Link(LinkTarget::Outside) => (RemoteEntryKind::OutsideWorkspace, true),
        EntryKind::Link(LinkTarget::Other | LinkTarget::Broken) => (RemoteEntryKind::Other, true),
        EntryKind::Other => (RemoteEntryKind::Other, false),
    };
    RemoteEntry {
        name,
        kind,
        is_symbolic_link,
    }
}

/// Reads a file slice by slice, starting over when it changes in between.
async fn read_text(
    link: &impl ServerCalls,
    path: WirePath,
    within: WirePath,
    max_bytes: u64,
) -> Result<RemoteTextFile, RemoteExecutionError> {
    /// A file rewritten this often while it is read is not worth showing.
    const ATTEMPTS: usize = 3;

    'attempt: for _ in 0..ATTEMPTS {
        let mut request = ReadFile {
            path: path.clone(),
            within: Some(within.clone()),
            from: ReadFrom::Line(1),
            max_lines: limits::READ_MAX_LINES,
            max_bytes: limits::READ_MAX_BYTES,
        };
        let first = link.call(&request).await.map_err(failure)?;
        if first.size > max_bytes {
            return Err(RemoteExecutionError::TooLarge);
        }
        let state = (first.size, first.modified_at_ms, first.sha256.clone());
        let mut content = first.text;
        let mut next = first.next;
        while let Some(position) = next {
            request.from = ReadFrom::Position(position);
            let slice = link.call(&request).await.map_err(failure)?;
            if (slice.size, slice.modified_at_ms, slice.sha256) != state {
                continue 'attempt;
            }
            content.push_str(&slice.text);
            next = slice.next;
        }
        let (size_bytes, modified_at_ms, digest) = state;
        return Ok(RemoteTextFile {
            content,
            version: digest.map_or_else(
                || modified_at_ms.to_string(),
                |digest| digest.as_str().to_owned(),
            ),
            size_bytes,
        });
    }
    Err(RemoteExecutionError::Failed(
        "the file kept changing while it was read".into(),
    ))
}

/// Turns server paths into paths below the project. The server reports real paths, which differ
/// from the project's own when a link leads to it.
struct Relative {
    root: RemotePath,
    real_root: WirePath,
}

impl Relative {
    /// Asks the server where the project really is.
    async fn resolve(
        link: &impl ServerCalls,
        workspace: &RemoteWorkspace,
    ) -> Result<Self, RemoteExecutionError> {
        let request = StatPaths {
            paths: vec![wire(&workspace.root)?],
            within: None,
        };
        let reply = link.call(&request).await.map_err(failure)?;
        match reply.statuses.into_iter().next() {
            Some(FileStatus::Found(found)) => Ok(Self {
                root: workspace.root.clone(),
                real_root: found.real_path,
            }),
            Some(FileStatus::Failed(error)) => Err(failure(CallError::Remote(error))),
            None => Err(RemoteExecutionError::Failed(
                "the server did not report the project directory".into(),
            )),
        }
    }

    /// Returns the part below the project, or `None` for anything else.
    fn path(&self, path: &WirePath) -> Option<String> {
        [self.real_root.as_str(), self.root.as_str()]
            .into_iter()
            .find_map(|root| {
                path.as_str()
                    .strip_prefix(root.trim_end_matches('/'))?
                    .strip_prefix('/')
                    .map(str::to_owned)
            })
    }
}

/// Finds files whose path below the project contains the text, ignoring case.
async fn search_files(
    link: &impl ServerCalls,
    scope: SearchScope,
    relative: &Relative,
    text: &str,
    limit: u32,
) -> Result<RemoteSearchResults, RemoteExecutionError> {
    let request = SearchNames {
        scope,
        query: NameQuery::Contains(text.to_owned()),
        target: NameTarget::Files,
        skip: 0,
        limit,
        time_limit_ms: SEARCH_TIME_LIMIT_MS,
    };
    let reply = link.call(&request).await.map_err(failure)?;
    Ok(RemoteSearchResults {
        incomplete: !reply.coverage.is_complete(),
        matches: reply
            .paths
            .iter()
            .filter_map(|path| {
                let path = relative.path(path)?;
                Some(RemoteSearchMatch::File { path })
            })
            .collect(),
    })
}

/// Finds lines containing the text. Upper case in it asks for an exact match, as in local projects.
async fn search_contents(
    link: &impl ServerCalls,
    scope: SearchScope,
    relative: &Relative,
    text: &str,
    limit: u32,
) -> Result<RemoteSearchResults, RemoteExecutionError> {
    let request = SearchContents {
        scope,
        pattern: SearchPattern::Literal(text.to_owned()),
        ignore_case: !text.chars().any(char::is_uppercase),
        skip: 0,
        limit,
        time_limit_ms: SEARCH_TIME_LIMIT_MS,
    };
    let reply = link.call(&request).await.map_err(failure)?;
    Ok(RemoteSearchResults {
        incomplete: reply.coverage.stopped.is_some() || reply.coverage.unreadable.count > 0,
        matches: reply
            .matches
            .into_iter()
            .filter_map(|found| {
                Some(RemoteSearchMatch::Line {
                    path: relative.path(&found.path)?,
                    line: u32::try_from(found.line).unwrap_or(u32::MAX),
                    text: found.text,
                })
            })
            .collect(),
    })
}

impl<Links: ServerLinks> RemoteExecutor for ServerExecutor<Links> {
    fn resolve_directory<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
        path: &'a str,
    ) -> RemoteFuture<'a, ConfirmedDirectory> {
        Box::pin(async move {
            let link = self.link(connection_id)?;
            let path = entered(link.home(), path)?;
            // Listing proves what a status alone does not: that the account may look inside.
            let request = ListDirectory {
                path: path.clone(),
                within: None,
                name_prefix: String::new(),
                filter: EntryFilter::Directories,
                limit: 1,
            };
            let listing = link.call(&request).await.map_err(failure)?;
            // Only the server can say where `..` leads, so such a path is replaced by its answer.
            let real_path = reported(&listing.real_path)?;
            Ok(ConfirmedDirectory {
                path: RemotePath::parse(path.as_str()).unwrap_or_else(|_| real_path.clone()),
                real_path,
            })
        })
    }

    fn browse_directories<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
        path: &'a str,
        name_prefix: &'a str,
    ) -> RemoteFuture<'a, BrowsedDirectory> {
        Box::pin(async move {
            let link = self.link(connection_id)?;
            let path = entered(link.home(), path)?;
            let request = ListDirectory {
                path: path.clone(),
                within: None,
                name_prefix: name_prefix.to_owned(),
                filter: EntryFilter::Directories,
                limit: BROWSE_LIMIT,
            };
            let listing = link.call(&request).await.map_err(failure)?;
            Ok(BrowsedDirectory {
                path: RemotePath::parse(path.as_str()).or_else(|_| reported(&listing.real_path))?,
                directories: listing
                    .entries
                    .into_iter()
                    .map(|entry| {
                        let accessible =
                            !matches!(entry.kind, EntryKind::Directory { accessible: false });
                        (entry.name, accessible)
                    })
                    .collect(),
                omitted: listing.beyond_limit,
            })
        })
    }

    fn find_projects<'a>(
        &'a self,
        connection_id: &'a RemoteConnectionId,
    ) -> RemoteFuture<'a, FoundProjects> {
        Box::pin(async move {
            let link = self.link(connection_id)?;
            let mut roots = vec![link.home().clone()];
            for root in PROJECT_ROOTS {
                roots.push(WirePath::new(root).map_err(invalid)?);
            }
            let request = FindProjects {
                roots,
                markers: PROJECT_MARKERS.map(str::to_owned).to_vec(),
                max_depth: PROJECT_DEPTH,
                limit: PROJECT_LIMIT,
                time_limit_ms: PROJECT_TIME_LIMIT_MS,
            };
            let found = link.call(&request).await.map_err(failure)?;
            Ok(FoundProjects {
                paths: found
                    .projects
                    .iter()
                    .map(reported)
                    .collect::<Result<_, _>>()?,
                incomplete: found.stopped.is_some(),
            })
        })
    }

    fn list_directory<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        relative_path: &'a str,
    ) -> RemoteFuture<'a, RemoteDirectory> {
        Box::pin(async move {
            let link = self.link(&workspace.connection_id)?;
            let request = ListDirectory {
                path: below(workspace, relative_path)?,
                within: Some(wire(&workspace.root)?),
                name_prefix: String::new(),
                filter: EntryFilter::All,
                limit: LIST_LIMIT,
            };
            let listing = link.call(&request).await.map_err(failure)?;
            Ok(RemoteDirectory {
                entries: listing
                    .entries
                    .into_iter()
                    .map(|listed| entry(listed.name, &listed.kind))
                    .collect(),
                omitted: listing.beyond_limit + listing.unreadable_names,
            })
        })
    }

    fn read_text_file<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        relative_path: &'a str,
        max_bytes: u64,
    ) -> RemoteFuture<'a, RemoteTextFile> {
        Box::pin(async move {
            let link = self.link(&workspace.connection_id)?;
            let path = below(workspace, relative_path)?;
            read_text(&link, path, wire(&workspace.root)?, max_bytes).await
        })
    }

    fn search<'a>(
        &'a self,
        workspace: &'a RemoteWorkspace,
        query: &'a RemoteSearchQuery,
    ) -> RemoteFuture<'a, RemoteSearchResults> {
        Box::pin(async move {
            let link = self.link(&workspace.connection_id)?;
            let root = wire(&workspace.root)?;
            let scope = SearchScope {
                path: root.clone(),
                within: Some(root),
                globs: Vec::new(),
                include_ignored: false,
            };
            let relative = Relative::resolve(&link, workspace).await?;
            let limit = u32::try_from(query.max_matches).unwrap_or(u32::MAX);
            match query.target {
                RemoteSearchTarget::Files => {
                    search_files(&link, scope, &relative, &query.text, limit).await
                }
                RemoteSearchTarget::Contents => {
                    search_contents(&link, scope, &relative, &query.text, limit).await
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "executor_tests.rs"]
mod tests;
