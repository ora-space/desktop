//! Item bounds for the live run-wave script gate.

use super::*;
use ora_application::WorkflowRunPayload;

/// Bounds and already-settled members of the sole retained out-of-bounds item.
pub(super) struct ForeachWaveBounds {
    pub(super) start_index: u32,
    pub(super) end_index: Option<usize>,
    pub(super) settled_at_start: BTreeSet<String>,
}

/// The ledger settles the retained prefix and the current array limits new items. An existing
/// item outside that array must still finish through the scheduler's highest live region rows.
pub(super) fn live_foreach_item_bounds(
    db: &Connection,
    run_id: &str,
    root_scope_id: &str,
    graph: &WorkflowGraph,
    payload: &WorkflowRunPayload,
    owner: &str,
) -> Result<ForeachWaveBounds, DatabaseError> {
    let mut start_index = payload
        .iteration_ledger(owner)
        .and_then(|ledger| ledger.last_key_value())
        .map_or(0, |(index, _)| index.saturating_add(1));
    let mut end_index = graph
        .node(owner)
        .and_then(|owner| owner.iteration_config.as_ref())
        .and_then(|config| {
            payload
                .variable_pool
                .resolve(&config.iterator_selector)
                .ok()
                .flatten()
        })
        .and_then(Value::as_array)
        .map(Vec::len);
    let mut settled_at_start = BTreeSet::new();
    // Seek within each region member's live scope/node index only beyond the source and
    // settled-prefix bounds; the normal wave never scans unrelated owners or old item payloads.
    if let Some(end) = end_index
        && let Some(region) = graph.region(owner)
    {
        let out_of_bounds: Option<u32> = db.query_row(
            "SELECT MAX(COALESCE(iteration, -1))
             FROM workflow_node_runs INDEXED BY workflow_node_runs_scope_node
             WHERE scope_id=?1 AND node_id IN (SELECT value FROM json_each(?2))
               AND COALESCE(iteration, -1)>=?3 AND run_id=?4 AND is_deleted=0",
            params![
                root_scope_id,
                serde_json::to_string(&region.member_ids)?,
                i64::try_from(end)
                    .unwrap_or(i64::MAX)
                    .max(i64::from(start_index)),
                run_id,
            ],
            |row| row.get(0),
        )?;
        if let Some(current) = out_of_bounds {
            // The runtime advances the highest started item even when the newly selected
            // source is shorter, then stops rather than opening other out-of-bounds items.
            start_index = current;
            end_index = Some((current as usize).saturating_add(1));
            settled_at_start =
                settled_script_positions(db, run_id, root_scope_id, Some(current), &[])?;
        }
    }
    Ok(ForeachWaveBounds {
        start_index,
        end_index,
        settled_at_start,
    })
}
