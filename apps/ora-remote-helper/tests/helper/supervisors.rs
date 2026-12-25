//! Commands whose helper or supervisor ends before they do.

use crate::commands::{background, end, finish, outcome, report, running, stop, text};
use crate::harness::{Account, Helper, TestResult, eventually};
use ora_remote_protocol::{
    CommandMode, EndStatus, OperationOutcome, OperationReport, OperationState, ProcessEvidence,
    ProcessRef, RemoteProcesses, StartCommand, StopReason,
};
use pretty_assertions::assert_eq;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::fs;
use std::time::Duration;

/// The supervisor's process as recorded in the operation's directory.
fn supervisor(account: &Account, id: &str) -> TestResult<ProcessRef> {
    let directory = account.record("connection")?.join("ops").join(id);
    let content = fs::read(directory.join("supervisor.json"))?;
    Ok(serde_json::from_slice(&content)?)
}

fn send(process: u32, signal: Signal) -> TestResult {
    let pid = Pid::from_raw(process.try_into()?).ok_or("no process")?;
    Ok(kill_process(pid, signal)?)
}

/// Starts a command and waits until its own process and `children` more are running.
fn start(helper: &Helper, request: &StartCommand, children: usize) -> TestResult<OperationReport> {
    let id = request.operation.as_str();
    helper.call(request)?;
    let all_run = || report(helper, id).is_ok_and(|report| running(&report).len() == children + 1);
    eventually("the command to run", all_run)?;
    report(helper, id)
}

#[test]
fn a_command_outlives_its_helper_and_is_picked_up_again() -> TestResult {
    let account = Account::new()?;
    let mut helper = account.connect()?;
    let release = account.project()?.join("release");
    let request = background(
        &account,
        "long",
        "echo before; while [ ! -e release ]; do sleep 0.05; done; echo after",
    )?;
    helper.call(&request)?;
    helper.process.kill()?;
    drop(helper);

    let helper = account.connect()?;
    let running_report = report(&helper, "long")?;
    assert!(matches!(
        running_report.state,
        OperationState::Started { .. }
    ));
    assert!(matches!(
        running_report.processes,
        RemoteProcesses::Supervised(_)
    ));
    fs::write(&release, "")?;
    assert_eq!(helper.next_ended()?.operation.as_str(), "long");
    let progress = finish(&helper, "long")?;
    assert_eq!(
        (outcome(progress.report)?, text(progress.stdout)?),
        (
            OperationOutcome::Exited(EndStatus::Code(0)),
            "before\nafter\n".to_owned()
        )
    );
    Ok(())
}

/// The time limit of a foreground command needs no helper.
#[test]
fn a_timeout_applies_while_nobody_is_connected() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    helper.call(&StartCommand {
        mode: CommandMode::Foreground {
            timeout_secs: Some(1),
        },
        ..background(&account, "late", "exec sleep 300")?
    })?;
    drop(helper);
    let result = account.record("connection")?.join("ops/late/result.json");
    eventually("the command to be ended", || result.exists())?;
    assert_eq!(
        outcome(report(&account.connect()?, "late")?)?,
        OperationOutcome::Stopped {
            reason: StopReason::TimedOut,
            status: EndStatus::Signal(15),
        }
    );
    Ok(())
}

/// A killed supervisor leaves no result. What it leaves behind is found, and only what certainly
/// belongs to the command is ended without asking.
#[test]
fn a_killed_supervisor_leaves_an_unknown_outcome_and_findable_processes() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    // The second process lost its mark and its parent but stayed in the session.
    let command = "(env -i sleep 301 &); exec sleep 300";
    start(&helper, &background(&account, "orphaned", command)?, 1)?;
    // Until then the processes are shells that still carry the mark.
    let are_sleeping = || {
        report(&helper, "orphaned").is_ok_and(|report| {
            let mut processes = running(&report).iter();
            processes.all(|process| process.command_line.starts_with("sleep"))
        })
    };
    eventually("both programs to be started", are_sleeping)?;
    send(supervisor(&account, "orphaned")?.pid, Signal::KILL)?;

    let ended = helper.next_ended()?;
    assert!(matches!(outcome(ended)?, OperationOutcome::Unknown { .. }));
    let left = report(&helper, "orphaned")?;
    let RemoteProcesses::Unsupervised(processes) = &left.processes else {
        return Err(format!("unexpected processes: {left:?}").into());
    };
    let mut found: Vec<_> = processes
        .iter()
        .map(|process| (process.command_line.as_str(), process.evidence))
        .collect();
    found.sort_by_key(|(command_line, _)| *command_line);
    assert_eq!(
        found,
        [
            ("sleep 300", ProcessEvidence::Confirmed),
            ("sleep 301", ProcessEvidence::SessionOnly),
        ]
    );

    let mut request = stop("orphaned")?;
    request.wait_ms = 300;
    let stopped = end(&helper, &request)?;
    let rest = running(&stopped).to_vec();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].command_line, "sleep 301");
    // A list that is out of date names another process under the same number.
    let mut stale = rest[0].process;
    stale.start_ticks += 1;
    request.also = vec![stale];
    assert_eq!(running(&end(&helper, &request)?).len(), 1);
    request.also = vec![rest[0].process];
    request.wait_ms = 30_000;
    let stopped = end(&helper, &request)?;
    assert_eq!(stopped.processes, RemoteProcesses::None);
    assert!(matches!(
        outcome(stopped)?,
        OperationOutcome::Unknown { .. }
    ));
    Ok(())
}

/// Ids are only unique within one record. The same id in another one is another command.
#[test]
fn processes_of_an_equal_id_elsewhere_are_not_touched() -> TestResult {
    let account = Account::new()?;
    let other = account.connect_to("other", &[])?;
    let helper = account.connect()?;
    let request = background(&account, "equal", "exec sleep 300")?;
    start(&other, &request, 0)?;
    start(&helper, &request, 0)?;
    for connection in ["other", "connection"] {
        let path = account
            .record(connection)?
            .join("ops/equal/supervisor.json");
        let supervisor: ProcessRef = serde_json::from_slice(&fs::read(path)?)?;
        send(supervisor.pid, Signal::KILL)?;
    }
    let left = || report(&helper, "equal").is_ok_and(|report| running(&report).len() == 1);
    eventually("only the own process to be found", left)?;
    helper.call(&stop("equal")?)?;
    assert_eq!(running(&report(&other, "equal")?).len(), 1);
    other.call(&stop("equal")?)?;
    Ok(())
}

/// After a restart of the server every number may belong to something else.
#[test]
fn processes_are_not_connected_with_a_command_from_before_a_restart() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let before = start(&helper, &background(&account, "old", "exec sleep 300")?, 0)?;
    let survivor = running(&before)[0].process;
    send(supervisor(&account, "old")?.pid, Signal::KILL)?;
    drop(helper);
    let started = account.record("connection")?.join("ops/old/started.json");
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let content = fs::read_to_string(&started)?.replace(boot.trim(), "an-earlier-boot");
    fs::write(&started, content)?;

    let helper = account.connect()?;
    let stopped = end(&helper, &stop("old")?)?;
    assert_eq!(stopped.processes, RemoteProcesses::None);
    assert!(fs::exists(format!("/proc/{}", survivor.pid))?);
    send(survivor.pid, Signal::KILL)
}

/// What a server does at logout: it asks the supervisor and the command to end at the same time.
#[test]
fn a_logout_is_recorded_as_the_reason() -> TestResult {
    let account = Account::new()?;
    let limits = r#"{"server_termination_ms": 300}"#;
    let helper = account.connect_with(&[("ORA_REMOTE_HELPER_LIMITS", limits)])?;
    let cases = [
        ("plain", "exec sleep 300", 0, EndStatus::Signal(15)),
        // It ignores the request, and is killed.
        (
            "deaf",
            "trap '' TERM; sleep 300; sleep 300",
            1,
            EndStatus::Signal(9),
        ),
    ];
    for (id, command, children, status) in cases {
        start(&helper, &background(&account, id, command)?, children)?;
        let supervisor = supervisor(&account, id)?.pid;
        let command = running(&report(&helper, id)?)[0].process.pid;
        // The command first: the supervisor then sees it end before its own signal arrives.
        let group = Pid::from_raw(command.try_into()?).ok_or("no process")?;
        kill_process_group(group, Signal::TERM)?;
        send(supervisor, Signal::TERM)?;
        assert_eq!(
            outcome(finish(&helper, id)?.report)?,
            OperationOutcome::Stopped {
                reason: StopReason::Server,
                status,
            },
            "{id}"
        );
        let is_over =
            || report(&helper, id).is_ok_and(|report| report.processes == RemoteProcesses::None);
        eventually("everything to end", is_over)?;
    }
    Ok(())
}

/// Checks that a process sleeps for a whole second. Context switches count how often it woke up,
/// and the time it ran shows one that never goes to sleep.
fn assert_asleep(process: ProcessRef) -> TestResult {
    let activity = || -> TestResult<(Vec<String>, String)> {
        let directory = format!("/proc/{}", process.pid);
        let switches = fs::read_to_string(format!("{directory}/status"))?
            .lines()
            .filter(|line| line.contains("ctxt_switches"))
            .map(str::to_owned)
            .collect();
        let ran = fs::read_to_string(format!("{directory}/schedstat"))?;
        Ok((switches, ran))
    };
    let before = activity()?;
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(activity()?, before);
    Ok(())
}

#[test]
fn an_idle_supervisor_does_nothing() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    start(&helper, &background(&account, "idle", "exec sleep 300")?, 0)?;
    assert_asleep(supervisor(&account, "idle")?)?;
    helper.call(&stop("idle")?)?;
    Ok(())
}

/// The time limit of a command that ended by itself passes while something it started goes on.
#[test]
fn a_supervisor_sleeps_beyond_the_timeout_of_an_ended_command() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    helper.call(&StartCommand {
        mode: CommandMode::Foreground {
            timeout_secs: Some(1),
        },
        ..background(&account, "service", "sleep 300 & exit 4")?
    })?;
    finish(&helper, "service")?;
    std::thread::sleep(Duration::from_millis(1200));
    assert_asleep(supervisor(&account, "service")?)?;
    let found = report(&helper, "service")?;
    assert_eq!(running(&found).len(), 1);
    assert_eq!(
        outcome(found)?,
        OperationOutcome::Exited(EndStatus::Code(4))
    );
    helper.call(&stop("service")?)?;
    Ok(())
}

/// Commands of a connection nobody uses are ended, those of another one that is used are not.
#[test]
fn commands_of_an_unused_connection_are_ended() -> TestResult {
    let account = Account::new()?;
    let limits = [("ORA_REMOTE_HELPER_LIMITS", r#"{"unused_command_ms": 3000}"#)];
    let helper = account.connect_with(&limits)?;
    helper.call(&background(&account, "forgotten", "exec sleep 300")?)?;
    helper.call(&background(&account, "leftover", "sleep 300 & exit 4")?)?;
    finish(&helper, "leftover")?;
    drop(helper);
    // Logging in again starts the time anew.
    std::thread::sleep(Duration::from_millis(1700));
    let helper = account.connect_with(&limits)?;
    std::thread::sleep(Duration::from_millis(1700));
    assert!(matches!(
        report(&helper, "forgotten")?.state,
        OperationState::Started { .. }
    ));
    drop(helper);

    let result = account
        .record("connection")?
        .join("ops/forgotten/result.json");
    eventually("the command to be ended", || result.exists())?;
    let helper = account.connect()?;
    assert_eq!(
        outcome(report(&helper, "forgotten")?)?,
        OperationOutcome::Stopped {
            reason: StopReason::ConnectionUnused,
            status: EndStatus::Signal(15),
        }
    );
    let over = || {
        report(&helper, "leftover").is_ok_and(|report| report.processes == RemoteProcesses::None)
    };
    eventually("the process left behind to be ended", over)?;
    assert_eq!(
        outcome(report(&helper, "leftover")?)?,
        OperationOutcome::Exited(EndStatus::Code(4))
    );
    Ok(())
}

/// An outcome that cannot be written is unknown, never a guess.
#[test]
fn an_outcome_that_cannot_be_recorded_is_unknown() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let mut request = background(&account, "full", "true")?;
    request.environment.insert(
        "ORA_REMOTE_HELPER_FAULT".to_owned(),
        "result-write:fail".to_owned(),
    );
    helper.call(&request)?;
    assert!(matches!(
        outcome(finish(&helper, "full")?.report)?,
        OperationOutcome::Unknown { .. }
    ));
    Ok(())
}
