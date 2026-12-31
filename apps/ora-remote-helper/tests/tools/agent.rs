//! An agent that calls the tools, and the Ora that serves them.

use std::sync::{Arc, Mutex, PoisonError};

use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote::{ConnectionState, ConnectionStatus, HelperLink};
use ora_remote_tools::{CallReport, Endpoint, Servers, SessionSpec, Standing, ToolServer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::harness::{TestResult, World, connection, session};
use crate::shelf::Shelf;

/// The one connection of a [`World`], and the skills of this computer.
pub struct OneServer {
    status: watch::Receiver<ConnectionStatus>,
    pub shelf: Arc<Shelf>,
}

impl Servers for OneServer {
    async fn name(&self, _id: &RemoteConnectionId) -> String {
        "build box".to_owned()
    }

    fn link(&self, _id: &RemoteConnectionId) -> Option<HelperLink> {
        match &self.status.borrow().state {
            ConnectionState::Connected(link) => Some(link.clone()),
            _ => None,
        }
    }

    /// As if the server could not be used since Ora was started.
    async fn standing(&self, _id: &RemoteConnectionId) -> Standing {
        Standing::of(&self.status.borrow(), 0)
    }
}

/// A served session and the agent that belongs to it.
pub struct Agent {
    pub server: ToolServer<OneServer>,
    pub endpoint: Endpoint,
    pub shelf: Arc<Shelf>,
    reports: Arc<Mutex<Vec<CallReport>>>,
}

/// The text of an answer and whether it is an error.
pub type Said = (String, bool);

impl Agent {
    /// The agent of the default session.
    pub async fn of(world: &World) -> TestResult<Self> {
        let shelf = Arc::new(Shelf::default());
        let servers = OneServer {
            status: world.status(),
            shelf: Arc::clone(&shelf),
        };
        let server = ToolServer::start(servers, world.operations.clone()).await?;
        let endpoint = server.open(spec(world, session())?);
        let reports = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&reports);
        let report = Arc::new(move |report| lock(&sink).push(report));
        server.begin_turn(&session(), "turn-1".to_owned(), report);
        Ok(Self {
            server,
            endpoint,
            shelf,
            reports,
        })
    }

    /// Everything reported about calls since this was last asked.
    pub fn reports(&self) -> Vec<CallReport> {
        std::mem::take(&mut lock(&self.reports))
    }

    /// Calls a tool and expects an answer to it, good or bad.
    pub async fn call(&self, tool: &str, arguments: Value) -> TestResult<Said> {
        call(&self.endpoint, tool, arguments).await
    }

    /// Reads a file as a whole, so that it may be changed.
    pub async fn read(&self, path: &str) -> TestResult<Said> {
        self.call("remote_read", json!({ "path": path })).await
    }

    /// Runs a command to its end.
    pub async fn exec(&self, command: &str) -> TestResult<Said> {
        self.call("remote_exec", json!({ "command": command }))
            .await
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn spec(world: &World, session: SessionId) -> TestResult<SessionSpec> {
    Ok(SessionSpec {
        session,
        connection: connection(),
        project: world.remote("")?,
    })
}

pub async fn call(endpoint: &Endpoint, tool: &str, arguments: Value) -> TestResult<Said> {
    let params = json!({ "name": tool, "arguments": arguments });
    let reply = request(endpoint, "tools/call", params).await?;
    let result = &reply["result"];
    let text = result["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("no answer: {reply}"))?;
    Ok((text.to_owned(), result["isError"] == true))
}

/// One JSON-RPC request.
pub async fn request(endpoint: &Endpoint, method: &str, params: Value) -> TestResult<Value> {
    let message = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
    let authorization = format!("Bearer {}", endpoint.token);
    let (status, body) = post(endpoint, &[("Authorization", &authorization)], &message).await?;
    if status != 200 {
        return Err(format!("status {status}").into());
    }
    Ok(serde_json::from_str(&body)?)
}

/// Sends a message with the given headers and returns the HTTP status and the body.
pub async fn post(
    endpoint: &Endpoint,
    headers: &[(&str, &str)],
    message: &Value,
) -> TestResult<(u16, String)> {
    let mut stream = send(endpoint, headers, message).await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    let (head, body) = answer.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    let status = head.split(' ').nth(1).ok_or("no HTTP status")?.parse()?;
    Ok((status, body.to_owned()))
}

/// Sends a message without waiting for the answer.
pub async fn send(
    endpoint: &Endpoint,
    headers: &[(&str, &str)],
    message: &Value,
) -> TestResult<TcpStream> {
    let host = endpoint
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/mcp"))
        .ok_or("unexpected address")?;
    let body = message.to_string();
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(name, _)| *name == "Host") {
        head.push_str(&format!("Host: {host}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let mut stream = TcpStream::connect(host).await?;
    stream
        .write_all(format!("{head}\r\n{body}").as_bytes())
        .await?;
    Ok(stream)
}
