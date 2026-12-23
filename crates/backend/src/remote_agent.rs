//! Agents whose project is on a server: the tools they get and what they are told about it.

mod card;
mod operation_view;
#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock};

use agent_client_protocol_schema::v1::{HttpHeader, McpServer, McpServerHttp};
use ora_agent_runtime::{HostCallSink, HostToolNames, HostTools, PromptEndCause, RuntimeError};
use ora_contracts::{EmptyErrorParams, LOCAL_CALL_META_KEY, PublicError};
use ora_db::RepositoryPool;
use ora_domain::{RemoteConnectionId, SessionId, WorkspaceId};
use ora_logging::ora_warn;
use ora_remote::HelperLink;
use ora_remote_protocol::RemotePath;
use ora_remote_tools::{SERVER_NAME, Servers, SessionSpec, Tool, ToolServer};
use tokio::sync::OnceCell;

use crate::remote_connection::RemoteConnections;
use crate::repository_work::spawn_repository_work;
use crate::task::workspace_execution;
use crate::workspace::WorkspaceExecution;
use crate::{BackendError, ErrorClassification};
use card::TurnCards;

/// How calls of the tools are told from those of the agent's own, which act on this computer.
const TOOL_NAMES: HostToolNames = HostToolNames {
    names: &NAMES,
    other_tool_key: LOCAL_CALL_META_KEY,
};
const NAMES: [&str; Tool::ALL.len()] = {
    let mut names = [""; Tool::ALL.len()];
    let mut index = 0;
    while index < names.len() {
        names[index] = Tool::ALL[index].name();
        index += 1;
    }
    names
};

/// Gives the sessions of server projects their tools. Other sessions are left alone.
#[derive(Clone)]
pub(crate) struct RemoteAgents(Arc<Inner>);

struct Inner {
    pool: RepositoryPool,
    /// Opened by the host after the runtime that needs them here.
    connections: OnceLock<RemoteConnections>,
    /// Started by the first session that needs it.
    server: OnceCell<ToolServer<SavedServers>>,
}

/// The saved connections as the tools see them.
struct SavedServers(RemoteConnections);

impl Servers for SavedServers {
    async fn name(&self, id: &RemoteConnectionId) -> String {
        match self.0.get(id.as_ref()).await {
            Ok(connection) => connection.name,
            // The session may outlive its connection for a moment while both are deleted.
            Err(_) => "deleted server".to_owned(),
        }
    }

    fn link(&self, id: &RemoteConnectionId) -> Option<HelperLink> {
        self.0.link(id)
    }
}

/// The session is refused instead of started without tools: its agent would work on this computer.
fn tools_unavailable(context: impl Into<String>) -> BackendError {
    BackendError::new(
        ErrorClassification::HostUnavailable,
        PublicError::RemoteToolsUnavailable(EmptyErrorParams {}),
        context,
    )
}

impl RemoteAgents {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self(Arc::new(Inner {
            pool,
            connections: OnceLock::new(),
            server: OnceCell::new(),
        }))
    }

    /// Hands over the application's connections once they are open.
    pub(crate) fn attach(&self, connections: RemoteConnections) {
        let _ = self.0.connections.set(connections);
    }

    async fn server(&self) -> Result<&ToolServer<SavedServers>, BackendError> {
        let connections = self.0.connections.get();
        let connections = connections
            .ok_or_else(|| tools_unavailable("the SSH connections have not been opened"))?;
        self.0
            .server
            .get_or_try_init(|| {
                ToolServer::start(
                    SavedServers(connections.clone()),
                    connections.operations().clone(),
                )
            })
            .await
            .map_err(|error| tools_unavailable(format!("the tools cannot be served: {error}")))
    }

    async fn serve(
        &self,
        session: &SessionId,
        workspace: &WorkspaceId,
    ) -> Result<Vec<McpServer>, BackendError> {
        let (pool, workspace) = (self.0.pool.clone(), workspace.clone());
        let execution =
            spawn_repository_work(move || workspace_execution(&pool, &workspace)).await?;
        let WorkspaceExecution::Remote(workspace) = execution else {
            return Ok(Vec::new());
        };
        let project = RemotePath::new(workspace.root.as_str())
            .map_err(|error| BackendError::internal("the project path is unusable", error))?;
        let endpoint = self.server().await?.open(SessionSpec {
            session: session.clone(),
            connection: workspace.connection_id,
            project,
        });
        let authorization = HttpHeader::new("Authorization", format!("Bearer {}", endpoint.token));
        Ok(vec![McpServer::Http(
            McpServerHttp::new(SERVER_NAME, endpoint.url).headers(vec![authorization]),
        )])
    }
}

impl HostTools for RemoteAgents {
    async fn servers(
        &self,
        session: &SessionId,
        workspace: &WorkspaceId,
    ) -> Result<Vec<McpServer>, RuntimeError> {
        Ok(self.serve(session, workspace).await?)
    }

    async fn introduction(&self, session: &SessionId) -> Option<String> {
        self.0.server.get()?.begin_context(session).await
    }

    fn turn_began(
        &self,
        session: &SessionId,
        turn: &str,
        calls: HostCallSink,
    ) -> Option<HostToolNames> {
        let cards = TurnCards::new(calls);
        let reports = Arc::new(move |report| cards.show(&report));
        let server = self.0.server.get()?;
        server
            .begin_turn(session, turn.to_owned(), reports)
            .then_some(TOOL_NAMES)
    }

    /// Only a stop by the user ends what the turn started. Anything else, such as a lost agent,
    /// leaves the commands alone, and their results are still wanted.
    fn turn_ended(&self, session: &SessionId, turn: &str, cause: Option<PromptEndCause>) {
        let (Some(connections), Some(PromptEndCause::UserStopped)) =
            (self.0.connections.get(), cause)
        else {
            return;
        };
        let operations = connections.operations().clone();
        let (session, turn) = (session.clone(), turn.to_owned());
        // Without a runtime Ora is exiting, and commands go on when Ora exits.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            if let Err(error) = operations.stop_turn(&session, &turn).await {
                ora_warn!(session_id = %session, error = %error, "remote commands of a stopped turn were not stopped");
            }
        });
    }
}
