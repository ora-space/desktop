use ora_domain::{
    RemoteConnectionId, RemoteOperation, RemoteOperationId, RemoteOperationKind,
    RemoteOperationPhase, RemoteRegistration, RemoteStop, RemoteStopRequester,
};
use ora_remote_protocol::{
    CommandMode, EndStatus, Epoch, ErrorCode, InvalidIdentity, OperationId, OperationOutcome,
    OperationReport, OperationState, OperationSubject, ProcessEvidence, ProcessRef, RemoteError,
    RemotePath, RemoteProcess, RemoteProcesses, UnreadableOperation,
};
use pretty_assertions::assert_eq;

use super::{Answer, agrees, can_stop, observe, settle};
use crate::operation::{NotExecuted, Outcome, UnknownOutcome, encode};

fn sent() -> RemoteOperation {
    RemoteOperation {
        id: RemoteOperationId::new("o"),
        connection_id: RemoteConnectionId::new("c"),
        session_id: None,
        turn_id: None,
        kind: RemoteOperationKind::BackgroundCommand,
        subject: String::new(),
        record_id: "r".to_owned(),
        registration: None,
        phase: RemoteOperationPhase::Dispatched,
        outcome: None,
        is_unknown: false,
        processes: None,
        acknowledged: false,
        stop: None,
        discarded: false,
        told: false,
        created_at: 0,
        updated_at: 0,
        finished_at: None,
    }
}

fn report(
    state: OperationState,
    processes: RemoteProcesses,
) -> Result<OperationReport, InvalidIdentity> {
    Ok(OperationReport {
        operation: OperationId::new("o")?,
        subject: OperationSubject::Command {
            command: String::new(),
            #[allow(clippy::expect_used)]
            directory: RemotePath::new("/").expect("path"),
            mode: CommandMode::Background,
        },
        epoch: Epoch::new(1),
        registered_at_ms: 1,
        registration: 1,
        state,
        was_started: None,
        processes,
        acknowledged: false,
    })
}

fn left_over() -> RemoteProcesses {
    RemoteProcesses::Supervised(vec![RemoteProcess {
        process: ProcessRef {
            pid: 7,
            start_ticks: 7,
        },
        command_line: "sleep".to_owned(),
        evidence: ProcessEvidence::Confirmed,
    }])
}

fn exited(code: i32) -> OperationState {
    OperationState::Finished {
        at_ms: 5,
        outcome: OperationOutcome::Exited(EndStatus::Code(code)),
    }
}

const STARTED: OperationState = OperationState::Started { at_ms: 2 };

/// Whatever order reports arrive in, the first outcome stays and nothing comes back to life.
#[test]
fn late_reports_change_nothing() -> Result<(), InvalidIdentity> {
    let mut operation = sent();
    observe(&mut operation, &report(exited(0), left_over())?);
    observe(&mut operation, &report(STARTED, left_over())?);
    assert_eq!(operation.processes, Some(encode(&left_over())));
    observe(&mut operation, &report(exited(0), RemoteProcesses::None)?);
    let over = operation.clone();
    for late in [
        report(STARTED, left_over())?,
        report(exited(0), left_over())?,
        report(exited(1), RemoteProcesses::None)?,
    ] {
        observe(&mut operation, &late);
        assert_eq!(operation, over);
    }
    let outcome = Outcome::Exited(EndStatus::Code(0));
    assert_eq!(operation.outcome, Some(encode(&outcome)));
    // Not even the check of a later login changes it.
    settle(&mut operation, &Answer::Missing, false, 9);
    assert_eq!(operation.outcome, Some(encode(&outcome)));
    Ok(())
}

/// What an unreadable record leaves unknown is how the command ended, not that it still runs.
#[test]
fn an_unreadable_record_does_not_end_a_command() -> Result<(), InvalidIdentity> {
    let answer = |processes| -> Result<_, InvalidIdentity> {
        Ok(Answer::Unreadable(UnreadableOperation {
            operation: OperationId::new("o")?,
            error: RemoteError::new(ErrorCode::RecordDamaged, "broken"),
            processes,
        }))
    };
    let mut operation = sent();
    observe(&mut operation, &report(STARTED, left_over())?);
    operation.stop = Some(RemoteStop {
        by: RemoteStopRequester::User,
        pending: true,
    });
    settle(&mut operation, &answer(left_over())?, true, 9);
    let outcome = Outcome::Unknown(UnknownOutcome::RecordDamaged {
        detail: "broken".to_owned(),
    });
    assert_eq!(operation.outcome, Some(encode(&outcome)));
    assert_eq!(operation.processes, Some(encode(&left_over())));
    assert!(can_stop(&operation));
    assert_eq!(operation.stop.map(|stop| stop.pending), Some(true));

    settle(&mut operation, &answer(RemoteProcesses::None)?, true, 9);
    assert_eq!(operation.stop.map(|stop| stop.pending), Some(false));
    let over = operation.clone();
    settle(&mut operation, &answer(left_over())?, true, 9);
    assert_eq!(
        (operation.processes, operation.outcome),
        (None, over.outcome)
    );
    Ok(())
}

/// Absence proves something only in a complete record that never knew the operation.
#[test]
fn missing_is_proof_only_in_a_complete_record() {
    let mut registered = sent();
    registered.registration = Some(RemoteRegistration {
        epoch: 1,
        number: 1,
    });
    for (operation, is_proof, outcome) in [
        (
            sent(),
            true,
            Outcome::NotExecuted(NotExecuted::NeverArrived),
        ),
        (sent(), false, Outcome::Unknown(UnknownOutcome::RecordsLost)),
        (
            registered,
            true,
            Outcome::Unknown(UnknownOutcome::RecordsLost),
        ),
    ] {
        let mut operation = operation;
        settle(&mut operation, &Answer::Missing, is_proof, 9);
        assert_eq!(operation.outcome, Some(encode(&outcome)));
        assert_eq!(operation.is_unknown, matches!(outcome, Outcome::Unknown(_)));
        assert!(operation.acknowledged);
    }
}

/// A record that went back may say that nothing began although it did. Evidence that something
/// happened counts in any case.
#[test]
fn an_older_record_cannot_deny_an_operation() -> Result<(), InvalidIdentity> {
    let denied = OperationOutcome::NotExecuted(RemoteError::new(ErrorCode::Stopped, ""));
    let lost = Outcome::Unknown(UnknownOutcome::RecordsLost);
    for (outcome, is_proof, expected) in [
        (denied.clone(), true, Outcome::from(denied.clone())),
        (denied, false, lost),
        (
            OperationOutcome::Exited(EndStatus::Code(0)),
            false,
            Outcome::Exited(EndStatus::Code(0)),
        ),
    ] {
        let mut operation = sent();
        let state = OperationState::Finished { at_ms: 5, outcome };
        let answer = Answer::Found(Box::new(report(state, RemoteProcesses::None)?));
        settle(&mut operation, &answer, is_proof, 9);
        assert_eq!(operation.outcome, Some(encode(&expected)));
        // The server still waits to hear that its record is not needed any more.
        assert!(!operation.acknowledged);
    }
    Ok(())
}

/// A command that is known to have started cannot have been given up before its start. A started
/// change that turned out not to be made fits.
#[test]
fn denying_a_known_start_disagrees() -> Result<(), InvalidIdentity> {
    let refused = |code| OperationState::Finished {
        at_ms: 5,
        outcome: OperationOutcome::NotExecuted(RemoteError::new(code, "")),
    };
    let mut started = sent();
    observe(&mut started, &report(STARTED, RemoteProcesses::None)?);
    let mut registered = sent();
    let state = OperationState::Registered;
    observe(&mut registered, &report(state, RemoteProcesses::None)?);
    for (code, was_started, fits) in [
        (ErrorCode::Superseded, Some(false), false),
        (ErrorCode::Superseded, Some(true), true),
        (ErrorCode::Superseded, None, false),
        (ErrorCode::Io, None, true),
    ] {
        let answer = Answer::Found(Box::new(OperationReport {
            was_started,
            ..report(refused(code), RemoteProcesses::None)?
        }));
        assert_eq!(agrees(&started, &answer), fits, "{answer:?}");
        assert!(agrees(&registered, &answer));
    }
    Ok(())
}

#[test]
fn an_older_state_disagrees() -> Result<(), InvalidIdentity> {
    let mut operation = sent();
    assert!(agrees(&operation, &Answer::Missing));
    observe(&mut operation, &report(exited(0), RemoteProcesses::None)?);
    for (state, is_same) in [(exited(0), true), (exited(1), false), (STARTED, false)] {
        let answer = Answer::Found(Box::new(report(state, RemoteProcesses::None)?));
        assert_eq!(agrees(&operation, &answer), is_same, "{answer:?}");
    }
    assert!(!agrees(&operation, &Answer::Missing));
    Ok(())
}
