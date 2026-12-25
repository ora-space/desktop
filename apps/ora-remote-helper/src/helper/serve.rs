//! The stream with Ora: one thread reads requests, each request that may take time runs in its
//! own thread, and every request gets one reply.

use crate::helper::calls::Calls;
use crate::helper::connection::{Takeover, take_over};
use crate::helper::error::invalid;
use crate::helper::operations::Operations;
use crate::helper::outbox::Outbox;
use crate::helper::{account, private_directory};
use ora_remote_protocol::limits::HEARTBEAT_TIMEOUT;
use ora_remote_protocol::{
    Empty, ErrorCode, Hello, HelloReply, Method, Ping, ProtocolRange, Ready, RemoteError, Request,
    SUPPORTED_PROTOCOLS, Shutdown, negotiate, read_frame,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use serde::Deserialize;
use serde_json::Value;
use std::error::Error;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How precisely the end of a login is known when its helper was killed.
const ONLINE_INTERVAL: Duration = Duration::from_secs(60);

/// Serves one stream until Ora ends it, stops sending anything, or asks for the end.
pub fn serve() -> Result<(), Box<dyn Error>> {
    let outbox = Arc::new(Outbox::default());
    let mut calls: Option<Arc<Calls>> = None;
    let mut marked_online = Instant::now();
    let ended = loop {
        let request: Request = match read_frame(&mut Input) {
            Ok(Some(request)) => request,
            Ok(None) => break Ok(()),
            Err(error) => break Err(error.into()),
        };
        if let Some(calls) = &calls
            && marked_online.elapsed() >= ONLINE_INTERVAL
        {
            calls.mark_online();
            marked_online = Instant::now();
        }
        let id = request.id;
        match (request.method.as_str(), &calls) {
            (Ping::NAME, _) => outbox.respond(id, encode::<Ping>(Ok(Empty {}))),
            (Shutdown::NAME, _) => {
                outbox.respond(id, encode::<Shutdown>(Ok(Empty {})));
                break Ok(());
            }
            (Hello::NAME, None) => {
                let reply = hello(request.params, &outbox, &mut calls);
                outbox.respond(id, encode::<Hello>(reply));
            }
            (Hello::NAME, Some(_)) => {
                outbox.respond(id, Err(invalid("the stream is already open")));
            }
            (_, Some(calls)) => calls.handle(request),
            (_, None) => outbox.respond(
                id,
                Err(RemoteError::new(
                    ErrorCode::NotReady,
                    "the stream is not open yet",
                )),
            ),
        }
    };
    if let Some(calls) = calls {
        calls.finish();
    }
    ended
}

/// Encodes the reply of one method, so that it always has the type the protocol names.
pub fn encode<M: Method>(result: Result<M::Reply, RemoteError>) -> Result<Value, RemoteError> {
    serde_json::to_value(result?)
        .map_err(|error| RemoteError::new(ErrorCode::Io, format!("encoding the reply: {error}")))
}

/// The part of [`Hello`] that every protocol version can read.
#[derive(Deserialize)]
struct AnyHello {
    protocol: ProtocolRange,
}

/// Opens the stream. Nothing is touched on the server before the versions agree.
fn hello(
    parameters: Value,
    outbox: &Arc<Outbox>,
    calls: &mut Option<Arc<Calls>>,
) -> Result<HelloReply, RemoteError> {
    let malformed = |error: serde_json::Error| invalid(format!("invalid parameters: {error}"));
    let AnyHello { protocol } = AnyHello::deserialize(&parameters).map_err(malformed)?;
    let Some(protocol) = negotiate(SUPPORTED_PROTOCOLS, protocol) else {
        return Ok(HelloReply::Incompatible {
            supported: SUPPORTED_PROTOCOLS,
        });
    };
    let hello: Hello = serde_json::from_value(parameters).map_err(malformed)?;
    let home = account::home()?;
    let private = private_directory::prepare(&home)?;
    let server = account::describe(&home, &private)?;
    let connection = match take_over(&private, &hello, outbox)? {
        Takeover::Done(connection) => connection,
        Takeover::Busy => return Ok(HelloReply::TakeoverBusy),
    };
    let (epoch, record) = (connection.epoch(), connection.identity());
    let operations = Operations::new(connection, outbox.clone())?;
    let opened = Arc::new(Calls::new(outbox.clone(), operations, &private));
    let cleaning = opened.clone();
    std::thread::spawn(move || cleaning.clean_up());
    *calls = Some(opened);
    Ok(HelloReply::Ready(Box::new(Ready {
        protocol,
        epoch,
        record,
        server,
    })))
}

/// Standard input that fails once nothing arrived for the time Ora promises to stay silent at
/// most. Without this, a login whose network vanished would keep its helper forever.
struct Input;

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let stdin = io::stdin();
        let timeout = Timespec::try_from(HEARTBEAT_TIMEOUT).map_err(io::Error::other)?;
        let mut wait = [PollFd::new(&stdin, PollFlags::IN)];
        loop {
            match poll(&mut wait, Some(&timeout)) {
                Ok(0) => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "Ora went silent"));
                }
                Ok(_) => return rustix::io::read(&stdin, buffer).map_err(io::Error::from),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}
