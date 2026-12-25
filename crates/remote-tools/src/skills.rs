//! Ora's skills for agents that work on a server.
//!
//! A skill is installed on this computer, but its scripts have to run where the project is. It
//! goes to the server when an agent asks for it, and only its own directory does.

mod loading;
mod package;
mod upload;

use std::future::Future;

use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::RemotePath;
use tokio::sync::watch;

pub use package::{DirectoryError, SkillDirectory, SkillPackage, Unsuited};

pub use upload::upload;

pub(crate) use loading::Uploads;

/// Ora's skills as the tools need them.
pub trait Skills: Send + Sync + 'static {
    /// Reads the skill as it is now. Never returns another one with the same name.
    fn package(&self, id: &str) -> impl Future<Output = Result<SkillPackage, SkillProblem>> + Send;

    /// Makes sure that the server has a complete copy, and returns its directory there. Tells
    /// `progress` how far it is if something has to be sent.
    fn deliver(
        &self,
        link: &HelperLink,
        package: &SkillPackage,
        progress: &watch::Sender<Option<UploadProgress>>,
    ) -> impl Future<Output = Result<RemotePath, CallError>> + Send;
}

/// Why there is nothing to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillProblem {
    /// Nothing usable is installed under this id.
    Removed,
    Unsuited {
        name: String,
        reason: Unsuited,
    },
    /// It could not be read, which says nothing about whether it is still installed.
    Unreadable {
        name: Option<String>,
        detail: String,
    },
}

/// Bytes of the skill's files, all of them and those the server has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadProgress {
    pub sent: u64,
    pub total: u64,
}

/// How far the loading of a skill got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLoad {
    /// `None` if nobody knows the skill.
    pub name: Option<String>,
    pub state: SkillLoadState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillLoadState {
    /// Also after the call was answered, as long as the upload goes on. The progress is known once
    /// files are being sent.
    Loading(Option<UploadProgress>),
    Ready {
        directory: RemotePath,
    },
    Removed,
    Unsuited(Unsuited),
    Unreadable {
        detail: String,
    },
    UploadFailed {
        detail: String,
    },
    /// The reason is the refusal of the call.
    NotLoaded,
}
