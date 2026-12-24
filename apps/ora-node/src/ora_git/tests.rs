#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::GitAccessConfig;
use crate::git_server::RetryPolicy;
use crate::revision::GitPolicy;
use gitlancer::{CliGitRunner, GitEnv};
use ora_node_db::{CloneTarget, NodeDatabase, NodeIdentity, SessionCommandInput};
use ora_node_protocol::*;
use ora_test_support::git_server::{GitServer, git};
use pretty_assertions::assert_eq;
use std::time::Duration;

const WORKSPACE: &str = "4c3b2a19-0f8e-4d7c-9b6a-5f4e3d2c1b0a";
const BINDING: &str = "9d8c7b6a-5f4e-4d3c-8b2a-1f0e9d8c7b6a";

/// The session driver publishes a refusal reason and no socket while ordinary sessions can run.
#[test]
fn disabled_service_exports_reason_without_a_socket() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        let fixture = Fixture::new();
        for owner in [None, Some(1000)] {
            let service = Availability::for_workload(owner, /*node_uid*/ 1000, |_| {
                panic!("disabled ora-git must not construct a service")
            })
            .unwrap();
            let mut environment = std::collections::BTreeMap::new();
            let socket = service
                .open(fixture.session.clone(), &mut environment)
                .unwrap();
            let Availability::Disabled(reason) = service else {
                panic!("ora-git was enabled")
            };
            assert_eq!(
                (
                    socket.map(|socket| socket.path().to_path_buf()),
                    environment
                ),
                (
                    None,
                    std::collections::BTreeMap::from([(
                        ora_git::DISABLED_ENV.to_owned(),
                        reason.to_string()
                    )])
                )
            );
        }
    });
}

/// An enabled broker publishes exactly the live session socket to the Agent.
#[test]
fn enabled_service_exports_only_the_live_socket() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let fixture = Fixture::new();
            // SAFETY: geteuid only reads this process's identity. This exercises open,
            // independently of the production configuration's separate-UID requirement.
            assert_eq!(fixture.service.peer_uid, unsafe { libc::geteuid() });
            let service = Availability::Enabled(Arc::new(Arc::clone(&fixture.service)));
            let mut environment = std::collections::BTreeMap::new();
            let socket = service
                .open(fixture.session.clone(), &mut environment)
                .unwrap()
                .unwrap();
            assert_eq!(
                (environment, socket.path().exists()),
                (
                    std::collections::BTreeMap::from([(
                        ora_git::SOCKET_ENV.to_owned(),
                        socket.path().to_string_lossy().into_owned()
                    )]),
                    true
                )
            );
            socket.close().await;
        });
    });
}

/// Real TLS/Git and SQLite behind the same service and socket used by Agent sessions.
struct Fixture {
    _root: tempfile::TempDir,
    server: GitServer,
    repository: PathBuf,
    service: Arc<OraGitService<CliGitRunner, CliGitRunner>>,
    session: SessionGit,
    database: NodeDatabase,
}

impl Fixture {
    /// Reserves a clone identity and seeds its checkout without a remote.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let server = GitServer::start(root.path());
        let repository = server.create_repository("tenant/project.git");
        let checkout = root.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        git(&checkout, &["init", "-q", "-b", "main"]);
        git(
            &checkout,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        );
        let base = CommitId::new(git(&checkout, &["rev-parse", "HEAD"]));
        let spec = CloneExecutionSpec {
            node_id: NodeId::new("node"),
            repository_url: GitRepositoryUrl::parse(&server.url("tenant/project.git")).unwrap(),
            snapshot_ref: SnapshotRef::parse(&format!(
                "refs/ora/upstreams/{BINDING}/snapshots/{}",
                base.as_str()
            ))
            .unwrap(),
            base_commit: base,
            workspace_ref: WorkspaceRef::of(WORKSPACE, "main").unwrap(),
        };
        let mut db = NodeDatabase::open(
            &root.path().join("node.db"),
            NodeIdentity::Require(spec.node_id.clone()),
        )
        .unwrap();
        let clone = ExecutionId::new("clone");
        db.accept_clone(
            &CloneRepositoryMessage {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                request_id: None,
                operation_id: OperationId::new("clone"),
                execution_id: clone.clone(),
                payload: CloneRepository { spec: spec.clone() },
            },
            &CloneTarget {
                repository_id: RepositoryId::new("checkout"),
                root: root.path().to_owned(),
                path: checkout.clone(),
            },
        )
        .unwrap();
        db.accept_session(&session_start(&spec.node_id)).unwrap();
        let material = server.access();
        let service = Arc::new(
            OraGitService::new(OraGitParts {
                directory: root.path().join("sockets"),
                peer_uid: fs::metadata(&checkout).unwrap().uid(),
                workload: DeliveryGit::new(
                    CliGitRunner,
                    GitPolicy {
                        env: GitEnv::automation_defaults()
                            .with_variable("GIT_CONFIG_NOSYSTEM", "1")
                            .with_variable("GIT_CONFIG_GLOBAL", "/dev/null"),
                        config_args: vec!["-c".into(), "core.hooksPath=/dev/null".into()],
                    },
                ),
                node: CliGitRunner,
                access: GitServerAccess::new(
                    GitAccessConfig {
                        ca_cert: material.ca_cert.clone(),
                        client_cert: material.client_cert.clone(),
                        client_key: material.client_key.clone(),
                    },
                    "/usr/bin:/bin".into(),
                    RetryPolicy {
                        delays: [Duration::ZERO; 2],
                    },
                ),
                repository_root: root.path().to_owned(),
                owner: None,
                ledger: db.session_journal().unwrap(),
                shutdown: Shutdown::default(),
            })
            .unwrap(),
        );
        Self {
            _root: root,
            server,
            repository,
            service,
            session: SessionGit {
                execution: ExecutionId::new("agent-session"),
                checkout_execution: clone,
                checkout: ClonedCheckout {
                    path: checkout,
                    spec,
                },
                directory: vec![WorkspaceListing {
                    workspace_id: WORKSPACE.into(),
                    kind: "run".into(),
                    issue_id: Some("issue".into()),
                    issue_title: Some("Issue title".into()),
                    issue_run_id: Some("run".into()),
                    run_status: Some("running".into()),
                }],
            },
            database: db,
        }
    }

    /// Records that the session was asked to end, as the Controller's `EndSession` does.
    fn request_end(&mut self) {
        let start = session_start(&self.session.checkout.spec.node_id);
        self.database
            .accept_session_command(&SessionCommandInput::EndSession(EndSessionMessage {
                protocol_version: CURRENT_PROTOCOL_VERSION,
                operation_id: start.operation_id,
                execution_id: start.execution_id,
                payload: EndSession {
                    node_id: self.session.checkout.spec.node_id.clone(),
                    command_id: CommandId::new("end"),
                    reason: EndSessionReason::Cancelled,
                },
            }))
            .unwrap();
    }

    /// Publishes `commit` of the checkout as `name` on the Git Server, as another writer would.
    fn publish(&self, commit: &str, name: &str) {
        git(
            &self.repository,
            &[
                "fetch",
                "-q",
                self.session.checkout.path.to_str().unwrap(),
                &format!("{commit}:{name}"),
            ],
        );
    }

    /// Invokes the production verb handler with a live session.
    fn run(&self, request: &Request) -> Result<String, operations::Failure> {
        let git = self.service.git.lock().unwrap();
        operations::run(
            &self.service,
            git.as_ref().unwrap(),
            &self.session,
            request,
            &|| true,
        )
    }

    /// Makes every `list` reply outgrow the socket buffers so its write stalls while unread.
    fn block_list_replies(&mut self) {
        let commit = self.commit("work");
        let workspace = "1a2b3c4d-5e6f-4708-9a0b-1c2d3e4f5a6b";
        let reference = WorkspaceRef::of(workspace, "main").unwrap();
        self.publish(&commit, reference.as_str());
        self.session.directory = vec![WorkspaceListing {
            workspace_id: workspace.to_owned(),
            kind: "run".into(),
            issue_id: Some("issue".into()),
            issue_title: Some("t".repeat(BLOCKED_REPLY_TITLE_BYTES)),
            issue_run_id: Some("run".into()),
            run_status: Some("running".into()),
        }];
    }

    /// Creates a new local commit and returns its ID.
    fn commit(&self, message: &str) -> String {
        git(
            &self.session.checkout.path,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.test",
                "commit",
                "--allow-empty",
                "-qm",
                message,
            ],
        );
        git(&self.session.checkout.path, &["rev-parse", "HEAD"])
    }
}

use std::os::unix::fs::MetadataExt;

/// The session the fixture's socket serves, running in the fixture's checkout.
fn session_start(node: &NodeId) -> StartAgentSessionMessage {
    StartAgentSessionMessage {
        protocol_version: CURRENT_PROTOCOL_VERSION,
        operation_id: OperationId::new("session-op"),
        execution_id: ExecutionId::new("agent-session"),
        payload: StartAgentSession {
            spec: AgentSessionSpec {
                host_mcp_servers: Vec::new(),
                mcp_lifecycle: false,
                keep_session_on_cancel: false,
                keep_session_on_failure: false,
                mcp: Vec::new(),
                node_id: node.clone(),
                agent_plugin_id: PluginId::new("official/agent"),
                agent_plugin_version: PluginVersion::new("1.0.0"),
                checkout_execution_id: ExecutionId::new("clone"),
                model_binding_id: None,
                agent_configuration: None,
                git_identity: GitIdentity {
                    name: "User".into(),
                    email: "user@example.com".into(),
                },
                initial_turn: UserTurn {
                    turn_id: TurnId::new("initial"),
                    content: vec![ContentBlock::Text {
                        text: "hello".into(),
                    }],
                },
                prior_revision: None,
                workspace_directory: Vec::new(),
                trigger: None,
            },
        },
    }
}

/// Requests and responses cross a real Unix socket, bounded in case the server stops answering.
async fn request(path: &Path, line: &[u8]) -> Reply {
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        let mut stream = UnixStream::connect(path).await.unwrap();
        // A refusal may be written and the connection closed before the request is read.
        let _ = stream.write_all(line).await;
        let mut response = String::new();
        BufReader::new(stream)
            .read_line(&mut response)
            .await
            .unwrap();
        serde_json::from_str(&response).unwrap()
    })
    .await
    .unwrap()
}

/// Fills the session's reply capacity with `list` replies that are left unread, so the next
/// request finds every reply permit taken. Returns the stalled connections.
async fn stall_replies(socket: &OraGitSocket) -> Vec<UnixStream> {
    let mut stalled = Vec::new();
    for expected in 1..=MAX_PENDING_REPLIES {
        tokio::time::timeout(Duration::from_secs(/*secs*/ 30), async {
            while socket.slot.available_permits() == 0 {
                tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
            }
        })
        .await
        .unwrap();
        let mut stream = UnixStream::connect(socket.path()).await.unwrap();
        stream.write_all(b"{\"verb\":\"list\"}\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
            while socket.replies.available_permits() > MAX_PENDING_REPLIES - expected {
                tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
            }
        })
        .await
        .unwrap();
        stalled.push(stream);
    }
    tokio::time::timeout(Duration::from_secs(/*secs*/ 30), async {
        while socket.slot.available_permits() == 0 {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .unwrap();
    stalled
}

/// The socket supplies session identity, validates requests and disappears with its session.
#[tokio::test]
async fn socket_validates_requests_and_closes_with_the_session() {
    let fixture = Fixture::new();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let Reply::Done { output } = request(&path, b"{\"verb\":\"info\"}\n").await else {
        panic!("info failed")
    };
    assert!(output.contains(WORKSPACE));
    let Reply::Failed { code, .. } =
        request(&path, b"{\"verb\":\"info\",\"execution_id\":\"other\"}\n").await
    else {
        panic!("accepted forged identity")
    };
    assert_eq!(code, ErrorCode::Usage);
    let mut idle = UnixStream::connect(&path).await.unwrap();
    drop(socket);
    assert!(!path.exists());
    let mut byte = [0];
    let closed = tokio::time::timeout(Duration::from_secs(/*secs*/ 10), idle.read(&mut byte))
        .await
        .unwrap();
    assert!(
        matches!(closed, Ok(0))
            || closed.is_err_and(|error| error.kind() == io::ErrorKind::ConnectionReset)
    );
    assert!(fixture.server.served().is_empty());
}

/// A connection from a different UID is refused before it can reach Git.
#[tokio::test]
async fn socket_refuses_a_peer_other_than_the_workload_user() {
    let mut fixture = Fixture::new();
    Arc::get_mut(&mut fixture.service).unwrap().peer_uid += 1;
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let Reply::Failed { code, .. } = request(socket.path(), b"{\"verb\":\"info\"}\n").await else {
        panic!("accepted wrong UID")
    };
    assert_eq!(code, ErrorCode::Forbidden);
    assert!(fixture.server.served().is_empty());
}

/// Pushes use the durable old value, survive replay, and distinguish rewrites from stale leases.
#[test]
fn push_uses_the_ledger_and_fetch_repairs_a_stale_lease() {
    let fixture = Fixture::new();
    let branch = fixture.session.checkout.spec.workspace_ref.as_str();
    let first = fixture.commit("first");
    fixture.run(&Request::Push { branch: None }).unwrap();
    fixture.run(&Request::Push { branch: None }).unwrap();
    assert_eq!(git(&fixture.repository, &["rev-parse", branch]), first);
    let list = fixture.run(&Request::List {}).unwrap();
    assert!(list.contains("title=\"Issue title\""));
    assert!(list.contains("run=\"run\""));
    // A different writer advanced the remote; the ledger still remembers the first value.
    let second = fixture.commit("second");
    git(
        &fixture.repository,
        &[
            "fetch",
            "-q",
            fixture.session.checkout.path.to_str().unwrap(),
            &format!("main:{branch}"),
        ],
    );
    let third = fixture.commit("third");
    let error = fixture.run(&Request::Push { branch: None }).unwrap_err();
    assert_eq!(error.0, ErrorCode::Conflict);
    assert!(error.1.contains(&second));
    fixture
        .run(&Request::FetchWorkspace {
            workspace_id: WORKSPACE.into(),
            branch: None,
        })
        .unwrap();
    fixture.run(&Request::Push { branch: None }).unwrap();
    assert_eq!(
        fixture
            .service
            .ledger
            .branch_head(
                &fixture.session.checkout_execution,
                &fixture.session.checkout.spec.workspace_ref
            )
            .unwrap(),
        Some(CommitId::new(&third))
    );
    git(&fixture.session.checkout.path, &["reset", "--hard", &first]);
    fixture.commit("divergent");
    let before = fixture.server.served().len();
    assert_eq!(
        fixture.run(&Request::Push { branch: None }).unwrap_err().0,
        ErrorCode::NotFastForward
    );
    assert_eq!(fixture.server.served().len(), before);
    assert_eq!(git(&fixture.repository, &["rev-parse", branch]), third);
    assert!(
        fixture
            .server
            .served()
            .iter()
            .all(|r| r.execution_id.as_deref() == Some("agent-session"))
    );
}

/// Fetch only adds tracking refs; Agent edits, HEAD, index and configuration remain intact.
#[test]
fn fetch_preserves_local_work_and_ignores_untrusted_tracking_refs() {
    let fixture = Fixture::new();
    let branch = fixture.session.checkout.spec.workspace_ref.as_str();
    let pushed = fixture.commit("published");
    fixture.run(&Request::Push { branch: None }).unwrap();
    let checkout = &fixture.session.checkout.path;
    let tracking = format!("refs/remotes/ora/workspaces/{WORKSPACE}/main");
    git(
        checkout,
        &[
            "update-ref",
            &tracking,
            fixture.session.checkout.spec.base_commit.as_str(),
        ],
    );
    fs::write(checkout.join("local.txt"), "uncommitted\n").unwrap();
    let before = git(checkout, &["status", "--porcelain"]);
    fixture
        .run(&Request::FetchWorkspace {
            workspace_id: WORKSPACE.into(),
            branch: Some("main".into()),
        })
        .unwrap();
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), pushed);
    assert_eq!(git(checkout, &["status", "--porcelain"]), before);
    assert_eq!(git(checkout, &["remote"]), "");
    assert_eq!(
        git(checkout, &["rev-parse", &tracking]),
        git(&fixture.repository, &["rev-parse", branch])
    );
    let git = fixture.service.git.lock().unwrap();
    assert_eq!(
        operations::run(
            &fixture.service,
            git.as_ref().unwrap(),
            &fixture.session,
            &Request::List {},
            &|| false
        )
        .unwrap_err()
        .0,
        ErrorCode::NoSession
    );
}

/// Mirrors the managed runner's runtime ownership without starting a host process.
struct RuntimeRunner {
    _runtime: tokio::runtime::Runtime,
}

impl GitRunner for RuntimeRunner {
    /// This lifetime regression must not execute Git.
    fn run(
        &self,
        _command: &gitlancer::GitCommand,
    ) -> Result<gitlancer::GitOutput, gitlancer::GitExecError> {
        panic!("lifetime-only runner")
    }
}

/// The final broker handle can disappear on a Tokio task after session shutdown. Its synchronous
/// runner runtimes must be retired without panicking inside that async context.
#[tokio::test]
async fn dropping_the_service_from_an_async_task_retires_managed_runtimes() {
    let fixture = Fixture::new();
    let service = OraGitService::new(OraGitParts {
        directory: fixture._root.path().join("runtime-sockets"),
        peer_uid: fixture.service.peer_uid,
        workload: DeliveryGit::new(
            CliGitRunner,
            GitPolicy {
                env: GitEnv::automation_defaults(),
                config_args: vec![],
            },
        ),
        node: RuntimeRunner {
            _runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        },
        access: fixture.service.access.clone(),
        repository_root: fixture.service.repository_root.clone(),
        owner: None,
        ledger: fixture.service.ledger.clone(),
        shutdown: Shutdown::default(),
    })
    .unwrap();
    drop(service);
}

/// A push of the current branch through the session socket.
const PUSH: &[u8] = b"{\"verb\":\"push\"}\n";

/// Reply title length large enough that the reply outgrows any Unix socket buffer.
const BLOCKED_REPLY_TITLE_BYTES: usize = 8 * 1024 * 1024;

/// Once the session is asked to end, requests fail as `no_session` before reaching the Git
/// Server, even though the socket is still open, and even when every reply permit is taken.
#[tokio::test(flavor = "multi_thread")]
async fn requests_fail_once_an_end_is_requested() {
    let mut fixture = Fixture::new();
    fixture.commit("work");
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    assert!(matches!(
        request(socket.path(), PUSH).await,
        Reply::Done { .. }
    ));
    let served = fixture.server.served().len();
    fixture.request_end();
    let Reply::Failed { code, .. } = request(socket.path(), PUSH).await else {
        panic!("a cancelled session pushed")
    };
    assert_eq!(code, ErrorCode::NoSession);
    assert_eq!(fixture.server.served().len(), served);
    socket.close().await;

    // At full reply capacity, the ended session still answers `no_session`, not `overloaded`.
    let mut fixture = Fixture::new();
    fixture.block_list_replies();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let stalled = stall_replies(&socket).await;
    let served = fixture.server.served().len();
    fixture.request_end();
    let Reply::Failed { code, .. } = request(socket.path(), b"{\"verb\":\"list\"}\n").await else {
        panic!("an ended session at full reply capacity accepted a request")
    };
    assert_eq!(
        (code, fixture.server.served().len()),
        (ErrorCode::NoSession, served)
    );
    drop(stalled);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), socket.close())
        .await
        .unwrap();
}

/// A closing socket whose reply capacity is full answers `no_session`, not `overloaded`, while
/// it waits for its accepted replies.
#[tokio::test(flavor = "multi_thread")]
async fn closing_refuses_requests_at_full_capacity_as_no_session() {
    let mut fixture = Fixture::new();
    fixture.block_list_replies();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let running = Arc::clone(&socket.running);
    let stalled = stall_replies(&socket).await;
    let closing = tokio::spawn(socket.close());
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        while running.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .unwrap();
    let Reply::Failed { code, .. } = request(&path, b"{\"verb\":\"list\"}\n").await else {
        panic!("a closing socket at full reply capacity accepted a request")
    };
    assert_eq!(code, ErrorCode::NoSession);
    drop(stalled);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), closing)
        .await
        .unwrap()
        .unwrap();
}

/// While one request's Git runs, another is `busy`; closing the socket refuses new requests at
/// once but waits for the running one, whose answer still reaches its client.
#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_the_request_in_flight() {
    let fixture = Fixture::new();
    let pushed = fixture.commit("work");
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    fixture.server.pause(true);
    let in_flight = tokio::spawn({
        let path = path.clone();
        async move {
            let mut stream = UnixStream::connect(&path).await.unwrap();
            stream.write_all(PUSH).await.unwrap();
            let mut response = String::new();
            BufReader::new(stream)
                .read_line(&mut response)
                .await
                .unwrap();
            serde_json::from_str::<Reply>(&response).unwrap()
        }
    });
    // The push borrows the checkout's objects right before it reaches the Git Server.
    let transports = fixture.service.repository_root.join(".ora-transport");
    let borrowing = || {
        fs::read_dir(&transports).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().join("objects/info/alternates").exists())
        })
    };
    while !borrowing() {
        tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
    }
    tokio::time::sleep(Duration::from_millis(/*millis*/ 300)).await;
    let Reply::Failed { code: busy, .. } = request(&path, PUSH).await else {
        panic!("a second request ran concurrently")
    };
    let closing = tokio::spawn(socket.close());
    tokio::time::sleep(Duration::from_millis(/*millis*/ 300)).await;
    let Reply::Failed { code: closed, .. } = request(&path, PUSH).await else {
        panic!("a closing socket accepted a request")
    };
    assert!(!closing.is_finished());
    assert!(path.exists());
    fixture.server.pause(false);
    let answer = tokio::time::timeout(Duration::from_secs(/*secs*/ 30), in_flight)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(/*secs*/ 30), closing)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (busy, closed, answer, path.exists()),
        (
            ErrorCode::Busy,
            ErrorCode::NoSession,
            Reply::Done {
                output: format!(
                    "{} {pushed}\n",
                    fixture.session.checkout.spec.workspace_ref.as_str()
                )
            },
            false
        )
    );
}

/// A reply frees the session's slot before the reply finishes being written: while writing a
/// reply stalls on a client that leaves it unread, another connection's request already succeeds
/// instead of being refused as `busy`, and closing still waits for that stalled reply.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_frees_the_slot_before_its_write_completes() {
    let mut fixture = Fixture::new();
    let commit = fixture.commit("work");
    let workspace = "1a2b3c4d-5e6f-4708-9a0b-1c2d3e4f5a6b";
    let reference = WorkspaceRef::of(workspace, "main").unwrap();
    fixture.publish(&commit, reference.as_str());
    // A title this large makes `list`'s reply outgrow the socket buffers, so its write cannot
    // finish while the client leaves the reply unread.
    fixture.session.directory = vec![WorkspaceListing {
        workspace_id: workspace.to_owned(),
        kind: "run".into(),
        issue_id: Some("issue".into()),
        issue_title: Some("t".repeat(BLOCKED_REPLY_TITLE_BYTES)),
        issue_run_id: Some("run".into()),
        run_status: Some("running".into()),
    }];
    let served = fixture.server.served().len();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    // Send `list` and leave its reply unread while probing, so the server's write stalls.
    let mut blocked = UnixStream::connect(&path).await.unwrap();
    blocked.write_all(b"{\"verb\":\"list\"}\n").await.unwrap();
    // `list` reaching the Git Server proves the first request already holds the session slot.
    tokio::time::timeout(Duration::from_secs(/*secs*/ 30), async {
        while fixture.server.served().len() == served {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .unwrap();
    // The second connection must get the slot while the first reply is still being written; an
    // implementation that releases the slot only after the write keeps answering `busy` here.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(/*secs*/ 10);
    loop {
        match request(&path, b"{\"verb\":\"info\"}\n").await {
            Reply::Done { .. } => break,
            Reply::Failed {
                code: ErrorCode::Busy,
                ..
            } if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
            }
            other => panic!("the unwritten reply still held the slot: {other:?}"),
        }
    }
    // Closing must wait for the stalled reply even though its slot is already free.
    let closing = socket.close();
    tokio::pin!(closing);
    assert!(
        tokio::time::timeout(Duration::from_millis(/*millis*/ 100), &mut closing)
            .await
            .is_err()
    );
    // The stalled reply is still delivered intact once its client reads it.
    let mut response = String::new();
    BufReader::new(&mut blocked)
        .read_line(&mut response)
        .await
        .unwrap();
    let Reply::Done { output } = serde_json::from_str::<Reply>(&response).unwrap() else {
        panic!("the stalled list reply failed")
    };
    assert!(output.contains(workspace));
    assert!(output.len() >= BLOCKED_REPLY_TITLE_BYTES);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), closing)
        .await
        .unwrap();
}

/// A client that reads a reply never finds the session `busy` because of that reply's
/// connection, even while the connection stays open; `busy` is only for a concurrent Git
/// request.
#[tokio::test(flavor = "multi_thread")]
async fn sequential_requests_after_a_read_reply_are_not_busy() {
    let fixture = Fixture::new();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let mut previous = Vec::new();
    for _ in 0..(MAX_PENDING_REPLIES * 2) {
        let mut stream = UnixStream::connect(&path).await.unwrap();
        stream.write_all(b"{\"verb\":\"info\"}\n").await.unwrap();
        let mut response = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut response)
            .await
            .unwrap();
        assert!(
            matches!(
                serde_json::from_str::<Reply>(&response).unwrap(),
                Reply::Done { .. }
            ),
            "sequential request was refused: {response}"
        );
        previous.push(stream);
    }
    drop(previous);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), socket.close())
        .await
        .unwrap();
}

/// A session refuses requests as `overloaded` once its accepted but unwritten replies reach the
/// capacity, without running Git, and accepts sequential requests again after a stalled reply is
/// read without waiting for the server task to return the permit first.
#[tokio::test(flavor = "multi_thread")]
async fn pending_replies_are_bounded_and_recover_after_they_drain() {
    let mut fixture = Fixture::new();
    fixture.block_list_replies();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let mut stalled = stall_replies(&socket).await;
    let served = fixture.server.served().len();
    let Reply::Failed { code, .. } = request(&path, b"{\"verb\":\"list\"}\n").await else {
        panic!("a request beyond the reply capacity was accepted")
    };
    assert_eq!(
        (code, fixture.server.served().len()),
        (ErrorCode::Overloaded, served)
    );
    // Draining one stalled reply frees its permit for the next request. Keep the other replies
    // stalled so only one permit is free, and issue many back-to-back requests to catch a
    // request that runs before the reply-writing task returns its permit.
    let mut response = String::new();
    BufReader::new(&mut stalled[0])
        .read_line(&mut response)
        .await
        .unwrap();
    let Reply::Done { output } = serde_json::from_str::<Reply>(&response).unwrap() else {
        panic!("the stalled list reply failed")
    };
    assert!(output.len() >= BLOCKED_REPLY_TITLE_BYTES);
    for _ in 0..(MAX_PENDING_REPLIES * 250) {
        assert!(
            matches!(
                request(&path, b"{\"verb\":\"info\"}\n").await,
                Reply::Done { .. }
            ),
            "a sequential request after a read reply was refused"
        );
    }
    drop(stalled);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), socket.close())
        .await
        .unwrap();
}

/// A client that disconnects before receiving its reply returns the reply permit that reply was
/// holding: a full session accepts a new request again and runs its Git instead of answering
/// `overloaded`.
#[tokio::test(flavor = "multi_thread")]
async fn disconnecting_before_a_reply_frees_the_pending_reply_permit() {
    let mut fixture = Fixture::new();
    fixture.block_list_replies();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let mut stalled = stall_replies(&socket).await;
    assert_eq!(socket.replies.available_permits(), 0);
    let served = fixture.server.served().len();
    let Reply::Failed { code, .. } = request(&path, b"{\"verb\":\"list\"}\n").await else {
        panic!("a request beyond the reply capacity was accepted")
    };
    assert_eq!(
        (code, fixture.server.served().len()),
        (ErrorCode::Overloaded, served)
    );
    // Close one stalled client without reading its reply, so the server's reply write fails and
    // the connection task returns its reply permit without `close` or the client draining it.
    drop(stalled.pop());
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        while socket.replies.available_permits() == 0 {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .expect("disconnecting did not return the pending reply permit");
    assert_eq!(socket.replies.available_permits(), 1);
    // The returned permit lets the full session run a new request through the Git Server while
    // the other three stalled replies still hold their permits.
    let Reply::Done { output } = request(&path, b"{\"verb\":\"list\"}\n").await else {
        panic!("the full session refused a request after a client disconnected")
    };
    assert!(output.len() >= BLOCKED_REPLY_TITLE_BYTES);
    assert!(fixture.server.served().len() > served);
    drop(stalled);
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), socket.close())
        .await
        .unwrap();
}

/// A client that stops reading holds an accepted reply only until `close`'s deadline: the
/// stalled connection is closed and the socket removed instead of waiting for the client.
#[tokio::test(flavor = "multi_thread")]
async fn close_ends_a_stalled_reply_after_its_deadline() {
    let mut fixture = Fixture::new();
    fixture.block_list_replies();
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let path = socket.path().to_owned();
    let replies = Arc::clone(&socket.replies);
    let slot = Arc::clone(&socket.slot);
    let mut stalled = UnixStream::connect(&path).await.unwrap();
    stalled.write_all(b"{\"verb\":\"list\"}\n").await.unwrap();
    tokio::time::timeout(Duration::from_secs(/*secs*/ 30), async {
        while socket.replies.available_permits() == MAX_PENDING_REPLIES
            || socket.slot.available_permits() == 0
        {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .unwrap();
    // Let the write fill the socket buffers so the reply is genuinely stalled.
    tokio::time::sleep(Duration::from_millis(/*millis*/ 300)).await;
    let started = tokio::time::Instant::now();
    tokio::time::timeout(
        CLOSE_REPLY_WRITE_TIMEOUT + Duration::from_secs(/*secs*/ 5),
        socket.close(),
    )
    .await
    .expect("close waited past its reply deadline");
    assert!(started.elapsed() >= CLOSE_REPLY_WRITE_TIMEOUT);
    assert!(!path.exists());
    let mut received = 0usize;
    let mut tail = [0u8; 64 * 1024];
    let ended = tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        loop {
            match stalled.read(&mut tail).await {
                Ok(0) | Err(_) => break true,
                Ok(read) => received += read,
            }
        }
    })
    .await;
    assert!(
        ended.expect("the stalled connection stayed open after close"),
        "the stalled connection stayed open after close"
    );
    // The close deadline aborts the connection task instead of letting the client drain the
    // whole reply, so only the part already in the socket buffers arrives.
    assert!(
        received < BLOCKED_REPLY_TITLE_BYTES,
        "the aborted connection delivered the whole reply ({received} bytes)"
    );
    // The aborted connection task returned its reply permit, and `close` released its slot.
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        while replies.available_permits() != MAX_PENDING_REPLIES {
            tokio::time::sleep(Duration::from_millis(/*millis*/ 20)).await;
        }
    })
    .await
    .expect("close left a reply permit held");
    assert_eq!(
        (replies.available_permits(), slot.available_permits()),
        (MAX_PENDING_REPLIES, 1)
    );
}

/// `fetch upstream` maps the binding's upstream heads to `refs/remotes/ora/upstream/`; with none
/// published there is nothing to fetch.
#[test]
fn fetch_upstream_reads_the_binding_heads() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run(&Request::FetchUpstream {}).unwrap_err().0,
        ErrorCode::NotFound
    );
    let upstream = fixture.commit("upstream");
    git(
        &fixture.session.checkout.path,
        &["reset", "-q", "--hard", "HEAD~1"],
    );
    fixture.publish(
        &upstream,
        &format!("refs/ora/upstreams/{BINDING}/heads/main"),
    );
    fixture.publish(&upstream, "refs/ora/upstreams/other/heads/main");
    let output = fixture.run(&Request::FetchUpstream {}).unwrap();
    let checkout = &fixture.session.checkout.path;
    assert_eq!(
        (
            output,
            git(
                checkout,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/remotes/"
                ]
            ),
            git(checkout, &["rev-parse", "HEAD"]),
        ),
        (
            format!("refs/remotes/ora/upstream/main {upstream}\n"),
            format!("refs/remotes/ora/upstream/main {upstream}"),
            fixture
                .session
                .checkout
                .spec
                .base_commit
                .as_str()
                .to_owned(),
        )
    );
}

/// A local branch that does not exist, and a Workspace with no branches, are `not_found`.
#[test]
fn missing_branches_are_not_found() {
    let fixture = Fixture::new();
    let served = fixture.server.served().len();
    let push = fixture
        .run(&Request::Push {
            branch: Some("missing".into()),
        })
        .unwrap_err()
        .0;
    assert_eq!(fixture.server.served().len(), served);
    let fetch = fixture
        .run(&Request::FetchWorkspace {
            workspace_id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
            branch: None,
        })
        .unwrap_err()
        .0;
    let single = fixture
        .run(&Request::FetchWorkspace {
            workspace_id: WORKSPACE.into(),
            branch: Some("main".into()),
        })
        .unwrap_err()
        .0;
    assert_eq!(
        [push, fetch, single],
        [
            ErrorCode::NotFound,
            ErrorCode::NotFound,
            ErrorCode::NotFound
        ]
    );
}

/// After a push whose ledger update was lost, the next push sees a stale lease with the Git
/// Server already at the commit and succeeds; a push never touches HEAD, the index or the
/// worktree.
#[test]
fn a_stale_lease_already_at_the_commit_is_success_and_pushes_leave_the_checkout() {
    let fixture = Fixture::new();
    let checkout = &fixture.session.checkout.path;
    let reference = &fixture.session.checkout.spec.workspace_ref;
    let commit = fixture.commit("pushed before the ledger learned it");
    fixture.publish(&commit, reference.as_str());
    fs::write(checkout.join("staged.txt"), "staged\n").unwrap();
    git(checkout, &["add", "staged.txt"]);
    fs::write(checkout.join("loose.txt"), "loose\n").unwrap();
    let state = |checkout: &Path| {
        (
            git(checkout, &["symbolic-ref", "HEAD"]),
            git(checkout, &["rev-parse", "HEAD"]),
            git(checkout, &["status", "--porcelain"]),
            git(checkout, &["for-each-ref", "refs/heads/"]),
        )
    };
    let before = state(checkout);
    let output = fixture.run(&Request::Push { branch: None }).unwrap();
    assert_eq!(
        (
            output,
            state(checkout),
            fixture
                .service
                .ledger
                .branch_head(&fixture.session.checkout_execution, reference)
                .unwrap(),
            git(
                checkout,
                &[
                    "rev-parse",
                    &format!("refs/remotes/ora/workspaces/{WORKSPACE}/main")
                ]
            ),
        ),
        (
            format!("{} {commit}\n", reference.as_str()),
            before,
            Some(CommitId::new(&commit)),
            commit.clone(),
        )
    );
}

/// The service removes the sockets an earlier Node process left and nothing else: a file and a
/// socket it never names stay, so a misconfigured directory loses nothing that is not the Node's.
#[test]
fn the_socket_directory_loses_only_the_sockets_an_earlier_node_left() {
    let fixture = Fixture::new();
    let directory = fixture._root.path().join("stale-sockets");
    fs::create_dir(&directory).unwrap();
    let stale = directory.join(format!("{}.sock", uuid::Uuid::new_v4().simple()));
    let _stale = std::os::unix::net::UnixListener::bind(&stale).unwrap();
    let _foreign = std::os::unix::net::UnixListener::bind(directory.join("other.sock")).unwrap();
    fs::write(directory.join("0123456789abcdef0123456789abcdef.sock"), "").unwrap();
    let service = OraGitService::new(OraGitParts {
        directory: directory.clone(),
        peer_uid: fixture.service.peer_uid,
        workload: DeliveryGit::new(
            CliGitRunner,
            GitPolicy {
                env: GitEnv::automation_defaults(),
                config_args: vec![],
            },
        ),
        node: CliGitRunner,
        access: fixture.service.access.clone(),
        repository_root: fixture.service.repository_root.clone(),
        owner: None,
        ledger: fixture.service.ledger.clone(),
        shutdown: Shutdown::default(),
    })
    .unwrap();
    let mut left: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        (
            left,
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        ),
        (
            vec![
                "0123456789abcdef0123456789abcdef.sock".to_string(),
                "other.sock".to_string(),
            ],
            0o711
        )
    );
    drop(service);
}

/// Settings the Agent can write into the checkout never reach the Node's Git Server access:
/// no helper runs, TLS stays verified, the URL is not rewritten and the execution header is
/// the session's. A checkout borrowing objects from elsewhere is refused before any request.
#[tokio::test(flavor = "multi_thread")]
async fn hostile_checkout_configuration_has_no_effect_through_the_socket() {
    let fixture = Fixture::new();
    let checkout = &fixture.session.checkout.path;
    let marker = fixture._root.path().join("helper-ran");
    let helper = fixture._root.path().join("helper.sh");
    fs::write(
        &helper,
        format!("#!/bin/sh\ntouch '{}'\necho password=x\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(/*mode*/ 0o755)).unwrap();
    let url = fixture
        .session
        .checkout
        .spec
        .repository_url
        .as_str()
        .to_owned();
    for (key, value) in [
        ("credential.helper", format!("!{}", helper.display())),
        ("core.askPass", helper.display().to_string()),
        (&format!("http.{url}.sslVerify"), "false".to_owned()),
        (
            &format!("http.{url}.extraHeader"),
            "Ora-Execution-Id: forged".to_owned(),
        ),
        ("url.https://elsewhere.invalid/.insteadOf", url.clone()),
    ] {
        git(checkout, &["config", key, &value]);
    }
    let pushed = fixture.commit("work");
    let socket = fixture.service.open(fixture.session.clone()).unwrap();
    let push = request(socket.path(), PUSH).await;
    let fetch = request(
        socket.path(),
        format!("{{\"verb\":\"fetch_workspace\",\"workspace_id\":\"{WORKSPACE}\"}}\n").as_bytes(),
    )
    .await;
    assert!(matches!(push, Reply::Done { .. }), "{push:?}");
    assert!(matches!(fetch, Reply::Done { .. }), "{fetch:?}");
    assert_eq!(
        git(
            &fixture.repository,
            &[
                "rev-parse",
                fixture.session.checkout.spec.workspace_ref.as_str()
            ]
        ),
        pushed
    );
    assert!(!marker.exists());
    assert!(
        fixture
            .server
            .served()
            .iter()
            .all(|served| served.execution_id.as_deref() == Some("agent-session"))
    );
    let served = fixture.server.served().len();
    let elsewhere = fixture._root.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(
        checkout.join(".git/objects/info/alternates"),
        format!("{}\n", elsewhere.display()),
    )
    .unwrap();
    let Reply::Failed { code, .. } = request(socket.path(), PUSH).await else {
        panic!("pushed from a checkout with alternates")
    };
    assert_eq!(
        (code, fixture.server.served().len()),
        (ErrorCode::Internal, served)
    );
}
