//! Piecewise-constant effective script configuration enumeration across debug previews,
//! dispatch waves, ordinary failure recovery, and full run restarts
//! (ADR `20261216-debug-script-configuration` D2–D4).

use super::configuration::PatchSource;
use super::*;
use ora_application::{NodeType, WorkflowGraphNode, WorkflowRunWavePayload};
use ora_domain::WorkflowNodeStatus;
use std::collections::{BTreeMap, BTreeSet};

mod condition_prediction;
mod foreach_bounds;

/// One effective script node configuration bound to an optional breakpoint scope label.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveScriptEntry {
    pub node: WorkflowGraphNode,
    pub applicable_scope: Option<String>,
}

/// One recorded or candidate debug patch operation used during in-memory piecewise replay.
#[derive(Debug, Clone)]
struct RecordedOp {
    node_id: String,
    node_type: String,
    container_node_run_id: Option<String>,
    index: Option<u32>,
    round: Option<u32>,
    patch: Vec<WorkflowDebugPatch>,
}

impl WorkflowDebugStore {
    /// Enumerates every effective script configuration in a still-valid debug preview's recompute
    /// scope (D2), including multi-revision breakpoint combinations inside continuing containers.
    pub fn effective_scripts_for_preview(
        &self,
        run_id: &str,
        preview_id: &str,
    ) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction()?;
            let preview = operations::pending_preview_by_id(&tx, run_id, preview_id)?;
            let (snapshot_id, node_type, patch_json, raw_graph): (String, String, String, String) =
                tx.query_row(
                    "SELECT p.snapshot_id, p.node_type, p.patch, snap.graph
                     FROM workflow_debug_previews p
                     JOIN workflow_snapshots snap ON snap.id = p.snapshot_id
                     WHERE p.id = ?1 AND p.run_id = ?2",
                    params![preview_id, run_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?;
            let candidate_patch: Vec<WorkflowDebugPatch> = serde_json::from_str(&patch_json)?;
            let mut ops = load_applied_ops(&tx, run_id, &snapshot_id, preview.base_revision)?;
            ops.push(RecordedOp {
                node_id: preview.target.node_id.clone(),
                node_type,
                container_node_run_id: preview.target.container_node_run_id.clone(),
                index: preview.target.index,
                round: preview.target.round,
                patch: candidate_patch,
            });
            let base_json = parse_and_normalize_graph(&raw_graph)?;
            let dispatch = operations::potential_dispatch_scope(&tx, preview_id)?;
            let scope = dispatch
                .potential_dispatch_nodes
                .iter()
                .map(String::as_str)
                .collect();
            let parked = parked_script_positions(&tx, run_id, &preview.impact.invalidate)?;
            let kept = settled_script_positions(
                &tx,
                run_id,
                &preview.target.scope_id,
                preview.target.index,
                &preview.impact.invalidate,
            )?;
            enumerate_preview_scope(
                &base_json,
                &ops,
                &preview.target,
                &scope,
                &parked,
                &kept,
                &dispatch.foreach_item_counts,
            )
        })
    }

    /// Enumerates effective script configurations for every still-dispatchable position in the
    /// active run wave (D3), skipping preserved top-level positions that already settled.
    pub fn effective_scripts_for_run_wave(
        &self,
        run_id: &str,
    ) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction()?;
            enumerate_live_run_scripts(&tx, run_id, None)
        })
    }

    /// Reuses the scheduler's parsed payload only if its exact stored representation still
    /// matches in the same transaction as the current graph, revision and root state.
    pub fn effective_scripts_for_run_wave_with_payload(
        &self,
        run_id: &str,
        payload: &WorkflowRunWavePayload<'_>,
    ) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction()?;
            enumerate_live_run_scripts_with_payload(&tx, run_id, None, Some(payload))
        })
    }

    /// Enumerates effective script configurations for ordinary failure recovery or resume with
    /// snapshot switch (D4). Switching to a different snapshot uses the new snapshot with no
    /// prior debug overrides.
    pub fn effective_scripts_for_recovery(
        &self,
        run_id: &str,
        target_snapshot_id: Option<&str>,
    ) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction()?;
            enumerate_live_run_scripts(&tx, run_id, target_snapshot_id)
        })
    }

    /// Enumerates effective script configurations for a full run restart (D4): top-level
    /// revisions carry over onto the new root, while container-member revisions stay in history.
    pub fn effective_scripts_for_restart(
        &self,
        run_id: &str,
    ) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
        let graph = self.effective_graph_for_restart(run_id)?;
        let mut entries = Vec::new();
        collect_all_script_nodes(&graph, &mut entries);
        Ok(entries)
    }

    /// The restart baseline retains top-level revisions but rebuilds containers.
    pub fn effective_graph_for_restart(
        &self,
        run_id: &str,
    ) -> Result<WorkflowGraph, DatabaseError> {
        self.pool.with_connection_mut(|connection| {
            let tx = connection.transaction()?;
            let (snapshot_id, raw_graph): (String, String) = tx.query_row(
                "SELECT r.snapshot_id, snap.graph
                 FROM workflow_runs r
                 JOIN workflow_snapshots snap ON snap.id = r.snapshot_id
                 WHERE r.id = ?1",
                [run_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let revision = current_revision(&tx, run_id)?;
            let ops = load_applied_ops(&tx, run_id, &snapshot_id, revision)?;
            let base_json = parse_and_normalize_graph(&raw_graph)?;
            // Full restart starts a new root: only top-level (container-less) overrides apply.
            replay_in_memory(&base_json, &ops, None, None, None)
        })
    }
}

/// Loads all applied debug operations for `(run_id, snapshot_id)` after the latest baseline up to
/// `max_revision`, ordered by revision.
fn load_applied_ops(
    db: &Connection,
    run_id: &str,
    snapshot_id: &str,
    max_revision: u32,
) -> Result<Vec<RecordedOp>, DatabaseError> {
    let mut stmt = db.prepare(
        "SELECT p.patch, p.node_type,
                json_extract(p.plan, '$.target.nodeId'),
                json_extract(p.plan, '$.target.containerNodeRunId'),
                json_extract(p.plan, '$.target.index'),
                json_extract(p.plan, '$.target.round')
         FROM workflow_debug_operations op
         JOIN workflow_debug_previews p ON p.id = op.preview_id
         WHERE op.run_id = ?1
           AND op.state = 'applied'
           AND op.revision <= ?2
           AND p.snapshot_id = ?3
           AND op.revision > COALESCE(
               (SELECT MAX(b.revision) FROM workflow_debug_baselines b
                WHERE b.run_id = ?1 AND b.revision <= ?2),
               0
           )
         ORDER BY op.revision",
    )?;
    let mut rows = stmt.query(params![run_id, max_revision, snapshot_id])?;
    let mut ops = Vec::new();
    while let Some(row) = rows.next()? {
        let patch: Vec<WorkflowDebugPatch> = serde_json::from_str(&row.get::<_, String>(0)?)?;
        ops.push(RecordedOp {
            node_type: row.get(1)?,
            node_id: row.get(2)?,
            container_node_run_id: row.get(3)?,
            index: row.get(4)?,
            round: row.get(5)?,
            patch,
        });
    }
    Ok(ops)
}

/// Parses the snapshot JSON and expands editable defaults on every node once before replay.
fn parse_and_normalize_graph(raw_graph: &str) -> Result<Value, DatabaseError> {
    let mut graph: Value = serde_json::from_str(raw_graph)?;
    for node in super::configuration::document_graph(&mut graph)?["nodes"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if let Some(node_data) = node.get_mut("data") {
            super::normalize::data(node_data);
        }
    }
    Ok(graph)
}

/// Replays matching operations in revision order onto a normalized graph JSON copy and parses it.
fn replay_in_memory(
    normalized_base: &Value,
    ops: &[RecordedOp],
    container_node_run_id: Option<&str>,
    index: Option<u32>,
    round: Option<u32>,
) -> Result<WorkflowGraph, DatabaseError> {
    let mut graph = normalized_base.clone();
    let target_index = index.map_or(-1_i64, i64::from);
    let target_round = round.map_or(-1_i64, i64::from);
    for op in ops {
        let container_match = op.container_node_run_id.is_none()
            || op.container_node_run_id.as_deref() == container_node_run_id;
        let index_match = op.index.map_or(-1_i64, i64::from) <= target_index;
        let round_match = op.round.map_or(-1_i64, i64::from) <= target_round;
        if !(container_match && index_match && round_match) {
            continue;
        }
        let node_data = super::configuration::document_graph(&mut graph)?["nodes"]
            .as_array_mut()
            .and_then(|nodes| nodes.iter_mut().find(|n| n["id"] == op.node_id))
            .and_then(|n| n.get_mut("data"))
            .ok_or(DebugRejection::InvalidTarget)?;
        super::configuration::apply_patch(
            node_data,
            &op.node_type,
            &op.patch,
            PatchSource::Recorded,
        )?;
    }
    WorkflowGraph::parse(&graph.to_string()).map_err(|_| DebugRejection::InvalidTarget.into())
}

/// The original container execution and first replayed item or round.
struct ParkedScriptPosition {
    container_id: String,
    start: u32,
    settled_at_start: BTreeSet<String>,
}

/// A retained settled position in the first replayed item/round does not require
/// its historical script configuration again. Future items/rounds can still dispatch it.
fn settled_script_positions(
    db: &Connection,
    run_id: &str,
    scope_id: &str,
    index: Option<u32>,
    retiring: &[String],
) -> Result<BTreeSet<String>, DatabaseError> {
    let mut statement = db.prepare(
        "SELECT node_id FROM workflow_node_runs
         WHERE run_id=?1 AND scope_id=?2 AND iteration IS ?3 AND is_deleted=0
           AND status IN (?4,?5) AND id NOT IN (SELECT value FROM json_each(?6))",
    )?;
    let nodes = statement.query_map(
        params![
            run_id,
            scope_id,
            index,
            WorkflowNodeStatus::Succeeded.database_value(),
            WorkflowNodeStatus::FailedHandled.database_value(),
            serde_json::to_string(retiring)?
        ],
        |row| row.get(0),
    )?;
    Ok(nodes.collect::<Result<_, _>>()?)
}
/// Extracts retained parked owners using the same retirement boundary as planning.
/// A retained foreach owner records its rewind index in its most recent applied
/// member edit; a retained Loop records every pending round reopen on its owner.
fn parked_script_positions(
    db: &Connection,
    run_id: &str,
    retiring: &[String],
) -> Result<BTreeMap<String, ParkedScriptPosition>, DatabaseError> {
    let mut statement = db.prepare(
        "SELECT n.node_id, n.id, n.node_type, n.scope_id,
                CASE n.node_type
                    WHEN 'iteration' THEN (
                        SELECT json_extract(p.plan,'$.target.index')
                        FROM workflow_debug_operations o
                        JOIN workflow_debug_previews p ON p.id=o.preview_id
                        WHERE o.run_id=n.run_id AND o.state='applied'
                          AND json_extract(p.plan,'$.target.containerNodeRunId')=n.id
                        ORDER BY o.revision DESC LIMIT 1)
                    WHEN 'loop' THEN (
                        SELECT MIN(json_extract(value,'$.round'))
                        FROM json_each(n.payload,'$.debugWhileReplays'))
                END
         FROM workflow_node_runs n
         WHERE n.run_id=?1 AND n.is_deleted=0
           AND n.id NOT IN (SELECT value FROM json_each(?2))
           AND ((n.node_type='iteration' AND json_type(n.payload,'$.debugForeachReplay')='object')
             OR (n.node_type='loop' AND json_type(n.payload,'$.debugWhileReplays')='array'))",
    )?;
    let rows = statement.query_map(params![run_id, serde_json::to_string(retiring)?], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<u32>>(4)?,
        ))
    })?;
    let mut positions = BTreeMap::new();
    for row in rows {
        let (owner, container_id, kind, scope_id, start) = row?;
        let start = start.ok_or(DebugRejection::MissingInputEvidence)?;
        let (scope_id, index) = if kind == "iteration" {
            (scope_id, Some(start))
        } else {
            let round_scope = db.query_row(
                "SELECT id FROM workflow_execution_scopes WHERE parent_loop_node_run_id=?1 AND round_index=?2",
                params![container_id,start],
                |row| row.get::<_, String>(0),
            )?;
            (round_scope, None)
        };
        let settled_at_start = settled_script_positions(db, run_id, &scope_id, index, retiring)?;
        positions.insert(
            owner,
            ParkedScriptPosition {
                container_id,
                start,
                settled_at_start,
            },
        );
    }
    Ok(positions)
}
/// Enumerates every effective script configuration within a preview's scheduled recompute scope.
fn enumerate_preview_scope(
    normalized_base: &Value,
    ops: &[RecordedOp],
    target: &WorkflowDebugTarget,
    schedule: &BTreeSet<&str>,
    parked: &BTreeMap<String, ParkedScriptPosition>,
    kept: &BTreeSet<String>,
    foreach_item_counts: &BTreeMap<String, u32>,
) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
    let top_graph = replay_in_memory(normalized_base, ops, None, None, None)?;
    let mut entries = Vec::new();
    let mut visited_nodes = BTreeSet::new();

    // The persisted planning scope already includes every possible composite member.
    let mut candidate_script_ids = Vec::new();
    for node in top_graph.nodes() {
        if node.node_type == NodeType::Script
            && schedule.contains(node.id.as_str())
            && visited_nodes.insert(node.id.clone())
        {
            candidate_script_ids.push(node.id.clone());
        }
        if let Some((_, body)) = top_graph.loop_body(&node.id) {
            for member in body.nodes() {
                if member.node_type == NodeType::Script
                    && schedule.contains(member.id.as_str())
                    && visited_nodes.insert(member.id.clone())
                {
                    candidate_script_ids.push(member.id.clone());
                }
            }
        }
    }
    for node_id in candidate_script_ids {
        if let Some(owner) = top_graph.region_owner(&node_id) {
            // Foreach member: if continuing the existing container (target is a member of this
            // same region with an index), enumerate all breakpoint intervals >= target.index.
            let continuing_same_region = target.index.is_some()
                && top_graph.region_owner(&target.node_id) == Some(owner)
                && target.container_node_run_id.is_some();
            let position = if continuing_same_region {
                target
                    .container_node_run_id
                    .as_deref()
                    .zip(target.index)
                    .map(|(container_id, index)| (container_id, index, kept.contains(&node_id)))
            } else {
                parked.get(owner).map(|position| {
                    (
                        position.container_id.as_str(),
                        position.start,
                        position.settled_at_start.contains(&node_id),
                    )
                })
            };
            if let Some((container_id, replay_index, settled)) = position {
                // The runtime can finish an existing, unsettled item even after the source
                // array shrinks. Its retained prefix still needs no confirmation.
                let count = foreach_item_counts
                    .get(owner)
                    .map(|end| (*end).max(replay_index.saturating_add(1)));
                let start_index = replay_index.saturating_add(u32::from(settled));
                if count.is_some_and(|end| start_index >= end) {
                    continue;
                }
                let container_id = Some(container_id);
                let mut breakpoints = BTreeSet::new();
                breakpoints.insert(start_index);
                for op in ops {
                    if op.node_id == node_id
                        && op.container_node_run_id.as_deref() == container_id
                        && let Some(idx) = op.index
                        && idx >= start_index
                        && count.is_none_or(|end| idx < end)
                    {
                        breakpoints.insert(idx);
                    }
                }
                let bps: Vec<u32> = breakpoints.into_iter().collect();
                for (pos, &bp) in bps.iter().enumerate() {
                    let g = replay_in_memory(normalized_base, ops, container_id, Some(bp), None)?;
                    if let Some(node) = g.execution_node(&node_id).cloned() {
                        let scope_label = format_breakpoint_label(
                            "item",
                            bp,
                            bps.get(pos + 1).copied().or(count),
                        );
                        entries.push(EffectiveScriptEntry {
                            node,
                            applicable_scope: Some(scope_label),
                        });
                    }
                }
            } else if let Some(node) = top_graph.execution_node(&node_id).cloned() {
                entries.push(EffectiveScriptEntry {
                    node,
                    applicable_scope: None,
                });
            }
        } else if let Some(owner) = top_graph.loop_owner(&node_id) {
            // Loop member: if continuing the existing loop (target is a member of this loop with
            // a round), enumerate all breakpoint intervals >= target.round.
            let continuing_same_loop = target.round.is_some()
                && top_graph.loop_owner(&target.node_id) == Some(owner)
                && target.container_node_run_id.is_some();
            let position = if continuing_same_loop {
                target.container_node_run_id.as_deref().zip(
                    target
                        .round
                        .map(|round| round.saturating_add(u32::from(kept.contains(&node_id)))),
                )
            } else {
                parked.get(owner).map(|position| {
                    (
                        position.container_id.as_str(),
                        position.start.saturating_add(u32::from(
                            position.settled_at_start.contains(&node_id),
                        )),
                    )
                })
            };
            if let Some((container_id, start_round)) = position {
                let container_id = Some(container_id);
                let mut breakpoints = BTreeSet::new();
                breakpoints.insert(start_round);
                for op in ops {
                    if op.node_id == node_id
                        && op.container_node_run_id.as_deref() == container_id
                        && let Some(r) = op.round
                        && r >= start_round
                    {
                        breakpoints.insert(r);
                    }
                }
                let bps: Vec<u32> = breakpoints.into_iter().collect();
                for (pos, &bp) in bps.iter().enumerate() {
                    let g = replay_in_memory(normalized_base, ops, container_id, None, Some(bp))?;
                    if let Some(node) = g.execution_node(&node_id).cloned() {
                        let scope_label =
                            format_breakpoint_label("round", bp, bps.get(pos + 1).copied());
                        entries.push(EffectiveScriptEntry {
                            node,
                            applicable_scope: Some(scope_label),
                        });
                    }
                }
            } else if let Some(node) = top_graph.execution_node(&node_id).cloned() {
                entries.push(EffectiveScriptEntry {
                    node,
                    applicable_scope: None,
                });
            }
        } else if let Some(node) = top_graph.execution_node(&node_id).cloned() {
            entries.push(EffectiveScriptEntry {
                node,
                applicable_scope: None,
            });
        }
    }

    Ok(entries)
}

/// Enumerates still-dispatchable effective script configurations for the active run wave or
/// ordinary failure recovery (skipping preserved top-level positions that already settled).
pub(crate) fn enumerate_live_run_scripts(
    db: &Connection,
    run_id: &str,
    target_snapshot_id: Option<&str>,
) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
    enumerate_live_run_scripts_with_payload(db, run_id, target_snapshot_id, None)
}

/// Reads the live scope from one transaction; an exact payload witness avoids decoding it twice.
fn enumerate_live_run_scripts_with_payload(
    db: &Connection,
    run_id: &str,
    target_snapshot_id: Option<&str>,
    hint: Option<&WorkflowRunWavePayload<'_>>,
) -> Result<Vec<EffectiveScriptEntry>, DatabaseError> {
    let (current_snapshot_id, root_scope_id, raw_graph, raw_payload, hint_matches): (
        String,
        String,
        String,
        Option<String>,
        bool,
    ) = db.query_row(
        "SELECT r.snapshot_id, root.scope_id, snap.graph,
                CASE WHEN ?3 AND r.payload IS ?2 THEN NULL ELSE r.payload END,
                ?3 AND r.payload IS ?2
         FROM workflow_runs r
         JOIN workflow_run_root_scopes root ON root.run_id = r.id
         JOIN workflow_snapshots snap ON snap.id = r.snapshot_id
         WHERE r.id = ?1",
        params![
            run_id,
            hint.and_then(WorkflowRunWavePayload::raw),
            hint.and_then(WorkflowRunWavePayload::parsed).is_some()
        ],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;

    // Switching to another published snapshot starts a fresh configuration baseline (D4).
    if let Some(target_snap) = target_snapshot_id
        && target_snap != current_snapshot_id
    {
        let target_raw: String = db.query_row(
            "SELECT graph FROM workflow_snapshots WHERE id = ?1 AND is_deleted = 0",
            [target_snap],
            |row| row.get(0),
        )?;
        let graph = WorkflowGraph::parse(&target_raw).map_err(|_| DebugRejection::InvalidTarget)?;
        let mut entries = Vec::new();
        collect_all_script_nodes(&graph, &mut entries);
        return Ok(entries);
    }

    let revision = current_revision(db, run_id)?;
    let ops = load_applied_ops(db, run_id, &current_snapshot_id, revision)?;
    let base_json = parse_and_normalize_graph(&raw_graph)?;
    let top_graph = replay_in_memory(&base_json, &ops, None, None, None)?;

    let owned_payload;
    let payload = if let Some(cached) = hint.and_then(WorkflowRunWavePayload::parsed)
        && hint_matches
    {
        cached
    } else {
        owned_payload = raw_payload
            .as_deref()
            .map(serde_json::from_str::<ora_application::WorkflowRunPayload>)
            .transpose()?
            .unwrap_or_default();
        &owned_payload
    };
    // Foreach members share the root scope; use the run/iteration index to read only outer
    // positions without copying their execution payloads or scanning historical members.
    let mut stmt = db.prepare(
        "SELECT id, node_id, node_type, status
         FROM workflow_node_runs INDEXED BY idx_workflow_node_runs_iteration
         WHERE run_id = ?1 AND iteration IS NULL AND scope_id = ?2 AND is_deleted = 0
         ORDER BY created_at, id",
    )?;
    let mut rows = stmt.query(params![run_id, root_scope_id])?;
    let mut statuses = Vec::new();
    let mut live_containers = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let node_id: String = row.get(1)?;
        let node_type: String = row.get(2)?;
        let status = WorkflowNodeStatus::from_database_value(row.get(3)?)?;
        if matches!(node_type.as_str(), "iteration" | "loop")
            && !matches!(
                status,
                WorkflowNodeStatus::Succeeded
                    | WorkflowNodeStatus::Failed
                    | WorkflowNodeStatus::Cancelled
            )
        {
            live_containers.insert(node_id.clone(), id);
        }
        statuses.push((node_id, status));
    }
    // Share the same branch projection as recovery, including retained inactive branches.
    let predictions = condition_prediction::live_debug_condition_predictions(
        db,
        run_id,
        &current_snapshot_id,
        &root_scope_id,
        revision,
    )?;
    let possible =
        condition_prediction::possible_dispatch_nodes(&top_graph, statuses, payload, predictions);

    let mut entries = Vec::new();
    let mut foreach_bounds = BTreeMap::new();
    for node in top_graph.nodes() {
        if !possible.contains(&node.id) {
            continue;
        }
        if node.node_type == NodeType::Script {
            if let Some(owner) = top_graph.region_owner(&node.id) {
                if let Some(container_id) = live_containers.get(owner).map(String::as_str) {
                    let mut breakpoints = BTreeSet::new();
                    let bounds = match foreach_bounds.entry(owner) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(foreach_bounds::live_foreach_item_bounds(
                                db,
                                run_id,
                                &root_scope_id,
                                &top_graph,
                                payload,
                                owner,
                            )?)
                        }
                    };
                    if bounds.settled_at_start.contains(&node.id) {
                        continue;
                    }
                    let (start_index, end_index) = (bounds.start_index, bounds.end_index);
                    if end_index.is_some_and(|end| start_index as usize >= end) {
                        continue;
                    }
                    // Once an eligible item exists, its configuration is already in the graph
                    // when the active baseline has no applied revisions.
                    if ops.is_empty() {
                        entries.push(EffectiveScriptEntry {
                            node: node.clone(),
                            applicable_scope: None,
                        });
                        continue;
                    }
                    breakpoints.insert(start_index);
                    for op in &ops {
                        if op.node_id == node.id
                            && op.container_node_run_id.as_deref() == Some(container_id)
                            && let Some(idx) = op.index
                            && idx >= start_index
                            && end_index.is_none_or(|end| (idx as usize) < end)
                        {
                            breakpoints.insert(idx);
                        }
                    }
                    let bps: Vec<u32> = breakpoints.into_iter().collect();
                    for (pos, &bp) in bps.iter().enumerate() {
                        let g =
                            replay_in_memory(&base_json, &ops, Some(container_id), Some(bp), None)?;
                        if let Some(eff) = g.execution_node(&node.id).cloned() {
                            let label = if bps.len() > 1 {
                                Some(format_breakpoint_label(
                                    "item",
                                    bp,
                                    bps.get(pos + 1).copied(),
                                ))
                            } else {
                                None
                            };
                            entries.push(EffectiveScriptEntry {
                                node: eff,
                                applicable_scope: label,
                            });
                        }
                    }
                } else {
                    entries.push(EffectiveScriptEntry {
                        node: node.clone(),
                        applicable_scope: None,
                    });
                }
            } else {
                entries.push(EffectiveScriptEntry {
                    node: node.clone(),
                    applicable_scope: None,
                });
            }
        }
        if let Some((_, body)) = top_graph.loop_body(&node.id) {
            let live_loop = live_containers.get(node.id.as_str()).map(String::as_str);
            // Only revised Loop bodies need their latest round. The parent/round index
            // resolves it without reading historical round payloads.
            let active_round: Option<u32> = match live_loop {
                Some(container_id) if !ops.is_empty() => db.query_row(
                    "SELECT MAX(round_index) FROM workflow_execution_scopes WHERE parent_loop_node_run_id=?1 AND run_id=?2",
                    params![container_id,run_id], |r| r.get(0))?,
                _ => None,
            };
            for member in body.nodes() {
                if member.node_type != NodeType::Script {
                    continue;
                }
                if let (Some(container_id), Some(start_round)) = (live_loop, active_round) {
                    let mut breakpoints = BTreeSet::new();
                    breakpoints.insert(start_round);
                    for op in &ops {
                        if op.node_id == member.id
                            && op.container_node_run_id.as_deref() == Some(container_id)
                            && let Some(r) = op.round
                            && r >= start_round
                        {
                            breakpoints.insert(r);
                        }
                    }
                    let bps: Vec<u32> = breakpoints.into_iter().collect();
                    for (pos, &bp) in bps.iter().enumerate() {
                        let g =
                            replay_in_memory(&base_json, &ops, Some(container_id), None, Some(bp))?;
                        if let Some(eff) = g.execution_node(&member.id).cloned() {
                            let label = if bps.len() > 1 {
                                Some(format_breakpoint_label(
                                    "round",
                                    bp,
                                    bps.get(pos + 1).copied(),
                                ))
                            } else {
                                None
                            };
                            entries.push(EffectiveScriptEntry {
                                node: eff,
                                applicable_scope: label,
                            });
                        }
                    }
                } else {
                    entries.push(EffectiveScriptEntry {
                        node: member.clone(),
                        applicable_scope: None,
                    });
                }
            }
        }
    }

    Ok(entries)
}

fn collect_all_script_nodes(graph: &WorkflowGraph, out: &mut Vec<EffectiveScriptEntry>) {
    for node in graph.nodes() {
        if node.node_type == NodeType::Script {
            out.push(EffectiveScriptEntry {
                node: node.clone(),
                applicable_scope: None,
            });
        }
        if let Some((_, body)) = graph.loop_body(&node.id) {
            collect_all_script_nodes(body, out);
        }
    }
}

/// Reads the latest revision number for `run_id`, including `Pending` runs (revision 0).
fn current_revision(db: &Connection, run_id: &str) -> Result<u32, DatabaseError> {
    db.query_row(
        "SELECT COALESCE((SELECT MAX(revision) FROM workflow_debug_revisions WHERE run_id = ?1), 0)",
        [run_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn format_breakpoint_label(unit: &str, start: u32, next: Option<u32>) -> String {
    match next {
        Some(end) if end == start + 1 => format!("{unit} {start}"),
        Some(end) => format!("{unit} {start}..{}", end - 1),
        None => format!("{unit} {start}+"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::ScriptSource;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// A revised Script config in a v3 snapshot is used by later confirmation checks.
    #[test]
    fn applies_recorded_script_edits_inside_v3_workflow_documents() {
        let graph = json!({"schemaVersion":3,"name":"Imported","graph":{
            "nodes":[
                {"id":"start","data":{"kind":"start"}},
                {"id":"script","data":{"kind":"script","failureStrategy":"failBranch",
                    "scriptConfig":{"runtime":"javascript","source":{"kind":"inline","code":"return 1;"}}}},
                {"id":"fail","data":{"kind":"output"}}
            ],
            "edges":[{"source":"start","target":"script"},{"source":"script","target":"fail","sourceHandle":"fail"}]
        }});
        let base = parse_and_normalize_graph(&graph.to_string()).unwrap();
        let op = RecordedOp {
            node_type: "script".into(),
            node_id: "script".into(),
            container_node_run_id: None,
            index: None,
            round: None,
            patch: vec![WorkflowDebugPatch::Replace {
                path: "/scriptConfig/timeoutMs".into(),
                value: json!(35_000),
            }],
        };
        let edited = replay_in_memory(
            &base,
            &[op],
            /*container_node_run_id*/ None,
            /*index*/ None,
            /*round*/ None,
        )
        .unwrap();
        let script = edited.node("script").unwrap();
        assert_eq!(script.script_config.as_ref().unwrap().timeout_ms, 35_000);
        assert!(script.routes_failures);
    }

    /// A new body at item three composes with an older timeout override from item four.
    #[test]
    fn debug_preview_enumerates_each_suffix_configuration_at_its_breakpoint() {
        let config = json!({"runtime":"javascript","source":{"kind":"inline","code":"// original"},"outputs":[{"name":"val","valueType":"string"}]});
        let graph = json!({
            "nodes": [
                {"id":"start","data":{"kind":"start","inputVariables":[{"name":"items","valueType":"array[string]"}]}},
                {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","items"],"collectSelector":["script","val"]}}},
                {"id":"script","parentId":"iter","data":{"kind":"script","scriptConfig":config}},
                {"id":"independent","data":{"kind":"script","scriptConfig":config}},
                {"id":"out","data":{"kind":"output","outputs":[{"name":"result","variableSelector":["iter","output"]}]}}
            ],
            "edges": [
                {"source":"start","target":"iter"}, {"source":"iter","target":"script"},
                {"source":"start","target":"independent"}, {"source":"iter","target":"out"},
                {"source":"independent","target":"out"}
            ]
        });
        let base = parse_and_normalize_graph(&graph.to_string()).unwrap();
        let operation = |index, path: &str, value| RecordedOp {
            node_id: "script".into(),
            node_type: "script".into(),
            container_node_run_id: Some("foreach-attempt".into()),
            index: Some(index),
            round: None,
            patch: vec![WorkflowDebugPatch::Replace {
                path: path.into(),
                value,
            }],
        };
        let ops = [
            operation(3, "/scriptConfig/timeoutMs", json!(35_000)),
            operation(
                2,
                "/scriptConfig/source",
                json!({"kind":"inline","code":"// edited"}),
            ),
        ];
        let target = WorkflowDebugTarget {
            node_run_id: Some("item-three".into()),
            root_scope_id: None,
            scope_id: "root".into(),
            node_id: "script".into(),
            container_node_run_id: Some("foreach-attempt".into()),
            round: None,
            index: Some(2),
        };
        let entries = enumerate_preview_scope(
            &base,
            &ops,
            &target,
            &BTreeSet::from(["script"]),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        // An independent edit that reactivates the parked owner must enumerate the
        // same suffix revisions instead of reading only the original script.
        let mut sibling_target = target.clone();
        sibling_target.node_id = "independent".into();
        sibling_target.container_node_run_id = None;
        sibling_target.index = None;
        let parked = BTreeMap::from([(
            "iter".into(),
            ParkedScriptPosition {
                container_id: "foreach-attempt".into(),
                start: 2,
                settled_at_start: BTreeSet::new(),
            },
        )]);
        let reactivated = enumerate_preview_scope(
            &base,
            &ops,
            &sibling_target,
            &BTreeSet::from(["script"]),
            &parked,
            &BTreeSet::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(reactivated, entries);
        let kept = BTreeSet::from(["script".into()]);
        let suffix = enumerate_preview_scope(
            &base,
            &ops,
            &target,
            &BTreeSet::from(["script"]),
            &BTreeMap::new(),
            &kept,
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(suffix, entries[1..]);

        let last_item = BTreeMap::from([("iter".into(), 3)]);
        let bounded = enumerate_preview_scope(
            &base,
            &ops,
            &target,
            &BTreeSet::from(["script"]),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &last_item,
        )
        .unwrap();
        assert_eq!(bounded, entries[..1]);
        let shortened_source = BTreeMap::from([("iter".into(), 1)]);
        let existing_item = enumerate_preview_scope(
            &base,
            &ops,
            &target,
            &BTreeSet::from(["script"]),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &shortened_source,
        )
        .unwrap();
        assert_eq!(existing_item, bounded);
        let parked_item = enumerate_preview_scope(
            &base,
            &ops,
            &sibling_target,
            &BTreeSet::from(["script"]),
            &parked,
            &BTreeSet::new(),
            &shortened_source,
        )
        .unwrap();
        assert_eq!(parked_item, bounded);
        let mut parked_last = parked;
        parked_last
            .get_mut("iter")
            .unwrap()
            .settled_at_start
            .insert("script".into());
        let no_future = enumerate_preview_scope(
            &base,
            &ops,
            &sibling_target,
            &BTreeSet::from(["script"]),
            &parked_last,
            &BTreeSet::new(),
            &last_item,
        )
        .unwrap();
        assert!(no_future.is_empty());
        let kept_after_shrink = enumerate_preview_scope(
            &base,
            &ops,
            &sibling_target,
            &BTreeSet::from(["script"]),
            &parked_last,
            &BTreeSet::new(),
            &shortened_source,
        )
        .unwrap();
        assert!(kept_after_shrink.is_empty());
        let later_item = BTreeMap::from([("iter".into(), 4)]);
        let future = enumerate_preview_scope(
            &base,
            &ops,
            &sibling_target,
            &BTreeSet::from(["script"]),
            &parked_last,
            &BTreeSet::new(),
            &later_item,
        )
        .unwrap();
        assert_eq!(future.len(), 1);
        assert_eq!(future[0].applicable_scope.as_deref(), Some("item 3"));
        assert_eq!(
            future[0].node.script_config.as_ref().unwrap().timeout_ms,
            35_000
        );
        let actual = entries
            .into_iter()
            .map(|entry| {
                let config = entry.node.script_config.unwrap();
                let ScriptSource::Inline { code } = config.source else {
                    panic!("expected inline source")
                };
                (
                    entry.node.id,
                    code,
                    config.timeout_ms,
                    entry.applicable_scope,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            vec![
                (
                    "script".into(),
                    "// edited".into(),
                    60_000,
                    Some("item 2".into())
                ),
                (
                    "script".into(),
                    "// edited".into(),
                    35_000,
                    Some("item 3+".into())
                ),
            ]
        );
    }
}
