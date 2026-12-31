use std::error::Error;

use ora_db::{DatabaseBootstrapper, DatabaseLocation, default_migration_catalog};
use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote::{ConnectionState, ConnectionStatus, HelperLink, Introduction};
use ora_remote_protocol::{
    ComputerId, ConnectionId, Empty, Epoch, ErrorCode, FileStatus, Hello, HelloReply,
    HelperMessage, ListOperations, LogoutCleanup, Method, OperationPage, Ping, ProtocolVersion,
    Ready, RecordId, RecordIdentity, RemoteError, RemotePath, Request, Response, ServerInfo,
    StatPaths, StatReply, read_frame_async, write_frame_async,
};
use pretty_assertions::assert_eq;
use tokio::io::DuplexStream;
use tokio::sync::watch;

use super::{Owner, WriteRequest};
use crate::{Refusal, RemoteOperations, lock};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn ready() -> TestResult<HelloReply> {
    let path = |path: &str| RemotePath::new(path);
    Ok(HelloReply::Ready(Box::new(Ready {
        protocol: ProtocolVersion(1),
        epoch: Epoch::new(1),
        record: RecordIdentity {
            id: RecordId::new("record")?,
            previous_epoch: Epoch::default(),
        },
        server: ServerInfo {
            architecture: "x86_64".to_owned(),
            kernel: "6.8".to_owned(),
            user: "alice".to_owned(),
            home: path("/home/alice")?,
            private_directory: path("/home/alice/.ora-remote")?,
            shell: path("/bin/sh")?,
            logout_cleanup: LogoutCleanup::Unknown,
        },
    })))
}

/// A server without files and operations, which does nothing.
async fn serve(mut stream: DuplexStream) -> Result<(), String> {
    while let Some(request) = read_frame_async::<Request>(&mut stream)
        .await
        .map_err(|error| error.to_string())?
    {
        let nothing = RemoteError::new(ErrorCode::NotFound, "there is nothing");
        let reply = match request.method.as_str() {
            Hello::NAME => serde_json::to_value(ready().map_err(|error| error.to_string())?),
            Ping::NAME => serde_json::to_value(Empty {}),
            ListOperations::NAME => serde_json::to_value(OperationPage::default()),
            StatPaths::NAME => serde_json::to_value(StatReply {
                statuses: vec![FileStatus::Failed(nothing)],
            }),
            method => return Err(format!("{method} was not expected")),
        };
        let response = HelperMessage::Response(Response {
            id: request.id,
            result: Ok(reply.map_err(|error| error.to_string())?),
        });
        write_frame_async(&mut stream, &response)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// A change that could not be recorded is not sent either, so nobody waits for its result.
#[tokio::test]
async fn awaits_nothing_that_is_not_on_record() -> TestResult {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("ora.sqlite");
    let pool = ora_logging::with_trace_logging(|| {
        DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(database.clone()),
                &default_migration_catalog().map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())
    })?;
    let operations = RemoteOperations::new(pool);
    let connection = RemoteConnectionId::new("connection");
    let (status, receiver) = watch::channel(ConnectionStatus::default());
    operations.attach(&connection, receiver);
    let (near, far) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(serve(far));
    let (output, input) = tokio::io::split(near);
    let introduction = Introduction {
        computer: ComputerId::new("computer")?,
        connection: ConnectionId::new("connection")?,
        known_epoch: Epoch::default(),
    };
    let link = HelperLink::over(output, input, introduction)
        .await
        .ok_or("not ready")?;
    status.send_replace(ConnectionStatus {
        state: ConnectionState::Connected(link),
        ..ConnectionStatus::default()
    });
    operations.ready(&connection).await;

    rusqlite::Connection::open(&database)?.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON remote_operations
         BEGIN SELECT RAISE(ABORT, 'injected'); END",
    )?;
    let owner = Owner {
        connection,
        session: SessionId::new("session"),
        turn: "turn".to_owned(),
    };
    let request = WriteRequest {
        path: RemotePath::new("/a.txt")?,
        project: RemotePath::new("/")?,
        content: String::new(),
    };
    let refusal = operations.write(&owner, request).await;
    assert!(matches!(refusal, Err(Refusal::Storage(_))), "{refusal:?}");
    assert_eq!(lock(&operations.0.reads).awaited(), 0);
    assert!(!server.is_finished(), "the server was asked for more");
    Ok(())
}
