//! Running commands: results, output, limits and repeated requests. Also what the other command
//! tests share.

use crate::harness::{Account, Helper, TestResult, operation, remote};
use ora_remote_protocol::{
    CommandMode, CommandProgress, EndStatus, ErrorCode, GetOperation, OperationLookup,
    OperationOutcome, OperationReport, OperationState, OutputChunk, OutputFrom, RemoteProcess,
    RemoteProcesses, StartCommand, StopCommand, StopReason, StopReply, WaitCommand,
};
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

/// A background command in the project directory.
pub fn background(account: &Account, id: &str, command: &str) -> TestResult<StartCommand> {
    Ok(StartCommand {
        operation: operation(id)?,
        command: command.to_owned(),
        directory: remote(account.project()?)?,
        environment: BTreeMap::new(),
        mode: CommandMode::Background,
    })
}

/// Waits until the command has a result, however long that takes, and returns all kept output.
pub fn finish(helper: &Helper, id: &str) -> TestResult<CommandProgress> {
    let request = WaitCommand {
        operation: operation(id)?,
        wait_ms: 60_000,
        stdout: OutputFrom::Offset(0),
        stderr: OutputFrom::Offset(0),
        max_bytes: u32::MAX,
    };
    let progress = helper.call(&request)?;
    match progress.report.state {
        OperationState::Finished { .. } => Ok(progress),
        _ => Err(format!("still running: {:?}", progress.report).into()),
    }
}

pub fn outcome(report: OperationReport) -> TestResult<OperationOutcome> {
    match report.state {
        OperationState::Finished { outcome, .. } => Ok(outcome),
        state => Err(format!("not finished: {state:?}").into()),
    }
}

pub fn text(chunk: OutputChunk) -> TestResult<String> {
    match chunk {
        OutputChunk::Kept { data, .. } => Ok(String::from_utf8(data.0)?),
        OutputChunk::Removed => Err("the output was removed".into()),
    }
}

pub fn report(helper: &Helper, id: &str) -> TestResult<OperationReport> {
    let request = GetOperation {
        operation: operation(id)?,
    };
    match helper.call(&request)? {
        OperationLookup::Found(report) => Ok(*report),
        other => Err(format!("no report of {id}: {other:?}").into()),
    }
}

pub fn stop(id: &str) -> TestResult<StopCommand> {
    Ok(StopCommand {
        operation: operation(id)?,
        also: Vec::new(),
        wait_ms: 30_000,
    })
}

/// Ends a command and returns what its record says then.
pub fn end(helper: &Helper, request: &StopCommand) -> TestResult<OperationReport> {
    match helper.call(request)? {
        StopReply::Known(report) => Ok(*report),
        StopReply::Unreadable(operation) => Err(format!("unreadable: {operation:?}").into()),
    }
}

/// The running processes, whoever looks after them.
pub fn running(report: &OperationReport) -> &[RemoteProcess] {
    match &report.processes {
        RemoteProcesses::None => &[],
        RemoteProcesses::Supervised(processes) | RemoteProcesses::Unsupervised(processes) => {
            processes
        }
    }
}

#[test]
fn a_command_returns_its_code_and_both_outputs() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let mut request = background(
        &account,
        "run",
        "pwd; echo \"$EXTRA\" >&2; cat; kill -TERM 0; echo unreachable",
    )?;
    request.environment.insert("EXTRA".into(), "a b".into());
    helper.call(&request)?;
    let progress = finish(&helper, "run")?;
    // The signal to its own process group neither reached the supervisor nor looks like a
    // logout: the command ended by itself.
    assert_eq!(
        (
            outcome(progress.report)?,
            text(progress.stdout)?,
            text(progress.stderr)?
        ),
        (
            OperationOutcome::Exited(EndStatus::Signal(15)),
            format!("{}\n", account.project()?.display()),
            "a b\n".to_owned()
        )
    );
    helper.call(&background(&account, "code", "exit 7")?)?;
    assert_eq!(
        outcome(finish(&helper, "code")?.report)?,
        OperationOutcome::Exited(EndStatus::Code(7))
    );
    Ok(())
}

/// The same request again must not run the command again, and the id stays bound to it.
#[test]
fn an_operation_runs_at_most_once() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let request = background(&account, "once", "echo x >> ran")?;
    helper.call(&request)?;
    let first = finish(&helper, "once")?.report;
    assert_eq!(helper.call(&request)?, first);
    let other = background(&account, "once", "echo y >> ran")?;
    assert_eq!(helper.refusal(&other)?, ErrorCode::OperationConflict);
    let ran = std::fs::read_to_string(account.project()?.join("ran"))?;
    assert_eq!(ran, "x\n");
    Ok(())
}

#[test]
fn a_command_that_cannot_start_says_so() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let mut request = background(&account, "nowhere", "true")?;
    request.directory = remote(account.project()?.join("missing"))?;
    helper.call(&request)?;
    match outcome(finish(&helper, "nowhere")?.report)? {
        OperationOutcome::NotExecuted(error) => assert_eq!(error.code, ErrorCode::NotFound),
        other => return Err(format!("unexpected outcome: {other:?}").into()),
    }
    for (id, command, seconds) in [("a", "", 1), ("b", "true", 0), ("c", "true", 86_401)] {
        let request = StartCommand {
            mode: CommandMode::Foreground {
                timeout_secs: Some(seconds),
            },
            ..background(&account, id, command)?
        };
        assert_eq!(helper.refusal(&request)?, ErrorCode::InvalidRequest, "{id}");
    }
    Ok(())
}

/// A timeout covers what the command started, but not what it left behind when it ended in time.
#[test]
fn a_foreground_command_is_ended_at_its_timeout() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let foreground = |id: &str, command: &str| -> TestResult<StartCommand> {
        Ok(StartCommand {
            mode: CommandMode::Foreground {
                timeout_secs: Some(1),
            },
            ..background(&account, id, command)?
        })
    };
    helper.call(&foreground("late", "sleep 300 & sleep 300")?)?;
    helper.call(&foreground("early", "sleep 300 & echo done")?)?;
    helper.call(&background(&account, "unlimited", "sleep 1.5; echo end")?)?;
    assert_eq!(
        outcome(finish(&helper, "late")?.report)?,
        OperationOutcome::Stopped {
            reason: StopReason::TimedOut,
            status: EndStatus::Signal(15),
        }
    );
    let late = end(&helper, &stop("late")?)?;
    assert_eq!(late.processes, RemoteProcesses::None);
    assert_eq!(text(finish(&helper, "unlimited")?.stdout)?, "end\n");
    let early = report(&helper, "early")?;
    assert_eq!(running(&early).len(), 1);
    assert_eq!(
        outcome(early)?,
        OperationOutcome::Exited(EndStatus::Code(0))
    );
    helper.call(&stop("early")?)?;
    Ok(())
}

/// Much output neither grows the memory of the supervisor nor disappears without a trace.
#[test]
fn output_beyond_the_limit_keeps_both_ends() -> TestResult {
    let account = Account::new()?;
    let limits = r#"{"output_side_bytes": 100000}"#;
    let helper = account.connect_with(&[("ORA_REMOTE_HELPER_LIMITS", limits)])?;
    let lines = 3_000_000;
    let command = format!("seq {lines}; grep VmHWM /proc/$PPID/status >&2");
    helper.call(&background(&account, "much", &command)?)?;
    let progress = finish(&helper, "much")?;
    let peak = text(progress.stderr)?;
    let peak: u64 = peak
        .split_whitespace()
        .nth(1)
        .ok_or("no memory figure")?
        .parse()?;
    assert!(peak < 20_000, "the supervisor used {peak} KiB");

    let OutputChunk::Kept {
        data, next, total, ..
    } = progress.stdout
    else {
        return Err("removed".into());
    };
    assert!(data.0.starts_with(b"1\n2\n3\n"));
    assert_eq!(next, 100_000);
    let rest = helper.call(&WaitCommand {
        operation: operation("much")?,
        wait_ms: 0,
        stdout: OutputFrom::Offset(next),
        stderr: OutputFrom::End,
        max_bytes: u32::MAX,
    })?;
    let OutputChunk::Kept {
        start,
        data,
        lost,
        next,
        ..
    } = rest.stdout
    else {
        return Err("removed".into());
    };
    assert!(data.0.ends_with(format!("\n{lines}\n").as_bytes()));
    assert_eq!(
        (start, lost, next, data.0.len()),
        (total - 100_000, total - 200_000, total, 100_000)
    );
    Ok(())
}

/// A wait returns early when the command ends, and Ora hears of the end without asking.
#[test]
fn the_end_of_a_command_is_announced() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    helper.call(&background(&account, "quick", "sleep 0.2")?)?;
    let ended = helper.next_ended()?;
    assert_eq!(
        (ended.operation.as_str(), &ended.processes),
        ("quick", &RemoteProcesses::None)
    );
    // With a process left behind there are two announcements.
    let request = background(&account, "leaves", "sleep 1 & echo $!")?;
    helper.call(&request)?;
    let first = helper.next_ended()?;
    assert_eq!(running(&first).len(), 1);
    let second = helper.next_ended()?;
    assert_eq!(
        (second.operation.as_str(), second.processes),
        ("leaves", RemoteProcesses::None)
    );
    Ok(())
}
