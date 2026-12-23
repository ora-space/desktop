//! Removing connections, helper versions and packages that nobody uses.

use crate::changes::create;
use crate::commands::{background, finish, running, stop};
use crate::harness::{Account, Helper, TestResult, eventually, hello};
use crate::packages::{package, upload};
use ora_remote_protocol::{
    ErrorCode, HelloReply, ListOperations, OpenPackage, OpenPackageReply, Ping, RemoveConnection,
    RemoveConnectionReply,
};
use pretty_assertions::assert_eq;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const FAULT: &str = "ORA_REMOTE_HELPER_FAULT";
const LIMITS: &str = "ORA_REMOTE_HELPER_LIMITS";
/// Every connection that is not online counts as unused, and cleaning goes on all the time.
const AT_ONCE: &str = r#"{"unused_connection_ms": 0, "cleaning_interval_ms": 20}"#;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Several rounds of cleaning at that pace.
const ROUNDS: Duration = Duration::from_millis(300);

/// Makes a file or directory look as if it was last modified some days ago.
fn age(path: &Path, days: u32) -> TestResult {
    File::open(path)?.set_modified(SystemTime::now() - DAY * days)?;
    Ok(())
}

/// Opens a connection, writes a file through it and leaves.
fn use_once(account: &Account, connection: &str) -> TestResult<PathBuf> {
    let project = account.project()?;
    let helper = account.connect_to(connection, &[])?;
    helper.call(&create(
        connection,
        &project.join(connection),
        &project,
        "x",
    )?)?;
    helper.disconnect()?;
    account.record(connection)
}

#[test]
fn a_connection_nobody_uses_is_removed_by_another_one() -> TestResult {
    let account = Account::new()?;
    let unused = use_once(&account, "unused")?;
    let busy = account.connect_to("busy", &[])?;
    busy.call(&background(&account, "long", "exec sleep 300")?)?;
    busy.disconnect()?;
    let left = account.connect_to("left", &[])?;
    left.call(&background(&account, "parent", "sleep 300 & exit 0")?)?;
    assert_eq!(running(&finish(&left, "parent")?.report).len(), 1);
    left.disconnect()?;
    let online = account.connect_to("online", &[])?;

    // The usual limit of 14 days removes nothing.
    drop(account.connect()?);
    assert!(unused.exists());

    let cleaner = account.connect_with(&[(LIMITS, AT_ONCE)])?;
    eventually("the unused connection to be removed", || !unused.exists())?;
    std::thread::sleep(ROUNDS);
    for connection in ["busy", "left", "online", "connection"] {
        assert!(account.record(connection)?.exists(), "{connection}");
    }
    online.call(&ListOperations::default())?;
    // The project was never the helper's to clean up.
    assert!(account.project()?.join("unused").exists());

    // Once its command ended, a connection is unused as well. The cleaner must not remove it
    // before the end was seen, so it is away meanwhile.
    drop(cleaner);
    for (connection, id) in [("busy", "long"), ("left", "parent")] {
        let helper = account.connect_to(connection, &[])?;
        helper.call(&stop(id)?)?;
        helper.disconnect()?;
    }
    let _cleaner = account.connect_with(&[(LIMITS, AT_ONCE)])?;
    for connection in ["busy", "left"] {
        let record = account.record(connection)?;
        eventually("the connection to be removed", || !record.exists())?;
    }
    // Coming back begins a new record, which says that it knows nothing of the past.
    let back = account.connect_to("unused", &[])?;
    let ready = back.ready.as_ref().ok_or("not ready")?;
    assert_eq!(ready.record.previous_epoch.value(), 0);
    Ok(())
}

/// Another login comes back between the first look at its connection and the lock.
#[test]
fn a_connection_used_again_at_the_last_moment_stays() -> TestResult {
    let account = Account::new()?;
    let record = use_once(&account, "returning")?;
    let marker = account.outside("paused");
    let fault = format!("connection-unused:pause:{}", marker.display());
    let cleaner = account.connect_with(&[(LIMITS, AT_ONCE), (FAULT, &fault)])?;
    eventually("the cleaning to pause", || marker.exists())?;
    let returned = account.connect_to("returning", &[])?;
    fs::remove_file(&marker)?;
    std::thread::sleep(ROUNDS);
    assert!(record.join("record.json").exists());
    let ready = returned.ready.as_ref().ok_or("not ready")?;
    assert_eq!(ready.record.previous_epoch.value(), 1);
    cleaner.call(&Ping {})?;
    returned.call(&ListOperations::default())?;
    Ok(())
}

/// A login that waits for the lock of a directory that is being removed must not end up with a
/// record nobody else can see.
#[test]
fn logins_and_removals_at_the_same_time_leave_whole_records() -> TestResult {
    let account = Account::new()?;
    let cleaner = account.connect_with(&[(
        LIMITS,
        r#"{"unused_connection_ms": 0, "cleaning_interval_ms": 0}"#,
    )])?;
    let project = account.project()?;
    for round in 0..40 {
        let helper = account.connect_to("contested", &[])?;
        let id = format!("write-{round}");
        helper.call(&create(&id, &project.join(&id), &project, "x")?)?;
        assert!(account.record("contested")?.join("record.json").exists());
        helper.disconnect()?;
    }
    cleaner.call(&Ping {})?;
    Ok(())
}

#[test]
fn an_interrupted_removal_of_a_connection_is_completed() -> TestResult {
    let account = Account::new()?;
    let record = use_once(&account, "unused")?;
    let fault = "connection-set-aside:kill";
    // It may be killed before or after its own greeting is answered.
    let mut cleaner = account.spawn(&[(LIMITS, AT_ONCE), (FAULT, fault)])?;
    cleaner.dies_on(&hello("connection", 0)?)?;
    assert!(!record.exists());
    let _next = account.connect()?;
    let clients = account.home()?.join(".ora-remote/clients");
    let only_computer = || fs::read_dir(&clients).is_ok_and(|entries| entries.count() == 1);
    eventually("the rest to be removed", only_computer)?;
    Ok(())
}

/// The program as Ora installs it, in a directory of its version.
fn install(account: &Account, version: &str) -> TestResult<PathBuf> {
    let directory = account.home()?.join(".ora-remote/bin").join(version);
    fs::create_dir_all(&directory)?;
    fs::copy(
        env!("CARGO_BIN_EXE_ora-remote-helper"),
        directory.join("ora-remote-helper"),
    )?;
    age(&directory, 2)?;
    Ok(directory)
}

/// Opens a connection with an installed version.
fn connect_installed(account: &Account, version: &Path, connection: &str) -> TestResult<Helper> {
    let mut command = Command::new(version.join("ora-remote-helper"));
    command
        .arg("serve")
        .env_clear()
        .env("HOME", account.home()?)
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin")
        .env(LIMITS, r#"{"cleaning_interval_ms": 20}"#)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let helper = Helper::spawn(&mut command)?;
    match helper.call(&hello(connection, 0)?)? {
        HelloReply::Ready(_) => Ok(helper),
        other => Err(format!("not ready: {other:?}").into()),
    }
}

#[test]
fn helper_versions_without_users_are_removed() -> TestResult {
    let account = Account::new()?;
    // Every helper cleans up when it starts, so each version is installed right before its use.
    let other = install(&account, "other")?;
    connect_installed(&account, &other, "other")?.disconnect()?;
    // This version is only used by the supervisor of a command: its connection moved on.
    let command = install(&account, "command")?;
    let helper = connect_installed(&account, &command, "moved")?;
    helper.call(&background(&account, "long", "exec sleep 300")?)?;
    helper.disconnect()?;
    account.connect_to("moved", &[])?.disconnect()?;
    let own = install(&account, "own")?;
    let unused = install(&account, "unused")?;
    let uploaded = install(&account, "uploaded")?;
    age(&uploaded, 0)?;

    let helper = connect_installed(&account, &own, "connection")?;
    eventually("the unused version to be removed", || !unused.exists())?;
    std::thread::sleep(ROUNDS);
    for used in [&own, &other, &command, &uploaded] {
        assert!(used.exists(), "{}", used.display());
    }
    // Removing the connection leaves nobody who uses its version, except itself.
    assert_eq!(
        helper.call(&RemoveConnection {})?,
        RemoveConnectionReply::Removed
    );
    assert!(!own.exists());
    assert!(other.exists() && command.exists());
    account.connect_to("moved", &[])?.call(&stop("long")?)?;
    Ok(())
}

#[test]
fn packages_nobody_loaded_are_removed_unless_a_command_runs() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let directory = upload(&helper)?;
    let marker = directory.with_extension("loaded");
    let abandoned = directory.with_file_name(".staging").join("abandoned");
    fs::create_dir(&abandoned)?;
    age(&abandoned, 2)?;
    helper.call(&background(&account, "long", "exec sleep 300")?)?;
    helper.disconnect()?;

    // Another connection does not remove what a command may be using.
    age(&marker, 15)?;
    let helper = account.connect_to("other", &[])?;
    eventually("the abandoned upload to be removed", || !abandoned.exists())?;
    std::thread::sleep(ROUNDS);
    helper.disconnect()?;
    assert!(directory.exists());

    account.connect()?.call(&stop("long")?)?;
    age(&marker, 13)?;
    let helper = account.connect()?;
    std::thread::sleep(ROUNDS);
    helper.disconnect()?;
    assert!(directory.exists());

    // Loaded again just before it would be removed, by a helper that has cleaned up already.
    let loading = account.connect_to("other", &[])?;
    std::thread::sleep(ROUNDS);
    age(&marker, 15)?;
    let paused = account.outside("paused");
    let fault = format!("package-unused:pause:{}", paused.display());
    let cleaner = account.connect_with(&[(FAULT, &fault)])?;
    eventually("the cleaning to pause", || paused.exists())?;
    let reply = loading.call::<OpenPackage>(&package()?)?;
    assert!(matches!(reply, OpenPackageReply::Ready(_)));
    fs::remove_file(&paused)?;
    std::thread::sleep(ROUNDS);
    assert!(directory.exists());
    cleaner.disconnect()?;

    age(&marker, 15)?;
    // Earlier helpers named the directory by the whole digest and left the marker empty.
    let earlier = directory.with_file_name(package()?.manifest.digest().as_str());
    fs::create_dir(&earlier)?;
    let earlier_marker = earlier.with_extension("loaded");
    fs::write(&earlier_marker, "")?;
    age(&earlier_marker, 15)?;
    let _cleaner = account.connect()?;
    eventually("the packages to be removed", || {
        let left = [&directory, &marker, &earlier, &earlier_marker];
        left.into_iter().all(|path| !path.exists())
    })?;
    assert!(matches!(
        loading.call(&package()?)?,
        OpenPackageReply::Upload(_)
    ));
    Ok(())
}

#[test]
fn a_connection_is_removed_on_request_once_nothing_runs() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let directory = upload(&helper)?;
    helper.call(&background(&account, "running", "exec sleep 300")?)?;
    helper.call(&background(&account, "left", "sleep 300 & exit 0")?)?;
    helper.call(&background(&account, "done", "true")?)?;
    finish(&helper, "left")?;
    finish(&helper, "done")?;
    let RemoveConnectionReply::StillRunning {
        operations: reports,
        ..
    } = helper.call(&RemoveConnection {})?
    else {
        return Err("removed in spite of running commands".into());
    };
    let ids: Vec<_> = reports
        .iter()
        .map(|report| report.operation.as_str())
        .collect();
    assert_eq!(ids, ["left", "running"]);
    helper.call(&stop("running")?)?;
    helper.call(&stop("left")?)?;
    assert_eq!(
        helper.call(&RemoveConnection {})?,
        RemoveConnectionReply::Removed
    );
    assert!(!account.record("connection")?.exists());
    assert!(directory.exists());
    helper.call(&Ping {})?;
    assert_eq!(
        helper.refusal(&ListOperations::default())?,
        ErrorCode::NotReady
    );
    assert_eq!(
        helper.refusal(&background(&account, "late", "touch ran")?)?,
        ErrorCode::NotReady
    );
    assert!(helper.disconnect()?.success());
    assert!(!account.record("connection")?.exists());
    assert!(!account.project()?.join("ran").exists());
    Ok(())
}
