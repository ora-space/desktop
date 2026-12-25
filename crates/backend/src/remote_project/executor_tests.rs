//! Covers what the server's replies mean for the interface, with a server that answers from a list.

use super::{ServerCalls, ServerExecutor, ServerLinks};
use crate::workspace::{
    BrowsedDirectory, ConfirmedDirectory, FoundProjects, RemoteDirectory, RemoteEntry,
    RemoteEntryKind, RemoteExecutionError, RemoteExecutor, RemoteSearchMatch, RemoteSearchQuery,
    RemoteSearchResults, RemoteSearchTarget, RemoteTextFile, RemoteWorkspace,
};
use ora_domain::{RemoteConnectionId, RemotePath};
use ora_remote::CallError;
use ora_remote_protocol::{ErrorCode, Method, RemoteError, RemotePath as WirePath};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Answers requests in order and remembers them. Without replies it stands for a broken line.
#[derive(Clone)]
struct Server {
    home: WirePath,
    replies: Arc<Mutex<VecDeque<Result<Value, CallError>>>>,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Server {
    fn new(replies: impl IntoIterator<Item = Result<Value, CallError>>) -> Self {
        Self {
            home: WirePath::new("/home/alice").expect("home"),
            replies: Arc::new(Mutex::new(replies.into_iter().collect())),
            requests: Arc::default(),
        }
    }

    fn requests(&self) -> Vec<(String, Value)> {
        self.requests.lock().expect("requests").clone()
    }
}

impl ServerCalls for Server {
    async fn call<M: Method + Sync>(&self, request: &M) -> Result<M::Reply, CallError> {
        self.requests.lock().expect("requests").push((
            M::NAME.to_owned(),
            serde_json::to_value(request).expect("request"),
        ));
        let reply = self.replies.lock().expect("replies").pop_front();
        let reply = reply.unwrap_or(Err(CallError::Lost))?;
        Ok(serde_json::from_value(reply).expect("reply of the requested kind"))
    }

    fn home(&self) -> &WirePath {
        &self.home
    }
}

/// One connection that is up, or none.
struct Links(Option<Server>);

impl ServerLinks for Links {
    type Calls = Server;

    fn link(&self, _connection_id: &RemoteConnectionId) -> Option<Server> {
        self.0.clone()
    }
}

fn executor(server: &Server) -> ServerExecutor<Links> {
    ServerExecutor(Links(Some(server.clone())))
}

fn connection() -> RemoteConnectionId {
    RemoteConnectionId::new("connection-1")
}

fn path(value: &str) -> RemotePath {
    RemotePath::parse(value).expect("server path")
}

fn workspace(root: &str) -> RemoteWorkspace {
    RemoteWorkspace {
        connection_id: connection(),
        root: path(root),
    }
}

fn refused(code: ErrorCode) -> Result<Value, CallError> {
    Err(CallError::Remote(RemoteError {
        code,
        message: "refused".to_owned(),
    }))
}

fn listing(real_path: &str, entries: Value) -> Result<Value, CallError> {
    Ok(json!({
        "real_path": real_path,
        "entries": entries,
        "beyond_limit": 0,
        "unreadable_names": 0,
    }))
}

/// Without a connection nothing is asked and nothing is made up.
#[tokio::test]
async fn every_request_fails_clearly_without_a_connection() {
    let executor = ServerExecutor(Links(None));
    let project = workspace("/srv/app");
    let query = RemoteSearchQuery {
        text: "main".to_owned(),
        target: RemoteSearchTarget::Files,
        max_matches: 10,
    };
    let errors = [
        executor
            .resolve_directory(&connection(), "/srv")
            .await
            .err(),
        executor
            .browse_directories(&connection(), "/", "")
            .await
            .err(),
        executor.find_projects(&connection()).await.err(),
        executor.list_directory(&project, "").await.err(),
        executor.read_text_file(&project, "a", 10).await.err(),
        executor.search(&project, &query).await.err(),
    ];
    assert!(
        errors
            .iter()
            .all(|error| matches!(error, Some(RemoteExecutionError::Disconnected))),
        "{errors:?}",
    );
}

/// `~` is the login user's home, links stay as entered, and only `..` is replaced by the server's
/// answer.
#[tokio::test]
async fn a_project_keeps_the_path_the_person_entered() {
    let server = Server::new([
        listing("/home/alice/app", json!([])),
        listing("/data/releases/12", json!([])),
        listing("/data/app", json!([])),
        listing("/", json!([])),
    ]);
    let executor = executor(&server);
    let mut resolved = Vec::new();
    for entered in ["~/app/", "/data/current", "/data/old/../app", "/data/all"] {
        resolved.push(
            executor
                .resolve_directory(&connection(), entered)
                .await
                .expect("directory"),
        );
    }
    assert_eq!(
        resolved,
        [
            ("/home/alice/app", "/home/alice/app"),
            ("/data/current", "/data/releases/12"),
            ("/data/app", "/data/app"),
            ("/data/all", "/"),
        ]
        .map(|(entered, real)| ConfirmedDirectory {
            path: path(entered),
            real_path: path(real),
        })
    );
    assert!(matches!(
        executor.resolve_directory(&connection(), "app").await,
        Err(RemoteExecutionError::InvalidPath(_))
    ));
}

/// A directory the account may not read is offered as such instead of being left out.
#[tokio::test]
async fn browsing_marks_directories_without_permission() {
    let server = Server::new([Ok(json!({
        "real_path": "/data",
        "entries": [
            { "name": "app", "kind": { "directory": { "accessible": true } } },
            { "name": "archive", "kind": { "directory": { "accessible": false } } },
            { "name": "alias", "kind": { "link": "directory" } },
        ],
        "beyond_limit": 7,
        "unreadable_names": 0,
    }))]);
    assert_eq!(
        executor(&server)
            .browse_directories(&connection(), "/data", "a")
            .await
            .expect("directories"),
        BrowsedDirectory {
            path: path("/data"),
            directories: vec![
                ("app".to_owned(), true),
                ("archive".to_owned(), false),
                ("alias".to_owned(), true),
            ],
            omitted: 7,
        },
    );
    assert_eq!(server.requests()[0].1["name_prefix"], json!("a"));
}

/// The search covers the home directory and the usual places, and says when it was cut short.
#[tokio::test]
async fn finding_projects_reports_an_early_end() {
    let server = Server::new([Ok(json!({
        "projects": ["/home/alice/app", "/srv/shop"],
        "stopped": "time_limit",
    }))]);
    assert_eq!(
        executor(&server)
            .find_projects(&connection())
            .await
            .expect("projects"),
        FoundProjects {
            paths: vec![path("/home/alice/app"), path("/srv/shop")],
            incomplete: true,
        },
    );
    assert_eq!(
        server.requests()[0].1["roots"],
        json!(["/home/alice", "/data", "/srv", "/opt", "/workspace"]),
    );
}

/// Each kind of entry stays recognizable, and the server is told to stay inside the project.
#[tokio::test]
async fn listing_keeps_the_reason_an_entry_cannot_be_opened() {
    let server = Server::new([listing(
        "/srv/app/src",
        json!([
            { "name": "main.rs", "kind": { "file": { "size": 3 } } },
            { "name": "secret", "kind": { "directory": { "accessible": false } } },
            { "name": "etc", "kind": { "link": "outside" } },
            { "name": "gone", "kind": { "link": "broken" } },
            { "name": "lib", "kind": { "link": "directory" } },
            { "name": "socket", "kind": "other" },
        ]),
    )]);
    let entry = |name: &str, kind, is_symbolic_link| RemoteEntry {
        name: name.to_owned(),
        kind,
        is_symbolic_link,
    };
    assert_eq!(
        executor(&server)
            .list_directory(&workspace("/srv/app"), "src")
            .await
            .expect("entries"),
        RemoteDirectory {
            entries: vec![
                entry("main.rs", RemoteEntryKind::File, false),
                entry("secret", RemoteEntryKind::InaccessibleDirectory, false),
                entry("etc", RemoteEntryKind::OutsideWorkspace, true),
                entry("gone", RemoteEntryKind::Other, true),
                entry("lib", RemoteEntryKind::Directory, true),
                entry("socket", RemoteEntryKind::Other, false),
            ],
            omitted: 0,
        },
    );
    let request = &server.requests()[0].1;
    assert_eq!(
        (&request["path"], &request["within"]),
        (&json!("/srv/app/src"), &json!("/srv/app")),
    );
}

/// `..` is refused here already; a link that leads outside is refused by the server.
#[tokio::test]
async fn reading_stays_inside_the_project() {
    let server = Server::new([refused(ErrorCode::OutsideDirectory)]);
    let executor = executor(&server);
    let project = workspace("/srv/app");
    assert!(matches!(
        executor.read_text_file(&project, "../other/key", 10).await,
        Err(RemoteExecutionError::InvalidPath(_))
    ));
    assert_eq!(server.requests(), Vec::new());
    assert!(matches!(
        executor.read_text_file(&project, "link", 10).await,
        Err(RemoteExecutionError::OutsideWorkspace)
    ));
}

/// Builds one slice of a six byte file.
fn slice(
    text: &str,
    start: u64,
    next: Option<u64>,
    modified_at_ms: u64,
) -> Result<Value, CallError> {
    let position = |byte: u64| json!({ "byte": byte, "line": 1 });
    Ok(json!({
        "real_path": "/srv/app/a",
        "text": text,
        "start": position(start),
        "next": next.map(position),
        "size": 6,
        "modified_at_ms": modified_at_ms,
        "sha256": null,
    }))
}

/// A long file is put together from slices of one version; a change in between starts over.
#[tokio::test]
async fn a_file_is_read_whole_and_from_one_version() {
    let server = Server::new([
        slice("old", 0, Some(3), 1),
        slice("new", 3, None, 2),
        slice("new", 0, Some(3), 2),
        slice("er!", 3, None, 2),
    ]);
    assert_eq!(
        executor(&server)
            .read_text_file(&workspace("/srv/app"), "a", 6)
            .await
            .expect("file"),
        RemoteTextFile {
            content: "newer!".to_owned(),
            version: "2".to_owned(),
            size_bytes: 6,
        },
    );
}

/// A file over the limit is refused after the first slice instead of being cut off.
#[tokio::test]
async fn a_file_over_the_limit_is_refused() {
    let server = Server::new([slice("abc", 0, Some(3), 1)]);
    assert!(matches!(
        executor(&server)
            .read_text_file(&workspace("/srv/app"), "a", 5)
            .await,
        Err(RemoteExecutionError::TooLarge)
    ));
}

/// The causes a person can act on are told apart, and a line that breaks counts as disconnected.
#[tokio::test]
async fn failures_keep_their_cause() {
    let server = Server::new([
        refused(ErrorCode::NotFound),
        refused(ErrorCode::PermissionDenied),
        refused(ErrorCode::NotText),
        refused(ErrorCode::NotAFile),
        refused(ErrorCode::InvalidRequest),
        Err(CallError::NotSent("closed".to_owned())),
    ]);
    let executor = executor(&server);
    let project = workspace("/srv/app");
    let mut causes = Vec::new();
    // One more request than there are replies: the line breaks during the last one.
    for _ in 0..7 {
        let error = executor.read_text_file(&project, "a", 10).await.err();
        causes.push(match error {
            Some(RemoteExecutionError::NotFound) => "not found",
            Some(RemoteExecutionError::PermissionDenied) => "permission",
            Some(RemoteExecutionError::NotText) => "not text",
            Some(RemoteExecutionError::NotFile) => "not a file",
            Some(RemoteExecutionError::Failed(_)) => "failed",
            Some(RemoteExecutionError::Disconnected) => "disconnected",
            _ => "unexpected",
        });
    }
    assert_eq!(
        causes,
        [
            "not found",
            "permission",
            "not text",
            "not a file",
            "failed",
            "disconnected",
            "disconnected",
        ],
    );
}

/// Results are relative to the project even when it was added through a link, and a search that
/// skipped something says so.
#[tokio::test]
async fn search_results_are_relative_to_the_project() {
    let located = json!({ "statuses": [{ "found": {
        "real_path": "/data/releases/12",
        "kind": "directory",
        "size": 0,
        "modified_at_ms": 0,
    } }] });
    let nothing = json!({ "count": 0, "examples": [] });
    let server = Server::new([
        Ok(located.clone()),
        Ok(json!({
            "paths": ["/data/releases/12/src/main.rs", "/elsewhere/main.rs"],
            "coverage": {
                "too_large": nothing,
                "binary": nothing,
                "unreadable": { "count": 1, "examples": [] },
                "stopped": null,
            },
        })),
        Ok(located),
        Ok(json!({
            "matches": [{
                "path": "/data/releases/12/src/main.rs",
                "line": 3,
                "text": "fn main() {",
                "shortened": false,
            }],
            "coverage": {
                "too_large": nothing,
                "binary": { "count": 2, "examples": [] },
                "unreadable": nothing,
                "stopped": null,
            },
        })),
    ]);
    let executor = executor(&server);
    let project = workspace("/data/current");
    let mut results = Vec::new();
    for target in [RemoteSearchTarget::Files, RemoteSearchTarget::Contents] {
        let query = RemoteSearchQuery {
            text: "main".to_owned(),
            target,
            max_matches: 10,
        };
        results.push(executor.search(&project, &query).await.expect("results"));
    }
    assert_eq!(
        results,
        [
            RemoteSearchResults {
                matches: vec![RemoteSearchMatch::File {
                    path: "src/main.rs".to_owned(),
                }],
                incomplete: true,
            },
            RemoteSearchResults {
                matches: vec![RemoteSearchMatch::Line {
                    path: "src/main.rs".to_owned(),
                    line: 3,
                    text: "fn main() {".to_owned(),
                }],
                incomplete: false,
            },
        ],
    );
}
