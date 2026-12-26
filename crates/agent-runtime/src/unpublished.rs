//! Retains evidence about an unpublished node's original provider session until binding or cleanup.

use crate::connection::RuntimeConnection;
use crate::limits::CANCELLATION_GRACE;
use crate::support::{agent_not_stopped, runtime_unavailable};
use crate::{AgentRuntimeHost, AgentRuntimeManager, RuntimeError};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, CloseSessionRequest, CloseSessionResponse, DeleteSessionRequest,
    DeleteSessionResponse,
};
use ora_domain::SessionId;
use ora_logging::ora_warn;
use tokio::time::sleep;

#[derive(Clone)]
pub(super) struct UnpublishedProvider {
    pub(super) connection: RuntimeConnection,
    pub(super) session_id: String,
    model_unconfirmed: bool,
}

impl UnpublishedProvider {
    async fn confirm_isolated(&self) -> Result<(), RuntimeError> {
        let connection = &self.connection;
        // Providers without either optional operation can only detach the unprompted route.
        if !connection.close_session_supported && !connection.delete_session_supported {
            return Ok(());
        }
        let close_request = CloseSessionRequest::new(self.session_id.clone());
        let delete_request = DeleteSessionRequest::new(self.session_id.clone());
        let close = connection
            .client
            .request::<_, CloseSessionResponse>(AGENT_METHOD_NAMES.session_close, &close_request);
        let delete = connection.client.request::<_, DeleteSessionResponse>(
            AGENT_METHOD_NAMES.session_delete,
            &delete_request,
        );
        let close_grace = sleep(CANCELLATION_GRACE);
        let exited = connection.runtime.wait_for_confirmed_exit();
        tokio::pin!(close, delete, close_grace, exited);
        let mut close_pending = connection.close_session_supported;
        let mut delete_pending = connection.delete_session_supported;
        let mut delete_started = !close_pending;
        loop {
            tokio::select! {
                result = &mut close, if close_pending => {
                    if result.is_ok() {
                        return Ok(());
                    }
                    close_pending = false;
                    delete_started = true;
                }
                _ = &mut close_grace, if !delete_started => {
                    // Allow an alternative cleanup request after the first deadline without
                    // dropping the original response correlation.
                    delete_started = true;
                    ora_warn!(agent_session_id = %self.session_id, "unpublished provider close still pending; retaining original response");
                }
                result = &mut delete, if delete_started && delete_pending => {
                    if result.is_ok() {
                        return Ok(());
                    }
                    delete_pending = false;
                }
                confirmed = &mut exited => {
                    // Only this exact process's exit is evidence, never a replacement generation.
                    return if confirmed {
                        Ok(())
                    } else {
                        Err(agent_not_stopped("unpublished workflow provider session isolation was not confirmed"))
                    };
                }
            }
        }
    }
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Completes local teardown once the original unpublished provider is confirmed isolated.
    /// A concurrent project or worktree cascade may already have removed its durable session.
    pub async fn discard_isolated_workflow_session(
        &self,
        session_id: &SessionId,
    ) -> Result<(), RuntimeError> {
        match self
            .discard_unpublished_workflow_node_session(session_id)
            .await
        {
            Err(error)
                if matches!(
                    error.public_error(),
                    ora_contracts::PublicError::SessionNotFound(_)
                ) =>
            {
                let _lifecycle = self.inner.lifecycle.lock().await;
                self.actors_write()?.remove(session_id);
                self.unpublished_workflow_sessions_write()?
                    .remove(session_id);
                if let Err(error) = ora_history::remove_session_history(
                    &self.inner.sessions_root,
                    session_id.as_ref(),
                ) {
                    ora_warn!(%session_id, %error, "failed to remove isolated session history file");
                }
                Ok(())
            }
            result => result,
        }
    }

    /// Whether the workflow attempt still owns an unpublished provider binding.
    pub fn is_unpublished_workflow_session(
        &self,
        session_id: &SessionId,
    ) -> Result<bool, RuntimeError> {
        self.inner
            .unpublished_workflow_sessions
            .read()
            .map(|sessions| sessions.contains_key(session_id))
            .map_err(|_| runtime_unavailable())
    }
    /// A failed or timed-out set_config_option cannot authorize sending on the old model.
    pub fn workflow_model_unconfirmed(&self, id: &SessionId) -> bool {
        self.inner
            .unpublished_workflow_sessions
            .read()
            .map_or(true, |sessions| {
                sessions
                    .get(id)
                    .is_none_or(|provider| provider.model_unconfirmed)
            })
    }
    pub(super) fn remember_unpublished_provider(
        &self,
        session_id: &SessionId,
        connection: &RuntimeConnection,
        agent_session_id: &str,
        model_unconfirmed: bool,
    ) -> Result<(), RuntimeError> {
        self.unpublished_workflow_sessions_write()?.insert(
            session_id.clone(),
            UnpublishedProvider {
                connection: connection.clone(),
                session_id: agent_session_id.to_owned(),
                model_unconfirmed,
            },
        );
        Ok(())
    }
    /// Confirms the unpublished provider's session closure or original process exit before the
    /// workflow driver releases its stop fence. Published sessions use their normal stop path.
    pub async fn confirm_unpublished_workflow_session_isolation(
        &self,
        session_id: &SessionId,
    ) -> Result<(), RuntimeError> {
        let provider = self
            .inner
            .unpublished_workflow_sessions
            .read()
            .map_err(|_| runtime_unavailable())?
            .get(session_id)
            .cloned();
        if let Some(provider) = provider {
            provider.confirm_isolated().await?;
        }
        Ok(())
    }
}
