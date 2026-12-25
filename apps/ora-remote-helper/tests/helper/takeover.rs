//! A new login while the previous helper still lives.

use crate::changes::{edit, names};
use crate::commands::{background, finish, outcome, report};
use crate::harness::{Account, TestResult, eventually, hello};
use ora_remote_protocol::{
    EditFile, EndStatus, Epoch, ErrorCode, HelloReply, OperationOutcome, OperationState,
    RemoteProcesses,
};
use pretty_assertions::assert_eq;
use rustix::process::{Pid, Signal, kill_process};
use std::fs::{self, File};
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};

const FAULT: &str = "ORA_REMOTE_HELPER_FAULT";
const LIMITS: &str = "ORA_REMOTE_HELPER_LIMITS";

#[test]
fn every_login_gets_a_larger_epoch_and_the_same_record() -> TestResult {
    let account = Account::new()?;
    let ready = |known: u64| -> TestResult<(u64, u64, String)> {
        let helper = account.spawn(&[])?;
        match helper.call(&hello("connection", known)?)? {
            HelloReply::Ready(ready) => Ok((
                ready.epoch.value(),
                ready.record.previous_epoch.value(),
                ready.record.id.to_string(),
            )),
            other => Err(format!("not ready: {other:?}").into()),
        }
    };
    let (epoch, previous, id) = ready(0)?;
    assert_eq!((epoch, previous), (1, 0));
    assert_eq!(ready(1)?, (2, 1, id.clone()));
    // Ora remembers more than the record: it went back to an older state. What is missing in it
    // proves nothing any more, which the later logins have to notice as well.
    let (epoch, previous, returned) = ready(7)?;
    assert_eq!((epoch, previous), (8, 2));
    assert_ne!(returned, id);
    assert_eq!(ready(8)?, (9, 8, returned.clone()));
    // A record that is created anew, or cannot be read, has another identity.
    fs::write(account.record("connection")?.join("record.json"), "{")?;
    let (epoch, previous, second) = ready(9)?;
    assert_eq!((epoch, previous), (10, 0));
    fs::remove_dir_all(account.record("connection")?)?;
    let (epoch, previous, third) = ready(10)?;
    assert_eq!((epoch, previous), (11, 0));
    assert!(returned != second && second != third && returned != third);
    let refused = account
        .spawn(&[])?
        .refusal(&hello("connection", u64::MAX)?)?;
    assert_eq!(refused, ErrorCode::InvalidRequest);
    Ok(())
}

/// The previous helper stopped after writing the new content. The new one ends it, and the
/// file can be changed again without the old change ever arriving.
#[test]
fn a_new_login_ends_the_previous_helper() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "old")?;
    let marker = account.outside("paused");
    let fault = format!("change-staged:pause:{}", marker.display());
    let mut previous = account.connect_with(&[(FAULT, &fault)])?;
    previous.send(&edit("late", &path, &project, ("old", "late"))?)?;
    eventually("the edit to pause", || marker.exists())?;

    let helper = account.connect()?;
    assert_eq!(previous.process.wait()?.signal(), Some(9));
    assert!(matches!(
        outcome(report(&helper, "late")?)?,
        OperationOutcome::NotExecuted(_)
    ));
    helper.call(&edit("next", &path, &project, ("old", "next"))?)?;
    fs::remove_file(&marker)?;
    assert_eq!(fs::read_to_string(&path)?, "next");
    assert_eq!(names(&project)?, ["file"]);
    // Other connections have their own record, and do not disturb each other.
    let other = account.connect_to("other", &[])?;
    assert_eq!(
        other.ready.as_ref().map(|ready| ready.epoch),
        Some(Epoch::new(1))
    );
    report(&helper, "next")?;
    Ok(())
}

/// Even a previous helper that cannot be ended must not act any more. Here the new one does not
/// know its process, so it goes on after the new epoch began.
#[test]
fn a_superseded_helper_that_lives_on_changes_nothing() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "old")?;
    let limits = r#"{"takeover_ms": 200}"#;
    for step in ["change-staged", "command-registered"] {
        let marker = account.outside(step);
        let fault = format!("{step}:pause:{}", marker.display());
        let previous = account.connect_with(&[(FAULT, &fault)])?;
        let change = edit(&format!("{step}-edit"), &path, &project, ("old", "late"))?;
        let command = background(&account, &format!("{step}-command"), "touch ran")?;
        let (edited, started) = if step == "change-staged" {
            (Some(previous.send(&change)?), None)
        } else {
            (None, Some(previous.send(&command)?))
        };
        eventually("the operation to pause", || marker.exists())?;
        fs::remove_file(account.record("connection")?.join("helper.json"))?;
        let next = account.spawn(&[(LIMITS, limits)])?;
        assert_eq!(
            next.call(&hello("connection", 0)?)?,
            HelloReply::TakeoverBusy
        );
        assert!(next.has_waited.get());
        fs::remove_file(&marker)?;
        let ended = match (edited, started) {
            (Some(id), _) => previous.reply::<EditFile>(id)??,
            (_, Some(id)) => previous.reply::<ora_remote_protocol::StartCommand>(id)??,
            _ => return Err("nothing was sent".into()),
        };
        match outcome(ended)? {
            OperationOutcome::NotExecuted(error) => assert_eq!(error.code, ErrorCode::Superseded),
            other => return Err(format!("unexpected outcome: {other:?}").into()),
        }
        // Nothing new is accepted either.
        let refused = previous.refusal(&edit("new", &path, &project, ("old", "x"))?)?;
        assert_eq!(refused, ErrorCode::Superseded);
        previous.disconnect()?;
    }
    assert_eq!(fs::read_to_string(&path)?, "old");
    assert_eq!(names(&project)?, ["file"]);
    Ok(())
}

/// The previous helper is just starting a command. The new one waits for that step to end, and
/// then finds the command running instead of calling its outcome unknown.
#[test]
fn a_login_during_the_start_of_a_command_finds_it_running() -> TestResult {
    let account = Account::new()?;
    let marker = account.outside("paused");
    let fault = format!("command-started:pause:{}", marker.display());
    let previous = account.connect_with(&[(FAULT, &fault)])?;
    let release = account.project()?.join("release");
    let command = "while [ ! -e release ]; do sleep 0.05; done";
    previous.send(&background(&account, "starting", command)?)?;
    eventually("the start to pause", || marker.exists())?;

    let next = account.spawn(&[])?;
    let greeting = next.send(&hello("connection", 0)?)?;
    std::thread::sleep(Duration::from_millis(200));
    fs::remove_file(&marker)?;
    let reply = next.reply::<ora_remote_protocol::Hello>(greeting)??;
    assert!(matches!(reply, HelloReply::Ready(_)));
    assert!(next.has_waited.get());
    let found = report(&next, "starting")?;
    assert!(matches!(found.state, OperationState::Started { .. }));
    assert!(matches!(found.processes, RemoteProcesses::Supervised(_)));
    fs::write(&release, "")?;
    assert_eq!(
        outcome(finish(&next, "starting")?.report)?,
        OperationOutcome::Exited(EndStatus::Code(0))
    );
    Ok(())
}

/// A held lock is waited for within the limit; a lock that fails is an error at once. In both
/// cases nothing is done.
#[test]
fn a_busy_lock_is_waited_for_and_a_broken_one_is_an_error() -> TestResult {
    let account = Account::new()?;
    drop(account.connect()?);
    let record = account.record("connection")?;
    let stamp = || fs::read_to_string(record.join("record.json"));
    let before = stamp()?;
    let lock = File::open(record.join("lock"))?;
    lock.lock()?;
    let started = Instant::now();
    let busy = account.spawn(&[(LIMITS, r#"{"takeover_ms": 300}"#)])?;
    assert_eq!(
        busy.call(&hello("connection", 0)?)?,
        HelloReply::TakeoverBusy
    );
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(stamp()?, before);

    let patient = account.spawn(&[])?;
    let greeting = patient.send(&hello("connection", 0)?)?;
    std::thread::sleep(Duration::from_millis(300));
    lock.unlock()?;
    let released = Instant::now();
    let reply = patient.reply::<ora_remote_protocol::Hello>(greeting)??;
    assert!(matches!(reply, HelloReply::Ready(_)));
    assert!(released.elapsed() < Duration::from_secs(2));
    drop(patient);

    let before = stamp()?;
    fs::remove_file(record.join("lock"))?;
    fs::create_dir(record.join("lock"))?;
    let refused = account.spawn(&[])?.refusal(&hello("connection", 0)?)?;
    assert_eq!(refused, ErrorCode::LockFailed);
    assert_eq!(stamp()?, before);
    Ok(())
}

/// A lock that breaks while the helper runs stops every write and command.
#[test]
fn nothing_is_done_without_the_lock() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "old")?;
    let helper = account.connect()?;
    let lock = account.record("connection")?.join("lock");
    fs::remove_file(&lock)?;
    fs::create_dir(&lock)?;
    let change = edit("edit", &path, &project, ("old", "new"))?;
    assert_eq!(helper.refusal(&change)?, ErrorCode::LockFailed);
    let command = background(&account, "command", "touch ran")?;
    assert_eq!(helper.refusal(&command)?, ErrorCode::LockFailed);
    assert_eq!(fs::read_to_string(&path)?, "old");
    assert_eq!(names(&project)?, ["file"]);
    Ok(())
}

/// The new helper is interrupted between the new epoch and the end of the previous helper.
#[test]
fn an_interrupted_takeover_is_completed_by_the_next_login() -> TestResult {
    let account = Account::new()?;
    let mut first = account.connect()?;
    let mut second = account.spawn(&[(FAULT, "takeover-stamped:kill")])?;
    second.dies_on(&hello("connection", 0)?)?;
    assert!(first.process.try_wait()?.is_none());
    let third = account.connect()?;
    assert_eq!(first.process.wait()?.signal(), Some(9));
    let ready = third.ready.as_ref().ok_or("not ready")?;
    assert_eq!(
        (ready.epoch, ready.record.previous_epoch),
        (Epoch::new(3), Epoch::new(2))
    );
    Ok(())
}

/// The recorded process number may belong to another program by now.
#[test]
fn a_reused_process_number_is_not_killed() -> TestResult {
    let account = Account::new()?;
    drop(account.connect()?);
    // Start times count in hundredths of a second, and a number is never used again that soon.
    std::thread::sleep(Duration::from_millis(30));
    let mut innocent = std::process::Command::new("sleep").arg("300").spawn()?;
    let path = account.record("connection")?.join("helper.json");
    let mut holder: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    holder["process"]["pid"] = innocent.id().into();
    fs::write(&path, serde_json::to_vec(&holder)?)?;
    account.connect()?;
    assert!(innocent.try_wait()?.is_none());
    let pid = Pid::from_raw(innocent.id().try_into()?).ok_or("no process")?;
    kill_process(pid, Signal::KILL)?;
    innocent.wait()?;
    Ok(())
}

/// Asking again on the same stream must not mistake this helper for the previous one.
#[test]
fn a_helper_that_waited_in_vain_can_be_asked_again() -> TestResult {
    let account = Account::new()?;
    let previous = account.connect()?;
    // The next helper does not know the previous one, and so cannot end it.
    fs::remove_file(account.record("connection")?.join("helper.json"))?;
    let next = account.spawn(&[(LIMITS, r#"{"takeover_ms": 200}"#)])?;
    for _ in 0..2 {
        assert_eq!(
            next.call(&hello("connection", 0)?)?,
            HelloReply::TakeoverBusy
        );
    }
    previous.disconnect()?;
    match next.call(&hello("connection", 0)?)? {
        HelloReply::Ready(ready) => assert_eq!(ready.epoch, Epoch::new(4)),
        other => return Err(format!("not ready: {other:?}").into()),
    }
    Ok(())
}
