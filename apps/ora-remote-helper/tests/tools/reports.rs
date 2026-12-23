//! What the user is shown about calls. It has to follow Ora's record, not the agent's words.

use ora_remote_operations::{OperationState, Outcome};
use ora_remote_protocol::EndStatus;
use ora_remote_tools::{CallEnd, CallId, CallRefusal, CallReport, CallSubject, Tool};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::{Agent, request};
use crate::harness::{TestResult, World};

fn end(text: &str) -> Option<CallEnd> {
    Some(CallEnd {
        is_error: false,
        refusal: None,
        resumes: None,
        text: text.to_owned(),
    })
}

/// Each state of a command is reported as soon as it is known, under the agent's own number.
#[tokio::test]
async fn a_command_is_reported_from_its_start_to_its_end() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let command = "echo fine; echo bad >&2; exit 3";
    for meta in ["claudecode/toolUseId", "callId"] {
        let params = json!({
            "name": "remote_exec",
            "arguments": { "command": command },
            "_meta": { meta: "call-1" },
        });
        request(&agent.endpoint, "tools/call", params).await?;
        let reports = agent.reports();
        let [begun, started, ended] = reports.as_slice() else {
            return Err(format!("three reports expected: {reports:?}").into());
        };
        let base = CallReport {
            id: CallId::Agent("call-1".to_owned()),
            tool: Tool::Exec,
            server: "build box".to_owned(),
            subject: CallSubject::Command {
                command: command.to_owned(),
                directory: world.remote("")?.to_string(),
            },
            operation: None,
            skill: None,
            end: None,
        };
        assert_eq!(begun, &base);
        let id = |report: &CallReport| report.operation.as_ref().map(|found| found.id.clone());
        assert!(id(started).is_some());
        assert_eq!((id(started), &started.end), (id(ended), &None));
        let state = ended.operation.as_ref().map(|found| &found.state);
        let exited = OperationState::Finished(Outcome::Exited(EndStatus::Code(3)));
        assert_eq!(state, Some(&exited));
        assert_eq!(ended.end, end("fine\n--- stderr ---\nbad\n"));
    }
    Ok(())
}

/// What the file looked like before and after comes from the server.
#[tokio::test]
async fn a_change_is_reported_with_the_lines_that_differ() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    std::fs::write(world.project()?.join("a.txt"), "one\ntwo\nthree\n")?;
    agent.read("a.txt").await?;
    let read = agent.reports().pop().ok_or("no report")?;
    assert_eq!(read.end, end("one\ntwo\nthree\n"));
    assert!(
        matches!(read.id, CallId::Own(_)),
        "the agent sent no number"
    );

    let edit = json!({ "path": "a.txt", "old_text": "two", "new_text": "2" });
    agent.call("remote_edit", edit).await?;
    let report = agent.reports().pop().ok_or("no report")?;
    let operation = report.operation.ok_or("no operation")?;
    let Some(Outcome::Written(receipt)) = operation.outcome() else {
        return Err(format!("not written: {operation:?}").into());
    };
    let change = receipt.change.as_ref().ok_or("no change")?;
    assert_eq!(
        (change.first_line, &*change.removed, &*change.added),
        (2, "two\n", "2\n")
    );
    Ok(())
}

/// A call that Ora turned down begins nothing, and the reason is not left to the text.
#[tokio::test]
async fn a_refused_call_says_why() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    std::fs::write(world.project()?.join("a.txt"), "one\n")?;
    let edit = json!({ "path": "a.txt", "old_text": "one", "new_text": "1" });
    agent.call("remote_edit", edit).await?;
    agent.call("remote_exec", json!({ "cmd": "ls" })).await?;
    let refusals: Vec<_> = agent
        .reports()
        .into_iter()
        .filter_map(|report| Some((report.operation.is_some(), report.end?.refusal)))
        .collect();
    assert_eq!(refusals, vec![(false, Some(CallRefusal::Rejected)); 2]);

    world.go_offline().await?;
    agent.exec("ls").await?;
    let last = agent.reports().pop().and_then(|report| report.end);
    assert_eq!(
        last.and_then(|end| end.refusal),
        Some(CallRefusal::Disconnected)
    );
    Ok(())
}
