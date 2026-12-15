//! Run-end attention facts through the production engine and real SQLite (ADR "workflow run end
//! attention" D1, D2; test-cases/desktop/notification/attention-facts.md).
//!
//! Every test drives the real engine and repository and records what the engine announced on its
//! run-events port, then compares it with the persisted run: one end per transition that moved
//! the run out of `Pending`/`Running`, stamped with the `finished_at` that transition wrote and
//! naming the node run the transition itself handled.

use super::iteration_tests::{iteration_graph, seeded_iteration_run};
use super::test_fixture::{
    AGENT_GRAPH, CONTROL_GRAPH, ClockAt, NoopExecutor, RecordingExecutor, RecordingInvalidations,
    SeqGen, TWO_AGENT_GRAPH, bootstrap, run_test, seeded_pending_run,
};
use crate::app_event::AppEventHub;
use crate::clock::SystemClock;
use crate::git_cleanup::KeyedResourceLocks;
use ora_application::{
    CancelWorkflowRunResult, Clock, EndingNodeRun, ExecutionContext, FailurePropagation,
    IterationRoundContinuation, NodeExecutor, NodeFailure, NodeFailureKind,
    OriginScriptExecutionGate, RoundOutcome, RunEndingAdvanceResult, RunTransition,
    ScriptExecutionGate, TransitionOrigin, UuidWorkflowNodeRunIdGenerator, WorkflowGraphNode,
    WorkflowRunEndOutcome, WorkflowRunEnded, WorkflowRunEngine, WorkflowRunEngineRepository,
    WorkflowRunInvalidationPublisher, WorkflowRunRepository,
};
use ora_contracts::{AppEvent, AttentionFact, AttentionKind, AttentionTarget, FailedNodeRun};
use ora_db::{RepositoryPool, SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository};
use ora_domain::{
    WorkflowNodeRun, WorkflowNodeStatus, WorkflowRun, WorkflowRunId, WorkflowRunStatus,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

mod terminal_paths;

/// A clock the test moves by hand, so each transition's `finished_at` is known in advance.
#[derive(Clone, Default)]
struct StepClock(Arc<AtomicI64>);

impl StepClock {
    fn set(&self, now: i64) {
        self.0.store(now, Ordering::SeqCst);
    }
}

impl Clock for StepClock {
    fn now_timestamp_millis(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// One script node behind the Start node, the only kind the dispatch gates can refuse.
const SCRIPT_GRAPH: &str = r#"{"nodes":[
    {"id":"start","data":{"kind":"start"}},
    {"id":"s1","data":{"kind":"script","title":"Compute","scriptConfig":{
        "runtime":"javascript",
        "source":{"kind":"inline","code":"function main() { return { ok: true }; }"},
        "outputs":[{"name":"ok","valueType":"boolean"}],
        "timeoutMs":15000,
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
    }}}
],"edges":[{"source":"start","target":"s1"}]}"#;

type RecordedEngine = WorkflowRunEngine<SqliteWorkflowRunEngineRepository, SeqGen, StepClock>;

/// A started run, the live engine driving it, and everything that engine announced.
struct Harness {
    _temp: tempfile::TempDir,
    pool: RepositoryPool,
    run_id: WorkflowRunId,
    repository: SqliteWorkflowRunEngineRepository,
    engine: RecordedEngine,
    clock: StepClock,
    events: Arc<RecordingInvalidations>,
}

impl Harness {
    /// Seeds `graph` (with the Start `prs` source when given) and starts it at time 40.
    fn start(graph: &str, prs: Option<Value>) -> Self {
        Self::start_with(
            graph,
            prs,
            NoopExecutor,
            Arc::new(OriginScriptExecutionGate),
        )
    }

    /// [`Self::start`] on a chosen executor and script gate.
    fn start_with(
        graph: &str,
        prs: Option<Value>,
        executor: impl NodeExecutor + 'static,
        script_gate: Arc<dyn ScriptExecutionGate>,
    ) -> Self {
        let (temp, pool) = bootstrap();
        let run_id = match prs {
            Some(items) => seeded_iteration_run(&temp, &pool, graph, items),
            None => seeded_pending_run(&temp, &pool, graph),
        };
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let clock = StepClock::default();
        let events = Arc::new(RecordingInvalidations::default());
        let engine = WorkflowRunEngine::with_run_events(
            repository.clone(),
            executor,
            SeqGen::default(),
            clock.clone(),
            events.clone(),
        )
        .with_script_gate(script_gate);
        clock.set(40);
        engine.start(&run_id).unwrap();
        Self {
            _temp: temp,
            pool,
            run_id,
            repository,
            engine,
            clock,
            events,
        }
    }

    /// The latest `Running` row of `node_id`.
    fn running(&self, node_id: &str) -> WorkflowNodeRun {
        self.repository
            .list_node_runs(&self.run_id)
            .unwrap()
            .into_iter()
            .filter(|row| row.node_id == node_id && row.status == WorkflowNodeStatus::Running)
            .last()
            .unwrap_or_else(|| panic!("no running {node_id}"))
    }

    /// The single row of `node_id`, whatever its status.
    fn row(&self, node_id: &str) -> WorkflowNodeRun {
        self.repository
            .list_node_runs(&self.run_id)
            .unwrap()
            .into_iter()
            .find(|row| row.node_id == node_id)
            .unwrap()
    }

    /// Fails `row` through the engine's callback entry point at `now`.
    fn fail(&self, row: &WorkflowNodeRun, now: i64) {
        self.clock.set(now);
        self.engine
            .fail_node(
                &self.run_id,
                &row.id,
                NodeFailure::new(NodeFailureKind::Session, "agent exploded"),
            )
            .unwrap();
    }

    /// Completes `row` through the engine's callback entry point at `now`.
    fn complete(&self, row: &WorkflowNodeRun, output: &str, now: i64) {
        self.clock.set(now);
        self.engine
            .complete_node(
                &self.run_id,
                &row.id,
                Some(output.to_string()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                Vec::new(),
            )
            .unwrap();
    }

    fn run(&self) -> WorkflowRun {
        SqliteWorkflowRunRepository::new(self.pool.clone())
            .find_run(&self.run_id)
            .unwrap()
            .unwrap()
    }

    /// The persisted outcome a run-end fact must agree with.
    fn outcome(&self) -> (WorkflowRunStatus, Option<i64>) {
        let run = self.run();
        (run.status, run.finished_at)
    }
}

/// The end the engine must announce for a run that failed on `node_run` at `finished_at`.
fn failed_on(
    run_id: &WorkflowRunId,
    finished_at: i64,
    node_run: &WorkflowNodeRun,
) -> WorkflowRunEnded {
    WorkflowRunEnded {
        run_id: run_id.clone(),
        finished_at,
        outcome: WorkflowRunEndOutcome::Failed {
            failed: Some(EndingNodeRun {
                node_id: node_run.node_id.clone(),
                node_run_id: node_run.id.clone(),
            }),
        },
    }
}

/// The end the engine must announce for a run that succeeded at `finished_at`.
fn succeeded(run_id: &WorkflowRunId, finished_at: i64) -> WorkflowRunEnded {
    WorkflowRunEnded {
        run_id: run_id.clone(),
        finished_at,
        outcome: WorkflowRunEndOutcome::Succeeded,
    }
}

/// A drained run announces one success, at the `finished_at` its finishing transaction wrote.
#[test]
fn a_finishing_run_announces_one_success_at_its_finish_time() {
    run_test(async {
        let h = Harness::start(CONTROL_GRAPH, None);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Succeeded, Some(40)));
        assert_eq!(h.events.run_ends(), vec![succeeded(&h.run_id, 40)]);
    });
}

/// A root node failure announces the run end once, naming that attempt; a duplicate callback for
/// the same attempt changes nothing and announces nothing.
#[test]
fn a_node_failure_announces_one_end_naming_the_failed_attempt() {
    run_test(async {
        let h = Harness::start(AGENT_GRAPH, None);
        let agent = h.running("agent");
        h.fail(&agent, 50);
        h.fail(&agent, 60);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(50)));
        assert_eq!(h.events.run_ends(), vec![failed_on(&h.run_id, 50, &agent)]);
    });
}

/// A sibling that fails or succeeds after the run already ended settles its own row only and
/// never announces a second end (D2: late siblings finish on their own merits).
#[test]
fn a_late_sibling_after_the_run_ended_announces_nothing() {
    run_test(async {
        for late_failure in [true, false] {
            let h = Harness::start(TWO_AGENT_GRAPH, None);
            let (left, right) = (h.running("l"), h.running("r"));
            h.fail(&left, 50);
            if late_failure {
                h.fail(&right, 60);
            } else {
                h.complete(&right, "late", 60);
            }
            assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(50)));
            assert_eq!(h.events.run_ends(), vec![failed_on(&h.run_id, 50, &left)]);
        }
    });
}

/// The run-level dispatch gate fails the whole run at once, so no single node run is named.
#[test]
fn the_dispatch_gate_refusal_announces_a_failure_without_a_node() {
    run_test(async {
        let (temp, pool) = bootstrap();
        let run_id = seeded_pending_run(&temp, &pool, SCRIPT_GRAPH);
        // An imported workflow whose scripts were never confirmed is refused at the run level.
        let connection =
            rusqlite::Connection::open(temp.path().join("repository.sqlite3")).unwrap();
        for table in ["workflows", "workflow_snapshots"] {
            connection
                .execute(&format!("UPDATE {table} SET origin = 'file_import'"), [])
                .unwrap();
        }
        let events = Arc::new(RecordingInvalidations::default());
        let engine = WorkflowRunEngine::with_run_events(
            SqliteWorkflowRunEngineRepository::new(pool.clone()),
            NoopExecutor,
            SeqGen::default(),
            ClockAt(40),
            events.clone(),
        );
        engine.start(&run_id).unwrap();
        // A second refusal finds the run ended, so it changes nothing to announce.
        assert_eq!(
            SqliteWorkflowRunEngineRepository::new(pool.clone())
                .fail_run(
                    &run_id,
                    &NodeFailure::new(NodeFailureKind::Session, "refused again"),
                    /*now*/ 50,
                )
                .unwrap(),
            RunTransition::Unchanged
        );
        let run = SqliteWorkflowRunRepository::new(pool)
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (run.status, run.finished_at),
            (WorkflowRunStatus::Failed, Some(40))
        );
        assert_eq!(
            events.run_ends(),
            vec![WorkflowRunEnded {
                run_id,
                finished_at: 40,
                outcome: WorkflowRunEndOutcome::Failed { failed: None },
            }]
        );
    });
}

/// A Loop member failure names the member; a Loop that fails its own round settlement (the round
/// limit) names the Loop's own node run.
#[test]
fn loop_failures_name_the_member_or_the_loop_itself() {
    run_test(async {
        let h = Harness::start(super::loop_resume_tests::LOOP_GRAPH, None);
        let writer = h.running("writer");
        h.fail(&writer, 50);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(50)));
        assert_eq!(h.events.run_ends(), vec![failed_on(&h.run_id, 50, &writer)]);

        let graph = super::loop_resume_tests::LOOP_GRAPH.replacen(
            "\"maxIterations\":3",
            "\"maxIterations\":1",
            1,
        );
        let h = Harness::start(&graph, None);
        h.complete(&h.running("writer"), "again", 50);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(50)));
        assert_eq!(
            h.events.run_ends(),
            vec![failed_on(&h.run_id, 50, &h.row("loop"))]
        );
    });
}

/// Under `fail`, a failed round ends the run naming the member attempt that failed it, never a
/// row of an earlier round.
#[test]
fn an_iteration_fail_policy_names_the_failed_member() {
    run_test(async {
        let graph = iteration_graph("agent", "fail", 10);
        let h = Harness::start(&graph, Some(json!([{ "id": 1 }, { "id": 2 }, { "id": 3 }])));
        h.complete(&h.running("fix"), "ok", 50);
        let second = h.running("fix");
        assert_eq!(second.iteration, Some(1));
        h.fail(&second, 60);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(60)));
        assert_eq!(h.events.run_ends(), vec![failed_on(&h.run_id, 60, &second)]);
    });
}

/// An iteration that fails for its own reason names its own node run: a round whose collect
/// target never ran, and a source over the iteration ceiling.
#[test]
fn an_iteration_own_failure_names_the_iteration() {
    run_test(async {
        // The gate only routes item id 2 to the collect target, so round 0 never runs it.
        let graph = iteration_graph("condition", "fail", 10);
        let h = Harness::start(&graph, Some(json!([{ "id": 1 }])));
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(40)));
        assert_eq!(
            h.events.run_ends(),
            vec![failed_on(&h.run_id, 40, &h.row("iter"))]
        );

        let graph = iteration_graph("agent", "continue", 2);
        let h = Harness::start(&graph, Some(json!([{ "id": 1 }, { "id": 2 }, { "id": 3 }])));
        assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(40)));
        assert_eq!(
            h.events.run_ends(),
            vec![failed_on(&h.run_id, 40, &h.row("iter"))]
        );
    });
}

/// A failure a `continue` iteration absorbs is not a run end; the run's later success is the
/// only announcement.
#[test]
fn an_absorbed_iteration_failure_announces_only_the_final_success() {
    run_test(async {
        let graph = iteration_graph("agent", "continue", 10);
        let h = Harness::start(&graph, Some(json!([{ "id": 1 }, { "id": 2 }])));
        h.fail(&h.running("fix"), 50);
        assert_eq!(h.events.run_ends(), Vec::new());
        h.complete(&h.running("fix"), "second", 60);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Succeeded, Some(60)));
        assert_eq!(h.events.run_ends(), vec![succeeded(&h.run_id, 60)]);
    });
}

/// Cancelling is the user's own action, so it never announces; a late failure of a cancelled
/// attempt cannot end the run again.
#[test]
fn cancelling_announces_nothing() {
    run_test(async {
        let h = Harness::start(AGENT_GRAPH, None);
        let agent = h.running("agent");
        h.clock.set(50);
        assert_eq!(
            h.engine.cancel(&h.run_id).unwrap(),
            CancelWorkflowRunResult::Cancelled
        );
        h.fail(&agent, 60);
        assert_eq!(h.run().status, WorkflowRunStatus::Cancelled);
        assert_eq!(h.events.run_ends(), Vec::new());
    });
}

/// A failure the node's automatic retry covers leaves the run running and announces nothing.
#[test]
fn an_automatically_retried_failure_announces_nothing() {
    run_test(async {
        let graph = AGENT_GRAPH.replace(
            r#""retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0}"#,
            r#""retry":{"enabled":true,"maxRetries":2,"initialDelaySeconds":1}"#,
        );
        let h = Harness::start(&graph, None);
        h.fail(&h.running("agent"), 50);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Running, None));
        assert_eq!(h.events.run_ends(), Vec::new());
    });
}

/// Each resumed end is a new fact keyed by its own finish time, and a failure after a resume
/// names the new attempt, never the attempt that failed the previous end.
#[test]
fn every_end_after_a_resume_is_announced_with_its_own_key() {
    run_test(async {
        let h = Harness::start(AGENT_GRAPH, None);
        let first = h.running("agent");
        h.fail(&first, 50);
        h.clock.set(55);
        h.engine.resume_from_failure(&h.run_id).unwrap();
        let second = h.running("agent");
        assert_ne!(second.id, first.id);
        h.fail(&second, 60);
        h.clock.set(65);
        h.engine.resume_from_failure(&h.run_id).unwrap();
        h.complete(&h.running("agent"), "done", 70);

        let ends = h.events.run_ends();
        assert_eq!(
            ends,
            vec![
                failed_on(&h.run_id, 50, &first),
                failed_on(&h.run_id, 60, &second),
                succeeded(&h.run_id, 70),
            ]
        );
        assert_eq!(h.outcome(), (WorkflowRunStatus::Succeeded, Some(70)));
        // A redelivery of the same end maps to the same key; every later end gets a new one.
        assert_eq!(
            ends.iter()
                .chain(std::iter::once(&ends[2]))
                .map(|ended| super::attention::run_end_attention(ended).key)
                .collect::<Vec<_>>(),
            [
                "run:run-1:50",
                "run:run-1:60",
                "run:run-1:70",
                "run:run-1:70"
            ]
        );
    });
}

/// An iteration settlement against a run a sibling already ended fails its own row but keeps the
/// run's status, error, and `finished_at`, and the engine announces nothing more.
#[test]
fn a_late_iteration_settlement_never_rewrites_an_ended_run() {
    run_test(async {
        let mut graph: Value = serde_json::from_str(&iteration_graph("agent", "fail", 10)).unwrap();
        graph["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"sib","data":{"kind":"agent",
            "agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
            "executor":{"agentCli":"c","modelId":"m"},"prompt":"sib"}}}));
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"start","target":"sib"}));
        let h = Harness::start(&graph.to_string(), Some(json!([{ "id": 1 }])));
        let sibling = h.running("sib");
        h.fail(&sibling, 50);
        let ended = h.run();
        assert_eq!(
            (ended.status, ended.finished_at),
            (WorkflowRunStatus::Failed, Some(50))
        );

        // The member's late failure is absorbed into its round; the ended run is not scheduled.
        let member = h.running("fix");
        h.fail(&member, 60);
        assert_eq!(
            h.repository
                .settle_iteration_round(
                    &h.run_id,
                    "iter",
                    /*round*/ 0,
                    RoundOutcome::Failed {
                        item: json!({ "id": 1 }),
                        error: "agent exploded".to_string(),
                    },
                    IterationRoundContinuation::Fail {
                        error: "agent exploded".to_string(),
                    },
                    /*now*/ 70,
                )
                .unwrap(),
            RunEndingAdvanceResult::Advanced {
                run: RunTransition::Unchanged,
            }
        );
        let after = h.run();
        assert_eq!(
            (after.status, after.error, after.finished_at),
            (ended.status, ended.error, ended.finished_at)
        );
        assert_eq!(h.row("iter").status, WorkflowNodeStatus::Failed);
        assert_eq!(
            h.events.run_ends(),
            vec![failed_on(&h.run_id, 50, &sibling)]
        );
    });
}

/// Builds the backend-composed engine shape the boot sweep runs on, announcing into `events`.
fn boot_engine(
    pool: &RepositoryPool,
    executor: RecordingExecutor,
    events: Arc<RecordingInvalidations>,
) -> Arc<super::engine::ConcreteWorkflowRunEngine> {
    Arc::new(WorkflowRunEngine::with_run_events(
        SqliteWorkflowRunEngineRepository::new(pool.clone()),
        executor,
        UuidWorkflowNodeRunIdGenerator::new(),
        SystemClock,
        events,
    ))
}

/// Starts `graph` on an engine that announces nowhere, standing in for the previous process.
fn started_before_restart(graph: &str) -> (tempfile::TempDir, RepositoryPool, WorkflowRunId) {
    let (temp, pool) = bootstrap();
    let run_id = seeded_pending_run(&temp, &pool, graph);
    WorkflowRunEngine::new(
        SqliteWorkflowRunEngineRepository::new(pool.clone()),
        NoopExecutor,
        SeqGen::default(),
        ClockAt(40),
    )
    .start(&run_id)
    .unwrap();
    (temp, pool, run_id)
}

/// Commits a node's completion the previous process persisted but never scheduled from.
fn completed_before_restart(pool: &RepositoryPool, run_id: &WorkflowRunId, node_id: &str) {
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let row = repository
        .list_node_runs(run_id)
        .unwrap()
        .into_iter()
        .find(|row| row.node_id == node_id)
        .unwrap();
    repository
        .complete_node(
            &row.id,
            Some("done".to_string()),
            /*structured_output*/ None,
            /*stop_reason*/ None,
            vec![],
            /*payload_patch*/ None,
            /*now*/ 45,
        )
        .unwrap();
}

/// Runs ended by the boot sweep — failed as interrupted, or finished by its reconciliation wave —
/// announce nothing; work the sweep dispatched announces its later end from the live engine.
#[test]
fn the_boot_sweep_announces_no_end_but_post_sweep_work_does() {
    run_test(async {
        // Interrupted work fails the run during the sweep.
        let (_temp, pool, run_id) = started_before_restart(TWO_AGENT_GRAPH);
        let events = Arc::new(RecordingInvalidations::default());
        let engine = boot_engine(&pool, RecordingExecutor::default(), events.clone());
        super::recovery::run_workflow_run_boot_sweep(
            &pool,
            &engine,
            &KeyedResourceLocks::new(),
            SystemClock,
        );
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Failed);
        assert_eq!(events.run_ends(), Vec::new());

        // Reconciliation finishes a run whose last completion was committed before the restart.
        let (_temp, pool, run_id) = started_before_restart(AGENT_GRAPH);
        completed_before_restart(&pool, &run_id, "agent");
        let events = Arc::new(RecordingInvalidations::default());
        let engine = boot_engine(&pool, RecordingExecutor::default(), events.clone());
        super::recovery::run_workflow_run_boot_sweep(
            &pool,
            &engine,
            &KeyedResourceLocks::new(),
            SystemClock,
        );
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        assert_eq!(events.run_ends(), Vec::new());

        // Reconciliation dispatches the next node; its completion arrives on the live engine.
        let chain = r#"{"nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"a","data":{"kind":"agent","agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"c","modelId":"m"},"prompt":"a"}}},
            {"id":"b","data":{"kind":"agent","agentConfig":{"retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},"executor":{"agentCli":"c","modelId":"m"},"prompt":"b"}}}
        ],"edges":[{"source":"start","target":"a"},{"source":"a","target":"b"}]}"#;
        let (_temp, pool, run_id) = started_before_restart(chain);
        completed_before_restart(&pool, &run_id, "a");
        let events = Arc::new(RecordingInvalidations::default());
        let executor = RecordingExecutor::default();
        let engine = boot_engine(&pool, executor.clone(), events.clone());
        super::recovery::run_workflow_run_boot_sweep(
            &pool,
            &engine,
            &KeyedResourceLocks::new(),
            SystemClock,
        );
        let dispatched = executor.records();
        assert_eq!(
            dispatched
                .iter()
                .map(|record| record.node_id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
        engine
            .complete_node(
                &run_id,
                &ora_domain::WorkflowNodeRunId::new(&dispatched[0].node_run_id),
                Some("done".to_string()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                vec![],
            )
            .unwrap();
        let run = SqliteWorkflowRunRepository::new(pool)
            .find_run(&run_id)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Succeeded);
        assert_eq!(
            events.run_ends(),
            vec![succeeded(&run_id, run.finished_at.unwrap())]
        );
    });
}

/// A run end handed to the engine by a boot-sweep view is committed silently, while the same end
/// handed to the live engine is announced; this is the path the sweep's debug recovery uses.
#[test]
fn only_a_live_engine_announces_a_handed_over_run_end() {
    run_test(async {
        let (_temp, pool) = bootstrap();
        let events = Arc::new(RecordingInvalidations::default());
        let engine = boot_engine(&pool, RecordingExecutor::default(), events.clone());
        let ended = WorkflowRunEnded {
            run_id: WorkflowRunId::new("run-1"),
            finished_at: 90,
            outcome: WorkflowRunEndOutcome::Failed { failed: None },
        };
        engine
            .for_origin(TransitionOrigin::BootSweep)
            .report_run_end(RunTransition::Ended, ended.clone());
        engine.report_run_end(RunTransition::Unchanged, ended.clone());
        assert_eq!(events.run_ends(), Vec::new());
        engine.report_run_end(RunTransition::Ended, ended.clone());
        assert_eq!(events.run_ends(), vec![ended]);
    });
}

/// The backend bridge turns an announced end into one identity-only attention fact.
#[tokio::test]
async fn the_bridge_publishes_a_run_end_as_an_attention_fact() {
    let hub = AppEventHub::new();
    let mut stream = hub.subscribe();
    assert_eq!(stream.recv().await.unwrap().unwrap(), AppEvent::Ready);

    let bridge = super::engine::WorkflowRunInvalidations::new(hub.publisher());
    bridge.publish_run_ended(&WorkflowRunEnded {
        run_id: WorkflowRunId::new("run-9"),
        finished_at: 120,
        outcome: WorkflowRunEndOutcome::Failed {
            failed: Some(EndingNodeRun {
                node_id: "agent".to_string(),
                node_run_id: ora_domain::WorkflowNodeRunId::new("node-3"),
            }),
        },
    });

    // Closing the hub drains queued facts before the terminal stream error, so a fact published
    // twice or not at all fails here instead of passing or hanging.
    drop(bridge);
    drop(hub);
    let fact = stream.recv().await.unwrap().unwrap();
    assert!(matches!(stream.recv().await, Some(Err(_))));
    assert_eq!(
        fact,
        AppEvent::AttentionRequired(AttentionFact {
            key: "run:run-9:120".to_string(),
            target: AttentionTarget::WorkflowRun {
                run_id: "run-9".to_string(),
                failed: Some(FailedNodeRun {
                    node_id: "agent".to_string(),
                    node_run_id: "node-3".to_string(),
                }),
            },
            kind: AttentionKind::RunFailed,
        })
    );
}
