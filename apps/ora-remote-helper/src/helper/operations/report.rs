//! Telling the state of an operation from its files, and settling what an interruption left open.

use crate::helper::clock::boot_id;
use crate::helper::command::MARK;
use crate::helper::error::io_failure;
use crate::helper::operations::{Operations, Record, Started};
use crate::helper::processes::{descendants, describe, in_session};
use ora_remote_protocol::{
    OperationOutcome, OperationReport, OperationState, OperationSubject, ProcessEvidence,
    ProcessRef, RemoteError, RemoteProcess, RemoteProcesses,
};
use ora_utils::process::{EnvironmentMark, MarkScope};
use std::io;

impl Operations {
    /// Describes an operation. If it was interrupted, its outcome is decided first, for good.
    pub fn report(&self, record: &Record) -> Result<OperationReport, RemoteError> {
        self.settle(record)?;
        let specification = record.specification()?;
        let started = record.started()?;
        let is_command = matches!(specification.subject, OperationSubject::Command { .. });
        let mut finished = record.finished()?;
        let processes = loop {
            let processes = match &started {
                Some(started) if is_command => processes(record, started)?,
                _ => RemoteProcesses::None,
            };
            // Processes seen before the end say nothing about what the command left behind.
            let was_running = finished.is_none();
            finished = record.finished()?;
            if !(was_running && finished.is_some()) {
                break processes;
            }
        };
        let state = match (finished, started) {
            (Some(finished), _) => OperationState::Finished {
                at_ms: finished.at_ms,
                outcome: finished.outcome,
            },
            (None, Some(started)) => OperationState::Started {
                at_ms: started.at_ms,
            },
            (None, None) => OperationState::Registered,
        };
        Ok(OperationReport {
            operation: specification.operation,
            subject: specification.subject,
            epoch: specification.epoch,
            registered_at_ms: specification.registered_at_ms,
            state,
            processes,
            acknowledged: record.acknowledged()?.is_some(),
        })
    }

    /// Decides the outcome of a command whose supervisor is gone without having recorded one.
    pub fn settle(&self, record: &Record) -> Result<(), RemoteError> {
        let is_lost = || -> Result<bool, RemoteError> {
            // In this order: a supervisor records the outcome before it lets go of its guard.
            Ok(record.started()?.is_some()
                && !record.is_supervised()?
                && record.finished()?.is_none())
        };
        if !is_lost()? {
            return Ok(());
        }
        // A command that is just being started looks the same, but only while its starter has the
        // turn.
        let _turn = self.connection.turn()?;
        if !is_lost()? {
            return Ok(());
        }
        let detail = "the supervisor ended without recording an outcome; the command may have run \
                      in part";
        record
            .finish(OperationOutcome::Unknown {
                detail: detail.to_owned(),
            })
            .map_err(|error| io_failure(record.directory.display(), &error))
    }
}

/// The processes of a command that still run.
fn processes(record: &Record, started: &Started) -> Result<RemoteProcesses, RemoteError> {
    if record.is_over() {
        return Ok(RemoteProcesses::None);
    }
    let failed = |error: io::Error| io_failure("/proc", &error);
    if record.is_supervised()? {
        let supervisor = record.supervisor()?;
        let found = supervisor.map_or(Ok(Vec::new()), |supervisor| descendants(supervisor.pid));
        return Ok(RemoteProcesses::Supervised(
            found
                .map_err(failed)?
                .into_iter()
                .map(|process| describe(process, ProcessEvidence::Confirmed))
                .collect(),
        ));
    }
    let found = unsupervised(record, started).map_err(failed)?;
    if !found.is_empty() {
        return Ok(RemoteProcesses::Unsupervised(found));
    }
    // Nothing is left that could start more. Remembering it keeps a session number that is given
    // out again later from being connected with this command.
    if record.finished()?.is_some() {
        let _ = record.set_over();
    }
    Ok(RemoteProcesses::None)
}

/// Looks for what a command left behind when its supervisor was killed.
fn unsupervised(record: &Record, started: &Started) -> io::Result<Vec<RemoteProcess>> {
    let Some(scope) = mark_scope(record, started)? else {
        return Ok(Vec::new());
    };
    let marked: Vec<_> = scope
        .scan()?
        .claimed
        .into_iter()
        .map(|process| ProcessRef {
            pid: process.pid,
            start_ticks: process.start_ticks,
        })
        .collect();
    let supervisor = record.supervisor().ok().flatten();
    let same_session = match supervisor {
        Some(supervisor) => in_session(supervisor.pid, started.ticks)?,
        None => Vec::new(),
    };
    let only_session = same_session
        .into_iter()
        .filter(|process| !marked.contains(process))
        .map(|process| describe(process, ProcessEvidence::SessionOnly));
    Ok(marked
        .iter()
        .map(|process| describe(*process, ProcessEvidence::Confirmed))
        .chain(only_session)
        .collect())
}

/// What certainly belongs to a command; `None` when the server was restarted since, which no
/// process survives.
pub fn mark_scope(record: &Record, started: &Started) -> io::Result<Option<MarkScope>> {
    if started.boot != boot_id()? {
        return Ok(None);
    }
    let id = record.directory.file_name().unwrap_or_default();
    let mark = EnvironmentMark::new(MARK, id.to_string_lossy())?;
    let user = rustix::process::getuid().as_raw();
    Ok(Some(MarkScope::new(mark, started.ticks, user)))
}
