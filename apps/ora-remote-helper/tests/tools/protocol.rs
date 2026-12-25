//! Who may call, and what agents learn about the tools.

use std::time::Duration;

use ora_domain::SessionId;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::agent::{Agent, call, post, request, send, spec};
use crate::harness::{PATIENCE, TestResult, World, session};

#[tokio::test]
async fn only_the_token_of_an_open_session_gets_in() -> TestResult {
    let world = World::new()?;
    let agent = Agent::of(&world).await?;
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let own = format!("Bearer {}", agent.endpoint.token);
    let status = async |headers: &[(&str, &str)]| -> TestResult<u16> {
        Ok(post(&agent.endpoint, headers, &ping).await?.0)
    };
    assert_eq!(
        [
            status(&[("Authorization", &own)]).await?,
            status(&[]).await?,
            status(&[("Authorization", "Bearer made-up")]).await?,
            // What a web page would send.
            status(&[("Authorization", &own), ("Origin", "http://127.0.0.1")]).await?,
            status(&[("Authorization", &own), ("Host", "ora.example:80")]).await?,
        ],
        [200, 401, 401, 403, 403]
    );
    agent.server.close(&session());
    assert_eq!(status(&[("Authorization", &own)]).await?, 401);
    Ok(())
}

#[tokio::test]
async fn an_agent_keeps_its_token_and_nobody_else_has_it() -> TestResult {
    let world = World::new()?;
    let mut agent = Agent::of(&world).await?;
    assert_eq!(
        agent.server.reopen(spec(&world, session())?),
        agent.endpoint
    );
    let other = agent.server.open(spec(&world, SessionId::new("other"))?);
    assert_ne!(other.token, agent.endpoint.token);
    assert!(!format!("{:?}", agent.endpoint).contains(&agent.endpoint.token));

    // The next agent of the session.
    let next = agent.server.open(spec(&world, session())?);
    let before = std::mem::replace(&mut agent.endpoint, next);
    assert!(request(&before, "ping", Value::Null).await.is_err());
    agent.server.revoke(&session(), &before.token);
    request(&agent.endpoint, "ping", Value::Null).await?;
    agent.server.revoke(&session(), &agent.endpoint.token);
    assert!(request(&agent.endpoint, "ping", Value::Null).await.is_err());
    request(&other, "ping", Value::Null).await?;
    Ok(())
}

/// Nothing else tells that an agent works without them.
#[tokio::test]
async fn an_agent_that_never_connects_is_noticed() -> TestResult {
    let world = World::new()?;
    let agent = Agent::of(&world).await?;
    let is_missed = || agent.server.is_missed(&session());
    assert!(!is_missed(), "it may just be starting");
    agent.server.end_turn(&session());
    assert!(is_missed());
    request(&agent.endpoint, "ping", Value::Null).await?;
    assert!(!is_missed());
    agent.server.end_turn(&session());
    assert!(!is_missed());
    // The next one has to come by itself.
    agent.server.open(spec(&world, session())?);
    agent.server.end_turn(&session());
    assert!(is_missed());
    Ok(())
}

#[tokio::test]
async fn the_tools_say_which_of_them_change_something() -> TestResult {
    let world = World::new()?;
    let agent = Agent::of(&world).await?;
    let start = json!({ "protocolVersion": "2025-06-18" });
    let introduction = request(&agent.endpoint, "initialize", start).await?;
    assert_eq!(introduction["result"]["protocolVersion"], "2025-06-18");
    let list = request(&agent.endpoint, "tools/list", Value::Null).await?;
    let tools = list["result"]["tools"].as_array().ok_or("no tools")?;
    let hints: Vec<_> = tools
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().unwrap_or_default(),
                tool["annotations"]["readOnlyHint"] == true,
            )
        })
        .collect();
    assert_eq!(
        hints,
        [
            ("remote_read", true),
            ("remote_search", true),
            ("remote_edit", false),
            ("remote_write", false),
            ("remote_exec", false),
            ("remote_wait", true),
            ("remote_stop", false),
            ("remote_load_skill", true),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn no_argument_leads_to_another_server_or_session() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let (text, is_error) = agent
        .call(
            "remote_exec",
            json!({ "command": "true", "server": "other" }),
        )
        .await?;
    assert!(
        is_error && text.contains("unknown field `server`"),
        "{text}"
    );

    let (started, _) = agent
        .call(
            "remote_exec",
            json!({ "command": "sleep 60", "background": true }),
        )
        .await?;
    let id = operation(&started)?;
    let other = agent.server.open(spec(&world, SessionId::new("other"))?);
    for tool in ["remote_wait", "remote_stop"] {
        assert_eq!(
            call(&other, tool, json!({ "operation": id })).await?,
            (format!("This session has no operation {id}."), true)
        );
    }
    // The other session did not stop it either.
    let (text, _) = agent
        .call("remote_stop", json!({ "operation": id }))
        .await?;
    assert!(text.contains("it was asked to stop."), "{text}");
    Ok(())
}

#[tokio::test]
async fn an_answer_the_agent_gave_up_does_not_count_as_told() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let authorization = format!("Bearer {}", agent.endpoint.token);
    let headers = [("Authorization", authorization.as_str())];
    let run = json!({
        "jsonrpc": "2.0",
        "id": "slow",
        "method": "tools/call",
        "params": { "name": "remote_exec", "arguments": { "command": "sleep 1; echo done" } },
    });
    let cancel = json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": "slow" },
    });
    let (answered, cancelled) = tokio::join!(
        post(&agent.endpoint, &headers, &run),
        post(&agent.endpoint, &headers, &cancel)
    );
    assert_eq!(cancelled?.0, 202);
    assert!(answered?.1.contains("Exit code 0"));

    // The same without a word: the connection is closed once the command is under way.
    let hanging_up = send(&agent.endpoint, &headers, &run).await?;
    let mut connection = Some(hanging_up);
    let mut told = Vec::new();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let operations = world.operations.list(&session()).await?;
            if operations.len() == 2 {
                connection.take();
                if operations.iter().all(|one| one.outcome().is_some()) {
                    told.extend(operations.iter().map(|one| one.told));
                    return TestResult::Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    assert_eq!(told, [false, false]);
    Ok(())
}

/// The operation id in an answer about a running command.
pub fn operation(text: &str) -> TestResult<String> {
    let id = text
        .split_once("operation ")
        .map(|(_, rest)| rest)
        .and_then(|rest| {
            rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .next()
        })
        .ok_or_else(|| format!("no operation in: {text}"))?;
    Ok(id.to_owned())
}
