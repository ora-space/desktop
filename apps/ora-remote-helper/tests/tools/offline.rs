//! What an agent gets while its server cannot be used.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::try_join_all;
use ora_remote::{ConnectFailure, ConnectionState, ConnectionStatus, LoginDemand, LoginFailure};
use ora_remote_operations::{Availability, OperationEvent, OperationState};
use ora_remote_protocol::CommandMode;
use ora_remote_tools::{CallRefusal, CallReport, SKILL_ID_ARGUMENT};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::harness::{PATIENCE, TestResult, World, connection, session};
use crate::protocol::operation;

const RESUMES: &str = "Ora tells you by itself as soon as the server can be used again.";
const WAITS: &str = "the user decides when you go on.";

/// One row of the table of connection states.
struct Case {
    state: ConnectionState,
    by_person: bool,
    /// What the agent is told about the state.
    says: &'static str,
    /// Reading and searching wait a moment for the connection.
    waits: bool,
    /// The agent goes on by itself.
    resumes: bool,
}

fn cases() -> Vec<Case> {
    let refused = || ConnectFailure::Login(LoginFailure::InputRequired);
    let lost = "was lost";
    let connecting = "Ora is still connecting to the server \"build box\"";
    let login = "until the user logs in or answers a question in Ora";
    let case = |state, by_person, says, waits, resumes| Case {
        state,
        by_person,
        says,
        waits,
        resumes,
    };
    vec![
        case(
            ConnectionState::Reconnecting { last: None },
            false,
            lost,
            true,
            true,
        ),
        case(ConnectionState::Connecting, false, connecting, true, true),
        case(ConnectionState::Preparing, false, connecting, true, true),
        case(ConnectionState::Connecting, true, connecting, true, false),
        case(ConnectionState::Preparing, true, connecting, true, false),
        case(ConnectionState::AwaitingInput, true, login, false, false),
        case(
            ConnectionState::LoginRequired(LoginDemand::Input),
            false,
            login,
            false,
            false,
        ),
        case(
            ConnectionState::Failed(refused()),
            false,
            "Ora could not connect to the server \"build box\": ",
            false,
            false,
        ),
        case(
            ConnectionState::Disconnected,
            false,
            "Ora is not connected to the server \"build box\"",
            false,
            false,
        ),
    ]
}

/// Every tool that would do something, with arguments.
fn calls() -> [(&'static str, Value, bool); 6] {
    [
        ("remote_read", json!({ "path": "a.txt" }), true),
        (
            "remote_search",
            json!({ "mode": "files", "pattern": "*" }),
            true,
        ),
        (
            "remote_write",
            json!({ "path": "a.txt", "content": "" }),
            false,
        ),
        (
            "remote_edit",
            json!({ "path": "a.txt", "old_text": "a", "new_text": "b" }),
            false,
        ),
        ("remote_exec", json!({ "command": "touch b.txt" }), false),
        (
            "remote_load_skill",
            json!({ SKILL_ID_ARGUMENT: "id-1" }),
            true,
        ),
    ]
}

/// How the last call ended.
fn refusal(reports: &[CallReport]) -> Option<(CallRefusal, bool)> {
    let end = reports.last()?.end.as_ref()?;
    Some((end.refusal?, end.resumes.is_some()))
}

#[tokio::test(flavor = "multi_thread")]
async fn each_state_of_the_connection_has_its_answer() -> TestResult {
    try_join_all(cases().into_iter().map(async |case| {
        let world = World::new()?;
        let agent = Agent::of(&world).await?;
        agent.shelf.install("id-1", "notes", "text")?;
        world.show_status(ConnectionStatus {
            state: case.state,
            by_person: case.by_person,
            ..ConnectionStatus::default()
        });
        for (tool, arguments, is_harmless) in calls() {
            let begun = Instant::now();
            let (text, is_error) = agent.call(tool, arguments).await?;
            let has_waited = begun.elapsed() >= Duration::from_secs(9);
            let what_next = if case.resumes { RESUMES } else { WAITS };
            assert!(
                is_error
                    && text.contains(case.says)
                    && text.contains("This call was not executed, neither there nor on this")
                    && text.contains(what_next)
                    && text.contains("Do not retry again and again")
                    && text.contains("Never change it as a substitute"),
                "{tool}: {text}"
            );
            assert_eq!(has_waited, is_harmless && case.waits, "{tool}: {text}");
            assert_eq!(
                refusal(&agent.reports()),
                Some((CallRefusal::Disconnected, case.resumes)),
                "{tool}: {text}"
            );
        }
        assert_eq!(std::fs::read_dir(world.project()?)?.count(), 0);
        TestResult::Ok(())
    }))
    .await?;
    Ok(())
}

/// A short interruption is not worth mentioning, and one that needs the user is told at once.
#[tokio::test(flavor = "multi_thread")]
async fn reading_waits_for_a_connection_that_comes_back() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    std::fs::write(world.project()?.join("a.txt"), "hello\n")?;
    world.lose_connection().await?;
    let search = json!({ "mode": "files", "pattern": "*.txt" });
    let (read, found, back) = tokio::join!(
        agent.read("a.txt"),
        agent.call("remote_search", search),
        async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            world.connect().await
        }
    );
    back?;
    let (text, is_error) = read?;
    assert!(!is_error && text.ends_with("hello\n"), "{text}");
    assert_eq!(found?, ("1 results:\na.txt\n".to_owned(), false));

    world.lose_connection().await?;
    let begun = Instant::now();
    let (read, ()) = tokio::join!(agent.read("a.txt"), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        world.show_status(ConnectionStatus {
            state: ConnectionState::LoginRequired(LoginDemand::Input),
            ..ConnectionStatus::default()
        });
    });
    let (text, _) = read?;
    assert!(text.contains("until the user logs in"), "{text}");
    assert!(begun.elapsed() < Duration::from_secs(8));
    Ok(())
}

/// Until it is known what became of earlier operations nothing is changed, but everything can be
/// read. If that does not get known, the reason is told.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_changed_while_earlier_operations_are_looked_up() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    std::fs::write(world.project()?.join("a.txt"), "hello\n")?;
    let running = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&running.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    let record = world.server_operation(&running.id)?.join("spec.json");
    std::fs::rename(&record, record.with_extension("aside"))?;
    std::fs::create_dir(&record)?;
    let mut events = world.operations.subscribe();
    world.log_in(&[]).await?;
    let failed = async {
        while !matches!(events.recv().await?, OperationEvent::CheckFailed { .. }) {}
        TestResult::Ok(())
    };
    tokio::time::timeout(PATIENCE, failed).await??;
    let Availability::CheckFailing(problem) = world.operations.availability(&connection()) else {
        return Err("the check does not fail".into());
    };

    let (text, is_error) = agent.read("a.txt").await?;
    assert!(!is_error && text.ends_with("hello\n"), "{text}");
    agent.reports();
    let command = json!({ "command": "touch b.txt" });
    let (text, is_error) = agent.call("remote_exec", command.clone()).await?;
    assert!(
        is_error
            && text.contains(&format!(
                "cannot find out what became of earlier operations: {problem}"
            ))
            && text.contains("This call was not executed.")
            && text.contains(RESUMES)
            && text.contains("never change it as a substitute"),
        "{text}"
    );
    assert_eq!(
        refusal(&agent.reports()),
        Some((CallRefusal::Checking, true))
    );

    std::fs::remove_dir(&record)?;
    std::fs::rename(record.with_extension("aside"), &record)?;
    world.ready().await?;
    let (text, is_error) = agent.call("remote_exec", command).await?;
    assert!(!is_error, "{text}");
    Ok(())
}

/// Whoever repeats a call may word it differently, and the reminder is about the thing itself.
#[tokio::test]
async fn a_repeated_call_is_recognized() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let path = world.remote("a.txt")?;
    agent.read("a.txt").await?;
    agent
        .call(
            "remote_read",
            json!({ "path": path.as_str(), "start_line": 3 }),
        )
        .await?;
    agent.read("b.txt").await?;
    let keys: Vec<_> = agent
        .reports()
        .iter()
        .filter(|report| report.end.is_some())
        .map(CallReport::key)
        .collect();
    assert_eq!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
    Ok(())
}

/// Some agents make several calls in one script, which ends at the first one that fails. They only
/// get what that one says, and would take the calls before it for done.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_call_says_what_is_still_open() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "command": "sleep 600", "background": true });
    let id = operation(&agent.call("remote_exec", start).await?.0)?;

    let (text, is_error) = agent.read("missing.txt").await?;
    assert!(is_error, "{text}");
    assert!(
        text.ends_with(&format!(
            "\n\nYou do not have the results of these yet:\n- command `sleep 600` (operation \
             {id}): still running\nThat a call was answered does not mean that its command has \
             ended. Say that one of these is done only if this list says so, and do not start it \
             again. Their results are sent to you after this turn has ended."
        )),
        "{text}"
    );
    // The user sees the state of the command on its own card.
    let reports = agent.reports();
    let shown = reports.last().and_then(|report| report.end.as_ref());
    let shown = shown.ok_or("the call has not ended")?;
    assert!(!format!("{shown:?}").contains(&id), "{shown:?}");
    let (text, is_error) = agent.exec("exit 1").await?;
    assert!(!is_error && !text.contains(&id), "{text}");
    world.lose_connection().await?;
    let (text, is_error) = agent.exec("touch b.txt").await?;
    assert!(
        is_error
            && text.contains("This call was not executed")
            && text.contains(&format!(
                "(operation {id}): still running when Ora last heard of it\n"
            )),
        "{text}"
    );

    // The message that begins a turn has told how everything stands.
    let nobody = Arc::new(|_| ());
    agent
        .server
        .begin_turn(&session(), "turn-2".to_owned(), nobody);
    let (text, is_error) = agent.exec("touch b.txt").await?;
    assert!(is_error && !text.contains(&id), "{text}");
    Ok(())
}

/// A call that waits for a command gets its result itself, so a failure beside it promises nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_call_leaves_out_what_another_call_waits_for() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "command": "sleep 600", "background": true });
    let id = operation(&agent.call("remote_exec", start).await?.0)?;
    let wait = agent.call("remote_wait", json!({ "operation": id }));
    let fail = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let said = agent.read("missing.txt").await?;
        agent
            .call("remote_stop", json!({ "operation": id }))
            .await?;
        TestResult::Ok(said)
    };
    let (waited, (text, is_error)) = tokio::try_join!(wait, fail)?;
    assert!(is_error && !text.contains(&id), "{text}");
    assert!(waited.0.contains("it was asked to stop"), "{}", waited.0);
    Ok(())
}
