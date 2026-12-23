//! Scoped task-verdict repeated-park and subsequent technical auto-retry evidence (V07).

use super::retry_tests::{Harness, agent, graph, retry};
use ora_application::{
    NodeAutoRetry, NodeFailure, NodeFailureKind, WorkflowRunEngineRepository,
    retry_chain_from_payload,
};
use ora_domain::{WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRunStatus};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Builds a foreach or while graph whose scoped Agent has both `failureBlock` and technical retry.
fn scoped_retry_graph(is_while: bool) -> String {
    let mut node = agent("worker", retry(true, 1, 0));
    node["parentId"] = json!("container");
    node["data"]["agentConfig"]["schemaVersion"] = json!(8);
    node["data"]["agentConfig"]["failureBlock"] = json!({"criteria": "checks pass"});
    if is_while {
        node["data"]["containerId"] = json!("container");
        let mut doc: Value = serde_json::from_str(&graph(
            vec![
                json!({"id": "start", "data": {"kind": "start"}}),
                json!({"id": "container", "data": {"kind": "loop", "loopConfig": {
                    "maxIterations": 1,
                    "maxIterationsBehavior": "succeed",
                    "variables": [{"name": "draft", "valueType": "string",
                        "initial": {"kind": "constant", "value": "seed"}, "feedback": ["worker", "output"]}],
                    "until": {"logic": "and", "conditions": [
                        {"variableSelector": ["worker", "output"], "operator": "equals", "value": "done"}
                    ]},
                    "outputs": [{"name": "result", "variableSelector": ["worker", "output"]}]
                }}}),
                json!({"id": "entry", "parentId": "container", "data": {"kind": "start", "containerId": "container"}}),
                node,
            ],
            &[("start", "container"), ("entry", "worker")],
        ))
        .unwrap();
        doc["schemaVersion"] = json!(2);
        return doc.to_string();
    }
    graph(
        vec![
            json!({"id": "start", "data": {"kind": "start", "inputVariables": [
                {"name": "items", "valueType": "array[string]"}
            ]}}),
            json!({"id": "container", "data": {"kind": "iteration", "iterationConfig": {
                "iteratorSelector": ["start", "items"],
                "collectSelector": ["worker", "output"],
                "errorStrategy": "fail",
                "maxIterations": 1
            }}}),
            node,
        ],
        &[("start", "container"), ("container", "worker")],
    )
}

/// Starts a scoped harness run for either foreach or while.
fn start_scoped(is_while: bool) -> Harness {
    let raw = scoped_retry_graph(is_while);
    if is_while {
        return Harness::start(&raw);
    }
    let h = Harness::pending(&raw);
    h.repository()
        .update_run_input(
            &h.run_id,
            Some("kickoff".to_string()),
            BTreeMap::from([("items".to_string(), json!(["first"]))]),
            35,
        )
        .unwrap();
    h.engine.start(&h.run_id).unwrap();
    h
}

/// Exhausted technical budget -> semantic park -> manual retry (budget reset) -> park again ->
/// manual retry with hint -> technical failure auto-retry preserves the same position, full retry
/// chain, reset technical budget, and manual additional prompt in both foreach and while (V07).
#[test]
fn scoped_repeated_park_then_technical_retry_preserves_chain_budget_and_prompt() {
    for is_while in [false, true] {
        let h = start_scoped(is_while);
        let first = h.running("worker");
        let repository = h.repository();

        // Exhaust the 1/1 technical retry budget before the first semantic park so we prove
        // manual retry genuinely resets the budget rather than carrying an unused budget forward.
        h.fail_with(
            &first.id,
            NodeFailure::new(NodeFailureKind::StructuredOutput, "initial bad json")
                .with_output(Some("bad-0".to_string())),
            80,
        );
        let first_auto = h.running("worker");
        assert_ne!(first_auto.id, first.id);
        assert_eq!(
            NodeAutoRetry::from_payload(first_auto.payload.as_deref()),
            Some(NodeAutoRetry {
                retry: 1,
                max_retries: 1
            })
        );
        h.wake(&first_auto.id, 90);
        repository
            .park_node_run(
                &first_auto.id,
                &json!({
                    "taskVerdict": {"status": "failed", "reason": "first miss"},
                    "blockedOutcome": {
                        "output": "cand-1",
                        "outputContractSatisfied": true,
                        "stopReason": "end_turn",
                        "fileChanges": []
                    }
                }),
                100,
            )
            .unwrap();

        let second_id = WorkflowNodeRunId::new("manual-retry-1");
        let second = repository
            .retry_blocked_agent(
                &h.run_id,
                &first_auto.id,
                &second_id,
                Some("manual hint 1"),
                200,
            )
            .unwrap()
            .unwrap();
        h.engine.dispatch_blocked_retry(&h.run_id, &second).unwrap();
        assert_eq!(
            (&second.scope_id, second.iteration),
            (&first.scope_id, first.iteration)
        );
        assert_eq!(NodeAutoRetry::from_payload(second.payload.as_deref()), None);
        assert_eq!(
            retry_chain_from_payload(second.payload.as_deref()),
            vec![first.id.to_string(), first_auto.id.to_string()]
        );

        // Park the manual retry a second time before retrying again with a new hint.
        repository
            .park_node_run(
                &second.id,
                &json!({
                    "taskVerdict": {"status": "failed", "reason": "second miss"},
                    "blockedOutcome": {
                        "output": "cand-2",
                        "outputContractSatisfied": true,
                        "stopReason": "end_turn",
                        "fileChanges": []
                    }
                }),
                300,
            )
            .unwrap();

        let third_id = WorkflowNodeRunId::new("manual-retry-2");
        let third = repository
            .retry_blocked_agent(&h.run_id, &second.id, &third_id, Some("manual hint 2"), 400)
            .unwrap()
            .unwrap();
        h.engine.dispatch_blocked_retry(&h.run_id, &third).unwrap();
        assert_eq!(NodeAutoRetry::from_payload(third.payload.as_deref()), None);
        assert_eq!(
            retry_chain_from_payload(third.payload.as_deref()),
            vec![
                first.id.to_string(),
                first_auto.id.to_string(),
                second.id.to_string()
            ]
        );
        let third_payload: Value = serde_json::from_str(third.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            third_payload["taskRetryAdditionalPrompt"],
            json!("manual hint 2")
        );

        // Now hit a technical structured-output failure on the third attempt; automatic retry must fire.
        h.fail_with(
            &third.id,
            NodeFailure::new(NodeFailureKind::StructuredOutput, "reply is not JSON")
                .with_output(Some("plain text".to_string())),
            500,
        );
        let fourth = h.running("worker");
        assert_ne!(fourth.id, third.id);
        assert_eq!(
            (&fourth.scope_id, fourth.iteration),
            (&first.scope_id, first.iteration)
        );
        assert_eq!(
            NodeAutoRetry::from_payload(fourth.payload.as_deref()),
            Some(NodeAutoRetry {
                retry: 1,
                max_retries: 1
            })
        );
        assert_eq!(
            retry_chain_from_payload(fourth.payload.as_deref()),
            vec![
                first.id.to_string(),
                first_auto.id.to_string(),
                second.id.to_string(),
                third.id.to_string()
            ]
        );

        let fourth_payload: Value =
            serde_json::from_str(fourth.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            fourth_payload["taskRetryAdditionalPrompt"],
            json!("manual hint 2")
        );

        h.wake(&fourth.id, 1_500);
        let prompt = h.prompt_for("worker");
        assert!(prompt.contains("Previous attempt"), "{prompt}");

        h.complete(&fourth.id, "done", 2_000);
        assert_eq!(h.run().status, WorkflowRunStatus::Succeeded);
        let final_row = repository.find_node_run_by_id(&fourth.id).unwrap().unwrap();
        assert_eq!(final_row.status, WorkflowNodeStatus::Succeeded);
    }
}
