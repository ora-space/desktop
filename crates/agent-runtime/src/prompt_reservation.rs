//! Pins one physical worktree reservation to each actual ACP prompt frame, including retries.

use crate::connection::RuntimeConnection;
use crate::host::PromptReservation;
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, PromptRequest, PromptResponse, SessionId,
};
use ora_acp::{AcpError, PendingSessionRequest, ResponseObservation};
use std::sync::Arc;

/// Registers the evidence observer before the write, so even a fast provider response cannot race
/// the reservation. Dropping the ordered request handle no longer loses the ability to observe it.
pub(super) async fn send_prompt_request(
    connection: &RuntimeConnection,
    session_id: SessionId,
    request: &PromptRequest,
    reservation: Option<&Arc<dyn PromptReservation>>,
) -> Result<PendingSessionRequest<PromptResponse>, AcpError> {
    let (pending, write) = connection
        .client
        .prepare_session_request::<_, PromptResponse>(
            session_id,
            AGENT_METHOD_NAMES.session_prompt,
            request,
        );
    if let Some(reservation) = reservation {
        let evidence = pending.observe_terminal_response();
        let provider = connection.runtime.clone();
        let reservation = reservation.clone();
        tokio::spawn(async move {
            wait_for_stopped(evidence, provider.wait_for_confirmed_exit(), reservation).await;
        });
    }
    write.await?;
    Ok(pending)
}

/// A final correlated response or independently confirmed provider exit is sufficient. Losing
/// response routing or the provider's lifecycle watch is never sufficient by itself.
async fn wait_for_stopped(
    mut evidence: tokio::sync::watch::Receiver<ResponseObservation>,
    provider_exit: impl std::future::Future<Output = bool>,
    reservation: Arc<dyn PromptReservation>,
) {
    tokio::pin!(provider_exit);
    let mut response_available = true;
    let mut exit_available = true;
    loop {
        match *evidence.borrow() {
            ResponseObservation::Confirmed => return,
            ResponseObservation::Abandoned => reservation.mark_stop_unconfirmed(),
            ResponseObservation::Pending => {}
        }
        tokio::select! {
            changed = evidence.changed(), if response_available => {
                if changed.is_err() {
                    response_available = false;
                    reservation.mark_stop_unconfirmed();
                }
            }
            confirmed = &mut provider_exit, if exit_available => {
                if confirmed { return; }
                exit_available = false;
                reservation.mark_stop_unconfirmed();
            }
            // Both sources disappeared without proof. Keep eligibility until Desktop's process
            // exits and its reaper generation is reconciled.
            else => std::future::pending::<()>().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestReservation(tokio::sync::mpsc::UnboundedSender<()>);

    impl PromptReservation for TestReservation {
        fn mark_stop_unconfirmed(&self) {
            let _ = self.0.send(());
        }
    }

    /// Abandonment must keep an ownership reference until a late correlated response arrives.
    #[tokio::test]
    async fn late_response_releases_only_after_actual_confirmation() {
        let (state, evidence) = tokio::sync::watch::channel(ResponseObservation::Pending);
        let (status, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let reservation = Arc::new(TestReservation(status));
        let weak = Arc::downgrade(&reservation);
        let task = tokio::spawn(wait_for_stopped(
            evidence,
            std::future::pending(),
            reservation,
        ));
        state.send_replace(ResponseObservation::Abandoned);
        updates.recv().await.unwrap();
        assert!(weak.upgrade().is_some());
        state.send_replace(ResponseObservation::Confirmed);
        task.await.unwrap();
        assert!(weak.upgrade().is_none());
    }

    /// Loss of routing holds eligibility until the actual provider exit, rather than until an
    /// arbitrary cancellation deadline or the end of the response stream.
    #[tokio::test]
    async fn provider_exit_releases_an_unanswered_prompt() {
        let (state, evidence) = tokio::sync::watch::channel(ResponseObservation::Pending);
        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
        let (status, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let reservation = Arc::new(TestReservation(status));
        let weak = Arc::downgrade(&reservation);
        let task = tokio::spawn(wait_for_stopped(
            evidence,
            async { exit_rx.await.unwrap() },
            reservation,
        ));
        drop(state);
        updates.recv().await.unwrap();
        assert!(weak.upgrade().is_some());
        exit_tx.send(true).unwrap();
        task.await.unwrap();
        assert!(weak.upgrade().is_none());
    }
}
