use std::sync::Arc;

use ora_application::SessionRepository as _;
use ora_contracts::{
    DeleteRemoteConnectionRequest, DeleteRemoteConnectionResponse,
    ListRunningRemoteOperationsRequest, ReadRemoteOutputRequest, RemoteCleaningProblem,
    RemoteOperationScope, RemoteOutput, StopRemoteOperationRequest,
};
use ora_db::{
    RepositoryPool, SqliteRemoteMissedCallRepository, SqliteRemoteOperationRepository,
    SqliteSessionRepository,
};
use ora_domain::{
    AgentRef, AuditFields, RemoteConnectionId, RemoteMissedCall, RemoteOperation,
    RemoteOperationId, RemoteOperationKind, RemoteOperationPhase, RemoteRegistration, RemoteStop,
    RemoteStopRequester, Session, SessionId, SessionMcpSelection, SessionStatus,
};
use ora_remote::{AskpassProgram, HelperPackages, SshClient, Timing};
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::RemoteAgents;
use crate::AppEventHub;
use crate::remote_connection::fake_store::FakeStore;
use crate::remote_connection::{RemoteConnectionSetup, RemoteConnections};
use crate::workspace::execution_tests::{seed_connection, seeding_pool};

/// A server that is away, with commands on record that were running when it was last seen.
struct Case {
    agents: RemoteAgents,
    connections: RemoteConnections,
    pool: RepositoryPool,
    _directory: TempDir,
}

fn connection() -> RemoteConnectionId {
    RemoteConnectionId::new("connection-1")
}

impl Case {
    fn new() -> Self {
        let directory = TempDir::new().expect("create directory");
        let pool = seeding_pool(directory.path());
        seed_connection(&pool, &connection());
        let connections = RemoteConnections::open(
            pool.clone(),
            AppEventHub::new().publisher(),
            RemoteConnectionSetup {
                credential_store: Arc::new(FakeStore::default()),
                client: SshClient::new(AskpassProgram::new(b"", Vec::new())),
                packages: HelperPackages::default(),
                timing: Timing::default(),
            },
        );
        let agents = RemoteAgents::unattached(pool.clone());
        agents.attach(connections.clone());
        Self {
            agents,
            connections,
            pool,
            _directory: directory,
        }
    }

    fn running(&self, id: &str, session: &str) {
        SqliteRemoteOperationRepository::new(self.pool.clone())
            .insert(&RemoteOperation {
                id: RemoteOperationId::new(id),
                connection_id: connection(),
                session_id: Some(SessionId::new(session)),
                turn_id: None,
                kind: RemoteOperationKind::BackgroundCommand,
                subject: json!({
                    "command": { "command": id, "directory": "/srv", "mode": "background" }
                })
                .to_string(),
                record_id: "r1".to_owned(),
                registration: Some(RemoteRegistration {
                    epoch: 1,
                    number: 1,
                }),
                phase: RemoteOperationPhase::Started,
                outcome: None,
                is_unknown: false,
                processes: None,
                acknowledged: false,
                stop: None,
                discarded: false,
                told: false,
                created_at: 1,
                updated_at: 1,
                finished_at: None,
            })
            .expect("store operation");
    }

    /// Whether the end of a command is wanted, and whether its session is gone.
    fn fate(&self, id: &str) -> (Option<RemoteStop>, bool) {
        let row = SqliteRemoteOperationRepository::new(self.pool.clone())
            .find(&RemoteOperationId::new(id))
            .expect("query operation")
            .expect("operation");
        (row.stop, row.discarded)
    }

    /// The names of what still runs, and whether that is certain.
    async fn still_running(&self, scope: RemoteOperationScope) -> (Vec<String>, bool) {
        let running = self
            .agents
            .running(ListRunningRemoteOperationsRequest { scope })
            .await
            .expect("running");
        let ids = running.operations.into_iter().map(|found| found.id);
        (ids.collect(), running.is_certain)
    }

    async fn delete(&self, clean_server: bool) -> DeleteRemoteConnectionResponse {
        self.connections
            .delete(DeleteRemoteConnectionRequest {
                id: connection().to_string(),
                clean_server,
                even_if_in_use: false,
            })
            .await
            .expect("delete")
    }
}

const WANTED: Option<RemoteStop> = Some(RemoteStop {
    by: RemoteStopRequester::User,
    pending: true,
});

/// Without a connection nobody can tell whether a command ended, and a stop has to wait.
#[tokio::test]
async fn a_stop_waits_for_the_server() {
    let case = Case::new();
    case.running("first", "s1");
    case.running("second", "s2");
    let of = |ids: &[&str]| RemoteOperationScope::Sessions {
        session_ids: ids.iter().map(ToString::to_string).collect(),
    };
    assert_eq!(
        case.still_running(of(&["s1"])).await,
        (vec!["first".to_owned()], false)
    );
    assert_eq!(case.still_running(of(&["s3"])).await, (Vec::new(), true));

    let request = StopRemoteOperationRequest {
        operation_id: "first".to_owned(),
        also: Vec::new(),
    };
    case.agents.stop_operation(request).await.expect("stop");
    assert_eq!(case.fate("first"), (WANTED, false));
    assert_eq!(case.fate("second"), (None, false));
    let running = case.still_running(of(&["s1", "s2"])).await;
    assert_eq!(
        running,
        (vec!["first".to_owned(), "second".to_owned()], false)
    );

    let request = ReadRemoteOutputRequest {
        session_id: "s1".to_owned(),
        operation_id: "first".to_owned(),
    };
    let read = case.agents.output(request).await.expect("output");
    assert_eq!(read.output, RemoteOutput::Unreachable);
}

/// What a deleted session has started ends as soon as the server is back, even if Ora was closed
/// between the deletion and that wish.
#[tokio::test]
async fn deleted_sessions_leave_nothing_running() {
    let case = Case::new();
    let workspace = crate::workspace::execution_tests::seed_project(
        &case.pool,
        "p1",
        crate::workspace::execution_tests::ssh_location("/srv/app"),
    );
    SqliteSessionRepository::new(case.pool.clone())
        .create_session(Session::new(
            SessionId::new("kept"),
            workspace,
            AgentRef::parse("ora.claude-code").expect("agent"),
            "provider-session",
            SessionStatus::Stopped,
            SessionMcpSelection::Automatic,
            AuditFields::new(1, 1, false),
        ))
        .expect("create session");
    for session in ["kept", "deleted", "orphan"] {
        case.running(session, session);
    }
    let missed = SqliteRemoteMissedCallRepository::new(case.pool.clone());
    let deleted = SessionId::new("deleted");
    let call = RemoteMissedCall {
        key: "/a".to_owned(),
        connection_id: connection(),
        tool: "remote_read".to_owned(),
        subject: "/a".to_owned(),
        missed_at: 1,
    };
    missed.replace(&deleted, &[call]).expect("store call");

    case.agents.discard_sessions(vec![deleted.clone()]).await;
    assert_eq!(case.fate("deleted"), (WANTED, true));
    assert_eq!(missed.of_session(&deleted).expect("calls"), Vec::new());
    assert_eq!(case.fate("orphan"), (None, false));

    case.agents.discard_orphans().await;
    assert_eq!(case.fate("orphan"), (WANTED, true));
    assert_eq!(case.fate("kept"), (None, false));
}

/// A server that is to be cleaned is not forgotten before that has happened.
#[tokio::test]
async fn a_connection_is_deleted_uncleaned_only_if_asked_to() {
    let case = Case::new();
    case.running("make", "gone");
    let scope = RemoteOperationScope::Connection {
        id: connection().to_string(),
    };
    assert_eq!(
        case.still_running(scope).await,
        (vec!["make".to_owned()], false)
    );
    assert_eq!(
        case.delete(/*clean_server*/ true).await,
        DeleteRemoteConnectionResponse::NotCleaned {
            problem: RemoteCleaningProblem::Unavailable
        }
    );
    assert_eq!(case.fate("make"), (None, false));
    assert_eq!(
        case.delete(/*clean_server*/ false).await,
        DeleteRemoteConnectionResponse::Deleted {
            credential_removed: true,
            may_run: vec!["make".to_owned()],
        }
    );
    let left = case.connections.list().await.expect("list");
    assert_eq!(left.connections, Vec::new());
}
