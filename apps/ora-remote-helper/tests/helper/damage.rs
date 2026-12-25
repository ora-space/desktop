//! Records that cannot be read any more, as a power failure or a broken disk leaves them.

use crate::changes::edit;
use crate::commands::{background, finish, outcome, report, stop};
use crate::harness::{Account, Helper, TestResult, operation};
use ora_remote_protocol::{
    AcknowledgeOperation, ErrorCode, GetOperation, ListOperations, OperationOutcome,
    RemoveConnection, RemoveConnectionReply,
};
use pretty_assertions::assert_eq;
use std::fs;

/// Ids of readable and of damaged operations, page by page.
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
            page.damaged.iter().map(ToString::to_string).collect(),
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
        let refused = [
            helper.refusal(&GetOperation {
                operation: operation.clone(),
            })?,
            helper.refusal(&AcknowledgeOperation { operation })?,
            // It may have run, so it is not executed again.
            helper.refusal(&background(&account, id, "echo x >> ran")?)?,
        ];
        assert_eq!(refused, [ErrorCode::RecordDamaged; 3], "{id}");
    }
    let ran = fs::read_to_string(account.project()?.join("ran"))?;
    assert_eq!(ran, "x\n".repeat(5));
    assert_eq!(
        helper.call(&RemoveConnection {})?,
        RemoveConnectionReply::Removed
    );
    Ok(())
}

/// While something may still run, a damaged record keeps its connection.
#[test]
fn a_damaged_record_of_a_running_command_is_not_removed() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    helper.call(&background(&account, "runs", "exec sleep 300")?)?;
    let specification = account.record("connection")?.join("ops/runs/spec.json");
    let content = fs::read(&specification)?;
    fs::write(&specification, "")?;
    assert_eq!(
        helper.refusal(&RemoveConnection {})?,
        ErrorCode::RecordDamaged
    );
    fs::write(&specification, content)?;
    helper.call(&stop("runs")?)?;
    finish(&helper, "runs")?;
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
