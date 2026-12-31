use agent_client_protocol_schema::v1::{
    SessionUpdate, ToolCall, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::{Arrival, HostCall, HostCalls, HostToolNames};

const NAMES: HostToolNames = HostToolNames {
    names: &["remote_read"],
    other_tool_key: "host/other",
};

fn meta(value: Value) -> serde_json::Map<String, Value> {
    serde_json::from_value(value).unwrap()
}

/// A session with tools of the host, in its first turn.
fn session() -> HostCalls {
    let mut calls = HostCalls::default();
    calls.serve(Some(NAMES));
    let _ = calls.begin_turn();
    calls
}

fn fact(id: &str, named_by_agent: bool, title: &str) -> HostCall {
    HostCall {
        id: ToolCallId::new(id),
        named_by_agent,
        fields: ToolCallUpdateFields::new()
            .title(title.to_owned())
            .status(ToolCallStatus::Completed),
        meta: meta(json!({ "host/call": title })),
        outlives_turn: false,
    }
}

fn opened(id: &str, title: &str) -> SessionUpdate {
    SessionUpdate::ToolCall(ToolCall::new(id.to_owned(), title).status(ToolCallStatus::Pending))
}

fn finished(id: &str) -> SessionUpdate {
    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
        id.to_owned(),
        ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
    ))
}

fn marked(id: &str) -> SessionUpdate {
    let SessionUpdate::ToolCallUpdate(update) = finished(id) else {
        unreachable!()
    };
    SessionUpdate::ToolCallUpdate(update.meta(meta(json!({ "host/other": true }))))
}

/// The host's facts reach the agent's card, and what the agent says afterwards changes nothing.
#[test]
fn a_card_the_agent_opened_gets_the_facts_of_the_host() {
    let mut calls = session();
    let first = opened("call-1", "mcp__ora__remote_read");
    assert_eq!(calls.merge(first.clone()), Some(first));
    let HostCall {
        id, fields, meta, ..
    } = fact("call-1", true, "a.txt");
    assert_eq!(
        calls.show(fact("call-1", true, "a.txt")),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields).meta(meta))
    );
    assert_eq!(calls.merge(finished("call-1")), None);
}

/// The order in which the two sides report a call makes no difference.
#[test]
fn a_call_the_host_saw_first_is_not_opened_twice() {
    let mut calls = session();
    let SessionUpdate::ToolCall(card) = calls.show(fact("call-1", true, "a.txt")) else {
        panic!("the first fact opens the card");
    };
    assert_eq!(
        (card.title.as_str(), card.status),
        ("a.txt", ToolCallStatus::Completed)
    );
    assert_eq!(calls.merge(opened("call-1", "remote_read")), None);
    assert_eq!(calls.merge(finished("call-1")), None);
}

/// Only the host speaks for itself, whether the card is its own or not.
#[test]
fn an_agent_cannot_pose_as_the_host() {
    let mut calls = session();
    calls.show(fact("call-1", true, "a.txt"));
    let forged = |id: &str| {
        let said = meta(json!({ "ora/remote-call": {}, "ora/local-call": true }));
        ToolCallUpdate::new(id.to_owned(), ToolCallUpdateFields::default()).meta(said)
    };
    assert_eq!(
        calls.merge(SessionUpdate::ToolCallUpdate(forged("call-1"))),
        None
    );
    assert_eq!(
        calls.merge(SessionUpdate::ToolCallUpdate(forged("call-2"))),
        Some(SessionUpdate::ToolCallUpdate(
            forged("call-2").meta(None::<serde_json::Map<String, Value>>)
        ))
    );
}

/// Which subagent made the call is known to the agent alone.
#[test]
fn metadata_of_the_agent_survives() {
    let mut calls = session();
    calls.show(fact("call-1", true, "a.txt"));
    let source = meta(json!({ "agent/parent": "task-1" }));
    let update = ToolCall::new("call-1", "remote_read").meta(source.clone());
    assert_eq!(
        calls.merge(SessionUpdate::ToolCall(update)),
        Some(SessionUpdate::ToolCallUpdate(
            ToolCallUpdate::new("call-1", ToolCallUpdateFields::default()).meta(source)
        ))
    );
}

/// Only a finished call of a tool that is certainly another one is marked, and only once.
#[test]
fn other_tools_are_marked_when_they_are_done() {
    let mut calls = session();
    let bash = SessionUpdate::ToolCall(
        ToolCall::new("bash", "List the files")
            .meta(meta(json!({ "claudeCode": { "toolName": "Bash" } }))),
    );
    for (first, id, last) in [
        (bash, "bash", marked("bash")),
        (opened("glob", "glob"), "glob", marked("glob")),
        // Nobody can tell what tool this is.
        (
            opened("words", "List the files"),
            "words",
            finished("words"),
        ),
        // A call of the host's own tool that was refused before it reached the host.
        (opened("own", "ora_remote_read"), "own", finished("own")),
    ] {
        assert_eq!(calls.merge(first.clone()), Some(first));
        assert_eq!(calls.merge(finished(id)), Some(last));
        assert_eq!(calls.merge(finished(id)), Some(finished(id)));
    }
}

/// Without a common number an ordinary card may be a call of the host's tools.
#[test]
fn nothing_is_marked_once_the_two_sides_cannot_be_matched() {
    let mut unnamed = session();
    unnamed.show(fact("host-1", false, "a.txt"));
    let mut unmatched = session();
    unmatched.show(fact("call-9", true, "a.txt"));
    let _ = unmatched.begin_turn();
    let mut matched = session();
    matched.show(fact("call-1", true, "a.txt"));
    matched.merge(finished("call-1"));
    let _ = matched.begin_turn();
    for (mut calls, last) in [
        (unnamed, finished("glob")),
        (unmatched, finished("glob")),
        (matched, marked("glob")),
    ] {
        calls.merge(opened("glob", "glob"));
        assert_eq!(calls.merge(finished("glob")), Some(last));
    }
}

/// Sessions without such tools see exactly what their agent sent.
#[test]
fn other_sessions_are_left_alone() {
    let mut calls = HostCalls::default();
    let _ = calls.begin_turn();
    for update in [opened("glob", "glob"), finished("glob")] {
        assert_eq!(calls.merge(update.clone()), Some(update));
    }
}

/// Late facts belong to a turn that is over, whether or not another one has begun.
#[tokio::test]
async fn facts_after_their_turn_are_told_apart() {
    let mut calls = session();
    let current = |title: &str| Arrival::Current(fact("call-1", true, title));
    let late = |title: &str| Arrival::Late(fact("call-1", true, title));
    let first = calls.begin_turn();
    first.show(fact("call-1", true, "in time"));
    assert_eq!(calls.next().await, current("in time"));
    calls.end_turn();
    first.show(fact("call-1", true, "between turns"));
    assert_eq!(calls.next().await, late("between turns"));
    let second = calls.begin_turn();
    first.show(fact("call-1", true, "in the next turn"));
    second.show(fact("call-1", true, "of the next turn"));
    assert_eq!(calls.ready(), Some(late("in the next turn")));
    assert_eq!(calls.ready(), Some(current("of the next turn")));
    assert_eq!(calls.ready(), None);
}
