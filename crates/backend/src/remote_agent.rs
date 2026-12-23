//! Agents whose project is on a server: the tools they get and what they are told about it.

mod card;
mod follow_up;
mod operation_view;
mod starter;
#[cfg(test)]
mod tests;
mod view;

use std::sync::{Arc, OnceLock};

use agent_client_protocol_schema::v1::{
    ContentBlock, HttpHeader, McpServer, McpServerHttp, Meta, TextContent,
};
use ora_agent_runtime::{
    HostCallSink, HostNews, HostToolNames, HostTools, PromptEndCause, RuntimeError, TurnOrigin,
};
use ora_contracts::{
    AppEvent, EmptyErrorParams, LOCAL_CALL_META_KEY, PublicError, REMOTE_NEWS_META_KEY, RemoteNews,
};
use ora_db::RepositoryPool;
use ora_domain::{RemoteConnectionId, SessionId, WorkspaceId};
use ora_logging::ora_warn;
use ora_remote::HelperLink;
use ora_remote_protocol::RemotePath;
use ora_remote_tools::{NewsItem, Occasion, SERVER_NAME, Servers, SessionSpec, Tool, ToolServer};
use tokio::sync::OnceCell;

use crate::agent_runtime::LateRuntimeHandle;
use crate::app_event::AppEventPublisher;
use crate::remote_connection::RemoteConnections;
use crate::repository_work::spawn_repository_work;
use crate::task::workspace_execution;
use crate::workspace::WorkspaceExecution;
use crate::{BackendError, ErrorClassification};
use card::TurnCards;
use follow_up::FollowUps;
use operation_view::operation_view;
use starter::RuntimeTurns;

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

/// Gives the sessions of server projects their tools, and their agents the results that come later.
/// Other sessions are left alone.
#[derive(Clone)]
pub struct RemoteAgents(Arc<Inner>);

struct Inner {
    pool: RepositoryPool,
    /// Opened by the host after the runtime that needs them here.
    connections: OnceLock<RemoteConnections>,
    follow_ups: OnceLock<FollowUps>,
    events: AppEventPublisher,
    runtime: LateRuntimeHandle,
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
    /// For tests in which no agent ever goes on by itself.
    #[cfg(test)]
    pub(crate) fn unattached(pool: RepositoryPool) -> Self {
        let events = crate::AppEventHub::new().publisher();
        Self::new(pool, events, LateRuntimeHandle::default())
    }

    pub(crate) fn new(
        pool: RepositoryPool,
        events: AppEventPublisher,
        runtime: LateRuntimeHandle,
    ) -> Self {
        Self(Arc::new(Inner {
            pool,
            connections: OnceLock::new(),
            follow_ups: OnceLock::new(),
            events,
            runtime,
            server: OnceCell::new(),
        }))
    }

    /// Hands over the application's connections once they are open.
    pub(crate) fn attach(&self, connections: RemoteConnections) {
        let turns = RuntimeTurns(self.0.runtime.clone());
        let follow_ups = FollowUps::new(connections.operations().clone(), turns);
        let _ = self.0.follow_ups.set(follow_ups);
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
        origin: TurnOrigin,
        calls: HostCallSink,
    ) -> Option<HostToolNames> {
        let cards = TurnCards::new(calls);
        let reports = Arc::new(move |report| cards.show(&report));
        let server = self.0.server.get()?;
        if !server.begin_turn(session, turn.to_owned(), reports) {
            return None;
        }
        if let Some(follow_ups) = self.0.follow_ups.get() {
            follow_ups.turn_began(session, turn, origin);
        }
        if origin == TurnOrigin::Host {
            self.0.events.try_publish(AppEvent::SessionTurnStarted {
                session_id: session.to_string(),
            });
        }
        Some(TOOL_NAMES)
    }

    async fn news(&self, session: &SessionId, turn: &str) -> Option<HostNews> {
        let (server, follow_ups) = (self.0.server.get()?, self.0.follow_ups.get()?);
        let (origin, again) = follow_ups.message(session);
        let occasion = match origin {
            TurnOrigin::Message => Occasion::Message,
            TurnOrigin::Host => Occasion::NewsOnly,
        };
        let news = server.news(session, &again, occasion).await?;
        let finished = news.items.iter().map(|item| &item.operation);
        let finished = finished.filter(|operation| operation.outcome().is_some());
        let told = finished.clone().map(|operation| operation.id.clone());
        follow_ups.carries(session, turn, told.collect());
        // The agent may write and run commands as soon as it can read about unknown outcomes. All
        // others count as told when the turn has ended well.
        let unknown = finished.filter(|operation| operation.is_unknown());
        let unknown: Vec<_> = unknown.map(|operation| operation.id.clone()).collect();
        if !unknown.is_empty() {
            let operations = self.0.connections.get()?.operations();
            if let Err(error) = operations.mark_told(session, &unknown).await {
                ora_warn!(session_id = %session, error = %error, "it was not recorded what the agent knows");
            }
        }
        let recorded = news
            .items
            .into_iter()
            .map(|item| news_block(&news.server, item))
            .collect();
        Some(HostNews {
            text: news.text,
            recorded,
        })
    }

    /// Only a stop by the user ends what the turn started. Anything else, such as a lost agent,
    /// leaves the commands alone, and their results are still wanted.
    fn turn_ended(&self, session: &SessionId, turn: &str, cause: Option<PromptEndCause>) {
        let (Some(connections), Some(follow_ups)) =
            (self.0.connections.get(), self.0.follow_ups.get())
        else {
            return;
        };
        let operations = connections.operations().clone();
        if !follow_ups.knows(session) {
            return;
        }
        let (this, follow_ups) = (self.clone(), follow_ups.clone());
        let (session, turn) = (session.clone(), turn.to_owned());
        // Without a runtime Ora is exiting, and commands go on when Ora exits.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            if cause == Some(PromptEndCause::UserStopped)
                && let Err(error) = operations.stop_turn(&session, &turn).await
            {
                ora_warn!(session_id = %session, error = %error, "remote commands of a stopped turn were not stopped");
            }
            follow_ups.turn_ended(&session, &turn, cause).await;
            this.tell_changed(&session);
        });
    }
}

/// One piece of news as the conversation keeps it.
fn news_block(server: &str, item: NewsItem) -> ContentBlock {
    let news = RemoteNews {
        server: server.to_owned(),
        operation: operation_view(&item.operation),
        output: item.output,
    };
    let mut meta = Meta::new();
    if let Ok(news) = serde_json::to_value(news) {
        meta.insert(REMOTE_NEWS_META_KEY.to_owned(), news);
    }
    ContentBlock::Text(TextContent::new(item.text).meta(meta))
}
