use super::super::debug::strategy;
use super::super::loop_resume_tests::LOOP_GRAPH;
use super::*;
use ora_contracts::{GetWorkflowDebugAttemptRequest, PreviewWorkflowDebugRequest};
use ora_db::{DatabaseError, DatabaseLocation, workflow_debug::DebugRejection};
use pretty_assertions::assert_eq;
use serde_json::Value;

/// Both schedulers must retain the pool they evaluated, including values local to a Loop round.
#[test]
fn failed_condition_can_preview_a_selector_edit_after_reopen() {
    run_test(async {
        for owner in ["start", "loop"] {
            let start = json!({"id":"start","data":{"kind":"start","inputVariables":[
                {"name":"facts","valueType":"object"}
            ]}});
            let mut graph = if owner == "loop" {
                let mut graph: Value = serde_json::from_str(LOOP_GRAPH).unwrap();
                graph["nodes"][0] = start;
                graph["edges"][1] = json!({"source":"entry","target":"check"});
                graph["edges"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"source":"check","sourceHandle":"yes","target":"writer"}));
                graph
            } else {
                json!({
                    "nodes":[
                        start,
                        {"id":"out","data":{"kind":"output"}}
                    ],
                    "edges":[
                        {"source":"start","target":"check"},
                        {"source":"check","sourceHandle":"yes","target":"out"}
                    ]
                })
            };
            let mut condition = json!({
                "id":"check","data":{"kind":"condition","cases":[
                    {"id":"yes","logic":"and","conditions":[
                        {"variableSelector":["start","facts","missing"],"operator":"equals","value":"seed"}
                    ]}
                ]}
            });
            if owner == "loop" {
                condition["parentId"] = json!("loop");
                condition["data"]["containerId"] = json!("loop");
            }
            graph["nodes"].as_array_mut().unwrap().push(condition);
            let selector = if owner == "loop" {
                json!(["loop", "draft"])
            } else {
                json!(["start", "facts", "answer"])
            };
            let inputs = [("facts".into(), json!({"answer":"seed"}))].into();
            let f = Fixture::with_inputs(Arc::new(NoSessions), &graph.to_string(), inputs);
            let path = f._temp.path().join("repository.sqlite3");
            let failed = f.row("check");
            assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
            assert_eq!(failed.status, WorkflowNodeStatus::Failed);
            assert!(failed.error.as_deref().unwrap().contains("facts.missing"));
            assert_eq!(failed.output, None);

            let reopened = WorkflowDebugStore::new(
                RepositoryPool::new(&DatabaseLocation::path(&path)).unwrap(),
            );
            let selected = GetWorkflowDebugAttemptRequest {
                run_id: f.run_id.to_string(),
                node_run_id: failed.id.to_string(),
            };
            let attempt = reopened.attempt(&selected).unwrap();
            assert_eq!(
                (
                    attempt.status,
                    attempt.input_recorded,
                    attempt.selected_branch,
                    attempt.target.round
                ),
                (
                    ora_contracts::WorkflowNodeStatus::Failed,
                    true,
                    None,
                    (owner == "loop").then_some(1)
                ),
            );
            let request: PreviewWorkflowDebugRequest = serde_json::from_value(json!({
                "runId":f.run_id, "nodeRunId":failed.id, "baseRevision":0,
                "patch":[{"op":"replace","path":"/cases/0/conditions/0/variableSelector",
                          "value":selector}]
            }))
            .unwrap();
            let preview = reopened.preview(&request, strategy::plan).unwrap();
            assert_eq!(preview.impact.predicted_branch.as_deref(), Some("yes"));

            // Reproduce the stored shape of a failed attempt written before evidence capture.
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute(
                "DELETE FROM workflow_debug_documents WHERE node_run_id=?1 AND kind='condition'",
                [failed.id.as_ref()],
            )
            .unwrap();
            db.execute(
                "UPDATE workflow_node_runs SET payload=json_remove(payload,'$.debugCondition') WHERE id=?1",
                [failed.id.as_ref()],
            )
            .unwrap();
            assert!(!reopened.attempt(&selected).unwrap().input_recorded);
            assert!(matches!(
                reopened.preview(&request, strategy::plan),
                Err(DatabaseError::WorkflowDebug(
                    DebugRejection::MissingInputEvidence
                ))
            ));
        }
    });
}
