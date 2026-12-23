use super::*;
use pretty_assertions::assert_eq;

/// Exercises the public snapshot decoder with separate outer and round entry nodes.
fn snapshot() -> Value {
    json!({
        "schemaVersion": 2,
        "nodes": [
            {"id": "start", "data": {"kind": "start"}},
            {"id": "loop", "data": {"kind": "loop", "loopConfig": {
                "maxIterations": 5,
                "variables": [{"name": "draft", "valueType": "string",
                    "initial": {"kind": "constant", "value": ""},
                    "feedback": ["writer", "output"]}],
                "until": {"logic": "and", "conditions": [{
                    "variableSelector": ["writer", "output"],
                    "operator": "equals", "value": "done"
                }]},
                "outputs": [{"name": "result", "variableSelector": ["writer", "output"]}]
            }}},
            {"id": "entry", "parentId": "loop", "data": {"kind": "start", "containerId": "loop"}},
            {"id": "writer", "data": {"kind": "agent", "containerId": "loop", "agentConfig": {
                "executor": {"agentCli": "claude", "modelId": "model"}, "prompt": "Write"
            }}}
        ],
        "edges": [{"source": "start", "target": "loop"}, {"source": "entry", "target": "writer"}]
    })
}

/// Automatic scoped verdict gates require version 8 in either container.
#[test]
fn scoped_task_verdict_requires_v8_in_loop_and_foreach_members() {
    let mut loop_graph = snapshot();
    let agent = &mut loop_graph["nodes"][3]["data"]["agentConfig"];
    agent["schemaVersion"] = json!(5);
    agent["failureBlock"] = json!({"criteria":"checks pass"});
    let foreach_graph = json!({
        "nodes": [
            {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[object]"}]}},
            {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","prs"],"collectSelector":["fix","output"]}}},
            {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":{"schemaVersion":5,"executor":{"agentCli":"c","modelId":"m"},"prompt":"fix","failureBlock":{"criteria":"checks pass"}}}},
            {"id":"out","data":{"kind":"output"}}
        ],
        "edges":[{"source":"start","target":"iter"},{"source":"iter","target":"fix"},{"source":"iter","target":"out"}]
    });
    for mut graph in [loop_graph, foreach_graph] {
        let error = WorkflowGraph::parse(&graph.to_string()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("failureBlock requires agentConfig.schemaVersion 8"),
            "{error}"
        );
        let agent = graph["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|node| node["data"]["kind"] == "agent")
            .unwrap();
        agent["data"]["agentConfig"]["schemaVersion"] = json!(8);
        assert!(WorkflowGraph::parse(&graph.to_string()).is_ok());
        {
            let config = &mut graph["nodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|node| node["data"]["kind"] == "agent")
                .unwrap()["data"]["agentConfig"];
            config["interactive"] = json!(true);
            config["completionSignal"] = json!("agent");
        }
        let error = WorkflowGraph::parse(&graph.to_string()).unwrap_err();
        assert!(error.to_string().contains("schemaVersion 9"), "{error}");
        {
            let config = &mut graph["nodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|node| node["data"]["kind"] == "agent")
                .unwrap()["data"]["agentConfig"];
            config["schemaVersion"] = json!(9);
        }
        assert!(WorkflowGraph::parse(&graph.to_string()).is_ok());
        {
            let config = &mut graph["nodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|node| node["data"]["kind"] == "agent")
                .unwrap()["data"]["agentConfig"];
            config["completionSignal"] = json!("end_turn");
        }
        let error = WorkflowGraph::parse(&graph.to_string()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires completionSignal agent"),
            "{error}"
        );
    }
}

/// Scoped interactive version gating: foreach interactive always requires v9, while interactive
/// without failureBlock preserves legacy missing/3..=8 compatibility, and autoAcceptAgentCompletion
/// keeps its >= 4 gate for 4..=9 graphs.
#[test]
fn scoped_interactive_version_gates_and_legacy_compat() {
    let foreach_with = |agent_config: serde_json::Value| {
        json!({
            "nodes": [
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[string]"}]}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","prs"],"collectSelector":["fix","output"]}}},
                {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":agent_config}},
                {"id":"out","data":{"kind":"output"}}
            ],
            "edges":[{"source":"start","target":"iter"},{"source":"iter","target":"fix"},{"source":"iter","target":"out"}]
        })
    };
    let loop_with = |agent_config: serde_json::Value| {
        let mut graph = snapshot();
        graph["nodes"][3]["data"]["agentConfig"] = agent_config;
        graph
    };

    // foreach + interactive rejects missing and 3..=8, accepts 9 with end_turn or agent + handoff + files.
    let error =
        WorkflowGraph::parse(&foreach_with(json!({"interactive": true})).to_string()).unwrap_err();
    assert!(error.to_string().contains("schemaVersion 9"), "{error}");
    for v in 3..=8 {
        let error = WorkflowGraph::parse(
            &foreach_with(json!({"schemaVersion": v, "interactive": true})).to_string(),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("schemaVersion 9"),
            "v{v}: {error}"
        );
    }
    assert!(
        WorkflowGraph::parse(
            &foreach_with(json!({
                "schemaVersion": 9,
                "interactive": true,
                "completionSignal": "end_turn",
                "handoff": true,
                "completion": {"files": [{"path": "out.md"}]}
            }))
            .to_string()
        )
        .is_ok()
    );
    assert!(
        WorkflowGraph::parse(
            &foreach_with(json!({
                "schemaVersion": 9,
                "interactive": true,
                "completionSignal": "agent",
                "autoAcceptAgentCompletion": true,
                "handoff": true,
                "failureBlock": {"criteria": "tests pass"},
                "completion": {"files": [{"path": "out.md"}]}
            }))
            .to_string()
        )
        .is_ok()
    );

    // Legacy while + interactive (without failureBlock) stays compatible for missing and 3..=9.
    assert!(WorkflowGraph::parse(&loop_with(json!({"interactive": true})).to_string()).is_ok());
    for v in 3..=9 {
        assert!(
            WorkflowGraph::parse(
                &loop_with(json!({"schemaVersion": v, "interactive": true})).to_string()
            )
            .is_ok(),
            "while legacy interactive v{v}"
        );
    }

    // autoAcceptAgentCompletion preserves >= 4 gate and 4..=8 non-interactive / end_turn compat.
    for v in 4..=9 {
        assert!(
            WorkflowGraph::parse(
                &loop_with(json!({
                    "schemaVersion": v,
                    "interactive": false,
                    "completionSignal": "end_turn",
                    "autoAcceptAgentCompletion": true
                }))
                .to_string()
            )
            .is_ok(),
            "autoAccept compat v{v}"
        );
    }
    assert!(
        WorkflowGraph::parse(
            &loop_with(json!({
                "schemaVersion": 3,
                "interactive": false,
                "autoAcceptAgentCompletion": false
            }))
            .to_string()
        )
        .is_err()
    );
    assert!(
        WorkflowGraph::parse(
            &loop_with(json!({
                "interactive": true,
                "autoAcceptAgentCompletion": true
            }))
            .to_string()
        )
        .is_err()
    );
}

/// Scope queries cannot expose child nodes as independently schedulable outer nodes.
#[test]
fn partitions_round_topology() {
    let graph = WorkflowGraph::parse(&snapshot().to_string()).unwrap();
    let (config, body) = graph.loop_body("loop").unwrap();
    assert_eq!(
        (
            graph.node_count(),
            graph.edge_count(),
            body.node_count(),
            body.edge_count()
        ),
        (2, 1, 2, 1)
    );
    assert_eq!(graph.node("writer"), None);
    assert_eq!(
        graph.execution_node("writer").map(|node| node.id.as_str()),
        Some("writer")
    );
    assert_eq!(
        body.start_node().map(|node| node.id.as_str()),
        Some("entry")
    );
    assert_eq!(config.max_iterations, 5);
    assert_eq!(
        config.variables[0].initial,
        super::super::loop_config::LoopInitialValue::Constant(json!(""))
    );
}

/// An unfinished spare child does not become an independent round entry or affect bindings.
#[test]
fn excludes_unused_loop_members() {
    let mut source = snapshot();
    source["nodes"].as_array_mut().unwrap().push(json!({
        "id":"spare", "data":{"kind":"agent", "containerId":"loop", "agentConfig":false}
    }));
    source["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source":"spare","target":"writer"}));
    let source = source.to_string();
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source).unwrap(),
        vec!["spare"]
    );
    let graph = WorkflowGraph::parse(&source).unwrap();
    assert_eq!(graph.loop_body("loop").unwrap().1.node_count(), 2);
    assert_eq!(graph.execution_node("spare"), None);
}

/// Flat snapshots retain their original decoding behavior without a version marker.
#[test]
fn preserves_flat_snapshots() {
    let graph =
        WorkflowGraph::parse(r#"{"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}"#)
            .unwrap();
    assert_eq!((graph.node_count(), graph.edge_count()), (1, 0));
    assert!(graph.loop_body("loop").is_none());
}

/// Outer consumers use exports, and initializers read only upstream outer nodes.
#[test]
fn enforces_binding_visibility() {
    let mut value = snapshot();
    value["nodes"][1]["data"]["loopConfig"]["variables"][0]["initial"] =
        json!({"kind": "variable", "selector": ["start", "input"]});
    value["nodes"].as_array_mut().unwrap().push(json!({
        "id": "output", "data": {"kind": "output", "outputs": [
            {"name": "result", "variableSelector": ["loop", "result"]}
        ]}
    }));
    value["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source": "loop", "target": "output"}));
    assert!(WorkflowGraph::parse(&value.to_string()).is_ok());
    value["nodes"][4]["data"]["outputs"][0]["variableSelector"] = json!(["writer", "output"]);
    assert!(WorkflowGraph::parse(&value.to_string()).is_err());
    for source in ["writer", "output", "loop", "missing"] {
        let mut value = snapshot();
        value["nodes"][1]["data"]["loopConfig"]["variables"][0]["initial"] =
            json!({"kind": "variable", "selector": [source, "output"]});
        assert!(
            WorkflowGraph::parse(&value.to_string()).is_err(),
            "accepted initializer from {source}"
        );
    }
}

/// Both graph levels must remain DAGs; feedback is represented only by explicit bindings.
#[test]
fn rejects_cycles_in_each_scope() {
    for edge in [
        json!({"source": "loop", "target": "start"}),
        json!({"source": "writer", "target": "entry"}),
    ] {
        let mut value = snapshot();
        value["edges"].as_array_mut().unwrap().push(edge);
        assert!(WorkflowGraph::parse(&value.to_string()).is_err());
    }
}

/// Ownership errors are rejected before a child could escape its container lifetime.
#[test]
fn rejects_invalid_ownership_and_cross_scope_edges() {
    for (pointer, replacement) in [
        ("/schemaVersion", json!(1)),
        ("/nodes/2/parentId", json!("other")),
        ("/nodes/2/data/containerId", json!("missing")),
        ("/nodes/2/data/containerId", Value::Null),
        ("/nodes/1/data/containerId", json!("loop")),
        ("/nodes/3/id", json!("start")),
        ("/edges/0/target", json!("writer")),
        ("/edges/1/target", json!("missing")),
        ("/nodes/2/data/kind", json!("agent")),
        ("/nodes/3/data/kind", json!("output")),
    ] {
        let mut value = snapshot();
        let (parent, field) = pointer.rsplit_once('/').unwrap();
        value.pointer_mut(parent).unwrap()[field] = replacement;
        assert!(
            WorkflowGraph::parse(&value.to_string()).is_err(),
            "accepted {pointer}: {value}"
        );
    }
    let mut value = snapshot();
    value["edges"].as_array_mut().unwrap().pop();
    assert!(WorkflowGraph::parse(&value.to_string()).is_err());
}

/// Invalid limits, values, conditions and bindings cannot enter a frozen executable snapshot.
#[test]
fn rejects_invalid_loop_configuration() {
    for (pointer, replacement) in [
        ("/maxIterations", json!(0)),
        ("/maxIterations", json!(101)),
        ("/maxIterations", json!(1.5)),
        ("/variables/0/name", json!("bad.name")),
        ("/variables/0/valueType", json!("unknown")),
        ("/variables/0/initial/value", json!(false)),
        ("/variables/0/feedback", json!(["writer"])),
        ("/until/logic", json!("xor")),
        ("/until/conditions/0/operator", json!("unknown")),
        ("/outputs/0/name", json!(" ")),
        ("/outputs/0/variableSelector", json!([])),
    ] {
        let mut value = snapshot();
        *value["nodes"][1]["data"]["loopConfig"]
            .pointer_mut(pointer)
            .unwrap() = replacement;
        assert!(
            WorkflowGraph::parse(&value.to_string()).is_err(),
            "accepted {pointer}: {value}"
        );
    }
    for field in ["variables", "outputs"] {
        let mut value = snapshot();
        let entries = value["nodes"][1]["data"]["loopConfig"][field]
            .as_array_mut()
            .unwrap();
        entries.push(entries[0].clone());
        assert!(WorkflowGraph::parse(&value.to_string()).is_err());
    }
}

/// Required configuration is explicit, so typos cannot silently change execution behavior.
#[test]
fn rejects_missing_and_unknown_config_fields() {
    for field in ["maxIterations", "variables", "until", "outputs"] {
        let mut value = snapshot();
        value["nodes"][1]["data"]["loopConfig"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            WorkflowGraph::parse(&value.to_string()).is_err(),
            "accepted missing {field}"
        );
    }
    let mut value = snapshot();
    value["nodes"][1]["data"]["loopConfig"]["maxIteration"] = json!(5);
    assert!(WorkflowGraph::parse(&value.to_string()).is_err());
}

/// Both bounds are inclusive and remain executable after graph partitioning.
#[test]
fn accepts_executable_iteration_bounds() {
    for limit in [1, 100] {
        let mut value = snapshot();
        value["nodes"][1]["data"]["loopConfig"]["maxIterations"] = json!(limit);
        let graph = WorkflowGraph::parse(&value.to_string()).unwrap();
        assert_eq!(graph.loop_body("loop").unwrap().0.max_iterations, limit);
        assert_eq!(graph.first_unsupported_node(), None);
    }
}

/// Old snapshots retain failure semantics while explicit policies are strictly decoded.
#[test]
fn parses_loop_max_iterations_behavior() {
    use crate::LoopMaxIterationsBehavior;
    let original = snapshot();
    let graph = WorkflowGraph::parse(&original.to_string()).unwrap();
    assert_eq!(
        graph.loop_body("loop").unwrap().0.max_iterations_behavior,
        LoopMaxIterationsBehavior::Fail
    );
    for (wire, expected) in [
        ("fail", LoopMaxIterationsBehavior::Fail),
        ("succeed", LoopMaxIterationsBehavior::Succeed),
    ] {
        let mut value = original.clone();
        value["nodes"][1]["data"]["loopConfig"]["maxIterationsBehavior"] = json!(wire);
        let graph = WorkflowGraph::parse(&value.to_string()).unwrap();
        assert_eq!(
            graph.loop_body("loop").unwrap().0.max_iterations_behavior,
            expected
        );
    }
    for invalid in [json!("continue"), json!(true), json!(null), json!(0)] {
        let mut value = original.clone();
        value["nodes"][1]["data"]["loopConfig"]["maxIterationsBehavior"] = invalid;
        assert!(WorkflowGraph::parse(&value.to_string()).is_err());
    }
}

/// Generated qualification scenarios must satisfy the real decoder before any Agent is started.
#[test]
fn qualification_generator_obeys_execution_graph_contract() {
    ora_logging::with_trace_logging(|| {
        let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("application crate belongs to the repository");
        let pinned_version = std::fs::read_to_string(repository.join(".deno-version"))
            .expect("repository pins the fixture runtime");
        let runtime_version = std::process::Command::new("deno")
            .arg("--version")
            .output()
            .expect("pinned Deno is available for generator contract tests");
        assert!(runtime_version.status.success());
        assert_eq!(
            String::from_utf8_lossy(&runtime_version.stdout)
                .split_whitespace()
                .nth(1),
            Some(pinned_version.trim())
        );
        let fixture = repository
            .join("scripts")
            .join("workflow-qualification-suite")
            .join("export-graphs.mjs")
            .canonicalize()
            .expect("generator fixture export exists");
        let generated = std::process::Command::new("deno")
            .args(["run", "--no-config", "--no-lock"])
            .arg(fixture)
            .output()
            .expect("generate qualification graphs without opening a database");
        assert!(
            generated.status.success(),
            "generator failed: {}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let scenarios: Vec<Value> = serde_json::from_slice(&generated.stdout)
            .expect("fixture export returns the complete generated scenario array");
        // 100 scenarios (W01-W100), the endurance stress workflow (W101), and the super-long
        // endurance batch (W102-W112) all owe decoder-level compliance before any Agent runs.
        assert_eq!(
            scenarios
                .iter()
                .map(|scenario| scenario["index"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            (1..=112).collect::<Vec<_>>()
        );
        for scenario in scenarios {
            let index = &scenario["index"];
            let source = scenario["graph"].to_string();
            let graph = WorkflowGraph::parse(&source).unwrap_or_else(|error| {
                panic!("generated scenario {index} fails the decoder: {error}")
            });
            assert_eq!(
                (
                    graph
                        .execution_scopes()
                        .into_iter()
                        .map(WorkflowGraph::node_count)
                        .sum::<usize>(),
                    WorkflowGraph::unused_node_ids(&source).unwrap(),
                    graph.first_unsupported_node().is_none(),
                ),
                (
                    scenario["graph"]["nodes"].as_array().unwrap().len(),
                    Vec::<String>::new(),
                    true,
                ),
                "generated scenario {index} must retain its complete executable graph"
            );
        }
    });
}

/// Outer aggregators can select a Loop's named outputs during parse and resolve their values.
#[test]
fn outer_aggregator_resolves_loop_named_output() {
    let mut value = snapshot();
    value["nodes"].as_array_mut().unwrap().push(json!({
        "id": "agg",
        "data": {
            "kind": "aggregator",
            "aggregatorConfig": { "variables": [["loop", "result"]] }
        }
    }));
    value["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source": "loop", "target": "agg"}));

    let graph = WorkflowGraph::parse(&value.to_string()).unwrap();
    let mut pool = super::super::variable_pool::WorkflowVariablePool::from_graph(&graph);
    assert_eq!(pool.catalog.get("loop.result").unwrap().value_type, "any");
    assert_eq!(pool.catalog.get("agg.output").unwrap().value_type, "any");

    pool.set("loop.result", "loop", json!("final-answer"))
        .unwrap();
    let config = graph
        .node("agg")
        .unwrap()
        .aggregator_config
        .as_ref()
        .unwrap();
    assert_eq!(config.select_output(&pool).unwrap(), json!("final-answer"));
}

/// A Loop named output literally called `output` retains its base `string` declaration type.
#[test]
fn loop_named_output_called_output_keeps_string_type() {
    let mut value = snapshot();
    value["nodes"][1]["data"]["loopConfig"]["outputs"] =
        json!([{"name": "output", "variableSelector": ["writer", "output"]}]);
    value["nodes"].as_array_mut().unwrap().extend([
        json!({
            "id": "other",
            "data": {"kind": "agent", "agentConfig": {
                "executor": {"agentCli": "claude", "modelId": "model"}, "prompt": "Other"
            }}
        }),
        json!({
            "id": "agg",
            "data": {
                "kind": "aggregator",
                "aggregatorConfig": { "variables": [["loop", "output"], ["other", "output"]] }
            }
        }),
    ]);
    value["edges"].as_array_mut().unwrap().extend([
        json!({"source": "start", "target": "other"}),
        json!({"source": "loop", "target": "agg"}),
        json!({"source": "other", "target": "agg"}),
    ]);

    let graph = WorkflowGraph::parse(&value.to_string()).unwrap();
    let pool = super::super::variable_pool::WorkflowVariablePool::from_graph(&graph);
    assert_eq!(
        pool.catalog.get("loop.output").unwrap().value_type,
        "string"
    );
    assert_eq!(pool.catalog.get("agg.output").unwrap().value_type, "string");

    // Mixing `loop.output` (string) with a numeric global must still be rejected as a type mismatch.
    value["globalVariables"] = json!([{"name": "env.count", "valueType": "number", "value": 1}]);
    value["nodes"][5]["data"]["aggregatorConfig"]["variables"] =
        json!([["loop", "output"], ["env", "count"]]);
    let error = WorkflowGraph::parse(&value.to_string()).unwrap_err();
    assert!(
        matches!(error, GraphError::InvalidAggregator { ref node_id, .. } if node_id == "agg"),
        "expected aggregator type mismatch, got {error:?}"
    );
}
