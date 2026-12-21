//! Live root Condition proofs used solely by the run-level script admission projection.

use super::*;
use ora_application::{BranchProjection, ProjectedNodeState, WorkflowRunPayload};

/// Projects possible script dispatches using accepted predictions only when their evidence
/// remains valid against the current graph and settled root state.
pub(super) fn possible_dispatch_nodes(
    top_graph: &WorkflowGraph,
    mut statuses: Vec<(String, WorkflowNodeStatus)>,
    payload: &WorkflowRunPayload,
    predictions: Vec<(String, String)>,
) -> BTreeSet<String> {
    // The first wave after an accepted root Condition edit has no recorded decision yet.
    // The live debug receipt proves a branch for that wave; otherwise the admission gate
    // would require scripts that the very same confirmation excluded.
    let mut decisions = payload.resolved_condition_decisions();
    if !predictions.is_empty() && payload.debug_parked_withdrawals.is_empty() {
        let projection = BranchProjection::from_outer_statuses(
            top_graph,
            statuses.iter().map(|(id, status)| (id.as_str(), *status)),
            &decisions,
        );
        let proven = predictions
            .into_iter()
            .filter(|(target, branch)| {
                let Some(node) = top_graph.node(target) else {
                    return false;
                };
                matches!(
                    projection.state(target),
                    ProjectedNodeState::Ready | ProjectedNodeState::Running
                ) && top_graph.input_producers(node).iter().all(|producer| {
                    if producer == "global" && top_graph.node(producer).is_none() {
                        return payload.variable_pool.has_stable_user_globals(top_graph);
                    }
                    top_graph.region_owner(producer).is_none()
                        && top_graph.loop_owner(producer).is_none()
                        && projection.state(producer) == ProjectedNodeState::Succeeded
                }) && node.condition_config.as_ref().is_some_and(|config| {
                    config.preview_branch(&payload.variable_pool).ok().as_ref() == Some(branch)
                })
            })
            .collect::<Vec<_>>();
        // Only the admission projection uses the proof. The scheduler still evaluates and records
        // the actual decision; each actual dispatch independently verifies its script fingerprint.
        for (target, branch) in proven {
            statuses.retain(|(id, _)| id != &target);
            statuses.push((target.clone(), WorkflowNodeStatus::Succeeded));
            decisions.insert(target, branch);
        }
    }
    ora_application::dependency_node_ids_for_outer_statuses(
        top_graph,
        statuses.iter().map(|(id, status)| (id.as_str(), *status)),
        &decisions,
    )
}

/// Reads predictions from the still-active dispatch, including independent applied edits whose
/// Condition has not run yet. A later edit affecting a target invalidates its earlier proof.
pub(super) fn live_debug_condition_predictions(
    db: &Connection,
    run_id: &str,
    snapshot_id: &str,
    root_scope_id: &str,
    revision: u32,
) -> Result<Vec<(String, String)>, DatabaseError> {
    let mut statement = db.prepare(
        "SELECT json_extract(p.plan, '$.target.nodeId'), json_extract(p.plan, '$.predictedBranch')
         FROM workflow_debug_dispatch d
         JOIN workflow_debug_operations o ON o.run_id=d.run_id AND o.id>=d.operation_id
         JOIN workflow_debug_previews p ON p.id=o.preview_id
         WHERE d.run_id=?1 AND o.state='applied' AND o.revision<=?2
           AND p.snapshot_id=?3 AND p.root_scope=?4 AND p.node_type='condition'
           AND json_extract(p.plan, '$.target.scopeId')=?4
           AND json_extract(p.plan, '$.target.containerNodeRunId') IS NULL
           AND json_type(p.plan, '$.potentialDispatchNodes')='array'
           AND json_type(p.plan, '$.predictedBranch')='text'
           AND NOT EXISTS (
               SELECT 1 FROM workflow_debug_operations later
               JOIN workflow_debug_previews lp ON lp.id=later.preview_id
               WHERE later.run_id=o.run_id AND later.state='applied' AND later.revision>o.revision
                 AND (json_type(lp.plan, '$.fenceNodes') IS NOT 'array' OR EXISTS (
                     SELECT 1 FROM json_each(lp.plan, '$.fenceNodes') n
                     WHERE n.value=json_extract(p.plan, '$.target.nodeId')
                 ))
           )
           AND NOT EXISTS (
               SELECT 1 FROM workflow_node_runs n INDEXED BY idx_workflow_node_runs_iteration
               WHERE n.run_id=d.run_id AND n.iteration IS NULL
                 AND n.is_deleted=0 AND n.node_type IN ('iteration','loop')
                 AND n.payload IS NOT NULL AND CASE WHEN json_valid(n.payload) THEN
                     json_type(n.payload, '$.debugForeachReplay') IS NOT NULL
                     OR json_type(n.payload, '$.debugWhileReplays') IS NOT NULL
                 ELSE 1 END
           )
         ORDER BY o.revision",
    )?;
    let rows = statement.query_map(
        params![run_id, revision, snapshot_id, root_scope_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::WorkflowVariablePool;
    use serde_json::json;

    /// A matching global Condition receipt may prune the wave only with an intact global proof.
    #[test]
    fn run_wave_revalidates_candidate_user_globals() {
        let mut document = json!({
            "globalVariables":[{"name":"global.flag","valueType":"boolean","value":true},
                {"name":"global.other","valueType":"number","value":1}],
            "nodes":[{"id":"start","data":{"kind":"start"}},
                {"id":"check","data":{"kind":"condition","cases":[{
                    "id":"yes","logic":"and","conditions":[{
                        "variableSelector":["global","flag"],"operator":"is","value":false
                    }]
                }]}},
                {"id":"old","data":{"kind":"agent","agentConfig":{
                    "executor":{"agentCli":"c","modelId":"m"},"prompt":"old"}}},
                {"id":"new","data":{"kind":"agent","agentConfig":{
                    "executor":{"agentCli":"c","modelId":"m"},"prompt":"new"}}}],
            "edges":[{"source":"start","target":"check"},
                {"source":"check","sourceHandle":"yes","target":"old"},
                {"source":"check","sourceHandle":"else","target":"new"}]
        });
        let graph = WorkflowGraph::parse(&document.to_string()).unwrap();
        let mut payload = WorkflowRunPayload {
            variable_pool: WorkflowVariablePool::from_graph(&graph),
            ..Default::default()
        };
        let scope = |graph: &WorkflowGraph, payload: &WorkflowRunPayload| {
            possible_dispatch_nodes(
                graph,
                vec![("start".into(), WorkflowNodeStatus::Succeeded)],
                payload,
                vec![("check".into(), "else".into())],
            )
        };
        let proven = scope(&graph, &payload);
        assert!(proven.contains("new"));
        assert!(!proven.contains("old"));
        // The Condition would still evaluate to the same branch. An invalid declaration/value
        // witness independently invalidates the accepted prediction.
        payload
            .variable_pool
            .values
            .insert("global.other".into(), json!(2));
        let conservative = scope(&graph, &payload);
        assert!(conservative.contains("new"));
        assert!(conservative.contains("old"));

        // A node ID containing a dot can contribute keys under the same global prefix
        // even though its writer is not the global namespace.
        document["nodes"].as_array_mut().unwrap().push(json!({
            "id":"global.lookup","data":{"kind":"agent","agentConfig":{
                "executor":{"agentCli":"c","modelId":"m"},"prompt":"lookup"}}
        }));
        document["edges"].as_array_mut().unwrap().push(json!({
            "source":"start","target":"global.lookup"
        }));
        let ambiguous = WorkflowGraph::parse(&document.to_string()).unwrap();
        let mut ambiguous_payload = WorkflowRunPayload {
            variable_pool: WorkflowVariablePool::from_graph(&ambiguous),
            ..Default::default()
        };
        let collided = scope(&ambiguous, &ambiguous_payload);
        assert!(collided.contains("old"));
        assert!(collided.contains("new"));
        // Even a stale pool that lacks the future writer cannot prove this graph.
        ambiguous_payload.variable_pool = WorkflowVariablePool::from_graph(&graph);
        assert!(scope(&ambiguous, &ambiguous_payload).contains("old"));
        // Additional persisted declarations alone also invalidate an otherwise clean graph.
        ambiguous_payload
            .variable_pool
            .declare("global.legacy.output", "string", "global.legacy");
        assert!(scope(&graph, &ambiguous_payload).contains("old"));

        // The same ID inside a separate Loop round does not own any root-pool keys.
        let nodes = document["nodes"].as_array_mut().unwrap();
        nodes.last_mut().unwrap()["data"]["containerId"] = json!("loop");
        nodes.extend([
            json!({"id":"loop","data":{"kind":"loop","loopConfig":{
                "maxIterations":5,"variables":[{"name":"draft","valueType":"string",
                    "initial":{"kind":"constant","value":""},"feedback":["global.lookup","output"]}],
                "until":{"logic":"and","conditions":[{"variableSelector":["global.lookup","output"],
                    "operator":"equals","value":"done"}]},
                "outputs":[{"name":"result","variableSelector":["global.lookup","output"]}]
            }}}),
            json!({"id":"entry","data":{"kind":"start","containerId":"loop"}}),
        ]);
        let edges = document["edges"].as_array_mut().unwrap();
        edges.pop();
        edges.extend([
            json!({"source":"start","target":"loop"}),
            json!({"source":"entry","target":"global.lookup"}),
        ]);
        document["schemaVersion"] = json!(2);
        let isolated = WorkflowGraph::parse(&document.to_string()).unwrap();
        let isolated_payload = WorkflowRunPayload {
            variable_pool: WorkflowVariablePool::from_graph(&isolated),
            ..Default::default()
        };
        assert!(scope(&isolated, &isolated_payload).contains("new"));
        assert!(!scope(&isolated, &isolated_payload).contains("old"));
    }
}
