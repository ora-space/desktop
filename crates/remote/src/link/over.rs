//! Opening a stream without `ssh`, for tests that talk to a real helper through pipes.

use std::time::Duration;

use ora_remote_protocol::{Hello, SUPPORTED_PROTOCOLS};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{Activity, Heartbeat, HelperLink, Stream, Watched};
use crate::prepare::{Allowance, shake_hands};
use crate::sign_in::Introduction;

const HEARTBEAT: Heartbeat = Heartbeat {
    interval: Duration::from_secs(10),
    tolerated: 4,
};

impl HelperLink {
    /// Greets the helper at the other end and keeps the stream moving. `None` if it does not
    /// become ready.
    pub async fn over<R, W>(output: R, mut input: W, introduction: Introduction) -> Option<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let activity = Activity::default();
        let mut output = Watched {
            inner: output,
            activity: activity.clone(),
        };
        let hello = Hello {
            protocol: SUPPORTED_PROTOCOLS,
            computer: introduction.computer,
            connection: introduction.connection,
            known_epoch: introduction.known_epoch,
        };
        let mut allowance = Allowance::new(Duration::from_secs(30));
        let ready = shake_hands(&mut output, &mut input, &hello, &mut allowance)
            .await
            .ok()?;
        let stream = Stream {
            output,
            input,
            activity,
        };
        let (link, driver) = Self::new(ready, String::new(), stream, HEARTBEAT);
        tokio::spawn(driver);
        Some(link)
    }
}
