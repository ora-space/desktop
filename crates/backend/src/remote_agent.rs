//! Agents whose project is on a server: the tools they get and what they are told about it.

mod card;
mod deleted;
mod follow_up;
mod missed;
mod operation_view;
mod skill_loads;
mod starter;
mod tasks;
#[cfg(test)]
mod tests;
mod view;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use agent_client_protocol_schema::v1::{
    ContentBlock, HttpHeader, McpServer, McpServerHttp, Meta, TextContent,
};
use ora_agent_runtime::{
    Delivery, HostCallSink, HostNews, HostToolNames, HostTools, PromptEndCause, RuntimeError,
    ServedTools, ToolAccess, TurnOrigin,
};
use ora_application::Clock as _;
use ora_contracts::{
    AppEvent, EmptyErrorParams, LOCAL_CALL_META_KEY, PublicError, REMOTE_NEWS_META_KEY,
    RemoteMissedCall as MissedCallView, RemoteNews, RemoteNewsTopic,
};
use ora_db::{RepositoryPool, SqliteWorkspaceRepository};
use ora_domain::{RemoteConnectionId, RemoteMissedCall, SessionId, WorkspaceId};
use ora_logging::ora_warn;
use ora_remote::{CallError, HelperLink};
use ora_remote_operations::Operation;
use ora_remote_protocol::RemotePath;
use ora_remote_tools::{
    CallRefusal, CallReport, CallSubject, InstructionsProblem, NewsItem, NewsTopic, Occasion, Owed,
    SERVER_NAME, Servers, SessionSpec, SkillPackage, SkillProblem, Skills, Standing, Tool,
    ToolServer, UploadProgress, upload,
};
use tokio::sync::{OnceCell, watch};

use crate::agent_runtime::LateRuntimeHandle;
use crate::app_event::AppEventPublisher;
use crate::clock::SystemClock;
use crate::remote_connection::RemoteConnections;
use crate::repository_work::spawn_repository_work;
use crate::server_skills::ServerSkills;
use crate::task::remote_workspace;
use crate::{BackendError, ErrorClassification};
use card::{TurnCards, remote_tool};
pub(crate) use deleted::refuse_deleted_connection;
use follow_up::FollowUps;
use missed::{MissedCalls, missed_call};
use operation_view::operation_view;
use skill_loads::SkillLoads;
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
    skills: ServerSkills,
    /// Opened by the host after the runtime that needs them here.
    connections: OnceLock<RemoteConnections>,
    follow_ups: OnceLock<FollowUps>,
    events: AppEventPublisher,
    runtime: LateRuntimeHandle,
    last_usable: LastUsable,
    skill_loads: SkillLoads,
    /// Started by the first session that needs it.
    server: OnceCell<ToolServer<SavedServers>>,
}

/// The count of the person's turns when each server could last be used. If it is still the same
/// when a connection is up again, nobody had to help.
#[derive(Clone, Default)]
struct LastUsable(Arc<Mutex<HashMap<RemoteConnectionId, u64>>>);

impl LastUsable {
    /// Zero, like the count itself, for a server that could not be used since Ora was started.
    fn get(&self, id: &RemoteConnectionId) -> u64 {
        self.counts().get(id).copied().unwrap_or_default()
    }

    fn replace(&self, id: &RemoteConnectionId, turns: u64) {
        self.counts().insert(id.clone(), turns);
    }

    fn counts(&self) -> MutexGuard<'_, HashMap<RemoteConnectionId, u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How often it was the person's turn so far. A connection that is gone has none.
async fn person_turns(connections: &RemoteConnections, id: &RemoteConnectionId) -> u64 {
    match connections.status(id).await {
        Ok(status) => status.borrow().person_turns,
        Err(_) => 0,
    }
}

/// The saved connections and the installed skills as the tools see them.
struct SavedServers {
    connections: RemoteConnections,
    last_usable: LastUsable,
    skills: ServerSkills,
}

impl Servers for SavedServers {
    async fn name(&self, id: &RemoteConnectionId) -> String {
        match self.connections.get(id.as_ref()).await {
            Ok(connection) => connection.name,
            // A session stays when its connection is deleted.
            Err(_) => "deleted server".to_owned(),
        }
    }

    fn link(&self, id: &RemoteConnectionId) -> Option<HelperLink> {
        self.connections.link(id)
    }

    async fn standing(&self, id: &RemoteConnectionId) -> Standing {
        match self.connections.status(id).await {
            Ok(status) => Standing::of(&status.borrow(), self.last_usable.get(id)),
            // Its sessions stay when a connection is deleted, and one of them may be running.
            Err(_) => Standing::deleted(),
        }
    }
}

impl Skills for SavedServers {
    async fn package(&self, id: &str) -> Result<SkillPackage, SkillProblem> {
        let (skills, id) = (self.skills.clone(), id.to_owned());
        let reading = tokio::task::spawn_blocking(move || skills.package(&id));
        reading.await.unwrap_or_else(|error| {
            Err(SkillProblem::Unreadable {
                name: None,
                detail: format!("reading it failed inside Ora: {error}"),
            })
        })
    }

    async fn deliver(
        &self,
        link: &HelperLink,
        package: &SkillPackage,
        progress: &watch::Sender<Option<UploadProgress>>,
    ) -> Result<RemotePath, CallError> {
        upload(link, package, progress).await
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
        let skills = ServerSkills::new(pool.clone(), std::path::Path::new("no-skills"));
        let events = crate::AppEventHub::new().publisher();
        Self::new(pool, skills, events, LateRuntimeHandle::default())
    }

    pub(crate) fn new(
        pool: RepositoryPool,
        skills: ServerSkills,
        events: AppEventPublisher,
        runtime: LateRuntimeHandle,
    ) -> Self {
        Self(Arc::new(Inner {
            pool,
            skills,
            connections: OnceLock::new(),
            follow_ups: OnceLock::new(),
            events,
            runtime,
            last_usable: LastUsable::default(),
            skill_loads: SkillLoads::default(),
            server: OnceCell::new(),
        }))
    }

    /// Hands over the application's connections once they are open.
    pub(crate) fn attach(&self, connections: RemoteConnections) {
        let operations = connections.operations().clone();
        let turns = RuntimeTurns {
            runtime: self.0.runtime.clone(),
            connections: connections.clone(),
            last_usable: self.0.last_usable.clone(),
        };
        let missed = MissedCalls::new(self.0.pool.clone());
        let follow_ups = FollowUps::new(operations, missed, turns);
        let _ = self.0.follow_ups.set(follow_ups);
        let _ = self.0.connections.set(connections);
    }

    /// Remembers a call that was not carried out for want of a connection, until the agent has
    /// made it or knows that it can.
    fn note(&self, session: &SessionId, connection: &RemoteConnectionId, report: &CallReport) {
        let (Some(follow_ups), Some(end)) = (self.0.follow_ups.get(), &report.end) else {
            return;
        };
        // What became of an operation is told anyway.
        if matches!(report.subject, CallSubject::Operation { .. }) {
            return;
        }
        let key = report.key();
        let is_changed = match end.refusal {
            Some(CallRefusal::Disconnected | CallRefusal::Checking) => {
                let call = RemoteMissedCall {
                    key,
                    connection_id: connection.clone(),
                    tool: report.tool.name().to_owned(),
                    subject: report.summary(),
                    missed_at: SystemClock.now_timestamp_millis(),
                };
                follow_ups.missed(session, call, end.resumes);
                true
            }
            Some(CallRefusal::UnknownOutcomes | CallRefusal::Stopped | CallRefusal::Rejected)
            | None => follow_ups.made(session, &key),
        };
        if is_changed {
            let (follow_ups, session) = (follow_ups.clone(), session.clone());
            tokio::spawn(async move { follow_ups.settle_missed(&session).await });
        }
    }

    /// Tells the frontend when a call has found out more about the project's instructions.
    fn note_instructions(
        &self,
        session: &SessionId,
        known: &Mutex<Option<InstructionsProblem>>,
        report: &CallReport,
    ) {
        let (Some(server), Some(_)) = (self.0.server.get(), &report.end) else {
            return;
        };
        let problem = server.instructions_problem(session);
        let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
        if *known != problem {
            *known = problem;
            self.tell_changed(session);
        }
    }

    /// Tells the frontend when the agent goes on without a command. Nothing changes on record then.
    fn note_handed_over(&self, session: &SessionId, report: &CallReport) {
        let is_running = |operation: &Operation| operation.outcome().is_none();
        if report.tool == Tool::Exec
            && report.end.is_some()
            && report.operation.as_ref().is_some_and(is_running)
        {
            self.tell_changed(session);
        }
    }

    async fn server(&self) -> Result<&ToolServer<SavedServers>, BackendError> {
        let connections = self.0.connections.get();
        let connections = connections
            .ok_or_else(|| tools_unavailable("the SSH connections have not been opened"))?;
        self.0
            .server
            .get_or_try_init(|| {
                ToolServer::start(
                    SavedServers {
                        connections: connections.clone(),
                        last_usable: self.0.last_usable.clone(),
                        skills: self.0.skills.clone(),
                    },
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
        delivery: Delivery,
    ) -> Result<ServedTools, BackendError> {
        let is_served = || self.0.server.get()?.connection(session);
        // An agent that runs without the tools is on this computer. Nothing else is asked, so that
        // no new trouble comes to its session.
        if delivery == Delivery::SameAgent && is_served().is_none() {
            return Ok(ServedTools::default());
        }
        let (pool, workspace) = (self.0.pool.clone(), workspace.clone());
        let remote = spawn_repository_work(move || {
            // A chat without a project runs on this computer, and is no workspace of a project.
            let is_chat = SqliteWorkspaceRepository::new(pool.clone())
                .find_managed(workspace.as_ref())
                .map_err(crate::managed_chat::db)?
                .is_some();
            if is_chat {
                return Ok(None);
            }
            remote_workspace(&pool, &workspace)
        })
        .await?;
        let Some(workspace) = remote else {
            return Ok(ServedTools::default());
        };
        let project = RemotePath::new(workspace.root.as_str())
            .map_err(|error| BackendError::internal("the project path is unusable", error))?;
        let server = self.server().await?;
        let spec = SessionSpec {
            session: session.clone(),
            connection: workspace.connection_id,
            project,
        };
        let (endpoint, access) = match delivery {
            Delivery::SameAgent => (server.reopen(spec), ToolAccess::default()),
            Delivery::NewAgent => {
                let endpoint = server.open(spec);
                let (this, of) = (self.clone(), session.clone());
                let token = endpoint.token.clone();
                let access = ToolAccess::until(move || {
                    if let Some(server) = this.0.server.get() {
                        server.revoke(&of, &token);
                    }
                });
                (endpoint, access)
            }
        };
        let authorization = HttpHeader::new("Authorization", format!("Bearer {}", endpoint.token));
        let server = McpServerHttp::new(SERVER_NAME, endpoint.url).headers(vec![authorization]);
        Ok(ServedTools {
            servers: vec![McpServer::Http(server)],
            access,
        })
    }
}

impl HostTools for RemoteAgents {
    async fn servers(
        &self,
        session: &SessionId,
        workspace: &WorkspaceId,
        delivery: Delivery,
    ) -> Result<ServedTools, RuntimeError> {
        Ok(self.serve(session, workspace, delivery).await?)
    }

    async fn introduction(&self, session: &SessionId) -> Option<String> {
        let server = self.0.server.get()?;
        let introduction = server.begin_context(session).await?;
        // The project's instructions may not have been readable.
        if server.instructions_problem(session).is_some() {
            self.tell_changed(session);
        }
        Some(introduction)
    }

    fn turn_began(
        &self,
        session: &SessionId,
        turn: &str,
        origin: TurnOrigin,
        calls: HostCallSink,
    ) -> Option<HostToolNames> {
        let cards = TurnCards::new(calls);
        let server = self.0.server.get()?;
        let connection = server.connection(session)?;
        let at = connection.clone();
        let (this, of) = (self.clone(), session.clone());
        // Later calls may find what could not be read of the project's instructions.
        let problem = Mutex::new(server.instructions_problem(session));
        let reports = Arc::new(move |report| {
            if let Some(load) = cards.show(&report) {
                this.0.skill_loads.record(&of, load);
                this.tell_changed(&of);
            }
            this.note(&of, &connection, &report);
            this.note_instructions(&of, &problem, &report);
            this.note_handed_over(&of, &report);
        });
        if !server.begin_turn(session, turn.to_owned(), reports) {
            return None;
        }
        if let Some(follow_ups) = self.0.follow_ups.get() {
            follow_ups.turn_began(session, at, turn, origin);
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
        // Asked for in every session of Ora, and most have nothing to do with servers.
        server.connection(session)?;
        let unsaid = follow_ups.unsaid(session).await;
        let occasion = match unsaid.origin {
            TurnOrigin::Message => Occasion::Message,
            TurnOrigin::Host => Occasion::NewsOnly,
        };
        let owed = Owed {
            again: unsaid.again,
            missed: unsaid.missed.iter().filter_map(missed_call).collect(),
        };
        let news = server.news(session, owed, occasion).await?;
        let finished = news.items.iter().filter_map(|item| match &item.topic {
            NewsTopic::Operation { operation, .. } if operation.outcome().is_some() => {
                Some(operation)
            }
            _ => None,
        });
        let told = finished.clone().map(|operation| operation.id.clone());
        // As long as the server cannot be used, the agent still has to hear when it can.
        let can_make_up = news
            .items
            .iter()
            .any(|item| matches!(item.topic, NewsTopic::Missed { usable: true, .. }));
        let missed = unsaid.missed.into_iter().filter(|_| can_make_up);
        follow_ups.carries(
            session,
            turn,
            told.collect(),
            missed.map(|call| call.key).collect(),
        );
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
        // One that failed may have failed before the agent came to its tools.
        if let (Some(server), Some(PromptEndCause::Settled)) = (self.0.server.get(), cause) {
            server.end_turn(session);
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
    let topic = match item.topic {
        NewsTopic::Operation { operation, output } => RemoteNewsTopic::Operation {
            operation: operation_view(&operation),
            output,
        },
        NewsTopic::Missed { calls, usable } => RemoteNewsTopic::MissedCalls {
            calls: calls
                .into_iter()
                .map(|call| MissedCallView {
                    tool: remote_tool(call.tool),
                    subject: call.subject,
                })
                .collect(),
            usable,
        },
    };
    let news = RemoteNews {
        server: server.to_owned(),
        topic,
    };
    let mut meta = Meta::new();
    if let Ok(news) = serde_json::to_value(news) {
        meta.insert(REMOTE_NEWS_META_KEY.to_owned(), news);
    }
    ContentBlock::Text(TextContent::new(item.text).meta(meta))
}
