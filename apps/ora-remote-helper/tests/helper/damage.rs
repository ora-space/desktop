//! Records that cannot be read any more, as a power failure or a broken disk leaves them.

use crate::changes::edit;
use crate::commands::{background, end, finish, outcome, report, running, stop};
use crate::harness::{Account, Helper, TestResult, eventually, operation};
use ora_remote_protocol::{
    AcknowledgeOperation, ErrorCode, GetOperation, ListOperations, OperationLookup,
    OperationOutcome, ProcessEvidence, ProcessRef, RemoteProcesses, RemoveConnection,
    RemoveConnectionReply, StopReply,
};
use pretty_assertions::assert_eq;
use rustix::process::{Pid, Signal, kill_process};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Ids of readable and of unreadable operations, page by page.
fn pages(helper: &Helper, limit: u32) -> TestResult<Vec<(Vec<String>, Vec<String>)>> {
    let mut pages = Vec::new();
    let mut after = None;
    loop {
        let page = helper.call(&ListOperations { after, limit })?;
        pages.push((
            page.operations
                .iter()
                .map(|report| report.operation.to_string())
                .collect(),
            page.unreadable
                .iter()
                .map(|unreadable| unreadable.operation.to_string())
                .collect(),
        ));
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(pages),
        }
    }
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

#[test]
fn a_damaged_record_does_not_hide_the_others() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    for id in ["a", "b", "c", "d", "e"] {
        helper.call(&background(&account, id, "echo x >> ran")?)?;
        finish(&helper, id)?;
    }
    drop(helper);
    let operations = account.record("connection")?.join("ops");
    fs::write(operations.join("b/spec.json"), "")?;
    fs::write(operations.join("c/started.json"), "")?;
    fs::remove_file(operations.join("d/spec.json"))?;

    let helper = account.connect()?;
    assert_eq!(
        pages(&helper, 10)?,
        [(ids(&["a", "e"]), ids(&["b", "c", "d"]))]
    );
    assert_eq!(
        pages(&helper, 2)?,
        [
            (ids(&["a"]), ids(&["b"])),
            (ids(&[]), ids(&["c", "d"])),
            (ids(&["e"]), ids(&[])),
        ]
    );
    for id in ["b", "c", "d"] {
        let operation = operation(id)?;
        let lookup = helper.call(&GetOperation {
            operation: operation.clone(),
        })?;
        let OperationLookup::Unreadable(unreadable) = lookup else {
            return Err(format!("{id} was read: {lookup:?}").into());
        };
        assert_eq!(
            (unreadable.error.code, unreadable.processes),
            (ErrorCode::RecordDamaged, RemoteProcesses::None)
        );
        let refused = [
            helper.refusal(&AcknowledgeOperation { operation })?,
            // It may have run, so it is not executed again.
            helper.refusal(&background(&account, id, "echo x >> ran")?)?,
        ];
        assert_eq!(refused, [ErrorCode::RecordDamaged; 2], "{id}");
    }
    let ran = fs::read_to_string(account.project()?.join("ran"))?;
    assert_eq!(ran, "x\n".repeat(5));
    assert_eq!(
        helper.call(&RemoveConnection {})?,
        RemoveConnectionReply::Removed
    );
    Ok(())
}

/// What happened to a record.
#[derive(Clone, Copy, Debug)]
enum Damage {
    Garbled(&'static [&'static str]),
    Lost(&'static [&'static str]),
    /// Nothing is wrong with the files, but nobody may enter the directory.
    Closed,
}

/// Kinds of damage, and whether the supervisor is gone as well.
const DAMAGES: [(Damage, bool); 9] = [
    (Damage::Garbled(&["spec.json"]), false),
    (Damage::Garbled(FILES), false),
    (Damage::Garbled(&["spec.json", "started.json"]), true),
    (Damage::Garbled(FILES), true),
    // This must not pass for a command that was never started.
    (Damage::Lost(&["started.json"]), false),
    (Damage::Lost(&["started.json", "supervisor.json"]), false),
    (Damage::Lost(&["started.json"]), true),
    (Damage::Closed, false),
    (Damage::Closed, true),
];
const FILES: &[&str] = &["spec.json", "started.json", "supervisor.json"];

impl Damage {
    fn apply(self, record: &Path) -> TestResult {
        match self {
            Self::Garbled(files) => {
                for file in files {
                    fs::write(record.join(file), "{")?;
                }
            }
            Self::Lost(files) => {
                for file in files {
                    fs::remove_file(record.join(file))?;
                }
            }
            Self::Closed => fs::set_permissions(record, fs::Permissions::from_mode(0o000))?,
        }
        Ok(())
    }
}

/// Its processes are certainly its own, so it can be ended without its record. Until then it is
/// listed and keeps its connection.
#[test]
fn a_command_is_stopped_without_its_record() -> TestResult {
    for (damage, is_orphaned) in DAMAGES {
        let account = Account::new()?;
        let helper = account.connect()?;
        for id in ["damaged", "intact"] {
            helper.call(&background(&account, id, "exec sleep 300")?)?;
            let is_running = || {
                report(&helper, id).is_ok_and(|report| {
                    let mut running = running(&report).iter();
                    running.any(|process| process.command_line == "sleep 300")
                })
            };
            eventually("the command to run", is_running)?;
        }
        let record = account.record("connection")?.join("ops/damaged");
        if is_orphaned {
            let supervisor: ProcessRef =
                serde_json::from_slice(&fs::read(record.join("supervisor.json"))?)?;
            let pid = Pid::from_raw(supervisor.pid.try_into()?).ok_or("no process")?;
            kill_process(pid, Signal::KILL)?;
        }
        damage.apply(&record)?;
        if matches!(damage, Damage::Closed) && fs::read_dir(&record).is_ok() {
            // Permissions do not bind root, so nothing is wrong with the record.
            end(&helper, &stop("damaged")?)?;
            end(&helper, &stop("intact")?)?;
            continue;
        }
        drop(helper);

        let helper = account.connect()?;
        let page = helper.call(&ListOperations {
            after: None,
            limit: 10,
        })?;
        let [unreadable] = page.unreadable.as_slice() else {
            return Err(format!("{damage:?}: not one unreadable record: {page:?}").into());
        };
        let listed: Vec<_> = page.operations.iter().map(|it| &it.operation).collect();
        assert_eq!(listed, [&operation("intact")?], "{damage:?}");
        let ((RemoteProcesses::Supervised(found), false)
        | (RemoteProcesses::Unsupervised(found), true)) = (&unreadable.processes, is_orphaned)
        else {
            return Err(format!("{damage:?}: {unreadable:?}").into());
        };
        let [process] = found.as_slice() else {
            return Err(format!("{damage:?}: not one process: {found:?}").into());
        };
        assert_eq!(
            (process.command_line.as_str(), process.evidence),
            ("sleep 300", ProcessEvidence::Confirmed)
        );
        let reply = helper.call(&RemoveConnection {})?;
        let RemoveConnectionReply::StillRunning {
            operations,
            unreadable: left,
        } = reply
        else {
            return Err(format!("{damage:?}: removed").into());
        };
        // Which of the damaged files is named does not matter.
        let left: Vec<_> = left
            .iter()
            .map(|it| (it.operation.as_str(), &it.processes))
            .collect();
        assert_eq!(
            (operations.len(), left),
            (1, vec![("damaged", &unreadable.processes)])
        );

        let StopReply::Unreadable(stopped) = helper.call(&stop("damaged")?)? else {
            return Err(format!("{damage:?}: the record was read").into());
        };
        assert_eq!(stopped.processes, RemoteProcesses::None);
        assert!(!fs::exists(format!("/proc/{}", process.process.pid))?);
        assert_eq!(running(&report(&helper, "intact")?).len(), 1);
        end(&helper, &stop("intact")?)?;
        if matches!(damage, Damage::Closed) {
            fs::set_permissions(&record, fs::Permissions::from_mode(0o700))?;
        }
        assert_eq!(
            helper.call(&RemoveConnection {})?,
            RemoveConnectionReply::Removed
        );
    }
    Ok(())
}

/// Any other trouble with one record is reported for that record alone, and may pass.
#[test]
fn a_record_that_cannot_be_read_now_does_not_hide_the_others() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    for id in ["a", "b"] {
        helper.call(&background(&account, id, "true")?)?;
        finish(&helper, id)?;
    }
    let specification = account.record("connection")?.join("ops/a/spec.json");
    let aside = account.outside("spec.json");
    fs::rename(&specification, &aside)?;
    fs::create_dir(&specification)?;
    let page = helper.call(&ListOperations {
        after: None,
        limit: 10,
    })?;
    assert_eq!(page.operations.len(), 1);
    let codes: Vec<_> = page.unreadable.iter().map(|it| it.error.code).collect();
    assert_eq!(codes, [ErrorCode::NotAFile]);
    fs::remove_dir(&specification)?;
    fs::rename(&aside, &specification)?;
    assert_eq!(pages(&helper, 10)?, [(ids(&["a", "b"]), ids(&[]))]);
    Ok(())
}

/// Losing the name of a temporary file does not keep the write from being judged.
#[test]
fn a_write_is_judged_without_the_name_of_its_temporary_file() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "old")?;
    let mut helper = account.connect_with(&[("ORA_REMOTE_HELPER_FAULT", "change-started:kill")])?;
    helper.dies_on(&edit("write", &path, &project, ("old", "new"))?)?;
    let record = account.record("connection")?.join("ops/write");
    fs::write(record.join("staged.json"), "")?;
    let helper = account.connect()?;
    assert!(matches!(
        outcome(report(&helper, "write")?)?,
        OperationOutcome::NotExecuted(_)
    ));
    assert_eq!(fs::read_to_string(&path)?, "old");
    Ok(())
}
