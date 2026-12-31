use ora_remote_protocol::{
    Bytes, Call, CommandMode, CommandProgress, ComputerId, ConnectionId, EditFile, EndStatus,
    Epoch, ErrorCode, Hello, HelloReply, HelperMessage, LogoutCleanup, Method, Notification,
    OperationId, OperationOutcome, OperationReport, OperationState, OperationSubject, OutputChunk,
    OutputFrom, Ping, ProtocolRange, ProtocolVersion, Ready, RecordId, RecordIdentity, RemoteError,
    RemotePath, RemoteProcesses, Request, RequestId, Response, SUPPORTED_PROTOCOLS, ServerInfo,
    Sha256Digest, StartCommand, UnknownCall, WaitCommand, WriteFile, negotiate, read_frame,
    write_frame,
};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Two connected byte streams, standing in for the pipes of an `ssh` process.
fn pipe() -> TestResult<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let near = TcpStream::connect(listener.local_addr()?)?;
    Ok((near, listener.accept()?.0))
}

/// Sends one request and decodes its reply the way Ora does.
fn call<M: Method>(
    stream: &mut (impl Read + Write),
    id: u64,
    params: &M,
) -> TestResult<Result<M::Reply, RemoteError>> {
    write_frame(stream, &Request::new(RequestId(id), params)?)?;
    match read_frame(stream)?.ok_or("stream ended")? {
        HelperMessage::Response(response) if response.id == RequestId(id) => {
            Ok(response.decode::<M>()?)
        }
        other => Err(format!("unexpected message {other:?}").into()),
    }
}

fn range(oldest: u16, newest: u16) -> ProtocolRange {
    ProtocolRange {
        oldest: ProtocolVersion(oldest),
        newest: ProtocolVersion(newest),
    }
}

fn hello(protocol: ProtocolRange) -> TestResult<Hello> {
    Ok(Hello {
        protocol,
        computer: ComputerId::new("laptop")?,
        connection: ConnectionId::new("server-b")?,
        known_epoch: Epoch::new(6),
    })
}

fn report(state: OperationState) -> TestResult<OperationReport> {
    Ok(OperationReport {
        operation: OperationId::new("op-1")?,
        subject: OperationSubject::Command {
            command: "make test".into(),
            directory: RemotePath::new("/data/app")?,
            mode: CommandMode::Foreground { timeout_secs: None },
        },
        epoch: Epoch::new(7),
        registered_at_ms: 1,
        registration: 3,
        state,
        was_started: Some(true),
        processes: RemoteProcesses::None,
        acknowledged: false,
    })
}

/// A minimal helper: it only answers what the exchange below asks, using the same definitions.
fn serve(mut stream: TcpStream) -> Result<(), String> {
    let text = |error: &dyn std::fmt::Display| error.to_string();
    while let Some(request) = read_frame::<Request>(&mut stream).map_err(|error| text(&error))? {
        let id = request.id;
        let result = match Call::decode(request) {
            Ok(Call::Hello(hello)) => match negotiate(SUPPORTED_PROTOCOLS, hello.protocol) {
                Some(protocol) => ready(protocol, hello.known_epoch),
                None => Ok(HelloReply::Incompatible {
                    supported: SUPPORTED_PROTOCOLS,
                }),
            }
            .map_err(|error| text(&error))
            .and_then(|reply| serde_json::to_value(reply).map_err(|error| text(&error)))
            .map(Ok)?,
            Ok(Call::Ping(_)) => Ok(json!({})),
            Ok(_) => Err(RemoteError::new(ErrorCode::NotReady, "not in this test")),
            Err(UnknownCall::Method(name)) => Err(RemoteError::new(ErrorCode::UnknownMethod, name)),
            Err(UnknownCall::Parameters(error)) => {
                Err(RemoteError::new(ErrorCode::InvalidRequest, text(&error)))
            }
        };
        let reply = HelperMessage::Response(Response { id, result });
        write_frame(&mut stream, &reply).map_err(|error| text(&error))?;
    }
    Ok(())
}

fn ready(protocol: ProtocolVersion, known: Epoch) -> TestResult<HelloReply> {
    Ok(HelloReply::Ready(Box::new(Ready {
        protocol,
        epoch: Epoch::new(known.value() + 1),
        record: RecordIdentity {
            id: RecordId::new("record")?,
            previous_epoch: known,
        },
        server: ServerInfo {
            architecture: "x86_64".into(),
            kernel: "5.14.0".into(),
            user: "dev".into(),
            home: RemotePath::new("/home/dev")?,
            private_directory: RemotePath::new("/home/dev/.ora-remote")?,
            shell: RemotePath::new("/bin/bash")?,
            logout_cleanup: LogoutCleanup::Unknown,
        },
    })))
}

/// Both ends talk over one byte stream using the one definition: a compatible version is agreed
/// on, an incompatible one is named, and an unknown method or bad parameters fail alone without
/// ending the stream.
#[test]
fn both_ends_understand_each_other_and_report_incompatible_versions() -> TestResult {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct FromTheFuture {}
    impl Method for FromTheFuture {
        const NAME: &'static str = "helper/from_the_future";
        type Reply = ora_remote_protocol::Empty;
    }

    let (mut ora, helper) = pipe()?;
    let helper = std::thread::spawn(move || serve(helper));

    let agreed = call(&mut ora, 1, &hello(SUPPORTED_PROTOCOLS)?)?;
    let refused = call(&mut ora, 2, &hello(range(900, 901))?)?;
    let unknown = call(&mut ora, 3, &FromTheFuture {})?.map_err(|error| error.code);
    write_frame(
        &mut ora,
        &json!({"id": 4, "method": "fs/read", "params": {"path": "relative"}}),
    )?;
    let invalid = read_frame::<HelperMessage>(&mut ora)?;
    let alive = call(&mut ora, 5, &Ping {})?;
    drop(ora);

    assert_eq!(
        (agreed, refused, unknown, alive),
        (
            Ok(ready(ProtocolVersion(1), Epoch::new(6))?),
            Ok(HelloReply::Incompatible {
                supported: SUPPORTED_PROTOCOLS
            }),
            Err(ErrorCode::UnknownMethod),
            Ok(ora_remote_protocol::Empty {}),
        )
    );
    assert!(
        matches!(
            &invalid,
            Some(HelperMessage::Response(Response { id: RequestId(4), result: Err(error) }))
                if error.code == ErrorCode::InvalidRequest
        ),
        "{invalid:?}"
    );
    helper.join().map_err(|_| "helper panicked")??;
    Ok(())
}

/// The newest common version wins; ranges that only touch still agree and disjoint ones do not.
#[test]
fn negotiation_picks_the_newest_common_version() {
    let picked = [
        (range(1, 3), range(2, 5)),
        (range(2, 5), range(1, 3)),
        (range(1, 1), range(1, 9)),
        (range(1, 2), range(2, 3)),
        (range(1, 2), range(3, 4)),
        (range(3, 4), range(1, 2)),
    ]
    .map(|(ours, theirs)| negotiate(ours, theirs).map(|version| version.0));
    assert_eq!(picked, [Some(3), Some(3), Some(1), Some(2), None, None]);
}

/// Pins the bytes later versions must still understand, and the shape of a typical exchange.
#[test]
fn the_wire_shape_is_stable() -> TestResult {
    let start = StartCommand {
        operation: OperationId::new("op-1")?,
        command: "make test".into(),
        directory: RemotePath::new("/data/app")?,
        environment: BTreeMap::new(),
        mode: CommandMode::Foreground {
            timeout_secs: Some(90),
        },
    };
    let wait = WaitCommand {
        operation: OperationId::new("op-1")?,
        wait_ms: 45_000,
        stdout: OutputFrom::Offset(12),
        stderr: OutputFrom::End,
        max_bytes: 4096,
    };
    let progress = CommandProgress {
        report: report(OperationState::Finished {
            at_ms: 2,
            outcome: OperationOutcome::Exited(EndStatus::Code(1)),
        })?,
        stdout: OutputChunk::Kept {
            start: 12,
            data: Bytes(vec![0xff, b'\n']),
            lost: 0,
            next: 14,
            total: 14,
        },
        stderr: OutputChunk::Removed,
    };

    assert_eq!(
        json!([
            Request::new(RequestId(1), &hello(SUPPORTED_PROTOCOLS)?)?,
            Request::new(RequestId(2), &start)?,
            Request::new(RequestId(3), &wait)?,
            HelperMessage::Response(Response {
                id: RequestId(1),
                result: Ok(serde_json::to_value(HelloReply::Incompatible {
                    supported: SUPPORTED_PROTOCOLS
                })?),
            }),
            HelperMessage::Response(Response {
                id: RequestId(2),
                result: Err(RemoteError::new(ErrorCode::LockBusy, "busy")),
            }),
            HelperMessage::Notification(Notification::WaitingForTakeover),
            progress,
        ]),
        json!([
            {"id": 1, "method": "helper/hello", "params": {
                "protocol": {"oldest": 1, "newest": 1},
                "computer": "laptop", "connection": "server-b", "known_epoch": 6
            }},
            {"id": 2, "method": "command/start", "params": {
                "operation": "op-1", "command": "make test", "directory": "/data/app",
                "environment": {}, "mode": {"foreground": {"timeout_secs": 90}}
            }},
            {"id": 3, "method": "command/wait", "params": {
                "operation": "op-1", "wait_ms": 45000, "stdout": {"offset": 12},
                "stderr": "end", "max_bytes": 4096
            }},
            {"response": {"id": 1, "result": {"Ok": {
                "outcome": "incompatible", "supported": {"oldest": 1, "newest": 1}
            }}}},
            {"response": {"id": 2, "result": {"Err": {"code": "lock_busy", "message": "busy"}}}},
            {"notification": {"event": "waiting_for_takeover"}},
            {
                "report": {
                    "operation": "op-1",
                    "subject": {"command": {
                        "command": "make test", "directory": "/data/app",
                        "mode": {"foreground": {"timeout_secs": null}}
                    }},
                    "epoch": 7, "registered_at_ms": 1, "registration": 3,
                    "state": {"finished": {"at_ms": 2, "outcome": {"exited": {"code": 1}}}},
                    "was_started": true, "processes": "none", "acknowledged": false
                },
                "stdout": {"kept": {
                    "start": 12, "data": "/wo=", "lost": 0, "next": 14, "total": 14
                }},
                "stderr": "removed"
            }
        ])
    );
    Ok(())
}

/// The other side may be of an earlier version, which does not send what was added since.
#[test]
fn additions_may_be_missing() -> TestResult {
    let mut sent = serde_json::to_value(report(OperationState::Registered)?)?;
    let fields = sent.as_object_mut().ok_or("not an object")?;
    fields.remove("was_started");
    fields.remove("registration");
    let read: OperationReport = serde_json::from_value(sent)?;
    assert_eq!((read.was_started, read.registration), (None, 0));
    let edit: EditFile = serde_json::from_value(json!({
        "operation": "op-1", "path": "/a", "project": "/",
        "expected": Sha256Digest::of(b""), "old_text": "a", "new_text": "b"
    }))?;
    assert_eq!(edit.expected_path, None);
    let write: WriteFile = serde_json::from_value(json!({
        "operation": "op-1", "path": "/a", "project": "/", "expected": "absent", "content": ""
    }))?;
    assert_eq!(write.expected_path, None);
    Ok(())
}

/// Codes and events added later do not break an older receiver.
#[test]
fn additions_of_a_later_version_are_tolerated() -> TestResult {
    let error: RemoteError =
        serde_json::from_value(json!({"code": "quota_of_tomorrow", "message": "m"}))?;
    assert_eq!(error.code, ErrorCode::Unrecognized);
    for event in [
        json!({"event": "disk_warning"}),
        json!({"event": "disk_warning", "data": {"free_bytes": 7, "paths": ["/"]}}),
        json!({"data": [1, "two"], "event": "disk_warning"}),
    ] {
        let message: HelperMessage = serde_json::from_value(json!({"notification": event}))?;
        assert_eq!(
            message,
            HelperMessage::Notification(Notification::Unrecognized)
        );
    }
    // Frames are decoded from text, where the order of the fields is up to the sender.
    let text = r#"{"notification": {"data": {"free_bytes": 7}, "event": "disk_warning"}}"#;
    let message: HelperMessage = serde_json::from_str(text)?;
    assert_eq!(
        message,
        HelperMessage::Notification(Notification::Unrecognized)
    );
    Ok(())
}
