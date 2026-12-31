//! Wait for the owning workflow to admit provider session creation.

use crate::connection::ConnectionSupervisors;
use crate::limits::SESSION_SETUP_TIMEOUT;
use crate::support::runtime_unavailable_because;
use crate::{AgentRuntimeHost, RuntimeError};
use ora_domain::AgentRef;
use tokio::sync::watch;
use tokio::time::timeout;

/// Startup recovery may admit a workflow before its provider finishes initializing.
/// Keep the readiness wait inside the original attempt and preserve pre-request failure evidence.
pub(crate) async fn wait_before_provider_request<H: AgentRuntimeHost>(
    connections: &ConnectionSupervisors<H>,
    agent_ref: &AgentRef,
    unpublished: bool,
    mut startup_cancel: Option<watch::Receiver<bool>>,
) -> Result<(), RuntimeError> {
    if unpublished {
        let supervisor = connections
            .for_agent(agent_ref)
            .map_err(RuntimeError::before_provider_session)?;
        let ready = timeout(SESSION_SETUP_TIMEOUT, supervisor.workflow_ready());
        let readiness = if let Some(cancel) = startup_cancel.as_mut() {
            tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => return Err(RuntimeError::workflow_start_cancelled()),
                ready = ready => ready,
            }
        } else {
            ready.await
        };
        readiness
            .map_err(|_| {
                runtime_unavailable_because(format!(
                    "{agent_ref} runtime was not ready by the workflow session deadline (status: {:?})",
                    supervisor.status()
                )).before_provider_session()
            })?
            .map_err(RuntimeError::before_provider_session)?;
    }
    if startup_cancel
        .as_ref()
        .is_some_and(|cancel| *cancel.borrow())
    {
        return Err(RuntimeError::workflow_start_cancelled());
    }
    Ok(())
}
