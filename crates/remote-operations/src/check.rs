//! The check after every login: what became of the operations whose outcome is not known here.
//!
//! All answers are collected first, then all conclusions are stored in one transaction, and only
//! then new writes and commands are accepted. A failure in between leaves the record as it was.

use std::collections::{BTreeSet, HashMap};

use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase,
};
use ora_logging::ora_warn;
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    CommandMode, ErrorCode, GetOperation, ListOperations, OperationId, OperationLookup,
    OperationReport, OperationSubject,
};
use thiserror::Error;
use tokio::task::JoinSet;

use crate::access::Access;
use crate::log::{StorageError, now, stored_id};
use crate::operation::encode;
use crate::rules::{self, Answer};
use crate::stopping::is_pending;
use crate::{OperationEvent, RemoteOperations, lock};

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

    /// Settles everything that is open, and announces what turned out to be unknown.
    pub(crate) async fn check(
        &self,
        connection: &RemoteConnectionId,
        link: &HelperLink,
    ) -> Result<(), CheckError> {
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
        for (id, answer) in &answers {
            if rows.contains_key(id) {
                continue;
            }
            let row = match (log.stored(id.clone()).await?, answer) {
                (Some(row), _) => row,
                (None, Answer::Found(report)) => {
                    let row = unowned(connection, &record, report);
                    log.insert(row.clone()).await?;
                    row
                }
                // Nobody can say what it was.
                (None, Answer::Missing | Answer::Damaged(_)) => continue,
            };
            rows.insert(id.clone(), row);
        }

        for (id, answer) in &answers {
            match answer {
                Answer::Found(report) => self.follow_change(report),
                Answer::Missing | Answer::Damaged(_) => {
                    if let Ok(id) = OperationId::new(id.as_ref()) {
                        lock(&self.0.reads).finish(&id, None);
                    }
                }
            }
        }
        let is_intact = rows.values().all(|row| {
            row.record_id != record
                || answers
                    .get(&row.id)
                    .is_none_or(|answer| rules::agrees(row, answer))
        });
        if !is_intact {
            ora_warn!(connection_id = %connection, "the server's record of operations went back to an older state");
        }
        let before: BTreeSet<_> = rows
            .values()
            .filter(|row| row.is_unknown)
            .map(|row| row.id.to_string())
            .collect();
        let present: Vec<_> = answers
            .iter()
            .filter(|(_, answer)| matches!(answer, Answer::Found(_)))
            .map(|(id, _)| id.clone())
            .collect();
        let (ids, current, at) = (rows.into_keys().collect(), record.clone(), now());
        let settled = log
            .update(ids, move |row| {
                if let Some(answer) = answers.get(&row.id) {
                    let is_proof = is_intact && row.record_id == current;
                    rules::settle(row, answer, is_proof, at);
                }
            })
            .await?;
        if !is_intact {
            // The rest of the missing operations has served as evidence now. From here on the
            // record is complete again.
            log.forget_registrations(connection.clone(), record, present)
                .await?;
        }
        let unknown = settled
            .iter()
            .filter(|row| row.is_unknown && !before.contains(row.id.as_ref()))
            .filter_map(|row| OperationId::new(row.id.as_ref()).ok())
            .collect();
        let _ = self.0.events.send(OperationEvent::Checked {
            connection: connection.clone(),
            unknown,
        });
        Ok(())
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
        for id in page.damaged {
            answers.insert(stored_id(&id), Answer::Damaged(String::new()));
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
        Err(CallError::Remote(error)) if error.code == ErrorCode::RecordDamaged => {
            Ok(Answer::Damaged(error.message))
        }
        Err(error) => Err(error.into()),
    }
}

/// An operation found on the server only. It belongs to no session, so it is only shown and
/// stopped by the user.
fn unowned(
    connection: &RemoteConnectionId,
    record: &str,
    report: &OperationReport,
) -> RemoteOperation {
    let now = now();
    RemoteOperation {
        id: stored_id(&report.operation),
        connection_id: connection.clone(),
        session_id: None,
        turn_id: None,
        kind: match &report.subject {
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
        },
        subject: encode(&report.subject),
        record_id: record.to_owned(),
        registered_at: None,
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
