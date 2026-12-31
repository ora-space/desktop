//! How the record changes. Reports may arrive late, twice or out of order, so every rule only
//! ever moves an operation forward, and the first outcome stays.

use ora_domain::{RemoteOperation, RemoteOperationPhase, RemoteRegistration};
use ora_remote_protocol::{
    ErrorCode, OperationOutcome, OperationReport, OperationState, ProcessEvidence, RemoteProcess,
    RemoteProcesses, UnreadableOperation, WriteReceipt,
};

use crate::operation::{NotExecuted, Outcome, UnknownOutcome, decode, encode};

/// What the server knows about one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    Found(Box<OperationReport>),
    Missing,
    /// There is a record, but it cannot be read.
    Unreadable(UnreadableOperation),
}

/// Takes over what the server says about an operation.
pub(crate) fn observe(operation: &mut RemoteOperation, report: &OperationReport) {
    let was_finished = operation.phase == RemoteOperationPhase::Finished;
    // One that was given up as evidence does not become evidence again, see `agrees`.
    if !was_finished || operation.registration.is_some() {
        operation.registration = Some(RemoteRegistration {
            epoch: stored_number(report.epoch.value()),
            number: stored_number(report.registration),
        });
    }
    let is_news = match &report.state {
        OperationState::Registered => !was_finished,
        OperationState::Started { .. } => {
            if !was_finished {
                operation.phase = RemoteOperationPhase::Started;
            }
            !was_finished
        }
        OperationState::Finished { at_ms, outcome } => {
            finish(operation, &outcome.clone().into(), stored_number(*at_ms));
            // Once nothing is left of a finished command, nothing can come back.
            !was_finished || operation.processes.is_some()
        }
    };
    if is_news {
        operation.processes = stored(&report.processes);
    }
    settle_stop(operation, &report.processes);
}

/// Applies the server's answer after a login. `is_proof` says that the record is the one the
/// operation was sent to and has lost nothing since.
pub(crate) fn settle(operation: &mut RemoteOperation, answer: &Answer, is_proof: bool, now: i64) {
    match answer {
        Answer::Found(report) => {
            // An older state of the record cannot know that the operation began after all.
            if !is_proof
                && let OperationState::Finished { outcome, .. } = &report.state
                && matches!(outcome, OperationOutcome::NotExecuted(_))
            {
                finish(
                    operation,
                    &Outcome::Unknown(UnknownOutcome::RecordsLost),
                    now,
                );
            }
            observe(operation, report);
            if matches!(report.state, OperationState::Finished { .. }) && !report.acknowledged {
                // The server does not know, or no longer, that the outcome is saved here. It would
                // report the operation at every login.
                operation.acknowledged = false;
            }
        }
        Answer::Unreadable(found) => give_up(operation, found, now),
        Answer::Missing if is_proof && operation.registration.is_none() => {
            conclude(
                operation,
                &Outcome::NotExecuted(NotExecuted::NeverArrived),
                now,
            );
        }
        Answer::Missing => {
            conclude(
                operation,
                &Outcome::Unknown(UnknownOutcome::RecordsLost),
                now,
            );
        }
    }
}

/// Accepts that an operation's outcome will stay unknown because its record cannot be read. What it
/// started may still run and can be stopped, so that is followed as before.
pub(crate) fn give_up(operation: &mut RemoteOperation, found: &UnreadableOperation, now: i64) {
    let detail = found.error.message.clone();
    let outcome = Outcome::Unknown(UnknownOutcome::RecordDamaged { detail });
    let was_over =
        operation.phase == RemoteOperationPhase::Finished && operation.processes.is_none();
    finish(operation, &outcome, now);
    // The server cannot note it.
    operation.acknowledged = true;
    if !was_over {
        operation.processes = stored(&found.processes);
    }
    settle_stop(operation, &found.processes);
}

/// Whether an unreadable record says all it ever will. Other failures may pass.
pub(crate) fn is_final(operation: &RemoteOperation, found: &UnreadableOperation) -> bool {
    found.error.code == ErrorCode::RecordDamaged
        || operation.phase == RemoteOperationPhase::Finished
}

/// Whether an answer fits what the server said about the operation before. If it does not, the
/// server's record went back to an older state.
pub(crate) fn agrees(operation: &RemoteOperation, answer: &Answer) -> bool {
    if operation.registration.is_none() {
        return true;
    }
    let report = match answer {
        Answer::Found(report) => report,
        Answer::Missing => return false,
        // It is still there, so nothing before it was lost.
        Answer::Unreadable(_) => return true,
    };
    let known = operation
        .outcome
        .as_deref()
        .and_then(|outcome| decode::<Outcome>(outcome).ok());
    match (known, &report.state) {
        // This was decided here, so the server need not say the same.
        (Some(Outcome::Unknown(UnknownOutcome::RecordsLost)), _) => true,
        (Some(known), OperationState::Finished { outcome, .. }) => {
            is_same(&known, &outcome.clone().into())
        }
        (Some(_), OperationState::Registered | OperationState::Started { .. }) => false,
        (None, OperationState::Registered) => operation.phase == RemoteOperationPhase::Dispatched,
        (None, OperationState::Started { .. }) => true,
        (None, OperationState::Finished { outcome, .. }) => {
            operation.phase != RemoteOperationPhase::Started
                || !denies_start(outcome, report.was_started)
        }
    }
}

/// Whether the outcome means that the operation was never even marked as started. A started one
/// may also turn out to have had no effect, which is no contradiction.
fn denies_start(outcome: &OperationOutcome, was_started: Option<bool>) -> bool {
    let OperationOutcome::NotExecuted(error) = outcome else {
        return false;
    };
    // A helper that does not say uses this code for both.
    !was_started.unwrap_or(error.code != ErrorCode::Superseded)
}

/// Decides the outcome of an operation about which the server has nothing to say, so it is not
/// told about the decision either. An outcome that is known already stays.
pub(crate) fn conclude(operation: &mut RemoteOperation, outcome: &Outcome, now: i64) {
    finish(operation, outcome, now);
    // Nothing can be arranged with the server any more either.
    operation.registration = None;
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

fn stored(processes: &RemoteProcesses) -> Option<String> {
    (*processes != RemoteProcesses::None).then(|| encode(processes))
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

/// Whether there is anything a stop would certainly end.
pub(crate) fn can_stop(operation: &RemoteOperation) -> bool {
    let processes = operation
        .processes
        .as_deref()
        .and_then(|processes| decode(processes).ok())
        .unwrap_or(RemoteProcesses::None);
    operation.phase != RemoteOperationPhase::Finished || has_confirmed(&processes)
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

/// Whether two outcomes say the same, apart from the changed lines, which the server drops once
/// the outcome is saved here.
fn is_same(left: &Outcome, right: &Outcome) -> bool {
    let without_change = |outcome: &Outcome| match outcome {
        Outcome::Written(receipt) => Outcome::Written(WriteReceipt {
            change: None,
            ..receipt.clone()
        }),
        outcome => outcome.clone(),
    };
    without_change(left) == without_change(right)
}

fn stored_number(number: u64) -> i64 {
    i64::try_from(number).unwrap_or(i64::MAX)
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
