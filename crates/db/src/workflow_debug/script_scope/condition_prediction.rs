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
