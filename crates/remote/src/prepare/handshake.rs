//! The first exchange with a started helper.

use std::time::Duration;

use ora_remote_protocol::limits::TAKEOVER_TIMEOUT;
use ora_remote_protocol::{
    ErrorCode, FrameError, Hello, HelloReply, HelperMessage, Notification, Ready, RemoteError,
    Request, RequestId, read_frame_async, write_frame_async,
};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{Allowance, Halt, PreparationFailure, StorageProblem, storage_problem};

/// The id of the first request; the ones that follow count on from here.
pub(crate) const HELLO_ID: RequestId = RequestId(0);

/// How much longer than the helper's own limit its answer about the takeover may take to arrive.
const TAKEOVER_SLACK: Duration = Duration::from_secs(5);

/// Opens the stream with the helper. Once it says that it waits for the previous helper, its
/// answer is awaited even if slow login scripts have used up the time.
pub(crate) async fn shake_hands(
    output: &mut (impl AsyncRead + Unpin),
    input: &mut (impl AsyncWrite + Unpin),
    hello: &Hello,
    allowance: &mut Allowance,
) -> Result<Ready, Halt> {
    let request = Request::new(HELLO_ID, hello).map_err(|error| failed(&error))?;
    match allowance.spend(write_frame_async(input, &request)).await {
        None => return Err(PreparationFailure::TimedOut.into()),
        // The helper is gone; the end of the stream follows.
        Some(Err(FrameError::Io(_))) | Some(Ok(())) => {}
        Some(Err(error)) => return Err(failed(&error)),
    }
    loop {
        let message = allowance
            .spend(read_frame_async::<HelperMessage>(output))
            .await
            .ok_or(PreparationFailure::TimedOut)?;
        match message {
            Ok(Some(HelperMessage::Response(response))) if response.id == HELLO_ID => {
                return match response.decode::<Hello>().map_err(|error| failed(&error))? {
                    Ok(HelloReply::Ready(ready)) => Ok(*ready),
                    Ok(HelloReply::Incompatible { .. }) => {
                        Err(PreparationFailure::Incompatible.into())
                    }
                    Ok(HelloReply::TakeoverBusy) => Err(PreparationFailure::TakeoverBusy.into()),
                    Err(error) => Err(refused(error).into()),
                };
            }
            Ok(Some(HelperMessage::Notification(Notification::WaitingForTakeover))) => {
                allowance.at_least(TAKEOVER_TIMEOUT + TAKEOVER_SLACK);
            }
            Ok(Some(HelperMessage::Response(_) | HelperMessage::Notification(_))) => {}
            Ok(None) | Err(FrameError::Io(_)) => return Err(Halt::EndedAfterwards),
            Err(error) => return Err(failed(&error)),
        }
    }
}

fn failed(error: &dyn std::error::Error) -> Halt {
    PreparationFailure::HelperFailed {
        detail: error.to_string(),
    }
    .into()
}

/// Explains why the helper cannot work on this server.
fn refused(error: RemoteError) -> PreparationFailure {
    let detail = error.message;
    match error.code {
        ErrorCode::LockFailed => PreparationFailure::LockFailed { detail },
        ErrorCode::InsufficientSpace => PreparationFailure::Storage {
            problem: StorageProblem::NoSpace,
            detail,
        },
        ErrorCode::PrivateDirectoryUnusable => PreparationFailure::Storage {
            problem: storage_problem(&detail),
            detail,
        },
        _ => PreparationFailure::HelperFailed { detail },
    }
}
