//! Ending commands and everything they started.

use crate::commands::{background, end, finish, outcome, report, running, stop};
use crate::harness::{Account, TestResult, eventually, operation};
use ora_remote_protocol::{
    EndStatus, ErrorCode, GetOperation, OperationLookup, OperationOutcome, RemoteProcesses,
    StopReason,
};
use pretty_assertions::assert_eq;

#[test]
fn stopping_ends_every_process_and_names_the_reason() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    // A child, one in a session of its own, and one that lost both its parent and its mark.
    let command = "sleep 300 & setsid sleep 301 & \
                   (env -i setsid sleep 302 &) ; touch ready; wait";
    helper.call(&background(&account, "tree", command)?)?;
    let ready = account.project()?.join("ready");
    eventually("the command to start its children", || ready.exists())?;
    let all_run = || report(&helper, "tree").is_ok_and(|report| running(&report).len() == 4);
    eventually("all processes to be listed", all_run)?;
    let stopped = end(&helper, &stop("tree")?)?;
    assert_eq!(stopped.processes, RemoteProcesses::None);
    assert_eq!(
        outcome(stopped)?,
        OperationOutcome::Stopped {
            reason: StopReason::Requested,
            status: EndStatus::Signal(15),
        }
    );
    Ok(())
}

#[test]
fn a_command_that_ignores_the_request_is_killed() -> TestResult {
    let account = Account::new()?;
    let limits = r#"{"termination_ms": 200}"#;
    let helper = account.connect_with(&[("ORA_REMOTE_HELPER_LIMITS", limits)])?;
    let command = "trap '' TERM; touch ready; while :; do sleep 0.05; done";
    helper.call(&background(&account, "deaf", command)?)?;
    let ready = account.project()?.join("ready");
    eventually("the trap to be set", || ready.exists())?;
    assert_eq!(
        outcome(end(&helper, &stop("deaf")?)?)?,
        OperationOutcome::Stopped {
            reason: StopReason::Requested,
            status: EndStatus::Signal(9),
        }
    );
    Ok(())
}

/// A command that ended by itself keeps its result; stopping only ends what it left behind.
#[test]
fn stopping_after_the_end_does_not_change_the_result() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    helper.call(&background(&account, "left", "sleep 300 & exit 3")?)?;
    let ended = finish(&helper, "left")?.report;
    assert_eq!(running(&ended).len(), 1);
    let stopped = end(&helper, &stop("left")?)?;
    assert_eq!(stopped.processes, RemoteProcesses::None);
    assert_eq!(
        outcome(stopped.clone())?,
        OperationOutcome::Exited(EndStatus::Code(3))
    );
    assert_eq!(end(&helper, &stop("left")?)?, stopped);
    Ok(())
}

#[test]
fn only_recorded_operations_can_be_stopped() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    assert_eq!(
        helper.refusal(&stop("unknown")?)?,
        ErrorCode::OperationNotFound
    );
    let lookup = GetOperation {
        operation: operation("unknown")?,
    };
    assert_eq!(helper.call(&lookup)?, OperationLookup::NotRecorded);
    Ok(())
}
