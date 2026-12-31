//! Recording an operation, sending it once, and taking in the answer.

use std::collections::BTreeMap;

use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationKind, RemoteOperationPhase, SessionId,
};
use ora_logging::ora_warn;
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    AcknowledgeOperation, CommandMode, EditFile, ErrorCode, GetOperation, Method, OperationId,
    OperationLookup, OperationOutcome, OperationReport, OperationState, OperationSubject,
    RemotePath, StartCommand, UnreadableOperation, WriteFile,
};
use uuid::Uuid;

use crate::access::Access;
use crate::log::{now, stored_id};
use crate::operation::{NotExecuted, Operation, Outcome, encode};
use crate::reads::Change;
use crate::refusal::Refusal;
use crate::stopping::is_pending;
use crate::{RemoteOperations, lock, rules};

/// On whose behalf something is done. It comes from the session, never from an agent's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub connection: RemoteConnectionId,
    pub session: SessionId,
    /// The turn the request belongs to; foreground commands end with it when the user stops it.
    pub turn: String,
}

/// Replaces one piece of text in a file the session has read. The text must occur exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditRequest {
    pub path: RemotePath,
    /// The project directory; the result says whether the file lies outside it.
    pub project: RemotePath,
    pub old_text: String,
    pub new_text: String,
}

/// Creates a file, or replaces all of a file the session has read completely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    pub path: RemotePath,
    pub project: RemotePath,
    pub content: String,
}

/// Runs a shell command without input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    pub command: String,
    pub directory: RemotePath,
    /// Added to the account's own environment. It is not recorded, since it may hold secrets.
    pub environment: BTreeMap<String, String>,
    pub mode: CommandMode,
}

/// What is recorded of a request.
struct Draft {
    kind: RemoteOperationKind,
    subject: OperationSubject,
    /// For changes of files: the context that asked, and what the result says about the file.
    change: Option<(u64, Change)>,
}

impl RemoteOperations {
    /// Edits a file. Returns once the operation is recorded; [`Self::wait`] gives the outcome.
    pub async fn edit(&self, owner: &Owner, request: EditRequest) -> Result<Operation, Refusal> {
        let context = lock(&self.0.reads).context(&owner.session);
        let link = self.admit(owner).await?;
        let (real_path, expected) = self
            .read_before(&link, &owner.session, context, &request.path)
            .await?;
        let replaced = expected.clone();
        let draft = Draft {
            change: Some((context, Change::Edit { replaced })),
            kind: RemoteOperationKind::Edit,
            subject: OperationSubject::Edit {
                path: request.path.clone(),
            },
        };
        self.begin(owner, draft, |operation| EditFile {
            operation,
            path: request.path,
            project: request.project,
            expected,
            expected_path: Some(real_path),
            old_text: request.old_text,
            new_text: request.new_text,
        })
        .await
    }

    /// Creates or replaces a file. Returns once the operation is recorded.
    pub async fn write(&self, owner: &Owner, request: WriteRequest) -> Result<Operation, Refusal> {
        let context = lock(&self.0.reads).context(&owner.session);
        let link = self.admit(owner).await?;
        let (real_path, expected) = self
            .read_completely_before(&link, &owner.session, context, &request.path)
            .await?;
        let draft = Draft {
            change: Some((context, Change::Write)),
            kind: RemoteOperationKind::Write,
            subject: OperationSubject::Write {
                path: request.path.clone(),
            },
        };
        self.begin(owner, draft, |operation| WriteFile {
            operation,
            path: request.path,
            project: request.project,
            expected,
            expected_path: real_path,
            content: request.content,
        })
        .await
    }

    /// Starts a command. Returns once the operation is recorded. Dropping the caller's future does
    /// not affect the command.
    pub async fn run(&self, owner: &Owner, request: CommandRequest) -> Result<Operation, Refusal> {
        request
            .mode
            .timeout()
            .map_err(|error| Refusal::Invalid(error.to_string()))?;
        let draft = Draft {
            change: None,
            kind: match request.mode {
                CommandMode::Foreground { .. } => RemoteOperationKind::ForegroundCommand,
                CommandMode::Background => RemoteOperationKind::BackgroundCommand,
            },
            subject: OperationSubject::Command {
                command: request.command.clone(),
                directory: request.directory.clone(),
                mode: request.mode,
            },
        };
        self.begin(owner, draft, |operation| StartCommand {
            operation,
            command: request.command,
            directory: request.directory,
            environment: request.environment,
            mode: request.mode,
        })
        .await
    }

    /// Records an operation and hands it to a task that sends it once.
    async fn begin<M>(
        &self,
        owner: &Owner,
        draft: Draft,
        request: impl FnOnce(OperationId) -> M,
    ) -> Result<Operation, Refusal>
    where
        M: Method<Reply = OperationReport> + Send + Sync + 'static,
    {
        let id = OperationId::new(Uuid::new_v4().to_string())
            .map_err(|error| Refusal::Invalid(error.to_string()))?;
        let request = request(id.clone());
        let (operations, owner) = (self.clone(), owner.clone());
        // A caller that gives up in between must not leave a recorded operation that nobody sends.
        let recorded = tokio::spawn(async move {
            let admission = operations.0.admission.clone().read_owned().await;
            let link = operations.admit(&owner).await?;
            let session = owner.session.clone();
            let now = now();
            let row = RemoteOperation {
                id: stored_id(&id),
                connection_id: owner.connection,
                session_id: Some(owner.session),
                turn_id: Some(owner.turn),
                kind: draft.kind,
                subject: encode(&draft.subject),
                record_id: link.ready().record.id.to_string(),
                registration: None,
                phase: RemoteOperationPhase::Dispatched,
                outcome: None,
                is_unknown: false,
                processes: None,
                acknowledged: false,
                stop: None,
                discarded: false,
                told: false,
                created_at: now,
                updated_at: now,
                finished_at: None,
            };
            let operation = operations.0.log.insert(row).await?;
            // Only what is on record gets a result, which ends this again. No check runs before
            // the admission is given back.
            if let Some((context, change)) = draft.change {
                let mut reads = lock(&operations.0.reads);
                reads.begin(&session, context, id.clone(), change);
            }
            drop(admission);
            tokio::spawn(async move { operations.send(&link, id, request).await });
            Ok(operation)
        });
        recorded
            .await
            .unwrap_or_else(|error| Err(Refusal::Invalid(error.to_string())))
    }

    /// Whether the session may write and run commands now.
    async fn admit(&self, owner: &Owner) -> Result<HelperLink, Refusal> {
        {
            let closed = lock(&self.0.closed);
            if closed.sessions.contains(&owner.session) {
                return Err(Refusal::SessionDeleted);
            }
            let turn = (owner.session.clone(), owner.turn.clone());
            if closed.turns.contains(&turn) {
                return Err(Refusal::TurnStopped);
            }
        }
        let link = match self.access(&owner.connection) {
            Access::Ready(link) => link,
            access => return Err(Refusal::Unavailable(access.availability())),
        };
        let unknown = self.0.log.untold_unknown(owner.session.clone()).await?;
        if unknown.is_empty() {
            Ok(link)
        } else {
            Err(Refusal::UnknownOutcomes(unknown))
        }
    }

    /// Sends a recorded operation. It is never sent again, whatever comes of it.
    async fn send<M>(&self, link: &HelperLink, id: OperationId, request: M)
    where
        M: Method<Reply = OperationReport> + Send + Sync + 'static,
    {
        let reason = match link.call(&request).await {
            Ok(report) => {
                let row = self.observe(link, &report).await;
                return self.stop_if_wanted(link, row).await;
            }
            // Every error means that this request began nothing.
            Err(CallError::Remote(error)) => NotExecuted::Refused(error),
            Err(CallError::NotSent(detail)) => NotExecuted::NotSent { detail },
            // Only the server knows. The next login asks it.
            Err(CallError::Lost) => return,
            Err(CallError::UnreadableReply(_)) => {
                let row = self.inquire(link, &id).await;
                return self.stop_if_wanted(link, row).await;
            }
        };
        lock(&self.0.reads).finish(&id, None);
        let outcome = Outcome::NotExecuted(reason);
        let concluded = self
            .0
            .log
            .update(vec![stored_id(&id)], move |operation| {
                rules::conclude(operation, &outcome, now());
            })
            .await;
        if let Err(error) = concluded {
            // The next login finds nothing on the server and decides the same.
            ora_warn!(operation = %id.as_str(), error = %error, "outcome of a remote operation was not recorded");
        }
    }

    /// Somebody may have wanted to stop the command before the server knew it.
    async fn stop_if_wanted(&self, link: &HelperLink, row: Option<RemoteOperation>) {
        if let Some(row) = row.filter(is_pending) {
            self.carry_out(link, &row, Vec::new()).await;
        }
    }

    /// Asks for the state of one operation. Returns what is on record then.
    pub(crate) async fn inquire(
        &self,
        link: &HelperLink,
        id: &OperationId,
    ) -> Option<RemoteOperation> {
        let question = GetOperation {
            operation: id.clone(),
        };
        match link.call(&question).await {
            Ok(OperationLookup::Found(report)) => self.observe(link, &report).await,
            Ok(OperationLookup::Unreadable(found)) => self.observe_unreadable(found).await,
            Ok(OperationLookup::NotRecorded) | Err(_) => None,
        }
    }

    /// Takes in what the server says about an operation, and lets it know that an outcome is
    /// saved. Returns what is on record then.
    pub(crate) async fn observe(
        &self,
        link: &HelperLink,
        report: &OperationReport,
    ) -> Option<RemoteOperation> {
        let (id, news) = (stored_id(&report.operation), report.clone());
        // Before anybody hears of the outcome, so that the next change of the file can follow.
        self.follow_change(report);
        let updated = self
            .0
            .log
            .update(vec![id], move |operation| rules::observe(operation, &news))
            .await;
        match updated {
            Ok(mut rows) => {
                let row = rows.pop()?;
                self.acknowledge(link, &row).await;
                Some(row)
            }
            // The server keeps everything that was not acknowledged, so nothing is lost.
            Err(error) => {
                ora_warn!(operation = %report.operation.as_str(), error = %error, "state of a remote operation was not recorded");
                None
            }
        }
    }

    /// Takes in what is left to say about an operation whose record the server cannot read.
    pub(crate) async fn observe_unreadable(
        &self,
        found: UnreadableOperation,
    ) -> Option<RemoteOperation> {
        let id = found.operation.clone();
        let updated = self
            .0
            .log
            .update(vec![stored_id(&id)], move |operation| {
                // Otherwise the next login decides, should the failure not pass.
                if rules::is_final(operation, &found) {
                    rules::give_up(operation, &found, now());
                }
            })
            .await;
        match updated {
            Ok(mut rows) => rows.pop(),
            Err(error) => {
                ora_warn!(operation = %id, error = %error, "state of a remote operation was not recorded");
                None
            }
        }
    }

    /// Notes what a finished change of a file means for what its session has read.
    pub(crate) fn follow_change(&self, report: &OperationReport) {
        let OperationState::Finished { outcome, .. } = &report.state else {
            return;
        };
        let receipt = match outcome {
            OperationOutcome::Written(receipt) => Some(receipt),
            _ => None,
        };
        lock(&self.0.reads).finish(&report.operation, receipt);
    }

    /// Lets the server forget the output some day, once the outcome is on record here.
    pub(crate) async fn acknowledge(&self, link: &HelperLink, row: &RemoteOperation) {
        if row.phase != RemoteOperationPhase::Finished {
            return;
        }
        if !row.acknowledged {
            self.send_acknowledgement(link, row).await;
        }
        if row.discarded {
            // Unless something of it still runs, nobody needs it any more.
            let _ = self.0.log.remove_discarded(row.connection_id.clone()).await;
        }
    }

    async fn send_acknowledgement(&self, link: &HelperLink, row: &RemoteOperation) {
        let Ok(operation) = OperationId::new(row.id.as_ref()) else {
            return;
        };
        let accepted = match link.call(&AcknowledgeOperation { operation }).await {
            Ok(_) => true,
            // There is nothing left that would have to be kept.
            Err(CallError::Remote(error)) => matches!(
                error.code,
                ErrorCode::OperationNotFound | ErrorCode::RecordDamaged
            ),
            Err(_) => false,
        };
        if accepted {
            // If this is lost, the next login only acknowledges once more.
            let _ = self
                .0
                .log
                .update(vec![row.id.clone()], |operation| {
                    operation.acknowledged = true;
                })
                .await;
        }
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
