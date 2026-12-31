//! Reading files for agents, and what must have been read before a file may be changed.

use ora_domain::{RemoteConnectionId, SessionId};
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::limits::EDIT_MAX_BYTES;
use ora_remote_protocol::{
    ErrorCode, ExpectedContent, FileSlice, FileStatus, NodeKind, ReadFile, RemoteError, RemotePath,
    Sha256Digest, StatPaths,
};
use thiserror::Error;

use crate::access::{Access, Availability};
use crate::refusal::Refusal;
use crate::{RemoteOperations, StorageError, lock};

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ReadError {
    /// There is no connection, or it was lost before the answer came. Reading again is harmless.
    #[error("the server cannot be used now")]
    Unavailable,
    #[error("the server did not read the file: {0}")]
    Refused(RemoteError),
}

/// What a path leads to right now.
enum Target {
    Missing,
    File(RemotePath),
}

impl RemoteOperations {
    /// Reads a part of a file for the session's agent, also while earlier operations are still
    /// being looked up. All of the returned text counts as read, so it must reach the agent
    /// unshortened: ask for less instead.
    pub async fn read_file(
        &self,
        connection: &RemoteConnectionId,
        session: &SessionId,
        request: &ReadFile,
    ) -> Result<FileSlice, ReadError> {
        let (Access::Checking(link, _) | Access::Ready(link)) = self.access(connection) else {
            return Err(ReadError::Unavailable);
        };
        let context = lock(&self.0.reads).context(session);
        let slice = link.call(request).await.map_err(read_failed)?;
        lock(&self.0.reads).saw(session, context, &slice);
        Ok(slice)
    }

    /// Starts a new context for the session: another agent, or the same one without its memory.
    /// Files have to be read again before they are changed, and unknown outcomes told again.
    pub async fn forget_context(&self, session: &SessionId) -> Result<(), StorageError> {
        lock(&self.0.reads).forget(session);
        self.0.log.untell_unknown(session.clone()).await
    }

    /// The file an edit may change, by its real path and content. What only a later context than
    /// the given one has read does not count.
    pub(crate) async fn read_before(
        &self,
        link: &HelperLink,
        session: &SessionId,
        context: u64,
        path: &RemotePath,
    ) -> Result<(RemotePath, Sha256Digest), Refusal> {
        match target(link, path).await? {
            Target::Missing => Err(Refusal::Refused(RemoteError::new(
                ErrorCode::NotFound,
                format!("{path} does not exist"),
            ))),
            Target::File(real_path) => {
                let digest = lock(&self.0.reads).digest(session, context, &real_path);
                match digest {
                    Some(digest) => Ok((real_path, digest)),
                    None => Err(Refusal::NotRead { real_path }),
                }
            }
        }
    }

    /// What a write may replace as a whole, by the same rule. A file that does not exist has no
    /// real path.
    pub(crate) async fn read_completely_before(
        &self,
        link: &HelperLink,
        session: &SessionId,
        context: u64,
        path: &RemotePath,
    ) -> Result<(Option<RemotePath>, ExpectedContent), Refusal> {
        match target(link, path).await? {
            Target::Missing => Ok((None, ExpectedContent::Absent)),
            Target::File(real_path) => {
                let whole = lock(&self.0.reads).whole(session, context, &real_path);
                match whole {
                    Ok(expected) => Ok((Some(real_path), expected)),
                    Err(gaps) => Err(Refusal::NotReadCompletely { real_path, gaps }),
                }
            }
        }
    }
}

fn read_failed(error: CallError) -> ReadError {
    match error {
        CallError::Remote(error) => ReadError::Refused(error),
        CallError::NotSent(_) | CallError::Lost => ReadError::Unavailable,
        CallError::UnreadableReply(detail) => {
            ReadError::Refused(RemoteError::new(ErrorCode::Unrecognized, detail))
        }
    }
}

/// Resolves a path on the server. The answer may be outdated at once; the server compares the
/// real path and the content again when it makes the change.
async fn target(link: &HelperLink, path: &RemotePath) -> Result<Target, Refusal> {
    let request = StatPaths {
        paths: vec![path.clone()],
        within: None,
    };
    let status = match link.call(&request).await {
        Ok(reply) => reply.statuses.into_iter().next(),
        Err(error) => {
            return Err(match read_failed(error) {
                ReadError::Unavailable => Refusal::Unavailable(Availability::Disconnected),
                ReadError::Refused(error) => Refusal::Refused(error),
            });
        }
    };
    let refused = |code, problem: &str| {
        Err(Refusal::Refused(RemoteError::new(
            code,
            format!("{path} {problem}"),
        )))
    };
    match status {
        Some(FileStatus::Found(file)) if file.kind != NodeKind::File => {
            refused(ErrorCode::NotAFile, "is not a file")
        }
        // Reading it would never be enough, since it gets no digest.
        Some(FileStatus::Found(file)) if file.size > EDIT_MAX_BYTES => {
            refused(ErrorCode::TooLarge, "is too large to be changed as text")
        }
        Some(FileStatus::Found(file)) => Ok(Target::File(file.real_path)),
        Some(FileStatus::Failed(error)) if error.code == ErrorCode::NotFound => Ok(Target::Missing),
        Some(FileStatus::Failed(error)) => Err(Refusal::Refused(error)),
        None => refused(ErrorCode::Unrecognized, "was not looked up"),
    }
}
