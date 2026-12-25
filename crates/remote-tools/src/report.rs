//! What calls did, for whoever shows it to the user.
//!
//! It comes from the arguments and records Ora has itself, never from what an agent says about
//! its call.

use std::sync::{Arc, Mutex};

use ora_remote_operations::Operation;
use ora_remote_protocol::RemotePath;
use ora_utils::hash::sha256_hex;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::call::Answer;
use crate::catalog::{SKILL_ID_ARGUMENT, Tool};
use crate::server::lock;
use crate::skills::{SkillLoad, SkillLoadState};

/// Where agents put the number of their tool call in the request's `_meta`. This is the only thing
/// here that depends on the agent; one that sends none is served all the same.
const AGENT_CALL_KEYS: [&str; 2] = ["claudecode/toolUseId", "callId"];

/// Everything known about one call so far. Each report of a call replaces the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallReport {
    pub id: CallId,
    pub tool: Tool,
    /// The name of the connection at the time of the call.
    pub server: String,
    pub subject: CallSubject,
    /// The write or command the call has begun, or the earlier one it asked about.
    pub operation: Option<Operation>,
    /// How far the loading of a skill got, for the tool that does it.
    pub skill: Option<SkillLoad>,
    /// `None` while the call is going on.
    pub end: Option<CallEnd>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CallId {
    /// The agent's messages about the call carry the same number.
    Agent(String),
    /// The agent sent none, so nothing connects the call with the agent's messages.
    Own(Uuid),
}

/// What the agent asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallSubject {
    File { path: String },
    Search { pattern: String, path: String },
    Command { command: String, directory: String },
    Operation { id: String },
    Skill { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEnd {
    /// The tool did not do what it was asked. A command that ran and failed is not such a case.
    pub is_error: bool,
    /// Why nothing was executed, if the call itself could not be carried out.
    pub refusal: Option<CallRefusal>,
    /// The agent was told that it goes on by itself once the server can be used, provided that the
    /// count of the person's turns is still this one. `None` if the user has to let it.
    pub resumes: Option<u64>,
    /// An excerpt of what was read, found or printed, or why it failed.
    pub text: String,
}

/// Reasons not to execute a call at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallRefusal {
    /// The connection is not up.
    Disconnected,
    /// Ora is still finding out what became of earlier operations.
    Checking,
    /// The agent did not know yet that the outcome of an earlier operation is unknown.
    UnknownOutcomes,
    /// The user stopped the turn or deleted the session.
    Stopped,
    /// The request itself; the text says what is wrong with it.
    Rejected,
}

/// Receives the reports of one turn. It is called while a request is being answered and must not
/// block.
pub type Reports = Arc<dyn Fn(CallReport) + Send + Sync>;

/// The present report of one call.
pub(crate) struct Reporter {
    report: Mutex<CallReport>,
    reports: Option<Reports>,
}

impl Reporter {
    /// Reports the call as begun.
    pub(crate) fn begin(
        reports: Option<Reports>,
        tool: Tool,
        server: String,
        project: &RemotePath,
        request: &Value,
    ) -> Self {
        let reporter = Self {
            report: Mutex::new(CallReport {
                id: CallId::of(&request["_meta"]),
                tool,
                server,
                subject: CallSubject::of(tool, project, &request["arguments"]),
                operation: None,
                skill: (tool == Tool::LoadSkill).then_some(SkillLoad {
                    name: None,
                    state: SkillLoadState::Loading(None),
                }),
                end: None,
            }),
            reports,
        };
        reporter.send();
        reporter
    }

    /// The operation has just been put on record.
    pub(crate) fn began(&self, operation: &Operation) {
        self.know(operation);
        self.send();
    }

    /// Keeps the latest state for the next report.
    pub(crate) fn know(&self, operation: &Operation) {
        lock(&self.report).operation = Some(operation.clone());
    }

    pub(crate) fn know_skill(&self, skill: SkillLoad) {
        lock(&self.report).skill = Some(skill);
    }

    pub(crate) fn end(&self, answer: &Answer) {
        lock(&self.report).end = Some(CallEnd {
            is_error: answer.is_error,
            refusal: answer.refusal,
            resumes: answer.resumes,
            text: answer.shown.clone().unwrap_or_else(|| answer.text.clone()),
        });
        self.send();
    }

    pub(crate) fn send(&self) {
        if let Some(reports) = &self.reports {
            reports(lock(&self.report).clone());
        }
    }
}

impl CallReport {
    /// What the call was about, on one line. The user knows a skill by its name, the agent needs
    /// its id.
    pub fn summary(&self) -> String {
        match (&self.subject, &self.skill) {
            (
                CallSubject::Skill { id },
                Some(SkillLoad {
                    name: Some(name), ..
                }),
            ) => format!("{name} ({SKILL_ID_ARGUMENT}: {id})"),
            (subject, _) => subject.summary(),
        }
    }

    /// The same for every call of this tool about the same thing. Whoever repeats a call may well
    /// word it differently.
    pub fn key(&self) -> String {
        let parts = match &self.subject {
            CallSubject::File { path } => [path, ""],
            CallSubject::Search { pattern, path } => [pattern, path.as_str()],
            CallSubject::Command { command, directory } => [command, directory.as_str()],
            CallSubject::Operation { id } | CallSubject::Skill { id } => [id, ""],
        };
        sha256_hex(json!([self.tool.name(), parts]).to_string().as_bytes())
    }
}

impl CallId {
    fn of(meta: &Value) -> Self {
        AGENT_CALL_KEYS
            .into_iter()
            .find_map(|key| meta[key].as_str())
            .filter(|id| !id.trim().is_empty())
            .map_or_else(
                || Self::Own(Uuid::new_v4()),
                |id| Self::Agent(id.to_owned()),
            )
    }
}

impl CallSubject {
    fn summary(&self) -> String {
        match self {
            Self::File { path } => path.clone(),
            Self::Search { pattern, path } => format!("{} in {path}", first_line(pattern)),
            Self::Command { command, .. } => first_line(command),
            Self::Operation { id } | Self::Skill { id } => id.clone(),
        }
    }

    /// Arguments that turn out to be unusable are shown as far as they can be read.
    fn of(tool: Tool, project: &RemotePath, arguments: &Value) -> Self {
        let text = |name: &str| arguments[name].as_str().unwrap_or_default().to_owned();
        let path = |name: &str| match arguments[name].as_str() {
            None | Some(".") => project.as_str().to_owned(),
            Some(path) => project
                .join(path)
                .map_or_else(|_| path.to_owned(), |path| path.as_str().to_owned()),
        };
        match tool {
            Tool::Read | Tool::Edit | Tool::Write => Self::File { path: path("path") },
            Tool::Search => Self::Search {
                pattern: text("pattern"),
                path: path("path"),
            },
            Tool::Exec => Self::Command {
                command: text("command"),
                directory: path("directory"),
            },
            Tool::Wait | Tool::Stop => Self::Operation {
                id: text("operation"),
            },
            Tool::LoadSkill => Self::Skill {
                id: text(SKILL_ID_ARGUMENT),
            },
        }
    }
}

/// The beginning of a text that may be long.
pub(crate) fn first_line(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    let short: String = first.chars().take(200).collect();
    let more = if short.len() < text.trim_end().len() {
        " […]"
    } else {
        ""
    };
    format!("{short}{more}")
}
