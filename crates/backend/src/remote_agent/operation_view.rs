//! Ora's record of a write or command in the form the frontend gets.

use ora_contracts::{
    RemoteCommandEnd, RemoteOperation, RemoteOperationState, RemoteOperationSubject, RemoteProcess,
    RemoteStopReason, RemoteStopRequest, RemoteStopRequester, RemoteUnknownCause,
};
use ora_remote_operations::{NotExecuted, Operation, OperationState, Outcome, UnknownOutcome};
use ora_remote_protocol::{
    CommandMode, EndStatus, OperationSubject, ProcessEvidence, RemoteProcesses, StopReason,
};

pub(crate) fn operation_view(operation: &Operation) -> RemoteOperation {
    RemoteOperation {
        id: operation.id.to_string(),
        session_id: operation.session.as_ref().map(ToString::to_string),
        subject: subject(&operation.subject),
        state: state(&operation.state),
        processes: processes(&operation.processes),
        may_run: operation.may_run(),
        stop: operation.stop.map(|stop| RemoteStopRequest {
            by: match stop.by {
                ora_domain::RemoteStopRequester::User => RemoteStopRequester::User,
                ora_domain::RemoteStopRequester::Agent => RemoteStopRequester::Agent,
            },
            pending: stop.pending,
        }),
        created_at: operation.created_at_ms,
        finished_at: operation.finished_at_ms,
    }
}

fn subject(subject: &OperationSubject) -> RemoteOperationSubject {
    match subject {
        OperationSubject::Edit { path } => RemoteOperationSubject::Edit {
            path: path.as_str().to_owned(),
        },
        OperationSubject::Write { path } => RemoteOperationSubject::Write {
            path: path.as_str().to_owned(),
        },
        OperationSubject::Command {
            command,
            directory,
            mode,
        } => RemoteOperationSubject::Command {
            command: command.clone(),
            directory: directory.as_str().to_owned(),
            background: matches!(mode, CommandMode::Background),
        },
    }
}

fn state(state: &OperationState) -> RemoteOperationState {
    let outcome = match state {
        OperationState::Dispatched => return RemoteOperationState::Sent,
        OperationState::Started => return RemoteOperationState::Running,
        OperationState::Finished(outcome) => outcome,
    };
    match outcome {
        Outcome::NotExecuted(NotExecuted::Refused(error)) => RemoteOperationState::NotExecuted {
            detail: Some(error.message.clone()),
        },
        Outcome::NotExecuted(NotExecuted::NotSent { .. } | NotExecuted::NeverArrived) => {
            RemoteOperationState::NotExecuted { detail: None }
        }
        Outcome::Written(receipt) => RemoteOperationState::Written {
            real_path: receipt.real_path.as_str().to_owned(),
            outside_project: receipt.outside_project,
            created: receipt.created,
        },
        Outcome::Exited(status) => RemoteOperationState::Exited { end: end(*status) },
        Outcome::Stopped { reason, status } => RemoteOperationState::Stopped {
            reason: match reason {
                StopReason::Requested => RemoteStopReason::Requested,
                StopReason::TimedOut => RemoteStopReason::TimedOut,
                StopReason::ConnectionUnused => RemoteStopReason::ConnectionUnused,
                StopReason::Server => RemoteStopReason::Server,
            },
            end: end(*status),
        },
        Outcome::Unknown(unknown) => RemoteOperationState::Unknown {
            cause: match unknown {
                UnknownOutcome::Unproven { .. } => RemoteUnknownCause::Unproven,
                UnknownOutcome::RecordDamaged { .. } => RemoteUnknownCause::RecordDamaged,
                _ => RemoteUnknownCause::RecordsLost,
            },
        },
    }
}

fn end(status: EndStatus) -> RemoteCommandEnd {
    match status {
        EndStatus::Code(code) => RemoteCommandEnd::Code(code),
        EndStatus::Signal(signal) => RemoteCommandEnd::Signal(signal),
    }
}

fn processes(processes: &RemoteProcesses) -> Vec<RemoteProcess> {
    let (RemoteProcesses::Supervised(list) | RemoteProcesses::Unsupervised(list)) = processes
    else {
        return Vec::new();
    };
    list.iter()
        .map(|found| RemoteProcess {
            pid: found.process.pid,
            start_ticks: found.process.start_ticks,
            command_line: found.command_line.clone(),
            certain: found.evidence == ProcessEvidence::Confirmed,
        })
        .collect()
}
