//! What is reported after the helper was killed at every step of a write or a command.

use crate::changes::{create, edit, names};
use crate::commands::{background, finish, outcome, report, stop};
use crate::harness::{Account, TestResult, remote};
use ora_remote_protocol::{
    AcknowledgeOperation, EndStatus, ErrorCode, OperationOutcome, OperationReport, RemoteProcesses,
    Sha256Digest, StartCommand, WriteReceipt,
};
use pretty_assertions::assert_eq;
use std::fs;
use std::time::Duration;

const FAULT: &str = "ORA_REMOTE_HELPER_FAULT";

/// The possible outcomes, without the parts that differ between tests.
#[derive(Debug, PartialEq)]
enum Ended {
    NotExecuted,
    /// The write worked; whether the changed lines are known.
    Written {
        with_change: bool,
    },
    Exited,
    Unknown,
}

fn ended(report: OperationReport) -> TestResult<Ended> {
    Ok(match outcome(report)? {
        OperationOutcome::NotExecuted(_) => Ended::NotExecuted,
        OperationOutcome::Written(receipt) => Ended::Written {
            with_change: receipt.change.is_some(),
        },
        OperationOutcome::Exited(EndStatus::Code(0)) => Ended::Exited,
        OperationOutcome::Unknown { .. } => Ended::Unknown,
        other => return Err(format!("unexpected outcome: {other:?}").into()),
    })
}

/// Every step at which a write can be interrupted.
const CHANGE_STEPS: [(&str, Ended); 6] = [
    ("change-registered", Ended::NotExecuted),
    ("change-staged", Ended::NotExecuted),
    ("change-started", Ended::NotExecuted),
    ("change-replaced", Ended::Written { with_change: false }),
    ("change-finished", Ended::Written { with_change: true }),
    (
        "operation-acknowledged",
        Ended::Written { with_change: false },
    ),
];

#[test]
fn an_interrupted_edit_is_reported_as_the_file_shows_it() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    for (step, expected) in CHANGE_STEPS {
        let path = project.join("file");
        fs::write(&path, "old\n")?;
        let mut helper = account.connect_with(&[(FAULT, &format!("{step}:kill"))])?;
        let request = edit(step, &path, &project, ("old", "new"))?;
        if step == "operation-acknowledged" {
            helper.call(&request)?;
            helper.dies_on(&AcknowledgeOperation {
                operation: request.operation.clone(),
            })?;
        } else {
            helper.dies_on(&request)?;
        }

        let helper = account.connect()?;
        let found = report(&helper, step)?;
        assert_eq!(found.acknowledged, step == "operation-acknowledged");
        let content = match expected {
            Ended::NotExecuted => "old\n",
            _ => "new\n",
        };
        assert_eq!(fs::read_to_string(&path)?, content, "{step}");
        assert_eq!(names(&project)?, ["file"], "{step}");
        // Sending the request again does not repeat it, whatever became of it.
        assert_eq!(helper.call(&request)?, found, "{step}");
        assert_eq!(fs::read_to_string(&path)?, content, "{step}");
        assert_eq!(ended(found)?, expected, "{step}");
    }
    Ok(())
}

#[test]
fn an_interrupted_creation_is_reported_as_the_file_shows_it() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    for (step, expected) in CHANGE_STEPS {
        if step == "operation-acknowledged" {
            continue;
        }
        let path = project.join(step).join("file");
        let mut helper = account.connect_with(&[(FAULT, &format!("{step}:kill"))])?;
        let request = create(step, &path, &project, "new\n")?;
        helper.dies_on(&request)?;

        let helper = account.connect()?;
        let found = report(&helper, step)?;
        assert_eq!(helper.call(&request)?, found);
        assert_eq!(path.exists(), expected != Ended::NotExecuted, "{step}");
        assert_eq!(ended(found)?, expected, "{step}");
        fs::remove_dir_all(project.join(step)).or_else(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })?;
        assert!(names(&project)?.is_empty(), "{step}");
    }
    Ok(())
}

/// The content decides, even when somebody else wrote it. Once decided, it stays.
#[test]
fn a_file_changed_after_the_interruption_is_judged_by_its_content() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    let written = || -> TestResult<OperationOutcome> {
        Ok(OperationOutcome::Written(WriteReceipt {
            real_path: remote(&path)?,
            outside_project: false,
            created: false,
            sha256: Sha256Digest::of(b"new"),
            change: None,
        }))
    };
    for (id, found) in [
        ("other", Some("other")),
        ("same", Some("new")),
        ("gone", None),
    ] {
        fs::write(&path, "old")?;
        let mut helper = account.connect_with(&[(FAULT, "change-started:kill")])?;
        helper.dies_on(&edit(id, &path, &project, ("old", "new"))?)?;
        match found {
            Some(content) => fs::write(&path, content)?,
            None => fs::remove_file(&path)?,
        }
        let helper = account.connect()?;
        let decided = report(&helper, id)?;
        match outcome(decided.clone())? {
            OperationOutcome::Unknown { .. } => assert_ne!(found, Some("new")),
            other => assert_eq!((found, other), (Some("new"), written()?)),
        }
        fs::write(&path, "old")?;
        assert_eq!(report(&account.connect()?, id)?, decided);
    }
    Ok(())
}

/// The command appends a line, so a second run would show.
#[test]
fn an_interrupted_command_runs_at_most_once() -> TestResult {
    let account = Account::new()?;
    let steps = [
        ("command-registered", Ended::NotExecuted, 0),
        ("command-started", Ended::Unknown, 0),
        ("command-launched", Ended::Exited, 1),
    ];
    for (step, expected, runs) in steps {
        let mut helper = account.connect_with(&[(FAULT, &format!("{step}:kill"))])?;
        let request = background(&account, step, &format!("sleep 0.2; echo x >> {step}"))?;
        helper.dies_on(&request)?;

        let helper = account.connect()?;
        helper.call(&request)?;
        let found = finish(&helper, step)?.report;
        assert_eq!(helper.call(&request)?, found);
        // Long enough for a second run to show.
        std::thread::sleep(Duration::from_millis(300));
        let ran = fs::read_to_string(account.project()?.join(step)).unwrap_or_default();
        assert_eq!(ran, "x\n".repeat(runs), "{step}");
        assert_eq!(ended(found)?, expected, "{step}");
    }
    Ok(())
}

/// The supervisor may be killed at any step, too. The helper lives and notices.
#[test]
fn a_supervisor_killed_at_any_step_leaves_no_wrong_result() -> TestResult {
    let account = Account::new()?;
    let steps = [
        ("supervisor-guarded", Ended::NotExecuted, 0),
        ("supervisor-announced", Ended::Unknown, 0),
        ("command-ended", Ended::Unknown, 1),
    ];
    for (step, expected, runs) in steps {
        let helper = account.connect()?;
        let mut request = background(&account, step, &format!("echo x >> {step}"))?;
        request
            .environment
            .insert(FAULT.to_owned(), format!("{step}:kill"));
        helper.call(&request)?;
        let found = finish(&helper, step)?.report;
        assert_eq!(helper.call(&request)?, found);
        let ran = fs::read_to_string(account.project()?.join(step)).unwrap_or_default();
        assert_eq!(ran, "x\n".repeat(runs), "{step}");
        assert_eq!(found.processes, RemoteProcesses::None);
        assert_eq!(ended(found)?, expected, "{step}");
    }
    Ok(())
}

/// A request that must wait for the login scripts can be stopped before anything runs.
#[test]
fn a_command_stopped_before_its_start_never_runs() -> TestResult {
    let account = Account::new()?;
    let marker = account.outside("paused");
    let fault = format!("command-registered:pause:{}", marker.display());
    let helper = account.connect_with(&[(FAULT, &fault)])?;
    let request: StartCommand = background(&account, "early", "touch ran")?;
    let started = helper.send(&request)?;
    crate::harness::eventually("the start to pause", || marker.exists())?;
    let mut stop = stop("early")?;
    stop.wait_ms = 0;
    helper.call(&stop)?;
    fs::remove_file(&marker)?;
    match outcome(helper.reply::<StartCommand>(started)??)? {
        OperationOutcome::NotExecuted(error) => assert_eq!(error.code, ErrorCode::Stopped),
        other => return Err(format!("unexpected outcome: {other:?}").into()),
    }
    assert!(!account.project()?.join("ran").exists());
    Ok(())
}
