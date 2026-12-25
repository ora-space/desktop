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
use crate::instructions::{Found, Instructions, LOOK_TIME, Room};
use crate::report::{CallRefusal, Reporter};
use crate::sessions::Desk;
use crate::skills::{Skills, Uploads};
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
    /// Files with instructions of the project that come with this text.
    pub(crate) instructions: Vec<RemotePath>,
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
            instructions: Vec::new(),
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
            instructions: Vec::new(),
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

    /// Adds the project's instructions for a file that was read or changed.
    pub(crate) fn instructing(mut self, found: Found) -> Self {
        if !found.text.is_empty() {
            // The user looks at the file, not at what the agent is told besides.
            self.shown.get_or_insert_with(|| self.text.clone());
            // The text may be a file, of which every character counts.
            let gap = if self.text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            self.text = format!("{}{gap}{}", self.text, found.text);
        }
        self.instructions.extend(found.files);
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
    instructions: Arc<Instructions>,
    pub(crate) uploads: Arc<Uploads>,
}

impl<S: Servers + Skills> Call<S> {
    pub(crate) fn new(
        servers: Arc<S>,
        operations: RemoteOperations,
        desk: Arc<Desk>,
        reporter: Reporter,
        uploads: Arc<Uploads>,
    ) -> Self {
        Self {
            servers,
            operations,
            instructions: desk.instructions(),
            desk,
            deadline: Instant::now() + CALL_LIMIT,
            reporter,
            uploads,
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
            Tool::LoadSkill => return self.load_skill(arguments).await,
        };
        let answer = step.unwrap_or_else(|answer| answer);
        self.reporter.end(&answer);
        answer
    }
}

impl<S: Servers> Call<S> {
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

    /// Adds the project's instructions that apply to a file the agent has just read or changed,
    /// unless it knows them. For a file it creates without looking around, they come after the
    /// fact. What is not there in the time of this call follows with the next file.
    pub(crate) async fn instruct(&self, file: &RemotePath, answer: Answer) -> Answer {
        let spec = &self.desk.spec;
        let link = self.servers.link(&spec.connection);
        let room = Room::beside(&answer.text);
        let deadline = self.deadline.min(Instant::now() + LOOK_TIME);
        let found = self
            .instructions
            .look(link.as_ref(), &spec.project, Some(file), room, deadline)
            .await;
        answer.instructing(found)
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
