//! The check after every login: what became of the operations whose outcome is not known here.
//!
//! All answers are collected first, then all conclusions are stored in one transaction, and only
//! then new writes and commands are accepted. A failure in between leaves the record as it was.

use std::collections::HashMap;

use ora_db::{RemoteOperationFindings, RemoteRecordSetback};
use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase,
};
use ora_logging::ora_warn;
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    CommandMode, GetOperation, ListOperations, OperationId, OperationLookup, OperationSubject,
    RemotePath, RemoteProcesses, UnreadableOperation,
};
use thiserror::Error;
use tokio::task::JoinSet;

use crate::access::Access;
use crate::log::{StorageError, now, stored_id};
use crate::operation::encode;
use crate::rules::{self, Answer};
use crate::stopping::is_pending;
use crate::{RemoteOperations, lock};

/// Operations asked for at once.
const PAGE: u32 = 100;

#[derive(Debug, Error)]
pub(crate) enum CheckError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("the server did not answer: {0}")]
    Call(#[from] CallError),
    #[error("the server lists operations in the wrong order")]
    Unordered,
    #[error("the server cannot read operation {}: {}", .0.operation, .0.error)]
    Unreadable(UnreadableOperation),
}

impl RemoteOperations {
    /// Asks the server for the current state of everything that may still be going on. Processes
    /// without a supervisor end without anybody noticing, so a list that is shown needs this from
    /// time to time. Does nothing without a usable connection.
    pub async fn refresh(&self, connection: &RemoteConnectionId) {
        if let Access::Ready(link) = self.access(connection) {
            self.catch_up(connection, &link).await;
        }
    }

    /// Settles everything that is open, and returns what no agent knows to be unknown. If a record
    /// cannot be read for a reason that may pass, this fails, unless `is_last_attempt`: then only
    /// that operation stays unknown.
    pub(crate) async fn check(
        &self,
        connection: &RemoteConnectionId,
        link: &HelperLink,
        is_last_attempt: bool,
    ) -> Result<Vec<OperationId>, CheckError> {
        let log = &self.0.log;
        let record = link.ready().record.id.to_string();
        let mut answers = listed(link).await?;
        let mut rows: HashMap<_, _> = log
            .open(connection.clone())
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        // Not open itself, but proof that the record still holds what it once held.
        if let Some(witness) = log
            .last_registered(connection.clone(), record.clone())
            .await?
        {
            rows.insert(witness.id.clone(), witness);
        }
        for id in rows.keys() {
            if !answers.contains_key(id) {
                answers.insert(id.clone(), ask(link, id).await?);
            }
        }
        // What the server lists may be closed here already, or unknown after Ora's own data was
        // restored from a backup.
        let mut found = Vec::new();
        for (id, answer) in &answers {
            if rows.contains_key(id) {
                continue;
            }
            if let Some(row) = log.stored(id.clone()).await? {
                rows.insert(id.clone(), row);
                continue;
            }
            let (kind, subject) = match answer {
                Answer::Found(report) => (kind_of(&report.subject), report.subject.clone()),
                // Only commands have processes. It runs, so it must be possible to stop it.
                Answer::Unreadable(it) if it.processes != RemoteProcesses::None => {
                    (RemoteOperationKind::BackgroundCommand, unknown_command()?)
                }
                // Nobody can say what it was, and nothing of it is left.
                Answer::Missing | Answer::Unreadable(_) => continue,
            };
            let row = unowned(connection, &record, id.clone(), kind, &subject);
            found.push(row.clone());
            rows.insert(id.clone(), row);
        }

        if !is_last_attempt {
            for (id, answer) in &answers {
                if let (Some(row), Answer::Unreadable(found)) = (rows.get(id), answer)
                    && !rules::is_final(row, found)
                {
                    return Err(CheckError::Unreadable(found.clone()));
                }
            }
        }

        for (id, answer) in &answers {
            match answer {
                Answer::Found(report) => self.follow_change(report),
                Answer::Missing | Answer::Unreadable(_) => {
                    if let Ok(id) = OperationId::new(id.as_ref()) {
                        lock(&self.0.reads).finish(&id, None);
                    }
                }
            }
        }
        let (fitting, others): (Vec<_>, Vec<_>) = rows.values().partition(|row| {
            row.record_id != record
                || answers
                    .get(&row.id)
                    .is_none_or(|answer| rules::agrees(row, answer))
        });
        let is_intact = others.is_empty();
        let setback = (!is_intact).then(|| {
            ora_warn!(connection_id = %connection, "the server's record of operations went back to an older state");
            // What is missing or older than it was has served as evidence once this is stored. From
            // then on the record is complete again.
            RemoteRecordSetback {
                connection_id: connection.clone(),
                record_id: record.clone(),
                except: fitting.into_iter().map(|row| row.id.clone()).collect(),
            }
        });
        let findings = RemoteOperationFindings {
            found,
            settled: rows.into_keys().collect(),
            setback,
        };
        let at = now();
        log.settle(findings, move |row| {
            if let Some(answer) = answers.get(&row.id) {
                let is_proof = is_intact && row.record_id == record;
                rules::settle(row, answer, is_proof, at);
            }
        })
        .await?;
        let unknown = log.untold_unknown_on(connection.clone()).await?;
        Ok(unknown.into_iter().map(|operation| operation.id).collect())
    }

    /// Tells the server what it still has to know after a login: outcomes that are saved here, and
    /// commands that somebody wanted to stop meanwhile.
    pub(crate) async fn attend_all(&self, connection: &RemoteConnectionId, link: &HelperLink) {
        match self.0.log.open(connection.clone()).await {
            Ok(rows) => {
                let mut stopping = JoinSet::new();
                for row in rows {
                    if is_pending(&row) {
                        // One command that takes long to end must not keep the others running.
                        let (operations, link, row) = (self.clone(), link.clone(), row.clone());
                        stopping.spawn(async move {
                            operations.carry_out(&link, &row, Vec::new()).await;
                        });
                    }
                    self.acknowledge(link, &row).await;
                }
                stopping.join_all().await;
                let _ = self.0.log.remove_discarded(connection.clone()).await;
            }
            Err(error) => {
                ora_warn!(connection_id = %connection, error = %error, "open remote operations were not read");
            }
        }
    }

    /// Asks again for everything open, because announcements were missed or nobody would announce
    /// it. Something that is just being sent may not have arrived yet, so only what the server
    /// knows counts.
    pub(crate) async fn catch_up(&self, connection: &RemoteConnectionId, link: &HelperLink) {
        let Ok(rows) = self.0.log.open(connection.clone()).await else {
            return;
        };
        for row in rows {
            if let Ok(id) = OperationId::new(row.id.as_ref()) {
                self.inquire(link, &id).await;
            }
        }
    }
}

/// Everything the server says needs attention.
async fn listed(link: &HelperLink) -> Result<HashMap<RemoteOperationId, Answer>, CheckError> {
    let mut answers = HashMap::new();
    let mut after = None;
    loop {
        let page = link
            .call(&ListOperations {
                after: after.clone(),
                limit: PAGE,
            })
            .await?;
        for report in page.operations {
            answers.insert(
                stored_id(&report.operation),
                Answer::Found(Box::new(report)),
            );
        }
        for found in page.unreadable {
            answers.insert(stored_id(&found.operation), Answer::Unreadable(found));
        }
        match page.next {
            None => return Ok(answers),
            next if next <= after => return Err(CheckError::Unordered),
            next => after = next,
        }
    }
}

/// Asks for one operation the server did not list.
async fn ask(link: &HelperLink, id: &RemoteOperationId) -> Result<Answer, CheckError> {
    let operation = OperationId::new(id.as_ref()).map_err(StorageError::unreadable)?;
    match link.call(&GetOperation { operation }).await {
        Ok(OperationLookup::Found(report)) => Ok(Answer::Found(report)),
        Ok(OperationLookup::NotRecorded) => Ok(Answer::Missing),
        Ok(OperationLookup::Unreadable(found)) => Ok(Answer::Unreadable(found)),
        Err(error) => Err(error.into()),
    }
}

fn kind_of(subject: &OperationSubject) -> RemoteOperationKind {
    match subject {
        OperationSubject::Edit { .. } => RemoteOperationKind::Edit,
        OperationSubject::Write { .. } => RemoteOperationKind::Write,
        OperationSubject::Command {
            mode: CommandMode::Foreground { .. },
            ..
        } => RemoteOperationKind::ForegroundCommand,
        OperationSubject::Command {
            mode: CommandMode::Background,
            ..
        } => RemoteOperationKind::BackgroundCommand,
    }
}

/// Stands for a command nobody has a description of any more, see [`Operation::subject`].
///
/// [`Operation::subject`]: crate::Operation::subject
fn unknown_command() -> Result<OperationSubject, StorageError> {
    Ok(OperationSubject::Command {
        command: String::new(),
        directory: RemotePath::new("/").map_err(StorageError::unreadable)?,
        mode: CommandMode::Background,
    })
}

/// An operation found on the server only. It belongs to no session, so it is only shown and
/// stopped by the user.
fn unowned(
    connection: &RemoteConnectionId,
    record: &str,
    id: RemoteOperationId,
    kind: RemoteOperationKind,
    subject: &OperationSubject,
) -> RemoteOperation {
    let now = now();
    RemoteOperation {
        id,
        connection_id: connection.clone(),
        session_id: None,
        turn_id: None,
        kind,
        subject: encode(subject),
        record_id: record.to_owned(),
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
    }
}
