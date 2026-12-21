//! Rejects ambiguous checkpoint order for overlapping blocked candidates.

use super::{FailedNodeCheckpoint, prepared::rollback_script_path};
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
