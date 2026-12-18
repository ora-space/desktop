//! The terminal paths reached inside a scheduling wave or a container's own settlement, where no
//! callback names the failing node run (ADR "workflow run end attention" background 1).

use super::super::loop_exit_tests::{PendingCleanup, graph as loop_exit_graph};
use super::*;
use ora_application::WorkflowRunPayload;
use pretty_assertions::assert_eq;
use std::sync::atomic::AtomicUsize;

/// An agent whose failures stand at once, optionally inside `container`.
fn agent(id: &str, container: Option<&str>) -> Value {
    let mut node = json!({"id":id,"data":{"kind":"agent","agentConfig":{
        "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":0},
        "executor":{"agentCli":"c","modelId":"m"},"prompt":"work"}}});
    if let Some(container) = container {
        node["data"]["containerId"] = json!(container);
    }
    node
}

/// `writer -> check`, where answering `done` leaves `skipped` unexecuted and its output
/// unassigned, then runs `tail`: the way a running graph meets a value it cannot resolve.
fn unassigned_input_graph(tail: Value) -> String {
    let mut nodes = vec![
        json!({"id":"start","data":{"kind":"start"}}),
        agent("writer", None),
        json!({"id":"check","data":{"kind":"condition","cases":[{"id":"done","logic":"and",
            "conditions":[{"variableSelector":["writer","output"],"operator":"equals","value":"done"}]}]}}),
        agent("skipped", None),
    ];
    nodes.extend(tail.as_array().unwrap().iter().cloned());
    json!({"schemaVersion":2,"nodes":nodes,"edges":[
        {"source":"start","target":"writer"},{"source":"writer","target":"check"},
        {"source":"check","sourceHandle":"done","target":"tail"},
        {"source":"check","sourceHandle":"else","target":"skipped"},
        {"source":"skipped","target":"tail"}
    ]})
    .to_string()
}

/// Asserts the run failed at `at` and announced exactly one end, naming the row of `node_id`.
fn assert_failed_on(h: &Harness, at: i64, node_id: &str) {
    assert_eq!(h.outcome(), (WorkflowRunStatus::Failed, Some(at)));
    assert_eq!(
        h.events.run_ends(),
        vec![failed_on(&h.run_id, at, &h.row(node_id))]
    );
}

/// A swift node fails inside the wave that started it, so no callback carries its identity.
#[test]
fn a_swift_node_failure_names_that_node() {
    run_test(async {
        let h = Harness::start(
            &unassigned_input_graph(json!([{"id":"tail","data":{"kind":"output","outputs":[
                {"name":"result","variableSelector":["skipped","output"]}
            ]}}])),
            None,
        );
        h.complete(&h.running("writer"), "done", 50);
        assert_failed_on(&h, 50, "tail");
    });
}

/// A Loop whose carried variable cannot be initialized never starts a round, so it has no member
/// to blame.
#[test]
fn a_loop_that_cannot_start_a_round_names_itself() {
    run_test(async {
        let h = Harness::start(
            &unassigned_input_graph(json!([
                {"id":"tail","data":{"kind":"loop","loopConfig":{
                    "maxIterations":2,
                    "variables":[{"name":"value","valueType":"string",
                        "initial":{"kind":"variable","selector":["skipped","output"]},
                        "feedback":["body","output"]}],
                    "until":{"logic":"and","conditions":[]},"outputs":[]
                }}},
                {"id":"entry","data":{"kind":"start","containerId":"tail"}},
                agent("body", Some("tail"))
            ]))
            .replace(
                r#""edges":["#,
                r#""edges":[{"source":"entry","target":"body"},"#,
            ),
            None,
        );
        h.complete(&h.running("writer"), "done", 50);
        assert_failed_on(&h, 50, "tail");
    });
}

/// A control node inside a Loop body fails on the round's own pool and names itself, not the Loop.
#[test]
fn a_loop_body_control_failure_names_that_member() {
    run_test(async {
        let mut graph: Value = serde_json::from_str(&loop_exit_graph(/*parallel*/ false)).unwrap();
        graph["nodes"].as_array_mut().unwrap().push(
            json!({"id":"broken","data":{"kind":"condition","containerId":"loop","cases":[
                {"id":"never","logic":"and","conditions":[
                    {"variableSelector":["again","output"],"operator":"equals","value":"x"}]}]}}),
        );
        // `done` reaches the control node, whose input only the branch not taken assigns.
        let edges = graph["edges"].as_array_mut().unwrap();
        for edge in edges.iter_mut() {
            if edge["target"] == "exit" {
                edge["target"] = json!("broken");
            }
        }
        edges.push(json!({"source":"again","target":"broken"}));
        edges.push(json!({"source":"broken","sourceHandle":"else","target":"exit"}));

        let h = Harness::start(&graph.to_string(), None);
        h.complete(&h.running("writer"), "done", 50);
        assert_failed_on(&h, 50, "broken");
    });
}

/// A reached break whose result cannot be resolved, and one whose cleanup fails, both end the run
/// through the Loop's own settlement.
#[test]
fn a_failed_loop_exit_names_the_loop() {
    run_test(async {
        let mut unresolved: Value =
            serde_json::from_str(&loop_exit_graph(/*parallel*/ false)).unwrap();
        unresolved["nodes"][1]["data"]["loopConfig"]["outputs"][0]["variableSelector"] =
            json!(["again", "output"]);
        let h = Harness::start(&unresolved.to_string(), None);
        h.complete(&h.running("writer"), "done", 50);
        assert_failed_on(&h, 50, "loop");

        let h = Harness::start_with(
            &loop_exit_graph(/*parallel*/ false),
            None,
            PendingCleanup,
            Arc::new(OriginScriptExecutionGate),
        );
        let (parent, writer) = (h.running("loop"), h.running("writer"));
        h.complete(&writer, "done", 50);
        assert_eq!(h.outcome(), (WorkflowRunStatus::Running, None));
        assert_eq!(h.events.run_ends(), Vec::new());
        h.clock.set(60);
        // A redelivered acknowledgement finds the round settled and announces nothing more.
        for _ in 0..2 {
            h.engine
                .finish_loop_exit(
                    &h.run_id,
                    &parent.id,
                    &writer.scope_id,
                    Err("session stop failed".to_string()),
                )
                .unwrap();
        }
        assert_failed_on(&h, 60, "loop");
    });
}

/// Passes the run-level check of both scheduling waves (the Start node's and the script's) and
/// refuses the attempt itself, as when a script's confirmation is withdrawn in between. Refusing
/// any earlier would fail the run without naming a node.
#[derive(Default)]
struct RefusesOnlyTheAttempt(AtomicUsize);

impl ScriptExecutionGate for RefusesOnlyTheAttempt {
    fn check_dispatch(
        &self,
        _context: &ExecutionContext,
        _node: &WorkflowGraphNode,
    ) -> Result<(), Box<NodeFailure>> {
        match self.0.fetch_add(1, Ordering::SeqCst) {
            0 | 1 => Ok(()),
            _ => Err(Box::new(NodeFailure::new(
                NodeFailureKind::Session,
                "confirmation withdrawn",
            ))),
        }
    }
}

/// The per-attempt dispatch refusal fails one node run, so unlike the run-level gate it names it.
#[test]
fn a_refused_attempt_names_that_attempt() {
    run_test(async {
        let h = Harness::start_with(
            SCRIPT_GRAPH,
            None,
            NoopExecutor,
            Arc::new(RefusesOnlyTheAttempt::default()),
        );
        assert_failed_on(&h, 40, "s1");
    });
}

/// A ledger whose last round is already settled as failed, on an Iteration still running, is
/// replayed into the Iteration's own failure.
#[test]
fn a_replayed_failed_round_names_the_iteration() {
    run_test(async {
        let graph = iteration_graph("agent", "fail", 10);
        let h = Harness::start(&graph, Some(json!([{ "id": 1 }])));
        h.repository
            .fail_node(
                &h.running("fix").id,
                NodeFailure::new(NodeFailureKind::Session, "agent exploded"),
                FailurePropagation::Composite,
                /*now*/ 50,
            )
            .unwrap();
        // Continuing with no started rows records the failed round and leaves the Iteration
        // running: the state the replay exists for.
        h.repository
            .settle_iteration_round(
                &h.run_id,
                "iter",
                /*round*/ 0,
                RoundOutcome::Failed {
                    item: json!({ "id": 1 }),
                    error: "agent exploded".to_string(),
                },
                IterationRoundContinuation::StartNextRound {
                    round: 1,
                    item: json!({ "id": 1 }),
                    node_runs: Vec::new(),
                    member_ids: vec!["agent".into()],
                },
                /*now*/ 50,
            )
            .unwrap();
        assert_eq!(h.outcome(), (WorkflowRunStatus::Running, None));
        h.clock.set(60);
        h.engine.resume(&h.run_id).unwrap();
        assert_failed_on(&h, 60, "iter");
    });
}

/// An Iteration absorbs the interruption of its member, so the sweep keeps the run alive and only
/// its reconciliation wave settles the round into the run's failure: still the sweep's own end.
#[test]
fn an_interruption_an_iteration_absorbed_then_failed_on_announces_nothing() {
    run_test(async {
        let h = Harness::start(
            &iteration_graph("agent", "fail", 10),
            Some(json!([{ "id": 1 }, { "id": 2 }])),
        );
        let events = Arc::new(RecordingInvalidations::default());
        let engine = boot_engine(&h.pool, RecordingExecutor::default(), events.clone());
        super::super::recovery::run_workflow_run_boot_sweep(
            &h.pool,
            &engine,
            &KeyedResourceLocks::new(),
            SystemClock,
        );
        assert_eq!(h.run().status, WorkflowRunStatus::Failed);
        // The failed round is on the ledger, so the Iteration settled it rather than the sweep
        // failing the run outright.
        let payload: WorkflowRunPayload = serde_json::from_str(&h.run().payload.unwrap()).unwrap();
        assert!(matches!(
            payload.iteration_ledger["iter"].get(&0),
            Some(RoundOutcome::Failed { .. })
        ));
        assert_eq!(events.run_ends(), Vec::new());
    });
}
