//! Running commands, waiting for them and stopping them.

use ora_remote::{ConnectionState, ConnectionStatus, LoginDemand};
use ora_remote_operations::{Operation, OperationState};
use ora_remote_protocol::OperationId;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::Agent;
use crate::harness::{TestResult, World, session};
use crate::protocol::operation;

/// The answer without the id, which is different every time.
fn anonymous(text: &str) -> TestResult<String> {
    Ok(text.replace(&operation(text)?, "ID"))
}

#[tokio::test]
async fn a_failing_command_is_not_a_failing_tool() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let (text, is_error) = agent.exec("pwd; echo oops >&2; exit 3").await?;
    assert_eq!(
        (anonymous(&text)?, is_error),
        (
            format!(
                "Exit code 3 (operation ID)\n--- stdout ---\n{}\n--- stderr ---\noops\n",
                world.project()?.display()
            ),
            false
        )
    );
    // Returning it directly counts as delivering it.
    let told: Vec<_> = world.operations.list(&session()).await?;
    assert!(told.iter().all(|operation| operation.told));
    Ok(())
}

#[tokio::test]
async fn a_background_command_returns_at_once_and_can_be_stopped() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "command": "echo ready; exec sleep 600", "background": true });
    let (text, is_error) = agent.call("remote_exec", start).await?;
    let id = operation(&text)?;
    assert!(!is_error);
    assert!(text.contains("still running as operation"), "{text}");
    assert!(text.contains("end your turn now"), "{text}");
    assert!(text.ends_with("--- stdout ---\nready\n"), "{text}");
    let recorded = world.operations.list(&session()).await?;
    assert!(!recorded[0].told, "a running command has no result to tell");

    let (text, is_error) = agent
        .call("remote_stop", json!({ "operation": id }))
        .await?;
    assert!(!is_error);
    assert!(
        text.starts_with("The command was ended before it was done: it was asked to stop."),
        "{text}"
    );
    Ok(())
}

/// The agent would otherwise take it for a failure and start the command again.
#[tokio::test]
async fn the_agent_learns_that_the_user_stopped_a_command() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "command": "exec sleep 600", "background": true });
    let (text, _) = agent.call("remote_exec", start).await?;
    let id = operation(&text)?;
    world
        .operations
        .stop_for_user(&OperationId::new(&id)?, Vec::new())
        .await?;
    let (text, is_error) = agent
        .call("remote_wait", json!({ "operation": id }))
        .await?;
    assert!(!is_error);
    assert!(
        text.contains("the user stopped it. Do not start it again"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_that_reaches_its_timeout_says_so() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let run = json!({ "command": "sleep 600", "timeout_seconds": 1 });
    let (text, is_error) = agent.call("remote_exec", run).await?;
    assert!(!is_error);
    assert!(text.contains("it reached its timeout."), "{text}");
    Ok(())
}

#[tokio::test]
async fn output_can_be_read_from_any_point() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let (text, _) = agent.exec("seq -w 1 10000").await?;
    let id = operation(&text)?;
    // The end comes first: 900 lines of six bytes.
    assert!(
        text.contains("--- stdout (bytes 54600 to 60000 of 60000) ---\n09101\n"),
        "{text}"
    );
    let from = json!({ "operation": id, "stdout_from": 12 });
    let (text, _) = agent.call("remote_wait", from).await?;
    assert!(
        text.contains("--- stdout (bytes 12 to 5412 of 60000) ---\n00003\n"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn processes_left_behind_are_listed() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let (text, _) = agent
        .exec("sleep 601 >/dev/null 2>&1 & echo started")
        .await?;
    assert!(text.starts_with("Exit code 0"), "{text}");
    assert!(
        text.contains("It left processes behind that are still running; remote_stop ends them:"),
        "{text}"
    );
    assert!(text.contains("sleep 601"), "{text}");
    let id = operation(&text)?;
    let (text, _) = agent
        .call("remote_stop", json!({ "operation": id }))
        .await?;
    assert!(!text.contains("sleep 601"), "{text}");
    Ok(())
}

/// The agent goes on without a command as soon as it has the number, however early that is.
#[tokio::test]
async fn a_command_is_handed_over_when_its_call_ends_first() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.exec("echo quick").await?;
    assert!(agent.server.handed_over(&session()).is_empty());
    let run = async {
        Ok(agent
            .call("remote_exec", json!({ "command": "sleep 600" }))
            .await?
            .0)
    };
    let leave = async {
        let is_started = |operation: &Operation| operation.state == OperationState::Started;
        while !world
            .operations
            .list(&session())
            .await?
            .iter()
            .any(is_started)
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(agent.server.handed_over(&session()).is_empty());
        world.go_offline().await
    };
    let (text, ()) = tokio::try_join!(run, leave)?;
    let id = operation(&text)?;
    let number = OperationId::new(&id)?;
    assert_eq!(
        agent.server.handed_over(&session()),
        [number.clone()].into()
    );

    world.connect().await?;
    agent
        .call("remote_stop", json!({ "operation": id }))
        .await?;
    assert_eq!(agent.server.handed_over(&session()), [number].into());
    Ok(())
}

#[tokio::test]
async fn the_outcome_of_a_command_that_was_under_way_is_not_guessed() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "command": "sleep 2; echo survived", "background": true });
    // Two seconds pass before the answer, so the command is just about to end or has ended.
    let (text, _) = agent.call("remote_exec", start).await?;
    let id = operation(&text)?;
    let long = json!({ "command": "sleep 600", "background": true });
    let running = operation(&agent.call("remote_exec", long).await?.0)?;
    world.go_offline().await?;
    let (text, is_error) = agent
        .call("remote_wait", json!({ "operation": running }))
        .await?;
    assert!(!is_error);
    assert!(
        text.contains(&format!(
            "The command was still running as operation {running} when Ora last heard of it. \
             Whether it still is, is not known now."
        )) && text.contains("Ora is connecting again by itself")
            && text.contains("Its result is sent to you after this turn has ended.")
            && text.contains("cannot be read now"),
        "{text}"
    );
    world.show_status(ConnectionStatus {
        state: ConnectionState::LoginRequired(LoginDemand::Input),
        ..ConnectionStatus::default()
    });
    let (text, _) = agent
        .call("remote_wait", json!({ "operation": running }))
        .await?;
    assert!(
        text.contains("until the user logs in")
            && text.contains("You get its result when the user lets you go on."),
        "{text}"
    );
    world.connect().await?;
    let (text, _) = agent
        .call("remote_wait", json!({ "operation": id }))
        .await?;
    assert!(
        text.starts_with("Exit code 0") && text.contains("survived"),
        "{text}"
    );
    agent
        .call("remote_stop", json!({ "operation": running }))
        .await?;
    Ok(())
}
