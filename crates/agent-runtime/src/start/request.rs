//! Correlation, inactivity monitoring and late cleanup for provider session creation.

use crate::RuntimeError;
use crate::host::SkillCatalogEntry;
use crate::support::{agent_timed_out, map_session_new_error};
use agent_client_protocol_schema::v1::{
    AGENT_METHOD_NAMES, McpServer, NewSessionRequest, NewSessionResponse,
};
use ora_acp::{AcpClient, AcpTransport, ReadOrder};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Sends one `session/new` and waits under an inactivity deadline that setup traffic rearms.
///
/// The ACP session-setup sequence has the agent connect the delivered MCP servers before it
/// answers, so the deadline is inactivity, not a total budget: notifications the agent emits
/// while it works — buffered until the response reveals their provider session id — prove it is
/// alive and rearm the window, while an agent that stays silent past the window fails with
/// `agent_timed_out` instead of holding the create forever. A request that delivers servers gets
/// a wider window, because connecting them is exactly the slow part of a conforming setup.
#[allow(clippy::too_many_arguments)]
pub(super) async fn await_session_new<T: AcpTransport, G: Send + 'static>(
    client: &AcpClient<T>,
    cwd: &Path,
    servers: Vec<McpServer>,
    additional_directories_supported: bool,
    extra_read_roots: Vec<PathBuf>,
    skill_entries: &[SkillCatalogEntry],
    setup: &crate::routing::SetupRegistration,
    window: Duration,
    own: impl FnOnce(String) -> G + Send + 'static,
) -> Result<(NewSessionResponse, ReadOrder, G), RuntimeError> {
    let params = crate::skill_catalog::apply_skill_setup(
        NewSessionRequest::new(cwd).mcp_servers(servers),
        additional_directories_supported,
        extra_read_roots,
        skill_entries,
    );
    // Keep only accepted writes alive after timeout. Dropping this future
    // while waiting for writer capacity withdraws the unqueued request.
    let request = async move {
        let answer = client
            .send_direct_request::<_, NewSessionResponse>(AGENT_METHOD_NAMES.session_new, &params)
            .await
            .map_err(map_session_new_error)?;
        tokio::spawn(async move {
            let (response, order) = answer.await.map_err(map_session_new_error)?;
            let release = own(response.session_id.to_string());
            Ok((response, order, release))
        })
        .await
        .unwrap_or_else(|_| {
            Err(crate::support::runtime_unavailable_because(
                "agent setup stopped",
            ))
        })
    };
    tokio::pin!(request);
    let failed = async {
        match setup.failure.clone() {
            Some(mut signal) => {
                let _ = signal.changed().await;
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(failed);
    let inactivity = tokio::time::sleep_until(tokio::time::Instant::now() + window);
    tokio::pin!(inactivity);
    loop {
        tokio::select! {
            biased;
            () = &mut failed => return Err(crate::support::runtime_unavailable_because("agent setup identity capacity exceeded")),
            response = &mut request => return response,
            () = setup.activity().wait() => {
                inactivity.as_mut().reset(tokio::time::Instant::now() + window);
            }
            () = &mut inactivity => {
                return Err(agent_timed_out("agent CLI session creation timed out"));
            }
        }
    }
}
