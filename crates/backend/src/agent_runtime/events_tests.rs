//! Pins which settled turns become chat attention facts and which sessions may announce them.
//!
//! Core cases: `test-cases/desktop/notification/attention-facts.md`
//! (`only-ordinary-chat-turns-must-publish-turn-attention` and
//! `attention-must-follow-the-committed-fact-and-carry-only-identity`).

use std::collections::{HashMap, HashSet};

use agent_client_protocol_schema::v1::StopReason;
use ora_agent_runtime::RuntimeEvents;
use ora_application::{RepositoryError, SessionOwner};
use ora_contracts::{AppEvent, AttentionFact, AttentionKind, AttentionTarget};
use ora_domain::{AgentRef, SessionId};
use ora_history::{HistoryLine, HistoryRecord, TurnEndedBy, TurnFailure, TurnFailureCode};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;

use super::events::{
    DesktopRuntimeEvents, SessionOwners, UnpublishedWorkflowSessions, turn_attention_kind,
};
use crate::app_event::AppEventHub;

/// The runtime's unpublished workflow sessions, or `None` when the runtime cannot answer.
#[derive(Clone)]
struct FixedUnpublished(Option<HashSet<String>>);

impl UnpublishedWorkflowSessions for FixedUnpublished {
    fn contains(&self, session_id: &SessionId) -> Option<bool> {
        self.0
            .as_ref()
            .map(|sessions| sessions.contains(session_id.as_ref()))
    }
}

/// Binding-table owners by session id; a missing id is standalone, a listed error fails.
#[derive(Clone, Default)]
struct FixedOwners {
    owners: HashMap<String, SessionOwner>,
    failing: HashSet<String>,
}

impl SessionOwners for FixedOwners {
    fn owner(&self, session_id: &SessionId) -> Result<SessionOwner, RepositoryError> {
        if self.failing.contains(session_id.as_ref()) {
            return Err(RepositoryError::from_message("owner lookup failed"));
        }
        Ok(self
            .owners
            .get(session_id.as_ref())
            .copied()
            .unwrap_or(SessionOwner::Standalone))
    }
}

/// Builds a settled `TurnEnded` line.
fn turn_ended(
    seq: u32,
    stop_reason: StopReason,
    ended_by: Option<TurnEndedBy>,
    failure: Option<TurnFailure>,
) -> HistoryLine {
    HistoryLine::new(
        "2026-12-12T10:00:00+08:00",
        seq,
        HistoryRecord::TurnEnded {
            stop_reason,
            ended_by,
            failure,
        },
    )
}

/// A failure that carries a message, so a test can prove the message never travels.
fn failure() -> TurnFailure {
    TurnFailure {
        code: TurnFailureCode::Internal,
        acp_code: None,
        message: Some("secret provider detail".to_string()),
        message_truncated: None,
        attempts: None,
        answer: None,
    }
}

/// Every stop reason maps to its kind, a failure wins over the cancelled stop reason it is
/// recorded with, and a cancel without one announces nothing.
#[test]
fn maps_each_turn_outcome_to_its_attention_kind() {
    let cases = [
        (
            turn_ended(1, StopReason::EndTurn, None, None),
            Some(AttentionKind::TurnCompleted),
        ),
        (
            turn_ended(1, StopReason::MaxTokens, None, None),
            Some(AttentionKind::TurnTruncated),
        ),
        (
            turn_ended(1, StopReason::MaxTurnRequests, None, None),
            Some(AttentionKind::TurnTruncated),
        ),
        (
            turn_ended(1, StopReason::Refusal, None, None),
            Some(AttentionKind::TurnRefused),
        ),
        (
            turn_ended(1, StopReason::Cancelled, None, Some(failure())),
            Some(AttentionKind::TurnFailed),
        ),
        (
            turn_ended(
                1,
                StopReason::Cancelled,
                Some(TurnEndedBy::CallerCancel),
                None,
            ),
            None,
        ),
        (
            turn_ended(
                1,
                StopReason::Cancelled,
                Some(TurnEndedBy::SessionEnd),
                None,
            ),
            None,
        ),
        (turn_ended(1, StopReason::Cancelled, None, None), None),
        (
            HistoryLine::new("2026-12-12T10:00:00+08:00", 1, HistoryRecord::PromptRetried),
            None,
        ),
    ];
    let actual: Vec<_> = cases
        .iter()
        .map(|(line, _)| turn_attention_kind(&line.record))
        .collect();
    let expected: Vec<_> = cases.iter().map(|(_, kind)| *kind).collect();
    assert_eq!(actual, expected);
}

/// Settles one line for each session through the events and returns what clients received.
async fn settle_all(
    events: &DesktopRuntimeEvents<FixedUnpublished, FixedOwners>,
    hub: &AppEventHub,
    lines: &[(&str, HistoryLine)],
) -> Vec<AppEvent> {
    let mut stream = hub.subscribe();
    with_trace_logging(|| {
        for (session_id, line) in lines {
            events.record_settled(&SessionId::new(*session_id), line);
        }
        // A closing marker bounds the read: every earlier event is already queued before it.
        events.session_title_updated(&SessionId::new("end-marker"));
    });
    let mut received = Vec::new();
    loop {
        let event = stream.recv().await.expect("stream is open").expect("event");
        if event
            == (AppEvent::SessionTitleUpdated {
                session_id: "end-marker".to_string(),
            })
        {
            return received;
        }
        received.push(event);
    }
}

/// Only conversations the user drives announce a settled turn; workflow node sessions (bound or
/// not yet bound), Scheduled Run sessions, and sessions whose owner cannot be read stay quiet.
/// The fact carries the history sequence as its key and never the failure message.
#[tokio::test]
async fn only_ordinary_chat_sessions_publish_turn_attention() {
    let hub = AppEventHub::new();
    let events = DesktopRuntimeEvents::new(
        hub.publisher(),
        FixedOwners {
            owners: HashMap::from([
                ("bound-node".to_string(), SessionOwner::WorkflowNode),
                ("scheduled".to_string(), SessionOwner::ScheduledRun),
            ]),
            failing: HashSet::from(["unreadable".to_string()]),
        },
        FixedUnpublished(Some(HashSet::from(["unbound-node".to_string()]))),
    );

    let received = settle_all(
        &events,
        &hub,
        &[
            (
                "chat",
                turn_ended(7, StopReason::Cancelled, None, Some(failure())),
            ),
            ("bound-node", turn_ended(3, StopReason::EndTurn, None, None)),
            (
                "unbound-node",
                turn_ended(4, StopReason::EndTurn, None, None),
            ),
            ("scheduled", turn_ended(5, StopReason::EndTurn, None, None)),
            ("unreadable", turn_ended(6, StopReason::EndTurn, None, None)),
            (
                "chat",
                turn_ended(
                    9,
                    StopReason::Cancelled,
                    Some(TurnEndedBy::CallerCancel),
                    None,
                ),
            ),
            ("chat", turn_ended(11, StopReason::EndTurn, None, None)),
        ],
    )
    .await;

    assert_eq!(
        received,
        vec![
            AppEvent::Ready,
            AppEvent::AttentionRequired(AttentionFact {
                key: "session:chat:7".to_string(),
                target: AttentionTarget::Session {
                    session_id: "chat".to_string(),
                },
                kind: AttentionKind::TurnFailed,
            }),
            AppEvent::AttentionRequired(AttentionFact {
                key: "session:chat:11".to_string(),
                target: AttentionTarget::Session {
                    session_id: "chat".to_string(),
                },
                kind: AttentionKind::TurnCompleted,
            }),
        ]
    );
}

/// The same settled line yields the same key, so a client reminds about it once; a later turn of
/// the same session yields a different one.
#[tokio::test]
async fn repeated_delivery_of_one_turn_keeps_its_key() {
    let hub = AppEventHub::new();
    let events = DesktopRuntimeEvents::new(
        hub.publisher(),
        FixedOwners::default(),
        FixedUnpublished(Some(HashSet::new())),
    );
    let line = turn_ended(2, StopReason::EndTurn, None, None);

    let received = settle_all(
        &events,
        &hub,
        &[
            ("chat", line.clone()),
            ("chat", line),
            ("chat", turn_ended(5, StopReason::EndTurn, None, None)),
        ],
    )
    .await;

    let keys: Vec<_> = received
        .into_iter()
        .filter_map(|event| match event {
            AppEvent::AttentionRequired(fact) => Some(fact.key),
            _ => None,
        })
        .collect();
    assert_eq!(
        keys,
        vec![
            "session:chat:2".to_string(),
            "session:chat:2".to_string(),
            "session:chat:5".to_string(),
        ]
    );
}

/// When the runtime cannot say which workflow sessions are unbound, no chat fact is published:
/// a missed reminder is preferred over reminding about a workflow node as if it were a chat.
#[tokio::test]
async fn an_unknown_unpublished_set_suppresses_turn_attention() {
    let hub = AppEventHub::new();
    let events = DesktopRuntimeEvents::new(
        hub.publisher(),
        FixedOwners::default(),
        FixedUnpublished(None),
    );

    let received = settle_all(
        &events,
        &hub,
        &[("chat", turn_ended(1, StopReason::EndTurn, None, None))],
    )
    .await;

    assert_eq!(received, vec![AppEvent::Ready]);
}

/// Verifies runtime notifications reach clients as the application events they re-query on.
///
/// An agent is identified by its whole canonical plugin id, so the invalidation carries that
/// string: it is what a client keys its model discovery query by.
#[tokio::test]
async fn publishes_runtime_notifications_as_application_events() {
    let hub = AppEventHub::new();
    let mut events = hub.subscribe();
    let publisher = DesktopRuntimeEvents::new(
        hub.publisher(),
        FixedOwners::default(),
        FixedUnpublished(Some(HashSet::new())),
    );

    publisher.session_title_updated(&SessionId::new("session-1"));
    publisher.session_options_changed(&SessionId::new("session-1"));
    publisher.agent_models_invalidated(
        &AgentRef::parse("official/ora-space.opencode").expect("agent identity"),
    );

    let mut received = Vec::new();
    for _ in 0..4 {
        received.push(events.recv().await.expect("stream is open").expect("event"));
    }
    assert_eq!(
        received,
        vec![
            AppEvent::Ready,
            AppEvent::SessionTitleUpdated {
                session_id: "session-1".to_string(),
            },
            AppEvent::SessionOptionsChanged {
                session_id: "session-1".to_string(),
            },
            AppEvent::AgentModelsInvalidated {
                agent_ref: "official/ora-space.opencode".to_string(),
            },
        ],
    );
}

#[tokio::test]
async fn managed_chat_permission_reminds_once_and_retains_full_scope_only_in_app() {
    let hub = AppEventHub::new();
    let mut events = hub.subscribe();
    let publisher = DesktopRuntimeEvents::new(
        hub.publisher(),
        FixedOwners::default(),
        FixedUnpublished(Some(HashSet::new())),
    );
    let session = SessionId::new("version-2");
    let path = format!("C:/private/{}/result.txt", "long/".repeat(120));
    let command = format!("read {path}");
    let request: ora_contracts::SessionPermissionRequest =
        serde_json::from_value(serde_json::json!({
            "permissionRequestId":"one", "options":[],
            "toolCall":{"toolCallId":"tool","rawInput":{"command":command,"path":path}}
        }))
        .expect("full scope");
    publisher.managed_permission(&session, "one", Some(&request));
    publisher.managed_permission(&session, "one", Some(&request));
    assert_eq!(hub.publisher().managed_permissions()[0].request, request);
    assert_eq!(
        events.recv().await.expect("ready").expect("event"),
        AppEvent::Ready
    );
    assert_eq!(
        events.recv().await.expect("fact").expect("event"),
        AppEvent::AttentionRequired(AttentionFact {
            key: "managed-permission:one".into(),
            kind: AttentionKind::ManagedPermission,
            target: AttentionTarget::Session {
                session_id: "version-2".into()
            }
        })
    );
    publisher.managed_permission(&session, "one", None);
    assert!(hub.publisher().managed_permissions().is_empty());
    publisher.session_title_updated(&session);
    assert!(matches!(
        events.recv().await,
        Some(Ok(AppEvent::SessionTitleUpdated { .. }))
    ));
}
