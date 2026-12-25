//! Tools the host itself serves to the agents of some sessions.
//!
//! The runtime delivers them, says when a turn begins and ends, and tells the agent what the host
//! wants it to know. What the tools do is the host's own business.

use crate::end_cause::{PromptEndCause, PromptEndReport};
use crate::error::RuntimeError;
use crate::host::AgentRuntimeHost;
use crate::host_calls::{HostCallSink, HostCalls, HostToolNames};
use agent_client_protocol_schema::v1::{ContentBlock, McpServer, TextContent};
use ora_domain::{SessionId, WorkspaceId};
use std::future::Future;
use uuid::Uuid;

/// Who began a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOrigin {
    /// Somebody sent a message.
    Message,
    /// The host, only to pass on its news.
    Host,
}

/// What the host tells the agent along with a message, or without one.
#[derive(Debug, Clone, PartialEq)]
pub struct HostNews {
    /// Everything as one text for the agent.
    pub text: String,
    /// The same as the conversation keeps it, one block for each piece.
    pub recorded: Vec<ContentBlock>,
}

/// Why the servers of a session are asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// For an agent that begins, or that is set up again after its last one was given up.
    NewAgent,
    /// For the agent that runs already. It must be able to go on with what it has.
    SameAgent,
}

/// The servers of one session and how long its agent may use them.
#[derive(Debug, Default)]
pub struct ServedTools {
    pub servers: Vec<McpServer>,
    pub access: ToolAccess,
}

/// Dropped as soon as the agent it was granted to is gone, which ends the access.
#[derive(Default)]
pub struct ToolAccess(Option<Box<dyn FnOnce() + Send + Sync>>);

impl ToolAccess {
    /// `end` is called when the access is over. It must not block.
    pub fn until(end: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(end)))
    }
}

impl std::fmt::Debug for ToolAccess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("ToolAccess")
            .field(&self.0.is_some())
            .finish()
    }
}

impl Drop for ToolAccess {
    fn drop(&mut self) {
        if let Some(end) = self.0.take() {
            end();
        }
    }
}

/// The host's tools for its sessions. A session that gets none is not affected in any way.
///
/// Except for those that return futures, the methods are called from inside session actors and
/// must not block.
pub trait HostTools: Clone + Send + Sync + 'static {
    /// The servers of one session, asked for before every ACP setup of its agent.
    ///
    /// They are not optional: the session does not start when this fails, nor when its agent
    /// cannot use HTTP servers. The access that comes with them is kept until the agent is gone;
    /// for [`Delivery::SameAgent`] the one it has goes on.
    fn servers(
        &self,
        _session: &SessionId,
        _workspace: &WorkspaceId,
        _delivery: Delivery,
    ) -> impl Future<Output = Result<ServedTools, RuntimeError>> + Send {
        async { Ok(ServedTools::default()) }
    }

    /// What the agent has to know before it does anything. Asked for before the first message of
    /// every new agent context: a new agent, a restarted one, or one that compacted its context.
    /// It is sent with that message and is not part of the recorded conversation.
    fn introduction(&self, _session: &SessionId) -> impl Future<Output = Option<String>> + Send {
        async { None }
    }

    /// What became of the agent's earlier calls, or is still going on. Asked for before every
    /// message, and again when the same message is sent another time, which then carries only the
    /// latest answer. Unlike the introduction it becomes part of the conversation.
    fn news(
        &self,
        _session: &SessionId,
        _turn: &str,
    ) -> impl Future<Output = Option<HostNews>> + Send {
        async { None }
    }

    /// A turn is about to be sent. Whatever the tools are asked from now on belongs to it and is
    /// shown through `calls`. `None` if the session has no tools of the host.
    fn turn_began(
        &self,
        _session: &SessionId,
        _turn: &str,
        _origin: TurnOrigin,
        _calls: HostCallSink,
    ) -> Option<HostToolNames> {
        None
    }

    /// The turn is over. `cause` is `None` if nobody knows why.
    fn turn_ended(&self, _session: &SessionId, _turn: &str, _cause: Option<PromptEndCause>) {}
}

/// A host without tools of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoHostTools;

impl HostTools for NoHostTools {}

/// Name of the host HTTP MCP server that delivers the node-handoff tool.
const HANDOFF_MCP_SERVER_NAME: &str = "ora-workflow-handoff";

/// Keeps only the host MCP servers this connection can actually serve.
///
/// The handoff endpoint needs HTTP MCP, so an agent that does not advertise it must never be handed
/// the tool (ADR D2.3). Every path that delivers host servers goes through here — `session/new`,
/// the `session/load` restore and a live MCP refresh — so the rule has one source.
fn supported_host_mcp_servers(servers: Vec<McpServer>, http_mcp_supported: bool) -> Vec<McpServer> {
    servers
        .into_iter()
        .filter(|server| match server {
            McpServer::Http(http) => http.name != HANDOFF_MCP_SERVER_NAME || http_mcp_supported,
            _ => true,
        })
        .collect()
}

/// Everything the host serves to one session: the servers of its workflow role and its own tools.
pub(crate) async fn session_servers<H: AgentRuntimeHost>(
    workflow_servers: Vec<McpServer>,
    tools: &H::Tools,
    session: &SessionId,
    workspace: &WorkspaceId,
    http_mcp_supported: bool,
    delivery: Delivery,
) -> Result<ServedTools, RuntimeError> {
    let mut servers = supported_host_mcp_servers(workflow_servers, http_mcp_supported);
    let own = tools.servers(session, workspace, delivery).await?;
    if !own.servers.is_empty() && !http_mcp_supported {
        return Err(crate::support::host_tools_unsupported());
    }
    servers.extend(own.servers);
    Ok(ServedTools {
        servers,
        access: own.access,
    })
}

/// The host's tools as one session uses them.
pub(crate) struct SessionTools<T> {
    pub(crate) tools: T,
    /// Whether the agent's present context holds what the tools want it to know.
    pub(crate) introduced: bool,
    pub(crate) calls: HostCalls,
    /// The name of the latest turn.
    turn: String,
    /// The news in the message that was sent last.
    sent_news: Option<String>,
}

impl<T: HostTools> SessionTools<T> {
    pub(crate) fn new(tools: T) -> Self {
        Self {
            tools,
            introduced: false,
            calls: HostCalls::default(),
            turn: String::new(),
            sent_news: None,
        }
    }

    /// What the next message has to carry, unless the agent knows it already.
    pub(crate) async fn introduction(&self, session: &SessionId) -> Option<String> {
        if self.introduced {
            return None;
        }
        self.tools.introduction(session).await
    }

    /// What the next message carries besides the words of its author.
    pub(crate) async fn news(&mut self, session: &SessionId) -> Option<HostNews> {
        let news = self.tools.news(session, &self.turn).await;
        self.sent_news = news.as_ref().map(|news| news.text.clone());
        news
    }

    /// Replaces the news in a message that is sent once more. Meanwhile the agent may have started
    /// something, and without hearing of it would start it again.
    pub(crate) async fn renew_news(&mut self, session: &SessionId, prompt: &mut Vec<ContentBlock>) {
        let old = self.sent_news.take().and_then(|old| {
            let is_old =
                |block: &ContentBlock| matches!(block, ContentBlock::Text(text) if text.text == old);
            prompt.iter().position(is_old)
        });
        match (self.news(session).await, old) {
            (Some(news), Some(old)) => {
                prompt[old] = ContentBlock::Text(TextContent::new(news.text));
            }
            (Some(news), None) => {
                let blocks = std::mem::take(prompt);
                *prompt = crate::skill_catalog::insert_catalog_block(
                    blocks, news.text, /*user_start_index*/ 0,
                );
            }
            // A message of nothing else stays as it is.
            (None, Some(old)) if prompt.len() > 1 => {
                prompt.remove(old);
            }
            (None, _) => {}
        }
    }

    /// Names a turn that is about to be sent. It lasts as long as the returned value.
    pub(crate) fn begin_turn(
        &mut self,
        session: &SessionId,
        origin: TurnOrigin,
        report: &PromptEndReport,
    ) -> HostTurn<T> {
        let turn = Uuid::new_v4().to_string();
        let calls = self.calls.begin_turn();
        self.calls
            .serve(self.tools.turn_began(session, &turn, origin, calls));
        self.turn.clone_from(&turn);
        HostTurn {
            tools: self.tools.clone(),
            session: session.clone(),
            turn,
            report: report.clone(),
        }
    }
}

/// Tells the tools about the end of a turn, however it ends.
pub(crate) struct HostTurn<T: HostTools> {
    tools: T,
    session: SessionId,
    turn: String,
    report: PromptEndReport,
}

impl<T: HostTools> Drop for HostTurn<T> {
    fn drop(&mut self) {
        self.tools
            .turn_ended(&self.session, &self.turn, self.report.recorded());
    }
}

#[cfg(test)]
mod tests {
    use agent_client_protocol_schema::v1::{McpServer, McpServerHttp};
    use pretty_assertions::assert_eq;

    /// The handoff endpoint reaches an agent only when its connection advertises HTTP MCP.
    #[test]
    fn host_servers_drop_the_handoff_endpoint_without_http_mcp() {
        let servers = vec![
            McpServer::Http(McpServerHttp::new(
                super::HANDOFF_MCP_SERVER_NAME.to_string(),
                "https://127.0.0.1:1/mcp/handoff/token",
            )),
            McpServer::Http(McpServerHttp::new(
                "ora-workflow-completion".to_string(),
                "https://127.0.0.1:1/mcp/completion/token",
            )),
        ];
        let names = |servers: Vec<McpServer>| -> Vec<String> {
            servers
                .into_iter()
                .map(|server| match server {
                    McpServer::Http(http) => http.name,
                    other => format!("{other:?}"),
                })
                .collect()
        };
        assert_eq!(
            names(super::supported_host_mcp_servers(
                servers.clone(),
                /*http_mcp_supported*/ false
            )),
            vec!["ora-workflow-completion".to_string()]
        );
        assert_eq!(
            names(super::supported_host_mcp_servers(
                servers, /*http_mcp_supported*/ true
            )),
            vec![
                super::HANDOFF_MCP_SERVER_NAME.to_string(),
                "ora-workflow-completion".to_string()
            ]
        );
    }
}
