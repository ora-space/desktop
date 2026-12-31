//! What an agent is told with its next message about the commands it has started.

use ora_remote_operations::Operation;
use ora_remote_protocol::CommandMode;
use ora_remote_tools::{MissedCall, News, NewsItem, NewsTopic, Occasion, Owed, Tool};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::Agent;
use crate::harness::{TestResult, World, session};

async fn news(agent: &Agent, occasion: Occasion) -> Option<News> {
    agent
        .server
        .news(&session(), Owed::default(), occasion)
        .await
}

/// The operation an item is about, and what the user sees of its output.
fn operation(item: &NewsItem) -> TestResult<(&Operation, &str)> {
    match &item.topic {
        NewsTopic::Operation { operation, output } => Ok((operation, output)),
        NewsTopic::Missed { .. } => Err("not about an operation".into()),
    }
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
    let id = operation(item)?.0.id.clone();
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
    assert_eq!(operation(&ended.items[0])?.1, "late\n");
    assert!(ended.items[0].text.contains("Exit code 4"), "{ended:?}");
    assert!(ended.text.contains("late"), "{ended:?}");
    assert!(ended.text.contains("The user has not written anything."));
    assert!(!running.text.contains("The user has not written anything."));

    world
        .operations
        .mark_told(&session(), std::slice::from_ref(&id))
        .await?;
    assert_eq!(news(&agent, Occasion::Message).await, None);
    let owed = Owed {
        again: vec![id],
        ..Owed::default()
    };
    let again = agent.server.news(&session(), owed, Occasion::Message).await;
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
        assert!(news.text.contains(operation(item)?.0.id.as_str()));
    }
    let listed = news
        .items
        .iter()
        .filter(|item| operation(item).is_ok_and(|(_, output)| output.is_empty()));
    assert!(listed.count() > 0);
    Ok(())
}

/// That a change went outside the project is said even where there is no room for the rest.
#[tokio::test]
async fn a_listed_change_outside_the_project_is_still_pointed_out() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    for _ in 0..7 {
        agent.exec("seq 1 2000").await?;
    }
    let inside = json!({ "path": "note.txt", "content": "hello" });
    agent.call("remote_write", inside).await?;
    let outside = json!({ "path": "../elsewhere/note.txt", "content": "hello" });
    agent.call("remote_write", outside).await?;

    let all = world.operations.list(&session()).await?;
    let owed = Owed {
        again: all.iter().map(|operation| operation.id.clone()).collect(),
        ..Owed::default()
    };
    let news = agent.server.news(&session(), owed, Occasion::Message).await;
    let news = news.ok_or("no news")?;
    let [.., inside, outside] = news.items.as_slice() else {
        return Err(format!("two changes expected: {news:?}").into());
    };
    assert_eq!(
        inside.text,
        format!(
            "[Ora] Operation {}: written. Get the rest with remote_wait.",
            operation(inside)?.0.id
        )
    );
    assert_eq!(
        outside.text,
        format!(
            "[Ora] Operation {}: written, outside the project directory. Get the rest with \
             remote_wait.",
            operation(outside)?.0.id
        )
    );
    assert!(news.text.contains(&outside.text), "{}", news.text);
    Ok(())
}

/// The calls that were missed come first, and whether they can be made now is said.
#[tokio::test]
async fn missed_calls_are_told_with_the_results() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let done = world.run("true", CommandMode::Background).await?;
    world.finish(&done.id).await?;
    let missed = MissedCall {
        tool: Tool::Read,
        subject: "/srv/app/main.rs".to_owned(),
    };
    let owed = || Owed {
        missed: vec![missed.clone()],
        ..Owed::default()
    };
    let told = agent
        .server
        .news(&session(), owed(), Occasion::NewsOnly)
        .await
        .ok_or("no news")?;
    assert_eq!(told.items.len(), 2);
    assert_eq!(
        told.items[0],
        NewsItem {
            topic: NewsTopic::Missed {
                calls: vec![missed.clone()],
                usable: true,
            },
            text:
                "[Ora] The server \"build box\" can be used again. These calls were not executed \
                   while it could not be used:\n- remote_read: /srv/app/main.rs\nOra does not \
                   repeat them. Decide whether they are still needed, and make those calls again \
                   yourself."
                    .to_owned(),
        }
    );
    assert_eq!(operation(&told.items[1])?.0.id, done.id);

    world.go_offline().await?;
    let away = agent
        .server
        .news(&session(), owed(), Occasion::Message)
        .await
        .ok_or("no news")?;
    assert!(
        away.items[0]
            .text
            .ends_with("- remote_read: /srv/app/main.rs\nThey cannot be made now either."),
        "{away:?}"
    );
    Ok(())
}
