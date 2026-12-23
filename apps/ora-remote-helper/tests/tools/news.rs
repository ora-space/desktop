//! What an agent is told with its next message about the commands it has started.

use ora_remote_tools::{News, Occasion};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::Agent;
use crate::harness::{TestResult, World, session};

async fn news(agent: &Agent, occasion: Occasion) -> Option<News> {
    agent.server.news(&session(), &[], occasion).await
}

/// A running command is mentioned every time, its result until the agent knows it.
#[tokio::test]
async fn a_result_is_told_until_it_is_known() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.exec("echo known").await?;
    assert_eq!(news(&agent, Occasion::Message).await, None);

    let command = "until [ -e go ]; do sleep 0.05; done; echo late; exit 4";
    let start = json!({ "command": command, "background": true });
    agent.call("remote_exec", start).await?;
    let running = news(&agent, Occasion::Message).await.ok_or("no news")?;
    let [item] = running.items.as_slice() else {
        return Err(format!("one item expected: {running:?}").into());
    };
    let id = item.operation.id.clone();
    assert_eq!(
        item.text,
        format!(
            "[Ora] The command `{command}` is still running as operation {id}. Do not start it \
             again. Its result is sent to you when it has ended."
        )
    );

    std::fs::write(world.project()?.join("go"), "")?;
    world.until(&id, |found| found.outcome().is_some()).await?;
    let ended = news(&agent, Occasion::NewsOnly).await.ok_or("no news")?;
    assert_eq!(ended.items[0].output, "late\n");
    assert!(ended.items[0].text.contains("Exit code 4"), "{ended:?}");
    assert!(ended.text.contains("late"), "{ended:?}");
    assert!(ended.text.contains("The user has not written anything."));
    assert!(!running.text.contains("The user has not written anything."));

    world
        .operations
        .mark_told(&session(), std::slice::from_ref(&id))
        .await?;
    assert_eq!(news(&agent, Occasion::Message).await, None);
    let again = agent
        .server
        .news(&session(), &[id], Occasion::Message)
        .await;
    assert_eq!(again.map(|news| news.items.len()), Some(1));
    Ok(())
}

/// However much there is to tell, the state of every operation is in the message.
#[tokio::test]
async fn what_does_not_fit_is_listed() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let loud = json!({ "command": "sleep 2.5; seq 1 2000", "background": true });
    for _ in 0..8 {
        agent.call("remote_exec", loud.clone()).await?;
    }
    for operation in world.operations.list(&session()).await? {
        world
            .until(&operation.id, |found| found.outcome().is_some())
            .await?;
    }
    let news = news(&agent, Occasion::Message).await.ok_or("no news")?;
    assert!(news.text.len() < 30 * 1024, "{}", news.text.len());
    for item in &news.items {
        assert!(news.text.contains(item.operation.id.as_str()));
    }
    let listed = news.items.iter().filter(|item| item.output.is_empty());
    assert!(listed.count() > 0);
    Ok(())
}
