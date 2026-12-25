//! Acknowledging outcomes and removing output, without ever forgetting that something ran.

use crate::changes::{create, edit};
use crate::commands::{background, end, finish, outcome, report, running, stop, text};
use crate::harness::{Account, Helper, TestResult, eventually, operation};
use ora_remote_protocol::{
    AcknowledgeOperation, CommandProgress, EndStatus, ErrorCode, ListOperations, OperationOutcome,
    OperationReport, OutputChunk, WriteReceipt,
};
use pretty_assertions::assert_eq;
use std::fs;

const FAULT: &str = "ORA_REMOTE_HELPER_FAULT";
const LIMITS: &str = "ORA_REMOTE_HELPER_LIMITS";

fn acknowledge(helper: &Helper, id: &str) -> TestResult<OperationReport> {
    helper.call(&AcknowledgeOperation {
        operation: operation(id)?,
    })
}

fn is_removed(progress: &CommandProgress) -> bool {
    progress.stdout == OutputChunk::Removed && progress.stderr == OutputChunk::Removed
}

/// Ids that still need attention.
fn listed(helper: &Helper) -> TestResult<Vec<String>> {
    let mut ids = Vec::new();
    let mut after = None;
    loop {
        let page = helper.call(&ListOperations { after, limit: 1 })?;
        ids.extend(
            page.operations
                .iter()
                .map(|report| report.operation.to_string()),
        );
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(ids),
        }
    }
}

#[test]
fn only_a_finished_operation_can_be_acknowledged() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let helper = account.connect()?;
    helper.call(&background(&account, "running", "exec sleep 300")?)?;
    let request = AcknowledgeOperation {
        operation: operation("running")?,
    };
    assert_eq!(helper.refusal(&request)?, ErrorCode::OperationUnfinished);
    let unknown = AcknowledgeOperation {
        operation: operation("unknown")?,
    };
    assert_eq!(helper.refusal(&unknown)?, ErrorCode::OperationNotFound);
    let write = create("write", &project.join("file"), &project, "content")?;
    let written = helper.call(&write)?;
    assert_eq!(listed(&helper)?, ["running", "write"]);
    helper.call(&stop("running")?)?;
    assert_eq!(listed(&helper)?, ["running", "write"]);

    let acknowledged = acknowledge(&helper, "write")?;
    assert!(acknowledged.acknowledged);
    assert_eq!(
        (&acknowledged.operation, acknowledged.registered_at_ms),
        (&written.operation, written.registered_at_ms)
    );
    // Repeating the acknowledgement or the write changes nothing, also after a new login.
    assert_eq!(acknowledge(&helper, "write")?, acknowledged);
    acknowledge(&helper, "running")?;
    assert!(listed(&helper)?.is_empty());
    let helper = account.connect()?;
    assert_eq!(helper.call(&write)?, acknowledged);
    let other = create("write", &project.join("file"), &project, "other")?;
    assert_eq!(helper.refusal(&other)?, ErrorCode::OperationConflict);
    Ok(())
}

/// The id and the result stay; the output is reported as removed, never as empty.
#[test]
fn acknowledged_output_is_removed_after_its_time() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let request = background(&account, "old", "echo x >> ran; echo output; exit 3")?;
    helper.call(&request)?;
    helper.call(&background(&account, "kept", "echo output")?)?;
    finish(&helper, "old")?;
    finish(&helper, "kept")?;
    acknowledge(&helper, "old")?;
    // Its time is not over yet.
    assert_eq!(text(finish(&helper, "old")?.stdout)?, "output\n");
    drop(helper);

    let helper = account.connect_with(&[(LIMITS, r#"{"acknowledged_output_ms": 0}"#)])?;
    let removed = || finish(&helper, "old").is_ok_and(|progress| is_removed(&progress));
    eventually("the output to be removed", removed)?;
    assert_eq!(text(finish(&helper, "kept")?.stdout)?, "output\n");
    let found = report(&helper, "old")?;
    assert_eq!(helper.call(&request)?, found);
    assert_eq!(end(&helper, &stop("old")?)?, found);
    assert_eq!(
        outcome(found)?,
        OperationOutcome::Exited(EndStatus::Code(3))
    );
    assert_eq!(fs::read_to_string(account.project()?.join("ran"))?, "x\n");
    let operations = fs::read_dir(account.record("connection")?.join("ops"))?;
    assert_eq!(operations.count(), 1);
    Ok(())
}

#[test]
fn the_oldest_acknowledged_output_is_removed_when_there_is_too_much() -> TestResult {
    let account = Account::new()?;
    let limits = r#"{"acknowledged_output_bytes": 400000}"#;
    let helper = account.connect_with(&[(LIMITS, limits)])?;
    let ids = ["unacknowledged", "first", "second", "third"];
    for id in ids {
        helper.call(&background(&account, id, "head -c 120000 /dev/zero")?)?;
        finish(&helper, id)?;
    }
    for id in &ids[1..] {
        acknowledge(&helper, id)?;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut removed = Vec::new();
    for id in ids {
        if is_removed(&finish(&helper, id)?) {
            removed.push(id);
        }
    }
    assert_eq!(removed, ["first"]);
    Ok(())
}

/// As long as something the command left behind runs, it may still print.
#[test]
fn output_stays_while_processes_are_left() -> TestResult {
    let account = Account::new()?;
    let limits = r#"{"acknowledged_output_ms": 0}"#;
    let helper = account.connect_with(&[(LIMITS, limits)])?;
    helper.call(&background(&account, "left", "sleep 300 & echo output")?)?;
    finish(&helper, "left")?;
    let acknowledged = acknowledge(&helper, "left")?;
    assert_eq!(running(&acknowledged).len(), 1);
    assert_eq!(listed(&helper)?, ["left"]);
    assert_eq!(text(finish(&helper, "left")?.stdout)?, "output\n");
    helper.call(&stop("left")?)?;
    acknowledge(&helper, "left")?;
    assert!(is_removed(&finish(&helper, "left")?));
    assert!(listed(&helper)?.is_empty());
    Ok(())
}

#[test]
fn without_space_only_new_work_is_refused() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let helper = account.connect()?;
    for id in ["acknowledged", "waiting"] {
        helper.call(&background(&account, id, "echo output")?)?;
        finish(&helper, id)?;
    }
    acknowledge(&helper, "acknowledged")?;
    drop(helper);

    let limits = format!(r#"{{"free_bytes": {}}}"#, u64::MAX);
    let helper = account.connect_with(&[(LIMITS, &limits)])?;
    let path = project.join("file");
    let write = create("write", &path, &project, "content")?;
    assert_eq!(helper.refusal(&write)?, ErrorCode::InsufficientSpace);
    let command = background(&account, "command", "touch ran")?;
    assert_eq!(helper.refusal(&command)?, ErrorCode::InsufficientSpace);
    assert!(!path.exists() && !project.join("ran").exists());
    assert!(is_removed(&finish(&helper, "acknowledged")?));
    assert_eq!(text(finish(&helper, "waiting")?.stdout)?, "output\n");
    // What is known already is still answered.
    let known = background(&account, "waiting", "echo output")?;
    assert_eq!(helper.call(&known)?, report(&helper, "waiting")?);
    acknowledge(&helper, "waiting")?;
    drop(helper);
    // Nothing was registered, so the same requests work once there is space.
    let helper = account.connect()?;
    helper.call(&write)?;
    assert_eq!(fs::read_to_string(&path)?, "content");
    Ok(())
}

/// On a full disk not even an acknowledgement can be written, yet it is what makes room. The
/// space set aside for this is used, and set aside again afterwards.
#[test]
fn an_acknowledgement_makes_room_on_a_full_disk() -> TestResult {
    let account = Account::new()?;
    let limits = format!(r#"{{"free_bytes": {}}}"#, u64::MAX);
    drop(account.connect()?);
    let reserve = account.record("connection")?.join("reserve");
    let size = fs::metadata(&reserve)?.len();
    let helper = account.connect()?;
    helper.call(&background(&account, "large", "echo output")?)?;
    finish(&helper, "large")?;
    drop(helper);
    let helper = account.connect_with(&[(LIMITS, &limits), (FAULT, "disk-full:fail")])?;
    assert!(acknowledge(&helper, "large")?.acknowledged);
    assert!(is_removed(&finish(&helper, "large")?));
    assert_eq!(fs::metadata(&reserve)?.len(), size);
    Ok(())
}

#[test]
fn an_interrupted_removal_is_completed_by_the_next_helper() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let request = background(&account, "done", "echo x >> ran")?;
    helper.call(&request)?;
    finish(&helper, "done")?;
    drop(helper);
    let environment = [
        (LIMITS, r#"{"acknowledged_output_ms": 0}"#),
        (FAULT, "operation-closed:kill"),
    ];
    let mut helper = account.connect_with(&environment)?;
    helper.dies_on(&AcknowledgeOperation {
        operation: operation("done")?,
    })?;

    let helper = account.connect()?;
    let operations = account.record("connection")?.join("ops");
    assert_eq!(fs::read_dir(&operations)?.count(), 0);
    assert!(is_removed(&finish(&helper, "done")?));
    assert!(helper.call(&request)?.acknowledged);
    assert_eq!(fs::read_to_string(account.project()?.join("ran"))?, "x\n");
    Ok(())
}

/// The lines of a change are only kept until Ora has them.
#[test]
fn a_closed_write_keeps_no_content() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "old secret")?;
    let helper = account.connect()?;
    let request = edit("write", &path, &project, ("old", "new"))?;
    let OperationOutcome::Written(receipt) = outcome(helper.call(&request)?)? else {
        return Err("not written".into());
    };
    assert!(receipt.change.is_some());
    let kept = OperationOutcome::Written(WriteReceipt {
        change: None,
        ..receipt
    });
    assert_eq!(outcome(acknowledge(&helper, "write")?)?, kept);
    assert_eq!(outcome(report(&helper, "write")?)?, kept);
    // The same request again is still answered with the outcome.
    assert_eq!(outcome(helper.call(&request)?)?, kept);
    let closed = account.record("connection")?.join("closed/write.json");
    assert!(!fs::read_to_string(closed)?.contains("secret"));
    Ok(())
}
