use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

/// Exchange metadata stays outside the scope-local graph parsed by the scheduler.
#[test]
fn decodes_v3_envelope_without_changing_the_inner_graph_version() {
    let graph = json!({
        "schemaVersion": 2,
        "nodes": [
            {"id":"start","data":{"kind":"start"}},
            {"id":"out","data":{"kind":"output"}}
        ],
        "edges": [{"source":"start","target":"out"}]
    });
    let wrapped = json!({
        "schemaVersion":3, "name":"Imported", "description":"Exchange description",
        "graph":graph,
    });
    let parsed = WorkflowGraph::parse(&wrapped.to_string()).unwrap();
    assert_eq!(project(&wrapped.to_string()).unwrap().graph, graph);
    assert_eq!(parsed.incoming_edges("out")[0].source, "start");

    let mut ambiguous = wrapped;
    ambiguous["nodes"] = json!([]);
    assert!(WorkflowGraph::parse(&ambiguous.to_string()).is_err());
    assert!(WorkflowGraph::parse(r#"{"schemaVersion":3}"#).is_err());
    assert!(
        WorkflowGraph::parse(
            r#"{"nodes":[{"id":"only","data":{"kind":"agent","failureStrategy":"failBranch"}}],"edges":[]}"#
        )
        .is_err()
    );
}

/// Requiring a routed edge keeps drafts with incomplete or unsupported routing from publishing.
#[test]
fn validates_failure_strategy_against_its_node_and_connected_edges() {
    let mut document = json!({"schemaVersion":3,"graph":{
        "nodes": [
            {"id":"start","data":{"kind":"start"}},
            {"id":"worker","data":{"kind":"agent","failureStrategy":"failBranch"}},
            {"id":"fallback","data":{"kind":"agent"}}
        ],
        "edges": [
            {"source":"start","target":"worker"},
            {"source":"worker","target":"fallback","sourceHandle":"fail"}
        ]
    }});
    assert!(WorkflowGraph::parse(&document.to_string()).is_ok());
    document["graph"]["edges"][1]["sourceHandle"] = json!("source");
    assert!(WorkflowGraph::parse(&document.to_string()).is_err());
    document["graph"]["edges"][1]["sourceHandle"] = json!("fail");
    for strategy in ["defaultValue", "fail"] {
        document["graph"]["nodes"][1]["data"]["failureStrategy"] = json!(strategy);
        assert!(WorkflowGraph::parse(&document.to_string()).is_err());
    }
    document["graph"]["nodes"][1]["data"] = json!({"kind":"output","failureStrategy":"failBranch"});
    assert!(WorkflowGraph::parse(&document.to_string()).is_err());
}

/// Region membership must be derived after pruning, including edges from spare members.
#[test]
fn excludes_unused_iteration_members_and_revalidates_reconnected_nodes() {
    let mut source = json!({"nodes":[
        {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[string]"}]}},
        {"id":"iter","data":{"kind":"iteration","iterationConfig":{
            "iteratorSelector":["start","items"],"collectSelector":["fix","output"]
        }}},
        {"id":"fix","parentId":"iter","data":{"kind":"agent"}},
        {"id":"spare","parentId":"iter","data":{"kind":"agent","agentConfig":false}},
        {"id":"out","data":{"kind":"output"}}
    ],"edges":[
        {"source":"start","target":"iter"},
        {"source":"iter","target":"fix"},
        {"source":"iter","target":"out"},
        {"source":"spare","target":"fix"}
    ]});
    let graph = WorkflowGraph::parse(&source.to_string()).unwrap();
    assert_eq!(graph.region("iter").unwrap().member_ids, vec!["fix"]);
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source.to_string()).unwrap(),
        vec!["spare"]
    );
    source["edges"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source":"iter","target":"spare"}));
    assert!(WorkflowGraph::parse(&source.to_string()).is_err());
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source.to_string()).unwrap(),
        Vec::<String>::new()
    );
}

/// Spare configurations and cycles must not enter the executable graph or block a join.
#[test]
fn excludes_spare_chains_and_their_incoming_join_edges() {
    let source = json!({"nodes": [
        {"id":"start","data":{"kind":"start"}},
        {"id":"out","data":{"kind":"output"}},
        {"id":"spare","data":{"kind":"agent","agentConfig":"unfinished"}},
        {"id":"other","data":{"kind":"condition","cases":"unfinished"}}
    ], "edges": [
        {"source":"start","target":"out"},
        {"source":"spare","target":"other"},
        {"source":"other","target":"spare"},
        {"source":"spare","target":"out"}
    ]})
    .to_string();
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source).unwrap(),
        vec!["other", "spare"]
    );
    let graph = WorkflowGraph::parse(&source).unwrap();
    assert_eq!(
        graph
            .nodes()
            .map(|node| node.id.as_str())
            .collect::<Vec<_>>(),
        vec!["start", "out"]
    );
    assert_eq!(
        graph
            .incoming_edges("out")
            .into_iter()
            .map(|edge| edge.source)
            .collect::<Vec<_>>(),
        vec!["start"]
    );
}

/// Membership analysis does not parse unused Loop configuration or its body.
#[test]
fn excludes_an_entire_unused_container() {
    let source = json!({"schemaVersion":2,"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"loop","data":{"kind":"loop"}},
        {"id":"entry","data":{"kind":"start","containerId":"loop"}},
        {"id":"agent","data":{"kind":"agent","containerId":"loop","agentConfig":false}}
    ],"edges":[{"source":"entry","target":"agent"}]})
    .to_string();
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source).unwrap(),
        vec!["agent", "entry", "loop"]
    );
    assert_eq!(WorkflowGraph::parse(&source).unwrap().nodes().count(), 1);
}

/// References to spare output fail before any consumer prepares runtime dependencies.
#[test]
fn rejects_active_prompt_referencing_unused_output() {
    let source = json!({"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"agent","data":{"kind":"agent","agentConfig":{"prompt":"{{#spare.text#}}"}}},
        {"id":"spare","data":{"kind":"agent"}}
    ],"edges":[{"source":"start","target":"agent"}]})
    .to_string();
    assert_eq!(
        WorkflowGraph::parse(&source).unwrap_err(),
        GraphError::InvalidNode {
            reason: "variable references unused node spare".into(),
        }
    );
}

/// Condition comparison values may name unused producers and must fail the same way.
#[test]
fn rejects_active_condition_value_referencing_unused_output() {
    let source = json!({"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"c","data":{"kind":"condition","cases":[
            {"id":"ok","logic":"and","conditions":[
                {"variableSelector":["start","input"],"operator":"equals","value":"{{#spare.text#}}"}
            ]}
        ]}},
        {"id":"spare","data":{"kind":"agent"}}
    ],"edges":[{"source":"start","target":"c"}]})
    .to_string();
    assert_eq!(
        WorkflowGraph::parse(&source).unwrap_err(),
        GraphError::InvalidNode {
            reason: "variable references unused node spare".into(),
        }
    );
}

/// Filtering cannot hide dangling edges even when their source is unused.
#[test]
fn rejects_invalid_document_structure_before_filtering() {
    let source = json!({"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"spare","data":{"kind":"agent"}}
    ],"edges":[{"source":"spare","target":"missing"}]})
    .to_string();
    assert_eq!(
        WorkflowGraph::parse(&source).unwrap_err(),
        GraphError::DanglingEdge {
            node_id: "missing".into()
        }
    );
}

/// Dormant containers still own their boundaries; filtering must not conceal invalid ownership.
#[test]
fn rejects_invalid_ownership_and_cross_scope_edges_on_spare_nodes() {
    let mut source = json!({"schemaVersion":2,"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"loop","data":{"kind":"loop"}},
        {"id":"spare","data":{"kind":"agent","containerId":"loop"}}
    ],"edges":[{"source":"spare","target":"start"}]});
    assert_eq!(
        WorkflowGraph::parse(&source.to_string()).unwrap_err(),
        GraphError::InvalidRegion {
            node_id: "spare".into(),
            reason: "edge crosses a container boundary".into(),
        }
    );
    source["edges"] = json!([]);
    source["nodes"][2]["data"]["containerId"] = Value::Null;
    assert_eq!(
        WorkflowGraph::parse(&source.to_string()).unwrap_err(),
        GraphError::InvalidNode {
            reason: "containerId must be a non-empty string".into(),
        }
    );
}

/// An unrecognized kind is not reported as a spare node the author chose to keep.
#[test]
fn unrecognized_kinds_are_separate_from_spare_nodes() {
    let source = json!({"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"spare","data":{"kind":"agent"}},
        {"id":"weird","data":{"kind":"hologram"}}
    ],"edges":[]});
    assert_eq!(
        WorkflowGraph::authoring_participation(&source.to_string()).unwrap(),
        AuthoringParticipation {
            unused_node_ids: vec!["spare".into()],
            unrecognized_nodes: vec![UnrecognizedAuthoringNode {
                node_id: "weird".into(),
                kind: "hologram".into(),
            }],
        }
    );
    // Execution still treats the dropped kind as unused so a reference to it fails closed.
    assert_eq!(
        WorkflowGraph::unused_node_ids(&source.to_string()).unwrap(),
        vec!["spare".to_string(), "weird".to_string()]
    );
}
