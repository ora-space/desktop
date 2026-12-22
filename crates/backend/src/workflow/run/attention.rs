//! The workflow attention facts: a node awaiting input, and a run that a transition ended.
//!
//! `WorkflowRunTransitions::park_node_run` is the only place a node enters `Pending` to wait for
//! the user, so the fact is derived there from the committed row and the completion payload that
//! was committed with it. Restoring a turn that never started does not park, so it never
//! announces. A park that auto-accept may complete right away defers its fact to the outcome of
//! that attempt, which is the same code that decides whether the node is still waiting.
//!
//! A run end is decided by the application engine (ADR "workflow run end attention" D2): it
//! reaches the backend through the run-events port only when the ending transaction committed
//! outside the boot sweep, and [`run_end_attention`] merely maps it onto the contract.

use ora_application::{WorkflowRunEndOutcome, WorkflowRunEnded};
use ora_contracts::{AppEvent, AttentionFact, AttentionKind, AttentionTarget, FailedNodeRun};
use ora_domain::{WorkflowNodeRun, WorkflowNodeRunId, WorkflowRunId};
use serde::Deserialize;
use serde_json::Value;

use super::completion_snapshot::{ParkKind, TurnKey};
use crate::app_event::AppEventPublisher;

/// Receives attention facts from the workflow commit sites.
///
/// Delivery is best-effort and must not block: callers publish after a commit, sometimes while
/// holding the per-run gate.
pub(crate) trait NodeAttentionPublisher: Send + Sync {
    /// Announces one committed fact.
    fn publish_attention(&self, fact: AttentionFact);
}

impl NodeAttentionPublisher for AppEventPublisher {
    fn publish_attention(&self, fact: AttentionFact) {
        self.try_publish(AppEvent::AttentionRequired(fact));
    }
}

/// Stands in where a transition sink is built without an application event stream.
pub(crate) struct DroppedAttention;

impl NodeAttentionPublisher for DroppedAttention {
    fn publish_attention(&self, _fact: AttentionFact) {}
}

/// Whether a park announces its fact now or hands it back to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParkAttention {
    /// Announce as soon as the park commits.
    Publish,
    /// Return the fact unannounced; the caller publishes it once auto-accept has left the node
    /// waiting, so a node that completes on its own is never announced.
    Defer,
}

/// A park's fact held back while auto-accept decides, with the node run it belongs to.
///
/// Auto-accept runs outside the per-run gate, so by the time it reports a cancel, a manual
/// completion or the next turn may already have moved the node on. The fact is announced only
/// after re-reading the node under the gate (`WorkflowRunTransitions::publish_deferred_attention`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeferredAttention {
    pub(crate) run_id: WorkflowRunId,
    pub(crate) node_run_id: WorkflowNodeRunId,
    pub(crate) fact: AttentionFact,
}

/// The part of a committed completion snapshot that identifies and classifies the park.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParkView {
    #[serde(default)]
    park_kind: Option<ParkKind>,
    #[serde(default)]
    turn_key: Option<TurnKey>,
}

/// What one headless auto-accept attempt did with a parked node.
///
/// Only `Completed` means the node no longer waits for the user; every other outcome leaves it
/// parked, so a fact its park deferred is announced after all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoAcceptOutcome {
    /// The node completed on the agent's signal.
    Completed,
    /// The node did not opt into auto-accept, has no signal, or no longer exists.
    NotEligible,
    /// The completion gate or the completion itself refused the node.
    Failed,
}

impl AutoAcceptOutcome {
    /// Reports whether the node still waits for the user after an attempt, including one that
    /// errored before it could decide: only a completed node needs no reminder.
    pub(crate) fn leaves_node_waiting<E>(attempt: &Result<Self, E>) -> bool {
        !matches!(attempt, Ok(Self::Completed))
    }
}

/// Builds the fact for a node that just parked with `completion` committed on `node_run`.
///
/// The kind comes from the committed snapshot's park kind: an abnormal park needs the user to
/// handle it, any other park waits for the user to continue or confirm. The key pins the settled
/// turn that parked the node, so one park is one fact; a snapshot without a settled turn
/// (provisional or unknown) falls back to the committed row's update time.
pub(crate) fn parked_node_attention(
    node_run: &WorkflowNodeRun,
    completion: &Value,
) -> AttentionFact {
    if matches!(
        completion["taskVerdict"]["status"].as_str(),
        Some("failed" | "missing")
    ) {
        return AttentionFact {
            key: format!("node:{}:task_blocked", node_run.id),
            target: AttentionTarget::WorkflowNode {
                run_id: node_run.run_id.to_string(),
                node_id: node_run.node_id.clone(),
                node_run_id: Some(node_run.id.to_string()),
            },
            kind: AttentionKind::NodeTaskBlocked,
        };
    }
    // Only the two fields the fact needs are read, so a payload that lacks unrelated snapshot
    // fields still yields the kind and key it does carry.
    let view = completion
        .get("completion")
        .and_then(|snapshot| serde_json::from_value::<ParkView>(snapshot.clone()).ok())
        .unwrap_or_default();
    let blocked = matches!(
        completion["completion"]["taskVerdict"]["status"].as_str(),
        Some("failed" | "missing")
    );
    let kind = if blocked {
        AttentionKind::NodeTaskBlocked
    } else {
        match view.park_kind {
            Some(ParkKind::Abnormal) => AttentionKind::NodeParkedAbnormally,
            Some(ParkKind::AwaitingUser) | None => AttentionKind::NodeAwaitingInput,
        }
    };
    let park = match view.turn_key {
        Some(turn_key) => format!("turn{}", turn_key.ended_seq),
        None => format!("at{}", node_run.audit_fields.updated_at),
    };
    AttentionFact {
        key: if blocked {
            format!("node:{}:task_blocked:{park}", node_run.id)
        } else {
            format!("node:{}:{park}", node_run.id)
        },
        target: AttentionTarget::WorkflowNode {
            run_id: node_run.run_id.to_string(),
            node_id: node_run.node_id.clone(),
            node_run_id: Some(node_run.id.to_string()),
        },
        kind,
    }
}

/// Maps one announced run end onto its attention fact.
///
/// The key pins this end by the `finished_at` its transaction wrote, so a redelivery repeats it
/// and a later end of the same run (after a resume, restart, or debug) differs. The target holds
/// identity only: the run, and for an attributable failure the node run that ended it.
pub(crate) fn run_end_attention(ended: &WorkflowRunEnded) -> AttentionFact {
    let (kind, failed) = match &ended.outcome {
        WorkflowRunEndOutcome::Succeeded => (AttentionKind::RunSucceeded, None),
        WorkflowRunEndOutcome::Failed { failed } => (
            AttentionKind::RunFailed,
            failed.as_ref().map(|node_run| FailedNodeRun {
                node_id: node_run.node_id.clone(),
                node_run_id: node_run.node_run_id.to_string(),
            }),
        ),
    };
    AttentionFact {
        key: format!("run:{}:{}", ended.run_id, ended.finished_at),
        target: AttentionTarget::WorkflowRun {
            run_id: ended.run_id.to_string(),
            failed,
        },
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::{AutoAcceptOutcome, run_end_attention};
    use ora_application::{EndingNodeRun, WorkflowRunEndOutcome, WorkflowRunEnded};
    use ora_contracts::{AttentionFact, AttentionKind, AttentionTarget, FailedNodeRun};
    use ora_domain::{WorkflowNodeRunId, WorkflowRunId};
    use pretty_assertions::assert_eq;

    /// A run end maps to a fact keyed by the run and its end time, carrying only identities.
    #[test]
    fn run_ends_map_to_identity_only_facts() {
        let ended = |finished_at, outcome| WorkflowRunEnded {
            run_id: WorkflowRunId::new("run-1"),
            finished_at,
            outcome,
        };
        assert_eq!(
            [
                ended(40, WorkflowRunEndOutcome::Succeeded),
                ended(
                    90,
                    WorkflowRunEndOutcome::Failed {
                        failed: Some(EndingNodeRun {
                            node_id: "agent".to_string(),
                            node_run_id: WorkflowNodeRunId::new("node-run-7"),
                        }),
                    },
                ),
                ended(120, WorkflowRunEndOutcome::Failed { failed: None }),
            ]
            .iter()
            .map(run_end_attention)
            .collect::<Vec<_>>(),
            vec![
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
                            node_id: "agent".to_string(),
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
            ]
        );
    }

    /// A deferred fact is announced unless auto-accept completed the node: an ineligible node, a
    /// refused completion, and an attempt that errored all leave it waiting for the user.
    #[test]
    fn only_a_completed_auto_accept_drops_the_deferred_fact() {
        let attempts: [Result<AutoAcceptOutcome, &str>; 4] = [
            Ok(AutoAcceptOutcome::Completed),
            Ok(AutoAcceptOutcome::NotEligible),
            Ok(AutoAcceptOutcome::Failed),
            Err("node run lookup failed"),
        ];
        assert_eq!(
            attempts
                .iter()
                .map(AutoAcceptOutcome::leaves_node_waiting)
                .collect::<Vec<_>>(),
            vec![false, true, true, true]
        );
    }
}
