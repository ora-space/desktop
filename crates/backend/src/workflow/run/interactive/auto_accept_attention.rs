//! How a human workflow turn's park reaches the user when auto-accept may complete the node.
//!
//! A node that opted into auto-accept can complete on the agent's signal right after it parks, so
//! its "waiting for you" fact is held until the attempt decides (notification ADR D9). Both
//! decisions live here, apart from the stream cleanup that drives them, so they can be exercised
//! through the production transition sink.

use super::super::attention::{AutoAcceptOutcome, DeferredAttention, ParkAttention};
use super::super::transitions::WorkflowRunTransitions;
use ora_application::RepositoryError;
use std::sync::{Arc, Weak};

/// Picks the auto-completer that will try to finish a parked node, and how the park announces.
///
/// The park defers its fact only when an attempt will really follow: the node opted into
/// auto-accept and the completer is still alive. Otherwise nothing could complete the node on its
/// own, so the park announces at once.
pub(super) fn auto_accept_park<R>(
    auto_accept: bool,
    auto_completer: Option<&Weak<R>>,
) -> (Option<Arc<R>>, ParkAttention) {
    let completer = auto_completer
        .filter(|_| auto_accept)
        .and_then(Weak::upgrade);
    let attention = match completer {
        Some(_) => ParkAttention::Defer,
        None => ParkAttention::Publish,
    };
    (completer, attention)
}

/// Announces the fact a park deferred once auto-accept reported, and returns whether it did.
///
/// A completed node needs no reminder. Any other outcome, including an attempt that errored before
/// it could decide, leaves the node waiting, so the fact goes out, but only while the node still
/// waits in that same park. Takes the per-run gate, so callers must be in a blocking context.
pub(super) fn announce_after_auto_accept<E>(
    transitions: &WorkflowRunTransitions,
    deferred: Option<&DeferredAttention>,
    attempt: &Result<AutoAcceptOutcome, E>,
) -> Result<bool, RepositoryError> {
    match deferred {
        Some(deferred) if AutoAcceptOutcome::leaves_node_waiting(attempt) => {
            transitions.publish_deferred_attention(deferred)
        }
        Some(_) | None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::{announce_after_auto_accept, auto_accept_park};
    use crate::workflow::run::attention::{AutoAcceptOutcome, DeferredAttention, ParkAttention};
    use crate::workflow::run::test_fixture::{
        AGENT_GRAPH, attention_transitions, bootstrap, run_test, started_run,
    };
    use crate::workflow::run::transitions::WorkflowRunTransitions;
    use ora_domain::WorkflowNodeStatus;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    /// Only an opted-in node with a live completer defers its fact; every other park announces at
    /// once, because nothing would complete the node on its own.
    #[test]
    fn a_park_defers_only_when_an_auto_accept_attempt_follows() {
        let live = Arc::new(());
        let dropped = Arc::downgrade(&Arc::new(()));
        let choices = [
            auto_accept_park(true, Some(&Arc::downgrade(&live))),
            auto_accept_park(false, Some(&Arc::downgrade(&live))),
            auto_accept_park(true, Some(&dropped)),
            auto_accept_park::<()>(true, None),
        ];
        assert_eq!(
            choices.map(|(completer, attention)| (completer.is_some(), attention)),
            [
                (true, ParkAttention::Defer),
                (false, ParkAttention::Publish),
                (false, ParkAttention::Publish),
                (false, ParkAttention::Publish),
            ]
        );
    }

    /// Parks the fixture's agent node with a deferred fact for the settled turn ending at
    /// `ended_seq`, the way a human turn with auto-accept parks it.
    fn deferred_park(
        transitions: &WorkflowRunTransitions,
        run_id: &ora_domain::WorkflowRunId,
        node_run_id: &ora_domain::WorkflowNodeRunId,
        ended_seq: u64,
    ) -> DeferredAttention {
        let completion = serde_json::json!({
            "completion": {
                "turnKey": { "userSeq": ended_seq - 1, "endedSeq": ended_seq },
                "blockers": []
            }
        });
        transitions
            .park_node_run(run_id, node_run_id, &completion, ParkAttention::Defer)
            .unwrap()
            .deferred
            .expect("a committed deferred park hands its fact back")
    }

    /// After auto-accept reports, a completed node is never announced, a refused or failed attempt
    /// announces the waiting node exactly once, and a node that moved on is not announced at all.
    #[test]
    fn auto_accept_outcomes_decide_whether_the_deferred_fact_is_announced() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (transitions, recording) = attention_transitions(&pool);
            let deferred = deferred_park(&transitions, &run_id, &agent.id, 2);

            let completed = announce_after_auto_accept(
                &transitions,
                Some(&deferred),
                &Ok::<_, &str>(AutoAcceptOutcome::Completed),
            )
            .unwrap();
            let failed = announce_after_auto_accept(
                &transitions,
                Some(&deferred),
                &Ok::<_, &str>(AutoAcceptOutcome::Failed),
            )
            .unwrap();
            let published_after_failed = recording.published.lock().unwrap().clone();
            let no_fact = announce_after_auto_accept(
                &transitions,
                None,
                &Ok::<_, &str>(AutoAcceptOutcome::NotEligible),
            )
            .unwrap();
            // The user cancels the node before an erroring attempt reports.
            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Cancelled,
                )
                .unwrap();
            let errored_after_cancel = announce_after_auto_accept(
                &transitions,
                Some(&deferred),
                &Err::<AutoAcceptOutcome, _>("node run lookup failed"),
            )
            .unwrap();

            assert_eq!(
                (
                    completed,
                    failed,
                    published_after_failed,
                    no_fact,
                    errored_after_cancel,
                    recording.published.lock().unwrap().len(),
                ),
                (false, true, vec![deferred.fact.clone()], false, false, 1)
            );
        });
    }

    /// An attempt that errored before deciding leaves the node waiting, so a node still in the
    /// same park is announced once.
    #[test]
    fn an_errored_auto_accept_announces_the_waiting_node_once() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (transitions, recording) = attention_transitions(&pool);
            let deferred = deferred_park(&transitions, &run_id, &agent.id, 2);

            let errored = announce_after_auto_accept(
                &transitions,
                Some(&deferred),
                &Err::<AutoAcceptOutcome, _>("node run lookup failed"),
            )
            .unwrap();

            assert_eq!(
                (errored, recording.published.lock().unwrap().clone()),
                (true, vec![deferred.fact.clone()])
            );
        });
    }

    /// Verdict-blocked turns have separate identity-only facts even when an ordinary abnormal
    /// blocker is present and automatic acceptance deferred their publication.
    #[test]
    fn verdict_attention_is_keyed_per_turn_and_deferred_without_report_text() {
        use ora_contracts::{AttentionFact, AttentionKind, AttentionTarget};
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs
                .iter()
                .find(|node| node.node_id == "agent")
                .unwrap();
            let (transitions, recording) = attention_transitions(&pool);
            let park = |ended_seq: u64, status: &str| {
                transitions.park_node_run(&run_id, &agent.id, &serde_json::json!({
                    "completion": {
                        "turnKey": {"userSeq":ended_seq - 1,"endedSeq":ended_seq},
                        "parkKind": "abnormal",
                        "blockers": [{"kind":"structured_invalid"}],
                        "taskVerdict": {"status":status,"reason":"private report","unmetCriteria":["private criterion"]}
                    }
                }), ParkAttention::Defer).unwrap().deferred.unwrap()
            };
            let first = park(2, "failed");
            assert!(
                announce_after_auto_accept(
                    &transitions,
                    Some(&first),
                    &Ok::<_, &str>(AutoAcceptOutcome::Failed)
                )
                .unwrap()
            );
            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Running,
                )
                .unwrap();
            let second = park(4, "missing");
            assert!(
                !announce_after_auto_accept(
                    &transitions,
                    Some(&first),
                    &Ok::<_, &str>(AutoAcceptOutcome::Failed)
                )
                .unwrap()
            );
            assert!(
                announce_after_auto_accept(
                    &transitions,
                    Some(&second),
                    &Ok::<_, &str>(AutoAcceptOutcome::Failed)
                )
                .unwrap()
            );
            let expected = [2, 4].map(|ended_seq| AttentionFact {
                key: format!("node:{}:task_blocked:turn{ended_seq}", agent.id),
                target: AttentionTarget::WorkflowNode {
                    run_id: run_id.to_string(),
                    node_id: agent.node_id.clone(),
                    node_run_id: Some(agent.id.to_string()),
                },
                kind: AttentionKind::NodeTaskBlocked,
            });
            assert_eq!(recording.published.lock().unwrap().as_slice(), &expected);
        });
    }
}
