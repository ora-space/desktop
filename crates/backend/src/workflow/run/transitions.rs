//! Node-run status transitions committed outside the scheduling engine.
//!
//! The interactive chain — an agent node parking at awaiting input after its first turn, a
//! human follow-up turn beginning, and that turn ending — commits guarded node-run transitions
//! directly instead of entering `WorkflowRunEngine`. This sink keeps those commits on the same
//! discipline as the engine's own transitions (ADR "node runtime orchestration" D7): the
//! guarded transition commits first, and exactly one run invalidation is published when it
//! commits. A rejected guard is an idempotent no-op that commits nothing and publishes
//! nothing.

use super::attention::{
    DeferredAttention, DroppedAttention, NodeAttentionPublisher, ParkAttention,
    parked_node_attention,
};
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    AdvanceWorkflowRunResult, Clock, RepositoryError, WorkflowRunEngineRepository,
    WorkflowRunInvalidationPublisher,
};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunId};
use std::sync::Arc;

/// Commits the engine-external node-run transitions and publishes their run invalidations.
///
/// The sink shares the engine's invalidation mechanism (the same
/// [`WorkflowRunInvalidationPublisher`] bridge onto the application event hub), so observers
/// cannot tell an engine-committed transition from an interactive one — both re-query the same
/// persisted state.
pub(crate) struct WorkflowRunTransitions {
    pub(super) auto_accepts: Arc<super::auto_accept::AutoAccepts>,
    pool: RepositoryPool,
    events: Arc<dyn WorkflowRunInvalidationPublisher>,
    /// The same per-run gate the engine and the completion path take (ADR root D2).
    run_locks: Arc<KeyedResourceLocks>,
    /// Announces a node that parked waiting for the user.
    attention: Arc<dyn NodeAttentionPublisher>,
}

/// What one park committed, and the attention fact it left for the caller to announce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parked {
    pub result: AdvanceWorkflowRunResult,
    /// Set only for a committed park asked to `Defer` its fact.
    pub deferred: Option<DeferredAttention>,
}

impl WorkflowRunTransitions {
    /// Notify only for a session that actually won admission.
    pub(crate) fn model_switched(&self, run: &WorkflowRunId, agent: &str, model: &str) {
        self.events.publish_model_switch(run, agent, model);
    }

    /// Orders admission with the cancellation and debug transactions that pin bound sessions.
    pub(crate) fn bind_agent_session(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        session_id: &ora_domain::SessionId,
        executor: &ora_application::AgentExecutor,
        now: i64,
    ) -> Result<ora_application::BindWorkflowNodeSessionResult, RepositoryError> {
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        SqliteWorkflowRunEngineRepository::new(self.pool.clone()).bind_routed_session(
            node_run_id,
            session_id,
            executor,
            now,
        )
    }
    /// Test sinks record both kinds of refresh without accessing the database.
    #[cfg(test)]
    pub(crate) fn new(
        pool: RepositoryPool,
        events: Arc<dyn WorkflowRunInvalidationPublisher>,
        run_locks: Arc<KeyedResourceLocks>,
    ) -> Self {
        Self::with_view_events(pool, events.clone(), run_locks, events)
    }

    /// View-only refreshes may run on a Tokio worker and must not acquire a database connection.
    pub(crate) fn with_view_events(
        pool: RepositoryPool,
        events: Arc<dyn WorkflowRunInvalidationPublisher>,
        run_locks: Arc<KeyedResourceLocks>,
        view_events: Arc<dyn WorkflowRunInvalidationPublisher>,
    ) -> Self {
        Self {
            auto_accepts: Arc::new(super::auto_accept::AutoAccepts::new(view_events)),
            pool,
            events,
            run_locks,
            attention: Arc::new(DroppedAttention),
        }
    }

    /// Announces parked nodes through `attention`; without it parks announce nothing.
    pub(crate) fn with_attention(mut self, attention: Arc<dyn NodeAttentionPublisher>) -> Self {
        self.attention = attention;
        self
    }

    /// Announces a fact a park deferred, once auto-accept left the node waiting, but only if the
    /// node still waits in that same park. Returns whether it announced.
    ///
    /// Auto-accept decides outside the per-run gate: a cancel, a manual completion or the next
    /// turn can commit before it reports, and announcing then would remind about a node that no
    /// longer waits. The node is re-read under the gate, and the park is identified by
    /// recomputing the fact's key from the committed payload, so a later park of the same node
    /// does not count. Takes the gate, so callers must be in a blocking context.
    pub(crate) fn publish_deferred_attention(
        &self,
        deferred: &DeferredAttention,
    ) -> Result<bool, RepositoryError> {
        let _gate = self.run_locks.acquire_exclusive(deferred.run_id.as_ref());
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        let still_parked = repository
            .find_node_run_by_id(&deferred.node_run_id)?
            .is_some_and(|node_run| {
                let payload = node_run
                    .payload
                    .as_deref()
                    .and_then(|payload| serde_json::from_str(payload).ok())
                    .unwrap_or(serde_json::Value::Null);
                node_run.status == WorkflowNodeStatus::Pending
                    && parked_node_attention(&node_run, &payload).key == deferred.fact.key
            })
            && repository.active_execution_position(&deferred.node_run_id)?;
        if still_parked {
            self.attention.publish_attention(deferred.fact.clone());
        }
        Ok(still_parked)
    }

    /// Commits one guarded node-run status transition, publishing the owning run's
    /// invalidation only when the repository accepted it.
    ///
    /// The run id is resolved from the committed row: callers such as the turn-cleanup path
    /// hold only the node-run id. A row that vanishes between the commit and the read (a
    /// concurrent restart) publishes nothing — a lost event only leaves a stale view that the
    /// next transition or refresh clears.
    pub(crate) fn transition_node_run_status(
        &self,
        node_run_id: &WorkflowNodeRunId,
        from: WorkflowNodeStatus,
        to: WorkflowNodeStatus,
    ) -> Result<AdvanceWorkflowRunResult, RepositoryError> {
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        let result = repository.transition_node_run_status(
            node_run_id,
            from,
            to,
            SystemClock.now_timestamp_millis(),
        )?;
        if !matches!(result, AdvanceWorkflowRunResult::Advanced) {
            return Ok(result);
        }
        if let Some(node_run) = repository.find_node_run_by_id(node_run_id)? {
            self.events.publish_run_invalidated(&node_run.run_id);
        }
        Ok(result)
    }

    /// Parks one running interactive node with its completion snapshot in the same guarded
    /// transaction, then publishes the run invalidation once the commit succeeds.
    ///
    /// The sink takes the per-run gate itself (ADR D3 step 4): callers must not already hold it —
    /// the gate is not reentrant — and must therefore call this from a blocking context. Holding
    /// the gate across the commit is what makes a park serialize against a completion, a cancel,
    /// and the next scheduling wave instead of relying on the guard alone.
    ///
    /// A rejected guard is an idempotent no-op. A cancelled automatic task verdict can still
    /// commit its candidate evidence and publish an invalidation, without publishing attention.
    ///
    /// A committed park also yields the node's attention fact (ADR "desktop notification" D2):
    /// published here for `ParkAttention::Publish`, or returned in `Parked::deferred` for the
    /// caller to publish once auto-accept left the node waiting.
    pub(crate) fn park_node_run(
        &self,
        run_id: &WorkflowRunId,
        node_run_id: &WorkflowNodeRunId,
        completion: &serde_json::Value,
        attention: ParkAttention,
    ) -> Result<Parked, RepositoryError> {
        let _gate = self.run_locks.acquire_exclusive(run_id.as_ref());
        let repository = SqliteWorkflowRunEngineRepository::new(self.pool.clone());
        let result = repository.park_node_run(
            node_run_id,
            completion,
            SystemClock.now_timestamp_millis(),
        )?;
        let mut deferred = None;
        if matches!(result, AdvanceWorkflowRunResult::Advanced)
            && let Some(node_run) = repository.find_node_run_by_id(node_run_id)?
        {
            self.events.publish_run_invalidated(&node_run.run_id);
            // A late blocked verdict can commit directly to Failed after a sibling failure.
            if node_run.status != WorkflowNodeStatus::Pending {
                return Ok(Parked { result, deferred });
            }
            let fact = parked_node_attention(&node_run, completion);
            match attention {
                ParkAttention::Publish => self.attention.publish_attention(fact),
                ParkAttention::Defer => {
                    deferred = Some(DeferredAttention {
                        run_id: node_run.run_id,
                        node_run_id: node_run.id,
                        fact,
                    });
                }
            }
        }
        Ok(Parked { result, deferred })
    }

    /// Publishes one run invalidation after a commit that happened outside this sink.
    ///
    /// Resume snapshot-switch commits through the engine repository rather than this sink; the
    /// caller publishes afterwards so observers re-query the switched snapshot (ADR D7).
    pub(crate) fn publish_run_invalidated(&self, run_id: &ora_domain::WorkflowRunId) {
        self.events.publish_run_invalidated(run_id);
    }
}

#[cfg(test)]
mod tests {
    use super::{Parked, WorkflowRunTransitions};
    use crate::git_cleanup::KeyedResourceLocks;
    use crate::workflow::run::attention::{DeferredAttention, ParkAttention};
    use crate::workflow::run::test_fixture::{
        AGENT_GRAPH, RecordingInvalidations, attention_transitions, bootstrap, run_test,
        started_run,
    };
    use ora_application::WorkflowRunRepository;
    use ora_contracts::{AttentionFact, AttentionKind, AttentionTarget};
    use ora_db::SqliteWorkflowRunRepository;
    use ora_domain::WorkflowNodeStatus;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    /// A committed transition publishes exactly one invalidation carrying the owning run id:
    /// the same discipline the engine applies to its own scheduling-wave transitions.
    #[test]
    fn committed_transitions_publish_one_invalidation() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let recording = Arc::new(RecordingInvalidations::default());
            let transitions = WorkflowRunTransitions::new(
                pool.clone(),
                recording.clone(),
                KeyedResourceLocks::new(),
            );

            let result = transitions.transition_node_run_status(
                &agent.id,
                WorkflowNodeStatus::Running,
                WorkflowNodeStatus::Pending,
            );

            assert_eq!(
                result.unwrap(),
                ora_application::AdvanceWorkflowRunResult::Advanced
            );
            assert_eq!(
                *recording.published.lock().unwrap(),
                vec![run_id.to_string()],
                "a committed transition publishes exactly one invalidation"
            );
            let parked = SqliteWorkflowRunRepository::new(pool)
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|n| n.node_id == "agent")
                .unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
        });
    }

    /// A rejected guard (the node is no longer in the expected status) is an idempotent
    /// no-op: nothing commits, so nothing publishes.
    #[test]
    fn rejected_transitions_publish_nothing() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (_run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let recording = Arc::new(RecordingInvalidations::default());
            let transitions = WorkflowRunTransitions::new(
                pool.clone(),
                recording.clone(),
                KeyedResourceLocks::new(),
            );

            // The node is Running, so a Pending -> Running guard must reject.
            let result = transitions.transition_node_run_status(
                &agent.id,
                WorkflowNodeStatus::Pending,
                WorkflowNodeStatus::Running,
            );

            assert_eq!(
                result.unwrap(),
                ora_application::AdvanceWorkflowRunResult::NotRunning
            );
            assert!(
                recording.published.lock().unwrap().is_empty(),
                "an idempotently rejected transition must not publish"
            );
        });
    }

    /// A park commit writes the snapshot and the Pending status in one guarded update and
    /// publishes exactly one invalidation.
    #[test]
    fn park_node_run_commits_snapshot_and_status() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let recording = Arc::new(RecordingInvalidations::default());
            let transitions = WorkflowRunTransitions::new(
                pool.clone(),
                recording.clone(),
                KeyedResourceLocks::new(),
            );
            let snapshot = serde_json::json!({
                "completion": {
                    "turnKey": { "userSeq": 1, "endedSeq": 2 },
                    "blockers": []
                }
            });

            let result = transitions
                .park_node_run(&run_id, &agent.id, &snapshot, ParkAttention::Publish)
                .unwrap();

            assert_eq!(
                result,
                Parked {
                    result: ora_application::AdvanceWorkflowRunResult::Advanced,
                    deferred: None,
                }
            );
            assert_eq!(
                *recording.published.lock().unwrap(),
                vec![run_id.to_string()]
            );
            let parked = SqliteWorkflowRunRepository::new(pool)
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|n| n.node_id == "agent")
                .unwrap();
            assert_eq!(parked.status, WorkflowNodeStatus::Pending);
            let payload: serde_json::Value =
                serde_json::from_str(parked.payload.as_deref().unwrap()).unwrap();
            assert_eq!(payload["completion"]["turnKey"]["userSeq"], 1);
            assert_eq!(payload["completion"]["turnKey"]["endedSeq"], 2);
        });
    }

    /// A late task verdict may add evidence to an already cancelled attempt. Readers must
    /// refresh, while duplicate callbacks and attention remain suppressed.
    #[test]
    fn cancelled_task_verdict_evidence_invalidates_once_without_attention() {
        use crate::workflow::run::test_fixture::RecordingAttention;
        use ora_application::{AdvanceWorkflowRunResult, WorkflowRunEngineRepository};
        use ora_db::SqliteWorkflowRunEngineRepository;
        use serde_json::json;

        let (temp, pool) = bootstrap();
        let (run, rows) = started_run(&temp, &pool, AGENT_GRAPH);
        let agent = rows.iter().find(|row| row.node_id == "agent").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let recording = Arc::new(RecordingInvalidations::default());
        let attention = Arc::new(RecordingAttention::default());
        let transitions =
            WorkflowRunTransitions::new(pool.clone(), recording.clone(), KeyedResourceLocks::new())
                .with_attention(attention.clone());
        transitions
            .transition_node_run_status(
                &agent.id,
                WorkflowNodeStatus::Running,
                WorkflowNodeStatus::Cancelled,
            )
            .unwrap();
        recording.published.lock().unwrap().clear();
        let snapshot = json!({
            "taskVerdict":{"status":"failed","reason":"checks failed"},
            "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,
                "stopReason":"end_turn","fileChanges":[{"path":"changed.rs","additions":2,"deletions":1}]}
        });

        let park = || {
            transitions
                .park_node_run(&run, &agent.id, &snapshot, ParkAttention::Publish)
                .unwrap()
        };
        assert_eq!(park().result, AdvanceWorkflowRunResult::Advanced);
        assert_eq!(park().result, AdvanceWorkflowRunResult::NotRunning);
        assert_eq!(*recording.published.lock().unwrap(), vec![run.to_string()]);
        assert!(attention.published.lock().unwrap().is_empty());
        let row = repository.find_node_run_by_id(&agent.id).unwrap().unwrap();
        assert_eq!(row.status, WorkflowNodeStatus::Cancelled);
        assert!(row.output.is_none());
        let payload: serde_json::Value =
            serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["file_changes"],
            snapshot["blockedOutcome"]["fileChanges"]
        );
    }

    /// A rejected park guard writes neither the snapshot nor an invalidation.
    #[test]
    fn rejected_park_writes_nothing() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let recording = Arc::new(RecordingInvalidations::default());
            let transitions = WorkflowRunTransitions::new(
                pool.clone(),
                recording.clone(),
                KeyedResourceLocks::new(),
            );

            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Running,
                    WorkflowNodeStatus::Pending,
                )
                .unwrap();
            recording.published.lock().unwrap().clear();
            let before = SqliteWorkflowRunRepository::new(pool.clone())
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|n| n.node_id == "agent")
                .unwrap()
                .payload;

            let result = transitions
                .park_node_run(
                    &run_id,
                    &agent.id,
                    &serde_json::json!({ "completion": { "blockers": [] } }),
                    ParkAttention::Defer,
                )
                .unwrap();

            assert_eq!(
                result,
                Parked {
                    result: ora_application::AdvanceWorkflowRunResult::NotRunning,
                    deferred: None,
                }
            );
            assert!(recording.published.lock().unwrap().is_empty());
            let after = SqliteWorkflowRunRepository::new(pool)
                .list_node_runs(&run_id)
                .unwrap()
                .into_iter()
                .find(|n| n.node_id == "agent")
                .unwrap()
                .payload;
            assert_eq!(after, before);
        });
    }

    /// Parks the fixture's agent node with `completion` and returns what the park reported.
    fn park_agent(
        attention: ParkAttention,
        completion: serde_json::Value,
    ) -> (
        Parked,
        Vec<AttentionFact>,
        String,
        ora_domain::WorkflowNodeRun,
    ) {
        let (temp, pool) = bootstrap();
        let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
        let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
        let (transitions, recording) = attention_transitions(&pool);
        let parked = transitions
            .park_node_run(&run_id, &agent.id, &completion, attention)
            .unwrap();
        let row = SqliteWorkflowRunRepository::new(pool)
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|n| n.node_id == "agent")
            .unwrap();
        let published = recording.published.lock().unwrap().clone();
        (parked, published, run_id.to_string(), row)
    }

    /// A committed park announces one fact whose kind follows the committed park kind and whose
    /// key pins the settled turn; restoring or rejecting a park never reaches this path.
    #[test]
    fn a_committed_park_announces_its_attention_fact() {
        run_test(async {
            let (_, awaiting, run_id, row) = park_agent(
                ParkAttention::Publish,
                serde_json::json!({
                    "completion": {
                        "turnKey": { "userSeq": 1, "endedSeq": 4 },
                        "parkKind": "awaiting_user",
                        "blockers": []
                    }
                }),
            );
            assert_eq!(
                awaiting,
                vec![AttentionFact {
                    key: format!("node:{}:turn4", row.id),
                    target: AttentionTarget::WorkflowNode {
                        run_id: run_id.clone(),
                        node_id: "agent".to_string(),
                        node_run_id: Some(row.id.to_string()),
                    },
                    kind: AttentionKind::NodeAwaitingInput,
                }]
            );

            let (_, abnormal, run_id, row) = park_agent(
                ParkAttention::Publish,
                serde_json::json!({
                    "completion": {
                        "turnKey": { "userSeq": 1, "endedSeq": 6 },
                        "parkKind": "abnormal",
                        "blockers": []
                    }
                }),
            );
            assert_eq!(
                abnormal,
                vec![AttentionFact {
                    key: format!("node:{}:turn6", row.id),
                    target: AttentionTarget::WorkflowNode {
                        run_id,
                        node_id: "agent".to_string(),
                        node_run_id: Some(row.id.to_string()),
                    },
                    kind: AttentionKind::NodeParkedAbnormally,
                }]
            );
        });
    }

    /// A park without a settled turn (provisional or unknown) still announces, keyed by the
    /// committed row's update time.
    #[test]
    fn a_park_without_a_settled_turn_is_keyed_by_its_commit() {
        run_test(async {
            let (_, published, run_id, row) = park_agent(
                ParkAttention::Publish,
                serde_json::json!({ "completion": { "blockers": [] } }),
            );
            assert_eq!(
                published,
                vec![AttentionFact {
                    key: format!("node:{}:at{}", row.id, row.audit_fields.updated_at),
                    target: AttentionTarget::WorkflowNode {
                        run_id,
                        node_id: "agent".to_string(),
                        node_run_id: Some(row.id.to_string()),
                    },
                    kind: AttentionKind::NodeAwaitingInput,
                }]
            );
        });
    }

    /// A deferred park announces nothing itself and hands the fact back, so the auto-accept
    /// path can drop it when the node completes on its own.
    #[test]
    fn a_deferred_park_returns_its_fact_unannounced() {
        run_test(async {
            let (parked, published, run_id, row) = park_agent(
                ParkAttention::Defer,
                serde_json::json!({
                    "completion": {
                        "turnKey": { "userSeq": 1, "endedSeq": 2 },
                        "blockers": []
                    }
                }),
            );
            assert_eq!(
                (parked, published),
                (
                    Parked {
                        result: ora_application::AdvanceWorkflowRunResult::Advanced,
                        deferred: Some(DeferredAttention {
                            run_id: row.run_id.clone(),
                            node_run_id: row.id.clone(),
                            fact: AttentionFact {
                                key: format!("node:{}:turn2", row.id),
                                target: AttentionTarget::WorkflowNode {
                                    run_id,
                                    node_id: "agent".to_string(),
                                    node_run_id: Some(row.id.to_string()),
                                },
                                kind: AttentionKind::NodeAwaitingInput,
                            },
                        }),
                    },
                    Vec::new(),
                )
            );
        });
    }

    /// A deferred fact is announced only while its node still waits in the park that deferred
    /// it: a cancel, or a later turn that parked the node again, makes it stale (review of
    /// ora-space/desktop#934, P2-2).
    #[test]
    fn a_deferred_fact_is_announced_only_while_its_park_still_waits() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (transitions, recording) = attention_transitions(&pool);
            let completion = |ended_seq: u64| {
                serde_json::json!({
                    "completion": {
                        "turnKey": { "userSeq": ended_seq - 1, "endedSeq": ended_seq },
                        "blockers": []
                    }
                })
            };
            let park = |ended_seq| {
                transitions
                    .park_node_run(
                        &run_id,
                        &agent.id,
                        &completion(ended_seq),
                        ParkAttention::Defer,
                    )
                    .unwrap()
                    .deferred
                    .unwrap()
            };

            let first = park(2);
            let while_waiting = transitions.publish_deferred_attention(&first).unwrap();
            // The next turn starts and parks the node again.
            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Running,
                )
                .unwrap();
            let second = park(4);
            let after_next_park = transitions.publish_deferred_attention(&first).unwrap();
            // The user cancels while auto-accept is still deciding about the second park.
            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Pending,
                    WorkflowNodeStatus::Cancelled,
                )
                .unwrap();
            let after_cancel = transitions.publish_deferred_attention(&second).unwrap();

            assert_eq!(
                (
                    while_waiting,
                    after_next_park,
                    after_cancel,
                    recording.published.lock().unwrap().clone()
                ),
                (true, false, false, vec![first.fact.clone()])
            );
        });
    }

    /// A rejected park announces nothing, and restoring a turn that never started is a plain
    /// status transition that announces nothing either.
    #[test]
    fn rejected_parks_and_restores_announce_nothing() {
        run_test(async {
            let (temp, pool) = bootstrap();
            let (run_id, node_runs) = started_run(&temp, &pool, AGENT_GRAPH);
            let agent = node_runs.iter().find(|n| n.node_id == "agent").unwrap();
            let (transitions, recording) = attention_transitions(&pool);

            // The restore path's transition: Running back to Pending.
            transitions
                .transition_node_run_status(
                    &agent.id,
                    WorkflowNodeStatus::Running,
                    WorkflowNodeStatus::Pending,
                )
                .unwrap();
            // The node no longer runs, so this park's guard rejects it.
            transitions
                .park_node_run(
                    &run_id,
                    &agent.id,
                    &serde_json::json!({ "completion": { "blockers": [] } }),
                    ParkAttention::Publish,
                )
                .unwrap();

            assert_eq!(*recording.published.lock().unwrap(), Vec::new());
        });
    }

    /// A sibling's completion after the gate parks still dispatches its own successor.
    #[test]
    fn task_verdict_independent_successor_dispatches_after_gate_parks() {
        use crate::workflow::run::test_fixture::{NoopExecutor, TWO_AGENT_GRAPH, started_run_with};
        use ora_application::WorkflowRunEngineRepository;
        use ora_db::SqliteWorkflowRunEngineRepository;
        use serde_json::json;

        let (temp, pool) = bootstrap();
        let mut graph: serde_json::Value = serde_json::from_str(TWO_AGENT_GRAPH).unwrap();
        let config = &mut graph["nodes"][1]["data"]["agentConfig"];
        config["schemaVersion"] = json!(5);
        config["failureBlock"] = json!({"criteria":"checks pass"});
        let mut successor = graph["nodes"][2].clone();
        successor["id"] = json!("successor");
        graph["nodes"].as_array_mut().unwrap().push(successor);
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"r","target":"successor"}));
        let (run, rows, engine) = started_run_with(&temp, &pool, &graph.to_string(), NoopExecutor);
        let blocked = rows.iter().find(|row| row.node_id == "l").unwrap();
        let sibling = rows.iter().find(|row| row.node_id == "r").unwrap();
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let (transitions, _) = attention_transitions(&pool);
        transitions.park_node_run(&run, &blocked.id, &json!({
            "taskVerdict":{"status":"failed","reason":"checks failed"},
            "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[]}
        }), ParkAttention::Publish).unwrap();
        assert_eq!(
            repository
                .find_node_run_by_id(&blocked.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Pending
        );
        assert!(
            !repository
                .list_node_runs(&run)
                .unwrap()
                .iter()
                .any(|row| row.node_id == "successor")
        );
        engine
            .complete_node(&run, &sibling.id, Some("done".into()), None, None, vec![])
            .unwrap();
        let successor = repository
            .list_node_runs(&run)
            .unwrap()
            .into_iter()
            .find(|row| row.node_id == "successor")
            .unwrap();
        assert_eq!(successor.status, WorkflowNodeStatus::Running);
        engine
            .complete_node(&run, &successor.id, Some("done".into()), None, None, vec![])
            .unwrap();
        assert_eq!(
            repository
                .find_node_run_by_id(&successor.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Succeeded
        );
        assert_eq!(
            repository
                .find_node_run_by_id(&blocked.id)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Pending
        );
    }

    /// Both callback orders converge the blocked verdict and suppress late attention.
    #[test]
    fn task_verdict_parallel_failure_converges_in_both_orders() {
        use crate::workflow::run::test_fixture::TWO_AGENT_GRAPH;
        use ora_application::{
            FailurePropagation, NodeFailure, NodeFailureKind, WorkflowRunEngineRepository,
        };
        use ora_db::SqliteWorkflowRunEngineRepository;
        use ora_domain::WorkflowRunStatus;
        use serde_json::json;

        for park_first in [true, false] {
            let (temp, pool) = bootstrap();
            let mut graph: serde_json::Value = serde_json::from_str(TWO_AGENT_GRAPH).unwrap();
            let config = &mut graph["nodes"][1]["data"]["agentConfig"];
            config["schemaVersion"] = json!(5);
            config["failureBlock"] = json!({"criteria":"checks pass"});
            let (run, rows) = started_run(&temp, &pool, &graph.to_string());
            let blocked = rows.iter().find(|row| row.node_id == "l").unwrap();
            let sibling = rows.iter().find(|row| row.node_id == "r").unwrap();
            let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
            let (transitions, attention) = attention_transitions(&pool);
            let snapshot = json!({
                "taskVerdict":{"status":"failed","reason":"checks failed"},
                "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,
                    "stopReason":"end_turn","fileChanges":[{"path":"changed.rs","additions":2,"deletions":1}]}
            });
            let park = || {
                transitions
                    .park_node_run(&run, &blocked.id, &snapshot, ParkAttention::Publish)
                    .unwrap();
            };
            let fail = || {
                repository
                    .fail_node(
                        &sibling.id,
                        NodeFailure::new(NodeFailureKind::Session, "sibling failed"),
                        FailurePropagation::Run,
                        60,
                    )
                    .unwrap();
            };
            if park_first {
                park();
                assert_eq!(
                    repository
                        .find_node_run_by_id(&blocked.id)
                        .unwrap()
                        .unwrap()
                        .status,
                    WorkflowNodeStatus::Pending
                );
                fail();
            } else {
                fail();
                park();
            }
            let row = repository
                .find_node_run_by_id(&blocked.id)
                .unwrap()
                .unwrap();
            let payload: serde_json::Value =
                serde_json::from_str(row.payload.as_deref().unwrap()).unwrap();
            assert_eq!(row.status, WorkflowNodeStatus::Failed);
            assert_eq!(
                SqliteWorkflowRunRepository::new(pool.clone())
                    .find_run(&run)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowRunStatus::Failed
            );
            assert_eq!(
                payload["file_changes"],
                snapshot["blockedOutcome"]["fileChanges"]
            );
            let expected = if park_first {
                vec![AttentionFact {
                    key: format!("node:{}:task_blocked", blocked.id),
                    target: AttentionTarget::WorkflowNode {
                        run_id: run.to_string(),
                        node_id: blocked.node_id.clone(),
                        node_run_id: Some(blocked.id.to_string()),
                    },
                    kind: AttentionKind::NodeTaskBlocked,
                }]
            } else {
                Vec::new()
            };
            assert_eq!(*attention.published.lock().unwrap(), expected);
        }
    }
}
