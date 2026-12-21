//! Checks whether failed candidates establish a safe checkpoint order.

use super::{FailedNodeCheckpoint, parse_node_payload, prepared::rollback_script_path};
use ora_domain::WorkflowNodeRun;
use std::collections::HashSet;

/// Rejects competing restore sources when their executions cannot establish a checkpoint order.
/// A node's start time alone does not order snapshots taken asynchronously by parallel attempts.
pub(super) fn ambiguous_blocked_checkpoint_order(
    failed: &[FailedNodeCheckpoint],
    rows: &[WorkflowNodeRun],
) -> bool {
    let finished_at = |node: &FailedNodeCheckpoint| {
        rows.iter()
            .find(|row| row.id.as_ref() == node.node_run_id)
            .and_then(|row| row.finished_at)
    };
    let paths = failed
        .iter()
        .map(|node| {
            node.node_file_changes
                .iter()
                .map(|change| rollback_script_path(&change.path))
                .collect::<HashSet<_>>()
        })
        .collect::<Vec<_>>();

    failed.iter().enumerate().any(|(index, left)| {
        failed
            .iter()
            .enumerate()
            .skip(index + 1)
            .any(|(other, right)| {
                if left.checkpoint == right.checkpoint || paths[index].is_disjoint(&paths[other]) {
                    return false;
                }
                let left_before_right = finished_at(left)
                    .zip(right.started_at)
                    .is_some_and(|(end, start)| end < start);
                let right_before_left = finished_at(right)
                    .zip(left.started_at)
                    .is_some_and(|(end, start)| end < start);
                !left_before_right && !right_before_left
            })
    })
}

/// A whole-worktree restore must use a snapshot known to precede every distinct candidate.
/// Composite members use their owner's snapshot and execution bounds when present.
pub(super) fn ambiguous_whole_checkpoint_order(
    failed: &[FailedNodeCheckpoint],
    rows: &[WorkflowNodeRun],
    selected: &str,
) -> bool {
    let candidates = failed
        .iter()
        .filter_map(|node| {
            if let Some(owner) = node.resume_unit_node_id.as_deref()
                && let Some(row) = rows
                    .iter()
                    .find(|row| row.node_id == owner && row.iteration.is_none())
                && let Some(oid) = parse_node_payload(row.payload.as_deref()).checkpoint
            {
                return Some((oid, row.started_at, row.finished_at));
            }
            let end = rows
                .iter()
                .find(|row| row.id.as_ref() == node.node_run_id)
                .and_then(|row| row.finished_at);
            Some((node.checkpoint.clone()?, node.started_at, end))
        })
        .collect::<Vec<_>>();

    candidates.iter().any(|(oid, start, _)| {
        oid != selected
            && !candidates.iter().any(|(baseline, _, end)| {
                baseline == selected && end.zip(*start).is_some_and(|(end, start)| end < start)
            })
    })
}
