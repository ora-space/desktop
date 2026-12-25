//! The MCP endpoint on the loopback interface: streamable HTTP without sessions of its own, one
//! JSON answer per request.

use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ora_domain::{RemoteConnectionId, SessionId};
use ora_logging::ora_warn;
use ora_remote_operations::RemoteOperations;
use ora_remote_protocol::OperationId;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::briefing::briefing;
use crate::call::{Answer, Call};
use crate::catalog::{SERVER_NAME, Tool};
use crate::instructions::{InstructionsProblem, LOOK_TIME, Room};
use crate::news::{News, Occasion, Owed};
use crate::report::{Reporter, Reports};
use crate::sessions::{Desk, Endpoint, SessionSpec, Sessions};
use crate::skills::Uploads;
use crate::wording::Place;
use crate::{Servers, Skills, wording};

/// Protocol versions with the message forms used here, the newest first.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// A whole file of the largest size that can be written, spelled as JSON.
const BODY_LIMIT: usize = 24 * 1024 * 1024;

/// JSON-RPC's codes.
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Serves the tools of all sessions until it is dropped.
pub struct ToolServer<S> {
    host: Arc<Host<S>>,
    serving: JoinHandle<()>,
}

struct Host<S> {
    port: u16,
    servers: Arc<S>,
    operations: RemoteOperations,
    sessions: Sessions,
    uploads: Arc<Uploads>,
}

impl<S: Servers + Skills> ToolServer<S> {
    /// Starts listening on a free port that only this computer can reach.
    pub async fn start(servers: S, operations: RemoteOperations) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let host = Arc::new(Host {
            port,
            servers: Arc::new(servers),
            operations,
            sessions: Sessions::default(),
            uploads: Arc::default(),
        });
        let router = Router::new()
            .route("/mcp", post(receive::<S>))
            .layer(DefaultBodyLimit::max(BODY_LIMIT))
            .with_state(Arc::clone(&host));
        let serving = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                ora_warn!(error = %error, "the remote tools are not served any more");
            }
        });
        Ok(Self { host, serving })
    }

    /// Lets a new agent of the session call the tools, and nobody who could before.
    pub fn open(&self, spec: SessionSpec) -> Endpoint {
        self.endpoint(self.host.sessions.open(spec))
    }

    /// The same for the agent that runs already. It keeps its access.
    pub fn reopen(&self, spec: SessionSpec) -> Endpoint {
        self.endpoint(self.host.sessions.reopen(spec))
    }

    fn endpoint(&self, token: String) -> Endpoint {
        Endpoint {
            url: format!("http://127.0.0.1:{}/mcp", self.host.port),
            token,
        }
    }

    /// Ends the access of an agent that is gone. One that came after it keeps its own.
    pub fn revoke(&self, session: &SessionId, token: &str) {
        self.host.sessions.revoke(session, token);
    }

    /// The latest turn is over.
    pub fn end_turn(&self, session: &SessionId) {
        if let Some(desk) = self.host.sessions.of(session) {
            desk.end_turn();
        }
    }

    /// Whether the agent has done a turn without ever connecting to its tools.
    pub fn is_missed(&self, session: &SessionId) -> bool {
        let desk = self.host.sessions.of(session);
        desk.is_some_and(|desk| desk.is_missed())
    }

    /// Commands of the session whose call was answered before they had ended, so that the agent
    /// went on without them. Only those since Ora was started.
    pub fn handed_over(&self, session: &SessionId) -> HashSet<OperationId> {
        let desk = self.host.sessions.of(session);
        desk.map(|desk| desk.handed_over()).unwrap_or_default()
    }

    /// The connection a session works over, if it is served.
    pub fn connection(&self, session: &SessionId) -> Option<RemoteConnectionId> {
        let desk = self.host.sessions.of(session)?;
        Some(desk.spec.connection.clone())
    }

    /// Why the agent may lack instructions of the project, for the user.
    pub fn instructions_problem(&self, session: &SessionId) -> Option<InstructionsProblem> {
        self.host.sessions.of(session)?.instructions().problem()
    }

    /// Ends the session's access and forgets it.
    pub fn close(&self, session: &SessionId) {
        self.host.sessions.close(session);
    }

    /// Starts a new context of the session's agent and returns what its first message has to say.
    /// `None` if the session is not served.
    pub async fn begin_context(&self, session: &SessionId) -> Option<String> {
        let desk = self.host.sessions.of(session)?;
        // What an earlier context has read or was told is not known to this one.
        if let Err(error) = self.host.operations.forget_context(session).await {
            ora_warn!(error = %error, "an agent may not be told again what it no longer knows");
        }
        let SessionSpec {
            connection,
            project,
            ..
        } = &desk.spec;
        let server = self.host.servers.name(connection).await;
        let link = self.host.servers.link(connection);
        let cleanup = link.as_ref();
        let cleanup = cleanup.map(|link| link.ready().server.logout_cleanup);
        let found = desk
            .begin_instructions()
            .look(
                link.as_ref(),
                project,
                /*file*/ None,
                Room::MESSAGE,
                Instant::now() + LOOK_TIME,
            )
            .await;
        let mut text = briefing(&server, project, cleanup);
        if !found.text.is_empty() {
            text.push_str("\n\n");
            text.push_str(&found.text);
        }
        Some(text)
    }

    /// What the next message has to tell the session's agent. `None` if there is nothing. See
    /// [`News`] for what counts. The caller notes what the agent knows once it does.
    pub async fn news(&self, session: &SessionId, owed: Owed, occasion: Occasion) -> Option<News> {
        let desk = self.host.sessions.of(session)?;
        let place = self.host.place(&desk.spec.connection).await;
        crate::news::collect(&self.host.operations, &desk.spec, owed, occasion, &place).await
    }

    /// Calls from now on belong to this turn and are reported to `reports`. When the user stops
    /// it, its foreground commands end, and calls that arrive after that are refused. False if
    /// the session is not served.
    pub fn begin_turn(&self, session: &SessionId, turn: String, reports: Reports) -> bool {
        let desk = self.host.sessions.of(session);
        if let Some(desk) = &desk {
            desk.begin_turn(turn, reports);
        }
        desk.is_some()
    }
}

impl<S> Drop for ToolServer<S> {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// A JSON-RPC message. Agents do not send batches.
#[derive(Debug, Deserialize)]
struct Message {
    id: Option<Value>,
    #[serde(default)]
    method: String,
    #[serde(default)]
    params: Value,
}

async fn receive<S: Servers + Skills>(
    State(host): State<Arc<Host<S>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let text = |name| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    };
    // A web page sends its origin, and one that points its own name here sends that name.
    let own = format!("127.0.0.1:{}", host.port);
    if headers.contains_key(header::ORIGIN) || text(header::HOST) != own {
        return StatusCode::FORBIDDEN.into_response();
    }
    let desk = text(header::AUTHORIZATION)
        .strip_prefix("Bearer ")
        .and_then(|token| host.sessions.with_token(token));
    let Some(desk) = desk else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    desk.reach();
    let Ok(message) = serde_json::from_slice::<Message>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(id) = message.id.filter(|id| !id.is_null()) else {
        if message.method == "notifications/cancelled" {
            desk.give_up(message.params["requestId"].to_string());
        }
        return StatusCode::ACCEPTED.into_response();
    };
    let answer = match message.method.as_str() {
        "initialize" => Ok(host.introduce(&desk, &message.params).await),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": Tool::ALL.map(Tool::definition) })),
        "tools/call" => host.call(desk, &id, message.params).await,
        _ => Err((METHOD_NOT_FOUND, "method not found")),
    };
    Json(match answer {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, problem)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": problem },
        }),
    })
    .into_response()
}

impl<S: Servers + Skills> Host<S> {
    async fn place(&self, connection: &RemoteConnectionId) -> Place {
        Place::of(self.servers.as_ref(), &self.operations, connection).await
    }

    async fn introduce(&self, desk: &Desk, params: &Value) -> Value {
        let asked = params["protocolVersion"].as_str().unwrap_or_default();
        let version = PROTOCOL_VERSIONS
            .into_iter()
            .find(|version| *version == asked)
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        let server = self.servers.name(&desk.spec.connection).await;
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
            "instructions": format!(
                "The project of this session is on the server \"{server}\", in {}. Use these \
                 tools for its files and commands; built-in tools only act on this computer. {}",
                desk.spec.project,
                wording::SAME_PATH
            ),
        })
    }

    async fn call(
        &self,
        desk: Arc<Desk>,
        id: &Value,
        mut params: Value,
    ) -> Result<Value, (i64, &'static str)> {
        let tool = params["name"].as_str().and_then(Tool::named);
        let tool = tool.ok_or((INVALID_PARAMS, "there is no such tool"))?;
        let server = self.servers.name(&desk.spec.connection).await;
        let project = &desk.spec.project;
        let instructions = desk.instructions();
        let reporter = Reporter::begin(desk.reports(), tool, server, project, &params);
        let arguments = params["arguments"].take();
        let call = Call::new(
            Arc::clone(&self.servers),
            self.operations.clone(),
            Arc::clone(&desk),
            reporter,
            Arc::clone(&self.uploads),
        );
        // An agent that hangs up ends this function, but not what it asked for.
        let running = tokio::spawn(call.run(tool, arguments));
        let mut answer = running.await.unwrap_or_else(|error| {
            ora_warn!(tool = tool.name(), error = %error, "a remote tool failed");
            Answer::failed("The tool failed inside Ora.")
        });
        if answer.is_error {
            self.add_open(&desk, &mut answer).await;
        }
        // It has to be on record before the agent can act on the answer: an unknown outcome it
        // was not told of blocks its next write.
        if desk.was_given_up(&id.to_string()) {
            instructions.forget(&answer.instructions);
        } else if !answer.tells.is_empty() {
            let told = self
                .operations
                .mark_told(&desk.spec.session, &answer.tells)
                .await;
            if let Err(error) = told {
                ora_warn!(error = %error, "it was not recorded what the agent knows");
            }
        }
        Ok(json!({
            "content": [{ "type": "text", "text": answer.text }],
            "isError": answer.is_error,
        }))
    }

    /// Adds to a failed call what the agent went on without in this turn.
    ///
    /// Some agents make several calls in one script. It ends at the first that fails, and what the
    /// calls before it said is lost, also that a command is still running.
    async fn add_open(&self, desk: &Desk, answer: &mut Answer) {
        let left_open = desk.left_open();
        if left_open.is_empty() {
            return;
        }
        let all = match self.operations.list(&desk.spec.session).await {
            Ok(all) => all,
            Err(error) => {
                ora_warn!(error = %error, "an agent is not told what is still open");
                return;
            }
        };
        // Another call of the agent that waits for a result gets it by itself.
        let awaited = desk.awaited();
        let open: Vec<_> = all
            .iter()
            .filter(|operation| {
                left_open.contains(&operation.id)
                    && !awaited.contains(&operation.id)
                    && (operation.outcome().is_none() || !operation.told)
                    && !answer.text.contains(operation.id.as_str())
            })
            .collect();
        if !open.is_empty() {
            let place = self.place(&desk.spec.connection).await;
            answer.text = format!(
                "{}\n\n{}",
                answer.text.trim_end(),
                wording::still_open(&open, &place)
            );
        }
    }
}

/// Nothing here panics while it holds a lock, and what it guards stays usable if it did.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
