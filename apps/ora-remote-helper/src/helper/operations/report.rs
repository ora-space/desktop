//! Telling the state of an operation from its files, for as far as it came.

use crate::helper::clock::boot_id;
use crate::helper::command::MARK;
use crate::helper::error::io_failure;
use crate::helper::operations::record::{Effect, Started};
use crate::helper::operations::{Operations, Record};
use crate::helper::processes::{descendants, describe, in_session};
use ora_remote_protocol::{
    ErrorCode, OperationOutcome, OperationReport, OperationState, ProcessEvidence, ProcessRef,
    RemoteError, RemoteProcess, RemoteProcesses,
};
use ora_utils::process::{EnvironmentMark, MarkScope};
use std::io;
use std::path::Path;

impl Operations {
    /// Describes an operation. If it was interrupted, its outcome is decided first, for good.
    pub fn report(&self, record: &Record) -> Result<OperationReport, RemoteError> {
        self.settle(record)?;
        self.describe(record)
    }

    /// Describes an operation as it is recorded.
    pub fn describe(&self, record: &Record) -> Result<OperationReport, RemoteError> {
        let specification = record.specification()?;
        let started = record.started()?;
        let mut finished = record.finished()?;
        let processes = loop {
            let processes = match &started {
                Some(started) => processes(record, started)?,
                None => RemoteProcesses::None,
            };
            // Processes seen before the end say nothing about what the command left behind.
            let was_running = finished.is_none();
            finished = record.finished()?;
            if !(was_running && finished.is_some()) {
                break processes;
            }
        };
        let was_started = Some(started.is_some());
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
        let acknowledged = record.acknowledged()?.is_some();
        // A record that is closed meanwhile looks like one that lacks its later stages.
        record.specification()?;
        let report = OperationReport {
            operation: specification.operation,
            subject: specification.subject,
            epoch: specification.epoch,
            registered_at_ms: specification.registered_at_ms,
            registration: specification.registration,
            state,
            was_started,
            processes,
            acknowledged: false,
        };
        Ok(if acknowledged {
            as_acknowledged(report)
        } else {
            report
        })
    }
}

/// What is reported, and kept without a limit, once Ora has the outcome: without the lines of the
/// user's files.
pub fn as_acknowledged(mut report: OperationReport) -> OperationReport {
    if let OperationState::Finished {
        outcome: OperationOutcome::Written(receipt),
        ..
    } = &mut report.state
    {
        receipt.change = None;
    }
    report.acknowledged = true;
    report
}

/// Whether anything of a command of some connection may still run. What cannot be read counts,
/// apart from damaged records.
pub fn has_running(operations: &Path) -> bool {
    Record::all(operations).map_or(true, |records| {
        records.iter().any(|(_, record)| may_run(record))
    })
}

/// Whether anything of an operation may still run. A damaged record only counts while it has a
/// supervisor, since it would count forever otherwise.
pub fn may_run(record: &Record) -> bool {
    let found = record
        .started()
        .and_then(|started| started.map_or(Ok(RemoteProcesses::None), |it| processes(record, &it)));
    match found {
        Ok(found) => found != RemoteProcesses::None,
        Err(error) if error.code == ErrorCode::RecordDamaged => {
            record.is_supervised().unwrap_or(true)
        }
        Err(_) => true,
    }
}

/// The processes of a started operation that still run. Only commands have any.
pub fn processes(record: &Record, started: &Started) -> Result<RemoteProcesses, RemoteError> {
    if matches!(started.effect, Effect::Change(_)) || record.is_over() {
        return Ok(RemoteProcesses::None);
    }
    let failed = |error: io::Error| io_failure("/proc", &error);
    // A lock that cannot be looked at may be held.
    if record.is_supervised().unwrap_or(true) {
        let supervisor = record.living_supervisor().map_err(failed)?;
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
    if matches!(record.finished(), Ok(Some(_))) {
        let _ = record.set_over();
    }
    Ok(RemoteProcesses::None)
}

/// Looks for what a command left behind when its supervisor was killed.
fn unsupervised(record: &Record, started: &Started) -> io::Result<Vec<RemoteProcess>> {
    let Some(scope) = mark_scope(started)? else {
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

/// What certainly belongs to a started command. There is nothing to look for when the server was
/// restarted since, which no process survives.
pub fn mark_scope(started: &Started) -> io::Result<Option<MarkScope>> {
    match &started.effect {
        Effect::Command { mark } if started.boot == boot_id()? => {
            let mark = EnvironmentMark::new(MARK, mark)?;
            let user = rustix::process::getuid().as_raw();
            Ok(Some(MarkScope::new(mark, started.ticks, user)))
        }
        _ => Ok(None),
    }
}
