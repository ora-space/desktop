use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ScheduledTaskEvent;

/// Describes an application-level invalidation or stream lifecycle event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "app-event.ts")]
pub enum AppEvent {
    /// Confirms that the application stream is subscribed and may be consumed.
    Ready,
    /// Tells clients that the persisted session row should be queried again.
    SessionTitleUpdated { session_id: String },
    /// Tells clients that a session's options may have changed, or that it has no provider now.
    ///
    /// Carries no options: a view without a stream reads them with `getSessionOptions`, and a view
    /// with one takes the stream's. Sent for every options frame the session's actor adopts, also
    /// one with the same value, and while a turn runs.
    SessionOptionsChanged { session_id: String },
    /// Tells clients that the cached plugin lifecycle snapshot should be queried again.
    PluginStatusChanged { plugin_id: String },
    /// Tells clients that commands discovered from this agent were discovered with other Skills.
    AgentModelsInvalidated { agent_ref: String },
    /// Tells clients that one plugin's Host MCP health may have changed.
    ///
    /// Like `PluginStatusChanged`, the event carries no state of its own: clients re-query the
    /// secret-free health surface for that plugin identity. A lost or reordered event only leaves
    /// a stale view until the next probe result or manual re-detect.
    McpHealthChanged { plugin_id: String },
    /// Tells clients that a saved SSH connection, its state or its open question changed, or that
    /// it is gone. Clients query the connections again.
    RemoteConnectionChanged { connection_id: String },
    /// Tells clients that a write or command of this session on a server is new or has changed, or
    /// that its agent may wait for the user now. Clients query the session's operations again.
    RemoteOperationsChanged { session_id: String },
    /// Tells clients that Ora has begun a turn in this session without anybody sending a message.
    ///
    /// A view that already shows the session follows the turn by loading it. The event may be
    /// lost, so a view looks again after it has subscribed anew.
    SessionTurnStarted { session_id: String },
    /// Tells clients that the persisted workflow run state should be queried again.
    ///
    /// The event carries no workflow state: the run, node, and variable rows remain the only
    /// source of truth, and a lost or reordered event only leaves a stale view until the next
    /// event or refresh re-queries persistence.
    WorkflowRunInvalidated { run_id: String },
    /// A workflow used a different executor than its explicit preference.
    WorkflowModelSwitched {
        run_id: String,
        agent_ref: String,
        model_id: String,
    },
    /// Announces one Scheduled Task lifecycle fact; see `ScheduledTaskEvent` for payloads.
    ///
    /// Like the other invalidations, the event is best-effort: a missed announcement only
    /// leaves the client's view stale until the next refresh re-queries persistence.
    ScheduledTask(ScheduledTaskEvent),
    /// Announces one committed fact the user should hear about: a chat session or workflow node
    /// waiting on the user, or a workflow run that this transition ended; see `AttentionFact`.
    ///
    /// Like the invalidations, delivery is best-effort: a dropped fact only costs one reminder.
    /// The fact carries identity and kind only, so no display name or session content reaches
    /// the event stream.
    AttentionRequired(AttentionFact),
}

/// One "needs the user" fact published after its history line, node row, or run row committed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "app-event.ts")]
pub struct AttentionFact {
    /// Identical when the same fact is delivered again and distinct across facts, so a client
    /// reminds at most once per fact.
    pub key: String,
    /// Where a reminder for this fact navigates.
    pub target: AttentionTarget,
    /// Which outcome the user is being told about.
    pub kind: AttentionKind,
}

/// The object a reminder navigates to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "app-event.ts")]
pub enum AttentionTarget {
    /// An ordinary chat session whose turn settled.
    Session { session_id: String },
    /// A workflow run's node that parked waiting for the user.
    WorkflowNode {
        run_id: String,
        node_id: String,
        /// Pins the original attempt; old reminders without an attempt open the node overview.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        node_run_id: Option<String>,
    },
    /// A workflow run that a transition just ended.
    ///
    /// Only `run_id` identifies the target: a reminder for the same run replaces the previous
    /// one whatever `failed` names. `failed` is a navigation detail set only for a failed run
    /// whose ending transition handled one node run; it is `None` for a success and for a
    /// failure no node run caused (a run-level dispatch refusal or a rejected debug projection).
    WorkflowRun {
        run_id: String,
        failed: Option<FailedNodeRun>,
    },
}

/// The node run whose failure ended a workflow run, as named by the ending transition itself.
///
/// The node run id pins the exact attempt, so a reminder opens the round it ran in even when the
/// same member ran in several rounds; the node id still opens the node after a resume or restart
/// soft-deleted that attempt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "app-event.ts")]
pub struct FailedNodeRun {
    pub node_id: String,
    pub node_run_id: String,
}

/// The outcome behind an attention fact; it selects the reminder text, never a model output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "app-event.ts")]
pub enum AttentionKind {
    /// A managed chat is waiting for one permission decision.
    ManagedPermission,
    /// The turn ended normally and the agent waits for the next prompt.
    TurnCompleted,
    /// The turn stopped at a token or turn-request limit.
    TurnTruncated,
    /// The model refused the request.
    TurnRefused,
    /// The turn ended with a recorded failure.
    TurnFailed,
    /// An interactive node parked for the user to continue or confirm.
    NodeAwaitingInput,
    /// A node parked abnormally and needs the user to handle it.
    NodeParkedAbnormally,
    /// An automatic Agent parked because its task verdict failed or was missing.
    NodeTaskBlocked,
    /// A workflow run reached `Succeeded` through this transition.
    RunSucceeded,
    /// A workflow run reached `Failed` through this transition.
    RunFailed,
}

/// Opens the application event stream without filtering or ownership metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "app-event.ts")]
pub struct WatchAppEventsRequest {}

/// Exports the application event contract family for the generated frontend package.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    AppEvent::export(config)?;
    AttentionFact::export(config)?;
    AttentionTarget::export(config)?;
    FailedNodeRun::export(config)?;
    AttentionKind::export(config)?;
    WatchAppEventsRequest::export(config)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AppEvent, AttentionFact, AttentionKind, AttentionTarget, FailedNodeRun,
        WatchAppEventsRequest,
    };
    use pretty_assertions::assert_eq;

    /// Verifies the stream lifecycle and invalidation variants retain their wire shape.
    #[test]
    fn serializes_app_event_wire_shape() {
        assert_eq!(
            serde_json::to_value(AppEvent::Ready).expect("ready serializes"),
            serde_json::json!({ "type": "ready" }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::PluginStatusChanged {
                plugin_id: "ora.example".to_string(),
            })
            .expect("plugin invalidation serializes"),
            serde_json::json!({
                "type": "plugin_status_changed",
                "plugin_id": "ora.example",
            }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::SessionTitleUpdated {
                session_id: "session-1".to_string(),
            })
            .expect("title invalidation serializes"),
            serde_json::json!({
                "type": "session_title_updated",
                "session_id": "session-1",
            }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::SessionOptionsChanged {
                session_id: "session-1".to_string(),
            })
            .expect("options invalidation serializes"),
            serde_json::json!({
                "type": "session_options_changed",
                "session_id": "session-1",
            }),
        );
        // A run invalidation carries only the run id — never node states, outputs, or variables.
        assert_eq!(
            serde_json::to_value(AppEvent::WorkflowRunInvalidated {
                run_id: "run-1".to_string(),
            })
            .expect("run invalidation serializes"),
            serde_json::json!({
                "type": "workflow_run_invalidated",
                "run_id": "run-1",
            }),
        );
        // An MCP health invalidation carries only the plugin identity, never a status body.
        assert_eq!(
            serde_json::to_value(AppEvent::McpHealthChanged {
                plugin_id: "official/tavily".to_string(),
            })
            .expect("mcp health invalidation serializes"),
            serde_json::json!({
                "type": "mcp_health_changed",
                "plugin_id": "official/tavily",
            }),
        );
        // Scheduled task announcements carry only navigation identifiers; the run rows stay
        // the single source of truth for status and history.
        assert_eq!(
            serde_json::to_value(AppEvent::ScheduledTask(
                crate::ScheduledTaskEvent::RunStarted {
                    task_id: "task-1".to_string(),
                    session_id: "session-1".to_string(),
                    worktree_task_id: "worktree-task-1".to_string(),
                    project_id: "project-1".to_string(),
                }
            ))
            .expect("scheduled run start serializes"),
            serde_json::json!({
                "type": "scheduled_task",
                "kind": "run_started",
                "taskId": "task-1",
                "sessionId": "session-1",
                "worktreeTaskId": "worktree-task-1",
                "projectId": "project-1",
            }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::ScheduledTask(
                crate::ScheduledTaskEvent::RunFinished {
                    task_id: "task-1".to_string(),
                    run_id: "run-1".to_string(),
                    status: crate::ScheduledRunStatus::Failed,
                    failure_reason: Some(crate::ScheduledRunFailureReason::Timeout),
                }
            ))
            .expect("scheduled run finish serializes"),
            serde_json::json!({
                "type": "scheduled_task",
                "kind": "run_finished",
                "taskId": "task-1",
                "runId": "run-1",
                "status": "failed",
                "failureReason": "timeout",
            }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::ScheduledTask(
                crate::ScheduledTaskEvent::OccurrenceMissed {
                    task_id: "task-1".to_string(),
                    scheduled_at: 1_000,
                    reason: crate::ScheduledMissReason::AppNotRunning,
                }
            ))
            .expect("missed occurrence serializes"),
            serde_json::json!({
                "type": "scheduled_task",
                "kind": "occurrence_missed",
                "taskId": "task-1",
                "scheduledAt": 1_000,
                "reason": "app_not_running",
            }),
        );
    }

    /// Verifies an attention fact carries only its key, navigation identity, and kind, so no
    /// display name, model output, or failure message can reach the event stream.
    #[test]
    fn serializes_attention_facts_with_identity_only() {
        assert_eq!(
            serde_json::to_value(AppEvent::AttentionRequired(AttentionFact {
                key: "session:session-1:7".to_string(),
                target: AttentionTarget::Session {
                    session_id: "session-1".to_string(),
                },
                kind: AttentionKind::TurnFailed,
            }))
            .expect("chat attention serializes"),
            serde_json::json!({
                "type": "attention_required",
                "key": "session:session-1:7",
                "target": { "kind": "session", "sessionId": "session-1" },
                "kind": "turn_failed",
            }),
        );
        assert_eq!(
            serde_json::to_value(AppEvent::AttentionRequired(AttentionFact {
                key: "node:node-run-1:12".to_string(),
                target: AttentionTarget::WorkflowNode {
                    run_id: "run-1".to_string(),
                    node_id: "node-a".to_string(),
                    node_run_id: None,
                },
                kind: AttentionKind::NodeParkedAbnormally,
            }))
            .expect("node attention serializes"),
            serde_json::json!({
                "type": "attention_required",
                "key": "node:node-run-1:12",
                "target": { "kind": "workflow_node", "runId": "run-1", "nodeId": "node-a" },
                "kind": "node_parked_abnormally",
            }),
        );
    }

    /// A newly emitted task reminder pins the original attempt; a persisted legacy reminder
    /// without that field remains readable without guessing its attempt.
    #[test]
    fn workflow_attention_pins_attempt_and_reads_legacy_target() {
        let legacy = serde_json::json!({"kind":"workflow_node","runId":"run-1","nodeId":"agent"});
        assert_eq!(
            serde_json::from_value::<AttentionTarget>(legacy).unwrap(),
            AttentionTarget::WorkflowNode {
                run_id: "run-1".into(),
                node_id: "agent".into(),
                node_run_id: None,
            }
        );
        let target = AttentionTarget::WorkflowNode {
            run_id: "run-1".into(),
            node_id: "agent".into(),
            node_run_id: Some("attempt-9".into()),
        };
        assert_eq!(
            serde_json::to_value(target).unwrap(),
            serde_json::json!({"kind":"workflow_node","runId":"run-1","nodeId":"agent","nodeRunId":"attempt-9"})
        );
    }

    /// Verifies a run-end fact carries only the run identity and, for an attributable failure,
    /// the ending node run's identity: no run error, output, or display name.
    #[test]
    fn serializes_run_end_facts_with_identity_only() {
        let facts = [
            AttentionFact {
                key: "run:run-1:40".to_string(),
                target: AttentionTarget::WorkflowRun {
                    run_id: "run-1".to_string(),
                    failed: None,
                },
                kind: AttentionKind::RunSucceeded,
            },
            AttentionFact {
                key: "run:run-1:90".to_string(),
                target: AttentionTarget::WorkflowRun {
                    run_id: "run-1".to_string(),
                    failed: Some(FailedNodeRun {
                        node_id: "node-a".to_string(),
                        node_run_id: "node-run-7".to_string(),
                    }),
                },
                kind: AttentionKind::RunFailed,
            },
            AttentionFact {
                key: "run:run-1:120".to_string(),
                target: AttentionTarget::WorkflowRun {
                    run_id: "run-1".to_string(),
                    failed: None,
                },
                kind: AttentionKind::RunFailed,
            },
        ];
        assert_eq!(
            facts
                .into_iter()
                .map(
                    |fact| serde_json::to_value(AppEvent::AttentionRequired(fact))
                        .expect("run-end attention serializes")
                )
                .collect::<Vec<_>>(),
            vec![
                serde_json::json!({
                    "type": "attention_required",
                    "key": "run:run-1:40",
                    "target": { "kind": "workflow_run", "runId": "run-1", "failed": null },
                    "kind": "run_succeeded",
                }),
                serde_json::json!({
                    "type": "attention_required",
                    "key": "run:run-1:90",
                    "target": {
                        "kind": "workflow_run",
                        "runId": "run-1",
                        "failed": { "nodeId": "node-a", "nodeRunId": "node-run-7" },
                    },
                    "kind": "run_failed",
                }),
                serde_json::json!({
                    "type": "attention_required",
                    "key": "run:run-1:120",
                    "target": { "kind": "workflow_run", "runId": "run-1", "failed": null },
                    "kind": "run_failed",
                }),
            ],
        );
    }

    /// Verifies the application stream request carries no browser ownership state.
    #[test]
    fn serializes_empty_watch_request() {
        assert_eq!(
            serde_json::to_value(WatchAppEventsRequest {}).expect("watch request serializes"),
            serde_json::json!({}),
        );
    }
}
