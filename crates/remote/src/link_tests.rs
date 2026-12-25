use std::time::Duration;

use ora_remote_protocol::{
    Empty, Epoch, ErrorCode, HelperMessage, LogoutCleanup, Notification, Ping, ProtocolVersion,
    Ready, RecordId, RecordIdentity, RemoteError, RemotePath, Request, Response, ServerInfo,
    read_frame_async, write_frame_async,
};
use pretty_assertions::assert_eq;
use tokio::io::DuplexStream;

use super::{Activity, CallError, Heartbeat, HelperLink, Stream, Watched};

const HEARTBEAT: Heartbeat = Heartbeat {
    interval: Duration::from_secs(10),
    tolerated: 4,
};

fn ready() -> Ready {
    let path = |path: &str| RemotePath::new(path).expect("path");
    Ready {
        protocol: ProtocolVersion(1),
        epoch: Epoch::new(1),
        record: RecordIdentity {
            id: RecordId::new("record").expect("id"),
            previous_epoch: Epoch::default(),
        },
        server: ServerInfo {
            architecture: "x86_64".to_owned(),
            kernel: "6.8".to_owned(),
            user: "alice".to_owned(),
            home: path("/home/alice"),
            private_directory: path("/home/alice/.ora-remote"),
            shell: path("/bin/sh"),
            logout_cleanup: LogoutCleanup::Unknown,
        },
    }
}

/// A link whose far end is the returned stream.
fn link() -> (HelperLink, DuplexStream) {
    let (near, far) = tokio::io::duplex(256 * 1024);
    let (output, input) = tokio::io::split(near);
    let activity = Activity::default();
    let stream = Stream {
        output: Watched {
            inner: output,
            activity: activity.clone(),
        },
        input,
        activity,
    };
    let (link, driver) = HelperLink::new(ready(), String::new(), stream, HEARTBEAT);
    tokio::spawn(driver);
    (link, far)
}

async fn next(far: &mut DuplexStream) -> Request {
    read_frame_async(far).await.expect("read").expect("request")
}

async fn reply(far: &mut DuplexStream, request: &Request, result: Result<Empty, RemoteError>) {
    let result = result.map(|empty| serde_json::to_value(empty).expect("reply"));
    let response = HelperMessage::Response(Response {
        id: request.id,
        result,
    });
    write_frame_async(far, &response).await.expect("write");
}

/// Replies find their own callers in any order, and failures of the helper reach them as such.
#[tokio::test]
async fn replies_reach_their_callers() {
    let (link, mut far) = link();
    // The first request is the heartbeat, which runs from the start.
    assert_eq!(next(&mut far).await.method, "helper/ping");
    let mut notifications = link.notifications();
    let calls = async { tokio::join!(link.call(&Ping {}), link.call(&Ping {})) };
    let helper = async {
        let (first, second) = (next(&mut far).await, next(&mut far).await);
        let error = RemoteError::new(ErrorCode::Io, "broken");
        reply(&mut far, &second, Err(error)).await;
        let hint = HelperMessage::Notification(Notification::WaitingForTakeover);
        write_frame_async(&mut far, &hint).await.expect("write");
        reply(&mut far, &first, Ok(Empty {})).await;
    };
    let ((first, second), ()) = tokio::join!(calls, helper);
    assert_eq!(first, Ok(Empty {}));
    assert_eq!(
        second,
        Err(CallError::Remote(RemoteError::new(ErrorCode::Io, "broken")))
    );
    assert_eq!(
        notifications.recv().await,
        Ok(Notification::WaitingForTakeover)
    );
}

/// Whoever records operations has to know whether a request can have reached the server.
#[tokio::test]
async fn tells_unsent_requests_from_unanswered_ones() {
    let (link, mut far) = link();
    next(&mut far).await;
    let call = link.call(&Ping {});
    let hang_up = async {
        next(&mut far).await;
        drop(far);
    };
    assert_eq!(tokio::join!(call, hang_up).0, Err(CallError::Lost));
    link.lost().await;
    assert!(matches!(
        link.call(&Ping {}).await,
        Err(CallError::NotSent(_))
    ));
}

#[tokio::test]
async fn giving_up_tells_the_helper() {
    let (link, mut far) = link();
    next(&mut far).await;
    let waited = tokio::time::timeout(Duration::from_millis(50), link.call(&Ping {})).await;
    assert!(waited.is_err());
    let abandoned = next(&mut far).await;
    let cancel = next(&mut far).await;
    assert_eq!(
        (cancel.method.as_str(), cancel.params),
        (
            "request/cancel",
            serde_json::json!({ "request": abandoned.id })
        )
    );
}

/// A silent line is given up after several heartbeats, but not while anything still arrives.
#[tokio::test(start_paused = true)]
async fn silence_ends_the_link() {
    let (link, mut far) = link();
    for _ in 0..10 {
        let ping = next(&mut far).await;
        reply(&mut far, &ping, Ok(Empty {})).await;
    }
    let started = tokio::time::Instant::now();
    assert_eq!(link.lost().await, "the server stopped responding");
    let waited = started.elapsed();
    assert!(
        (Duration::from_secs(30)..=Duration::from_secs(50)).contains(&waited),
        "{waited:?}"
    );
}
