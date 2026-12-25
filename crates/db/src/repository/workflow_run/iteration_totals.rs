//! Projects effective `foreach` input totals from each container attempt's graph revision.
use ora_application::{WorkflowGraph, WorkflowRunPayload};
use ora_domain::{WorkflowNodeRun, WorkflowRun};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;

/// Resolves the effective input item count for each live `foreach` container attempt.
///
/// The scheduler plans a container over the graph revision bound to its attempt. Reading the
/// iterator selector from that same graph (falling back to the frozen snapshot before any
/// revision) keeps the run detail aligned with the items that actually execute after a debug
/// edit-and-resume switches the selector to an array of a different length.
pub(crate) fn resolve(
    connection: &Connection,
    run: &WorkflowRun,
    nodes: &[WorkflowNodeRun],
) -> Result<BTreeMap<String, u32>, crate::DatabaseError> {
    let containers: Vec<&WorkflowNodeRun> = nodes
        .iter()
        .filter(|node_run| node_run.node_type == "iteration" && node_run.iteration.is_none())
        .collect();
    if containers.is_empty() {
        return Ok(BTreeMap::new());
    }
    let payload = run
        .payload
        .as_deref()
        .map(serde_json::from_str::<WorkflowRunPayload>)
        .transpose()?;
    let mut snapshot_graph: Option<Option<WorkflowGraph>> = None;
    let mut totals = BTreeMap::new();
    for node_run in containers {
        let Some(payload) = payload.as_ref() else {
            continue;
        };
        let revised = match crate::workflow_debug::revised_graph_at(
            connection,
            run.id.as_ref(),
            node_run.id.as_ref(),
        ) {
            Ok(revised) => revised,
            Err(
                crate::DatabaseError::WorkflowDebug(_)
                | crate::DatabaseError::CorruptWorkflowRunState(_),
            ) => {
                // An unreadable revision graph leaves the effective total unknown instead of
                // failing the whole run-detail read.
                continue;
            }
            Err(error) => return Err(error),
        };
        let graph: &WorkflowGraph = match &revised {
            Some(graph) => graph,
            None => {
                let cached = snapshot_graph.get_or_insert_with(|| {
                    load_snapshot_graph(connection, run.snapshot_id.as_ref())
                });
                let Some(graph) = cached.as_ref() else {
                    continue;
                };
                graph
            }
        };
        let Some(selector) = graph
            .node(&node_run.node_id)
            .and_then(|node| node.iteration_config.as_ref())
            .map(|config| &config.iterator_selector)
        else {
            continue;
        };
        let count = match payload.variable_pool.resolve(selector) {
            Ok(Some(serde_json::Value::Array(items))) => u32::try_from(items.len()).ok(),
            _ => None,
        };
        if let Some(count) = count {
            totals.insert(node_run.node_id.clone(), count);
        }
    }
    Ok(totals)
}

/// Loads and parses the run's frozen snapshot graph, treating unreadable input as unknown.
fn load_snapshot_graph(connection: &Connection, snapshot_id: &str) -> Option<WorkflowGraph> {
    let raw: Option<String> = connection
        .query_row(
            "SELECT graph FROM workflow_snapshots WHERE id = ?1",
            params![snapshot_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.as_deref()
        .and_then(|raw| WorkflowGraph::parse(raw).ok())
}
