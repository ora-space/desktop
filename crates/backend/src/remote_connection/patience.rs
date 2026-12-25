//! How long a test waits for a login.

use std::time::Duration;

use ora_remote::{ConnectionState, ConnectionStatus};
use tokio::sync::watch;

/// How often the wait looks at what the connection is doing.
const TICK: Duration = Duration::from_millis(500);

/// Waits for `attempt` as long as `limit` allows; `None` when that is used up.
///
/// Two kinds of time do not count. While the person is being asked something, the wait is theirs.
/// And once the server has let the account in, the helper may still have to be uploaded over a
/// slow line, which has limits of its own. A connection that is being restored shows neither, so
/// all of its time counts.
pub(super) async fn wait<T>(
    limit: Duration,
    status: watch::Receiver<ConnectionStatus>,
    attempt: impl Future<Output = T>,
) -> Option<T> {
    tokio::pin!(attempt);
    let mut spent = Duration::ZERO;
    while spent < limit {
        tokio::select! {
            biased;
            finished = &mut attempt => return Some(finished),
            () = tokio::time::sleep(TICK) => {}
        }
        let state = &status.borrow().state;
        if !matches!(
            state,
            ConnectionState::AwaitingInput | ConnectionState::Preparing
        ) {
            spent += TICK;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    fn showing(state: ConnectionState) -> watch::Sender<ConnectionStatus> {
        watch::Sender::new(ConnectionStatus {
            state,
            ..ConnectionStatus::default()
        })
    }

    #[tokio::test(start_paused = true)]
    async fn an_attempt_that_never_ends_is_given_up() {
        let status = showing(ConnectionState::Connecting);
        let started = Instant::now();
        assert_eq!(wait(LIMIT, status.subscribe(), pending::<()>()).await, None);
        assert_eq!(started.elapsed(), LIMIT);

        let restored = showing(ConnectionState::Reconnecting { last: None });
        assert_eq!(
            wait(LIMIT, restored.subscribe(), pending::<()>()).await,
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_attempt_that_ends_in_time_is_passed_on() {
        let status = showing(ConnectionState::Connecting);
        let attempt = async {
            tokio::time::sleep(LIMIT - TICK).await;
            "done"
        };
        assert_eq!(wait(LIMIT, status.subscribe(), attempt).await, Some("done"));
    }

    /// Somebody who takes long to type a password, or a helper that takes long to arrive, does
    /// not make the test fail.
    #[tokio::test(start_paused = true)]
    async fn waiting_for_the_person_or_the_upload_does_not_count() {
        for excused in [ConnectionState::AwaitingInput, ConnectionState::Preparing] {
            let status = showing(excused);
            let waiting = tokio::spawn(wait(LIMIT, status.subscribe(), pending::<()>()));
            tokio::time::sleep(LIMIT * 10).await;
            assert!(!waiting.is_finished());

            let resumed = Instant::now();
            status.send_modify(|status| status.state = ConnectionState::Connecting);
            assert_eq!(waiting.await.expect("wait"), None);
            assert!(resumed.elapsed() >= LIMIT - TICK && resumed.elapsed() <= LIMIT + TICK);
        }
    }
}
