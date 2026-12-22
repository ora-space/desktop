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
use tokio::time::timeout;

#[derive(Clone)]
pub(super) struct UnpublishedProvider {
    pub(super) connection: RuntimeConnection,
    pub(super) session_id: String,
}

impl UnpublishedProvider {
    async fn confirm_isolated(&self) -> Result<(), RuntimeError> {
        let connection = &self.connection;
        if connection.close_session_supported {
            let closed = timeout(
                CANCELLATION_GRACE,
                connection.client.request::<_, CloseSessionResponse>(
                    AGENT_METHOD_NAMES.session_close,
                    &CloseSessionRequest::new(self.session_id.clone()),
                ),
            )
            .await;
            if matches!(closed, Ok(Ok(_))) {
                return Ok(());
            }
        }
        if connection.delete_session_supported {
            let deleted = timeout(
                CANCELLATION_GRACE,
                connection.client.request::<_, DeleteSessionResponse>(
                    AGENT_METHOD_NAMES.session_delete,
                    &DeleteSessionRequest::new(self.session_id.clone()),
                ),
            )
            .await;
            if matches!(deleted, Ok(Ok(_))) {
                return Ok(());
            }
        }
        // Providers without either optional operation can only detach the unprompted route.
        if !connection.close_session_supported && !connection.delete_session_supported {
            return Ok(());
        }
        ora_warn!(agent_session_id = %self.session_id, "unpublished workflow provider close was not confirmed; awaiting original process exit");
        // A runtime with unanswered close/delete may remain live. Do not stop its sibling
        // sessions, and do not accept a replacement generation or a local row deletion as proof.
        // The workflow's existing bounded cancel receipt retains this late evidence.
        if connection.runtime.wait_for_confirmed_exit().await {
            Ok(())
        } else {
            Err(agent_not_stopped(
                "unpublished workflow provider session isolation was not confirmed",
            ))
        }
    }
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    pub(super) fn remember_unpublished_provider(
        &self,
        session_id: &SessionId,
        connection: &RuntimeConnection,
        agent_session_id: &str,
    ) -> Result<(), RuntimeError> {
        self.unpublished_workflow_sessions_write()?.insert(
            session_id.clone(),
            UnpublishedProvider {
                connection: connection.clone(),
                session_id: agent_session_id.to_owned(),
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
