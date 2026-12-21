//! Direct scheduler evidence for independent branches during a parked task retry.

use super::test_fixture::{RecordingExecutor, TWO_AGENT_GRAPH, bootstrap, started_run_with};
use ora_application::WorkflowRunEngineRepository;
use ora_db::SqliteWorkflowRunEngineRepository;
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus};
use pretty_assertions::assert_eq;
use serde_json::json;

/// A parked gate permits a sibling's actual successor dispatch, which a retry cannot duplicate.
#[test]
fn task_verdict_retry_preserves_independent_in_flight_executor_dispatch() {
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
    let recording = RecordingExecutor::default();
    let (run, rows, engine) = started_run_with(&temp, &pool, &graph.to_string(), recording.clone());
    let blocked = rows.iter().find(|row| row.node_id == "l").unwrap();
    let sibling = rows.iter().find(|row| row.node_id == "r").unwrap();
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    repository.park_node_run(&blocked.id, &json!({
        "taskVerdict":{"status":"failed","reason":"checks failed"},
        "blockedOutcome":{"output":"candidate","outputContractSatisfied":true,"stopReason":"end_turn","fileChanges":[]}
    }), 50).unwrap();
    assert_eq!(
        repository
            .find_node_run_by_id(&blocked.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Pending
    );
    assert!(
        !recording
            .records()
            .iter()
            .any(|record| record.node_id == "successor")
    );
    engine
        .complete_node(
            &run,
            &sibling.id,
            Some("independent output".into()),
            None,
            None,
            vec![],
        )
        .unwrap();
    let dispatched = recording
        .records()
        .into_iter()
        .find(|record| record.node_id == "successor")
        .unwrap();
    let successor_id = WorkflowNodeRunId::new(&dispatched.node_run_id);
    assert_eq!(
        repository
            .find_node_run_by_id(&successor_id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Running
    );
    assert_eq!(
        dispatched.variable_pool.values["r.output"],
        json!("independent output")
    );

    let replacement = repository
        .retry_blocked_agent(
            &run,
            &blocked.id,
            &WorkflowNodeRunId::new("replacement"),
            Some("retry"),
            60,
        )
        .unwrap()
        .unwrap();
    engine.dispatch_blocked_retry(&run, &replacement).unwrap();
    let records = recording.records();
    assert_eq!(
        records
            .iter()
            .filter(|record| record.node_id == "successor")
            .collect::<Vec<_>>(),
        vec![&dispatched]
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.node_id == "r")
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.node_id == "l")
            .count(),
        2
    );
    assert_eq!(
        repository
            .find_node_run_by_id(&successor_id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Running
    );
    engine
        .complete_node(&run, &successor_id, Some("done".into()), None, None, vec![])
        .unwrap();
    assert_eq!(
        repository
            .find_node_run_by_id(&successor_id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Succeeded
    );
    assert_eq!(
        repository
            .find_node_run_by_id(&replacement.id)
            .unwrap()
            .unwrap()
            .status,
        WorkflowNodeStatus::Running
    );
    assert_eq!(recording.records(), records);
}
