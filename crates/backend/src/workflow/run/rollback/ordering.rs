//! Checks whether failed candidates establish a safe checkpoint order.

use super::{
    FailedNodeCheckpoint, discover_git, parse_node_payload, prepared::rollback_script_path,
};
use ora_application::NodeType;
use ora_domain::WorkflowNodeRun;
use std::collections::HashSet;
use std::path::Path;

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
    workspace_root: Option<&Path>,
) -> bool {
    let candidates = failed
        .iter()
        .map(|node| {
            if let Some(owner) = node.resume_unit_node_id.as_deref()
                && let Some(row) = rows
                    .iter()
                    .find(|row| row.node_id == owner && row.iteration.is_none())
                && let Some(oid) = parse_node_payload(row.payload.as_deref()).checkpoint
            {
                return (Some(oid), row.started_at, row.finished_at);
            }
            // A standalone control node cannot have changed the worktree. Other members of a
            // composite may have written files, so keep the ordering check for the whole unit.
            if node.resume_unit_node_id.is_none()
                && node.checkpoint.is_none()
                && rows.iter().any(|row| {
                    row.id.as_ref() == node.node_run_id
                        && matches!(
                            row.node_type.parse::<NodeType>(),
                            Ok(NodeType::Start | NodeType::Condition | NodeType::Output)
                        )
                })
            {
                return (None, None, None);
            }
            (
                node.checkpoint.clone(),
                node.started_at,
                node.checkpoint_attempt_finished_at,
            )
        })
        .collect::<Vec<_>>();
    let has_started = |oid: &Option<String>, start: Option<i64>| oid.is_some() || start.is_some();
    let selected_end = candidates
        .iter()
        .filter(|(oid, _, _)| oid.as_deref() == Some(selected))
        .filter_map(|(_, _, end)| *end)
        .min();
    let ordered = |end: Option<i64>, start: Option<i64>| {
        end.zip(start).is_some_and(|(end, start)| end < start)
    };
    if candidates.iter().all(|(oid, start, _)| {
        !has_started(oid, *start)
            || oid.as_deref() == Some(selected)
            || ordered(selected_end, *start)
    }) {
        return false;
    }

    // Distinct commits can contain exactly the same tree (e.g. independent parallel captures).
    // Read the immutable objects only when time bounds and identical IDs cannot establish safety.
    let git = workspace_root.and_then(|root| discover_git(root).ok());
    let tree = |oid: &str| {
        git.as_ref()
            .and_then(|git| git.git.checkpoint_tree_oid(&git.worktree, oid).ok())
    };
    let selected_tree = tree(selected);
    let candidates = candidates
        .iter()
        .map(|(oid, start, end)| {
            let equivalent = oid.as_deref() == Some(selected)
                || selected_tree.as_ref().is_some_and(|selected_tree| {
                    oid.as_deref().and_then(tree).as_ref() == Some(selected_tree)
                });
            (equivalent, has_started(oid, *start), *start, *end)
        })
        .collect::<Vec<_>>();
    let earliest_end = candidates
        .iter()
        .filter(|(equivalent, _, _, _)| *equivalent)
        .filter_map(|(_, _, _, end)| *end)
        .min();
    candidates.iter().any(|(equivalent, started, start, _)| {
        *started && !equivalent && !ordered(earliest_end, *start)
    })
}
