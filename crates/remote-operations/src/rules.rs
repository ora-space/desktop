//! How the record changes. Reports may arrive late, twice or out of order, so every rule only
//! ever moves an operation forward, and the first outcome stays.

use ora_domain::{RemoteOperation, RemoteOperationPhase};
use ora_remote_protocol::{
    OperationReport, OperationState, ProcessEvidence, RemoteProcess, RemoteProcesses,
};

use crate::operation::{Outcome, encode};

/// Takes over what the server says about an operation.
pub(crate) fn observe(operation: &mut RemoteOperation, report: &OperationReport) {
    let was_finished = operation.phase == RemoteOperationPhase::Finished;
    operation.registered_at = Some(millis(report.registered_at_ms));
    let is_news = match &report.state {
        OperationState::Registered => !was_finished,
        OperationState::Started { .. } => {
            if !was_finished {
                operation.phase = RemoteOperationPhase::Started;
            }
            !was_finished
        }
        OperationState::Finished { at_ms, outcome } => {
            finish(operation, &outcome.clone().into(), millis(*at_ms));
            // Once nothing is left of a finished command, nothing can come back.
            !was_finished || operation.processes.is_some()
        }
    };
    if is_news {
        operation.processes = match &report.processes {
            RemoteProcesses::None => None,
            processes => Some(encode(processes)),
        };
    }
    settle_stop(operation, &report.processes);
}

/// Decides the outcome of an operation about which the server has nothing to say, so it is not
/// told about the decision either.
pub(crate) fn conclude(operation: &mut RemoteOperation, outcome: &Outcome, now: i64) {
    if operation.phase == RemoteOperationPhase::Finished {
        return;
    }
    finish(operation, outcome, now);
    operation.registered_at = None;
    abandon(operation);
}

/// Gives up everything that was still to be arranged with the server, because its record of the
/// operation is gone. The outcome stays.
pub(crate) fn abandon(operation: &mut RemoteOperation) {
    operation.processes = None;
    operation.acknowledged = true;
    if let Some(stop) = &mut operation.stop {
        stop.pending = false;
    }
}

fn finish(operation: &mut RemoteOperation, outcome: &Outcome, at: i64) {
    if operation.phase == RemoteOperationPhase::Finished {
        return;
    }
    operation.phase = RemoteOperationPhase::Finished;
    operation.outcome = Some(encode(outcome));
    operation.is_unknown = matches!(outcome, Outcome::Unknown(_));
    operation.finished_at = Some(at);
}

/// A stop is confirmed once the command has ended and nothing is left that certainly belongs to
/// it. Other processes are never ended by themselves, so waiting for them would never end.
fn settle_stop(operation: &mut RemoteOperation, processes: &RemoteProcesses) {
    let is_over = operation.phase == RemoteOperationPhase::Finished && !has_confirmed(processes);
    if let Some(stop) = &mut operation.stop
        && is_over
    {
        stop.pending = false;
    }
}

fn has_confirmed(processes: &RemoteProcesses) -> bool {
    let confirmed = |process: &RemoteProcess| process.evidence == ProcessEvidence::Confirmed;
    match processes {
        RemoteProcesses::None => false,
        // While there is a supervisor, something is left even if the list is just empty.
        RemoteProcesses::Supervised(_) => true,
        RemoteProcesses::Unsupervised(found) => found.iter().any(confirmed),
    }
}

fn millis(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}
