//! The export context records which prompt-inactivity policy a session ran under; these tests
//! pin each way that answer is reached, because a wrong `timeout` or `unknown` misleads support.

use super::{SessionPromptInactivity, prompt_inactivity};
use crate::workflow::run::test_fixture::{AGENT_GRAPH, bind_and_park, bootstrap, started_run};
use ora_db::RepositoryPool;
use ora_domain::PromptInactivityPolicy;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

/// Starts a run of `graph` and binds its agent node to `session-1`, as a workflow session is.
fn bound_run(graph: &Value) -> (TempDir, RepositoryPool) {
    let (temp, pool) = bootstrap();
    let (_, node_runs) = started_run(&temp, &pool, &graph.to_string());
    let agent = node_runs
        .iter()
        .find(|node| node.node_id == "agent")
        .expect("the agent node run");
    bind_and_park(&pool, agent);
    (temp, pool)
}

fn graph_with(policy: Option<Value>) -> Value {
    let mut graph: Value = serde_json::from_str(AGENT_GRAPH).expect("graph");
    if let Some(policy) = policy {
        graph["nodes"][1]["data"]["agentConfig"]["promptInactivity"] = policy;
    }
    graph
}

fn known(policy: PromptInactivityPolicy) -> SessionPromptInactivity {
    SessionPromptInactivity::Known(policy)
}

/// A session no workflow node owns is an ordinary chat and records the default policy.
#[test]
fn an_ordinary_chat_records_timeout() {
    let (_temp, pool) = bootstrap();

    assert_eq!(
        prompt_inactivity(&pool, "chat-session"),
        known(PromptInactivityPolicy::Timeout)
    );
}

/// A node that froze `wait` or `unbounded` records exactly that, not the default.
#[test]
fn a_frozen_policy_is_recorded_as_it_was_frozen() {
    for (frozen, expected) in [
        ("wait", PromptInactivityPolicy::Wait),
        ("unbounded", PromptInactivityPolicy::Unbounded),
        ("timeout", PromptInactivityPolicy::Timeout),
    ] {
        let (_temp, pool) = bound_run(&graph_with(Some(json!(frozen))));

        assert_eq!(
            prompt_inactivity(&pool, "session-1"),
            known(expected),
            "{frozen}"
        );
    }
}

/// A node whose `promptInactivity` is missing or null runs under the default, so it records
/// `timeout`, not `unknown`.
#[test]
fn a_missing_or_null_node_policy_records_timeout() {
    for policy in [None, Some(Value::Null)] {
        let (_temp, pool) = bound_run(&graph_with(policy.clone()));

        assert_eq!(
            prompt_inactivity(&pool, "session-1"),
            known(PromptInactivityPolicy::Timeout),
            "{policy:?}"
        );
    }
}

/// When the frozen run snapshot cannot be read, the policy cannot be confirmed and says so rather
/// than guessing the default.
#[test]
fn an_unreadable_run_snapshot_records_unknown() {
    let (temp, pool) = bound_run(&graph_with(Some(json!("wait"))));
    rusqlite::Connection::open(temp.path().join("repository.sqlite3"))
        .expect("raw sqlite")
        .execute("UPDATE workflow_snapshots SET graph = 'not json'", [])
        .expect("corrupt the frozen graph");

    assert_eq!(
        prompt_inactivity(&pool, "session-1"),
        SessionPromptInactivity::Unknown
    );
}

/// The manifest names each policy by its own value, so a `wait` can never be recorded as
/// `unbounded`, and an unconfirmable policy is never written as a real one.
#[test]
fn the_manifest_names_each_policy_distinctly() {
    assert_eq!(
        [
            known(PromptInactivityPolicy::Timeout),
            known(PromptInactivityPolicy::Wait),
            known(PromptInactivityPolicy::Unbounded),
            SessionPromptInactivity::Unknown,
        ]
        .map(SessionPromptInactivity::as_str),
        ["timeout", "wait", "unbounded", "unknown"]
    );
}
