//! One call of a tool: what it works on, and what comes back.

use std::sync::Arc;
use std::time::Duration;

use ora_remote::HelperLink;
use ora_remote_operations::RemoteOperations;
use ora_remote_protocol::{OperationId, RemotePath};
use serde_json::Value;
use tokio::time::Instant;

use crate::Servers;
use crate::arguments::parse;
use crate::catalog::Tool;
use crate::report::{CallRefusal, Reporter};
use crate::sessions::Desk;
use crate::wording::{self, Place};

/// How long one call may take. The tightest agent gives a tool 60 seconds until its answer
/// begins; much more would also keep the chat busy, much less would make ordinary commands take
/// two calls.
const CALL_LIMIT: Duration = Duration::from_secs(45);

/// How long a call that changes nothing waits for a connection that comes back by itself.
const PATIENCE: Duration = Duration::from_secs(10);
/// How often it looks.
const PAUSE: Duration = Duration::from_millis(200);

/// What the agent gets.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) text: String,
    /// The tool did not do what it was asked. A command that ran and failed is not such a case.
    pub(crate) is_error: bool,
    /// Operations whose outcome this text states.
    pub(crate) tells: Vec<OperationId>,
    /// Why nothing was executed, for the user.
    pub(crate) refusal: Option<CallRefusal>,
    /// See [`CallEnd::resumes`](crate::CallEnd::resumes).
    pub(crate) resumes: Option<u64>,
    /// What the user sees of the result, if not the text for the agent.
    pub(crate) shown: Option<String>,
}

impl Answer {
    pub(crate) fn done(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            tells: Vec::new(),
            refusal: None,
            resumes: None,
            shown: None,
        }
    }

    pub(crate) fn failed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            tells: Vec::new(),
            refusal: None,
            resumes: None,
            shown: None,
        }
    }

    pub(crate) fn telling(mut self, operations: impl IntoIterator<Item = OperationId>) -> Self {
        self.tells.extend(operations);
        self
    }

    pub(crate) fn refused(mut self, refusal: CallRefusal) -> Self {
        self.refusal = Some(refusal);
        self
    }

    /// The agent was told that it goes on by itself, see [`Standing::resumes`](crate::Standing).
    pub(crate) fn resuming(mut self, resumes: Option<u64>) -> Self {
        self.resumes = resumes;
        self
    }

    pub(crate) fn showing(mut self, shown: impl Into<String>) -> Self {
        self.shown = Some(shown.into());
        self
    }
}

/// A call that cannot be answered as asked ends early with the text that says why.
pub(crate) type Step<T> = Result<T, Answer>;

pub(crate) struct Call<S> {
    pub(crate) servers: Arc<S>,
    pub(crate) operations: RemoteOperations,
    pub(crate) desk: Arc<Desk>,
    pub(crate) deadline: Instant,
    pub(crate) reporter: Reporter,
}

impl<S: Servers> Call<S> {
    pub(crate) fn new(
        servers: Arc<S>,
        operations: RemoteOperations,
        desk: Arc<Desk>,
        reporter: Reporter,
    ) -> Self {
        Self {
            servers,
            operations,
            desk,
            deadline: Instant::now() + CALL_LIMIT,
            reporter,
        }
    }

    pub(crate) async fn run(self, tool: Tool, arguments: Value) -> Answer {
        let step = match tool {
            Tool::Read => {
                self.with(arguments, async |call, a| call.read(a).await)
                    .await
            }
            Tool::Search => {
                self.with(arguments, async |call, a| call.search(a).await)
                    .await
            }
            Tool::Edit => {
                self.with(arguments, async |call, a| call.edit(a).await)
                    .await
            }
            Tool::Write => {
                self.with(arguments, async |call, a| call.write(a).await)
                    .await
            }
            Tool::Exec => {
                self.with(arguments, async |call, a| call.exec(a).await)
                    .await
            }
            Tool::Wait => {
                self.with(arguments, async |call, a| call.wait(a).await)
                    .await
            }
            Tool::Stop => {
                self.with(arguments, async |call, a| call.stop(a).await)
                    .await
            }
        };
        let answer = step.unwrap_or_else(|answer| answer);
        self.reporter.end(&answer);
        answer
    }

    async fn with<T: serde::de::DeserializeOwned>(
        &self,
        arguments: Value,
        work: impl AsyncFnOnce(&Self, T) -> Step<Answer>,
    ) -> Step<Answer> {
        let arguments = parse(arguments)
            .map_err(|problem| Answer::failed(problem).refused(CallRefusal::Rejected))?;
        work(self, arguments).await
    }

    pub(crate) async fn place(&self) -> Place {
        Place::of(
            self.servers.as_ref(),
            &self.operations,
            &self.desk.spec.connection,
        )
        .await
    }

    /// What the agent named, seen from the project directory.
    pub(crate) fn path(&self, path: &str) -> Step<RemotePath> {
        self.desk
            .spec
            .project
            .join(path)
            .map_err(|error| Answer::failed(error.to_string()).refused(CallRefusal::Rejected))
    }

    /// A directory the agent may leave out, which means the project.
    pub(crate) fn directory(&self, path: Option<&str>) -> Step<RemotePath> {
        match path {
            None | Some(".") => Ok(self.desk.spec.project.clone()),
            Some(path) => self.path(path),
        }
    }

    pub(crate) fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// A path as short as it can be written for the tools.
    pub(crate) fn short<'a>(&self, path: &'a RemotePath) -> &'a str {
        let project = self.desk.spec.project.as_str().trim_end_matches('/');
        path.as_str()
            .strip_prefix(project)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
            .unwrap_or(path.as_str())
    }
}

/// Connections for a question that changes nothing and can be asked again if one breaks.
///
/// Never waits for the user, and never starts a login.
pub(crate) struct Patience<'a, S> {
    call: &'a Call<S>,
    /// Set once there was no connection to use.
    until: Option<Instant>,
    is_first: bool,
}

impl<'a, S: Servers> Patience<'a, S> {
    pub(crate) fn of(call: &'a Call<S>) -> Self {
        Self {
            call,
            until: None,
            is_first: true,
        }
    }

    /// The stream to ask over. To be called again if it broke before the answer came; ends the
    /// call if the connection does not come back in a moment.
    pub(crate) async fn link(&mut self) -> Step<HelperLink> {
        let Call { servers, desk, .. } = self.call;
        let connection = &desk.spec.connection;
        // Asking for the stream makes a lost connection try again at once.
        let link = servers.link(connection);
        if let (true, Some(link)) = (std::mem::take(&mut self.is_first), link) {
            return Ok(link);
        }
        let limit = self.call.deadline.min(Instant::now() + PATIENCE);
        let until = *self.until.get_or_insert(limit);
        while Instant::now() < until && servers.standing(connection).await.is_coming() {
            tokio::time::sleep(PAUSE).await;
            if let Some(link) = servers.link(connection) {
                return Ok(link);
            }
        }
        Err(wording::unreachable(&self.call.place().await))
    }
}
