//! The tools with which an agent works on a server.
//!
//! The agent runs on this computer, the project is on the server. For each session of such a
//! project Ora serves a fixed set of MCP tools on the loopback interface. The session's token
//! decides which server a call goes to; no argument can change that.
//!
//! The crate knows nothing about particular agents, about chats or about how they are stored.

mod arguments;
mod briefing;
mod call;
mod catalog;
mod changing;
mod instructions;
mod looking;
mod news;
mod output;
mod report;
mod running;
mod server;
mod sessions;
mod skills;
mod standing;
mod wording;

use std::future::Future;

use ora_domain::RemoteConnectionId;
use ora_remote::HelperLink;

pub use catalog::{SERVER_NAME, SKILL_ID_ARGUMENT, Tool};
pub use instructions::InstructionsProblem;
pub use news::{MissedCall, News, NewsItem, NewsTopic, Occasion, Owed};
pub use report::{CallEnd, CallId, CallRefusal, CallReport, CallSubject, Reports};
pub use server::ToolServer;
pub use sessions::{Endpoint, SessionSpec};
pub use skills::{
    DirectoryError, SkillDirectory, SkillLoad, SkillLoadState, SkillPackage, SkillProblem, Skills,
    Unsuited, UploadProgress, upload,
};
pub use standing::{ServerState, Standing};

/// What the tools have to know about the saved connections.
pub trait Servers: Send + Sync + 'static {
    /// The name the user gave the connection, as it is now.
    fn name(&self, id: &RemoteConnectionId) -> impl Future<Output = String> + Send;

    /// The stream, if the connection is up. A connection that is being restored tries again at
    /// once. A new login is never started from here, and nobody is asked anything.
    fn link(&self, id: &RemoteConnectionId) -> Option<HelperLink>;

    /// How the connection stands now, for the agent to know what to expect.
    fn standing(&self, id: &RemoteConnectionId) -> impl Future<Output = Standing> + Send;
}
