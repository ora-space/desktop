use super::engine_repository_error_from_database;
use crate::repository::RepositoryPool;
use ora_application::{
    RepositoryError, ResumeWorkflowRunResult, SnapshotIncompatibility, WorkflowGraph,
    WorkflowRunPayload, WorkflowSkillReceipt, dependency_node_ids_for_retained_rows,
    plan_snapshot_resume_switch, resume_with_parked_foreach,
};
#[cfg(test)]
use ora_domain::WorkflowRunStatus;
use ora_domain::{
    WorkflowNodeStatus, WorkflowRun, WorkflowRunId, WorkflowSnapshot, WorkflowSnapshotId,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::BTreeSet;

/// Identifies the database state used by a snapshot-resume precheck.
#[derive(Debug, PartialEq)]
pub struct SnapshotResumeBasis {
    revision: i64,
    root: ora_domain::WorkflowScopeId,
    node_ids_to_clear: Vec<String>,
    row_versions: String,
    scopes: String,
    round_replays: String,
    handled_history: bool,
    possible_dispatch_nodes: BTreeSet<String>,
    effective_scripts: Vec<crate::workflow_debug::EffectiveScriptEntry>,
}

impl SnapshotResumeBasis {
    /// Returns the target-graph clear plan that is revalidated inside the commit transaction.
    pub fn node_ids_to_clear(&self) -> &[String] {
        &self.node_ids_to_clear
    }

    /// Effective script configs of the post-recovery scheduling scope.
    pub fn effective_scripts(&self) -> &[crate::workflow_debug::EffectiveScriptEntry] {
        &self.effective_scripts
    }

    /// The actual post-recovery scheduling scope produced by the preview transaction.
    pub fn possible_dispatch_nodes(&self) -> &BTreeSet<String> {
        &self.possible_dispatch_nodes
    }
}
/// Replans recovery against the latest rows, scopes and replay state while holding the write
/// transaction. Preview rolls the very same transition back, so exemptions cannot exceed the
/// rows and values cleared by the commit path.
pub(super) fn snapshot_resume(
    pool: &RepositoryPool,
    run: &WorkflowRun,
    source: &WorkflowSnapshot,
    target: &WorkflowSnapshot,
    commit: Option<(&SnapshotResumeBasis, &WorkflowSkillReceipt)>,
    now: i64,
) -> Result<Result<SnapshotResumeBasis, SnapshotIncompatibility>, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let tx = Transaction::new(connection, TransactionBehavior::Immediate)?;
        crate::repository::ensure_workflow_live(&tx, run.id.as_ref())?;
        let reject = |reason: &str| Ok(Err(SnapshotIncompatibility { reason: reason.to_owned() }));
        let current = tx.query_row(
            "SELECT snapshot_id,run_status,payload FROM workflow_runs WHERE id=?1 AND is_deleted=0",
            [run.id.as_ref()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<String>>(2)?)),
        ).optional()?;
        if current != Some((source.id.to_string(), run.status.database_value(), run.payload.clone())) {
            return reject("snapshot_resume_changed");
        }
        for snapshot in [source, target] {
            let frozen = tx.query_row(
                "SELECT graph,version FROM workflow_snapshots WHERE id=?1 AND workflow_id=?2 AND is_deleted=0",
                params![snapshot.id.as_ref(), run.workflow_id.as_ref()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            ).optional()?;
            if frozen != Some((snapshot.graph.clone(), snapshot.version.clone())) {
                return reject("snapshot_resume_changed");
            }
        }
        let switching = source.id != target.id;
        if switching && target.version == "draft" {
            return reject("draft_snapshot");
        }
        let document: serde_json::Value = serde_json::from_str(&target.graph)?;
        let has_handled_history: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workflow_node_runs WHERE run_id=?1 AND status=?2)",
            params![run.id.as_ref(), WorkflowNodeStatus::FailedHandled.database_value()],
            |row| row.get(0),
        )?;
        if switching && has_handled_history && document["schemaVersion"] != 3 {
            return reject("failed_handled_requires_v3");
        }
        let old_graph = match WorkflowGraph::parse(&source.graph) {
            Ok(graph) => graph,
            Err(_) => return reject("invalid_snapshot_graph"),
        };
        let graph = match WorkflowGraph::parse(&target.graph) {
            Ok(graph) => graph,
            Err(_) => return reject("invalid_snapshot_graph"),
        };
        let rows = super::super::workflow_run::list_node_runs(&tx, &run.id)?;
        let payload: WorkflowRunPayload = run.payload.as_deref()
            .map(serde_json::from_str).transpose()?.unwrap_or_else(|| {
                WorkflowRunPayload::new(ora_contracts::WorkflowRunLocale::ZhCn, Default::default())
            });
        let root = super::super::workflow_scope::current_root_scope(&tx, &run.id)?;
        let node_ids_to_clear = resume_with_parked_foreach(&graph, &rows, &payload, &root);
        let mut basis = SnapshotResumeBasis {
            revision: tx.query_row(
                "SELECT COALESCE(MAX(revision),0) FROM workflow_debug_revisions WHERE run_id=?1",
                [run.id.as_ref()], |row| row.get(0),
            )?,
            row_versions: tx.query_row(
                "SELECT json_group_array(json_array(node_id,version)) FROM
                 (SELECT node_id,version FROM workflow_debug_node_versions WHERE run_id=?1 ORDER BY node_id)",
                [run.id.as_ref()], |row| row.get(0),
            )?,
            scopes: tx.query_row(
                "SELECT json_group_array(json_array(id,parent_loop_node_run_id,round_index,status,state))
                 FROM (SELECT * FROM workflow_execution_scopes WHERE run_id=?1 ORDER BY id)",
                [run.id.as_ref()], |row| row.get(0),
            )?,
            round_replays: tx.query_row(
                "SELECT json_group_array(json_array(scope_id,operation_id,awaiting_replay)) FROM
                 (SELECT h.scope_id,h.operation_id,h.awaiting_replay
                  FROM workflow_debug_round_history h
                  JOIN workflow_execution_scopes s ON s.id=h.scope_id
                  WHERE s.run_id=?1 ORDER BY h.scope_id,h.operation_id)",
                [run.id.as_ref()], |row| row.get(0),
            )?,
            root,
            node_ids_to_clear,
            handled_history: has_handled_history,
            possible_dispatch_nodes: BTreeSet::new(),
            effective_scripts: Vec::new(),
        };
        let (result, restored) = super::resume::resume_in_transaction(
            &tx, &run.id, basis.node_ids_to_clear(), now,
        )?;
        if result != ResumeWorkflowRunResult::Resumed {
            return reject("snapshot_resume_not_resumable");
        }
        let retained = super::super::workflow_run::list_node_runs(&tx, &run.id)?;
        let raw: Option<String> = tx.query_row(
            "SELECT payload FROM workflow_runs WHERE id=?1",
            [run.id.as_ref()],
            |row| row.get(0),
        )?;
        let mut resumed: WorkflowRunPayload = raw.as_deref()
            .map(serde_json::from_str).transpose()?.unwrap_or_else(|| payload.clone());
        basis.possible_dispatch_nodes =
            dependency_node_ids_for_retained_rows(&graph, &retained, &resumed, &basis.root);
        basis.effective_scripts = crate::workflow_debug::enumerate_live_run_scripts(
            &tx, run.id.as_ref(), Some(target.id.as_ref()),
        )?;
        basis.effective_scripts.retain(|entry| basis.possible_dispatch_nodes.contains(&entry.node.id));
        if commit.is_some_and(|(expected, _)| expected != &basis) {
            return reject("snapshot_resume_changed");
        }
        if switching {
            let plan = match plan_snapshot_resume_switch(
                &old_graph, &graph, &rows, &retained, &payload.variable_pool, &resumed.variable_pool, &restored,
            ) {
                Ok(plan) => plan,
                Err(error) => return Ok(Err(error)),
            };
            resumed.start_node_id = graph.start_node().map(|node| node.id.clone());
            resumed.variable_pool = plan.variable_pool;
        }
        if let Some((_, receipt)) = commit {
            resumed.skill_receipt = receipt.clone();
            tx.execute(
                "UPDATE workflow_runs SET snapshot_id=?2,payload=?3 WHERE id=?1",
                params![run.id.as_ref(), target.id.as_ref(), serde_json::to_string(&resumed)?],
            )?;
            if switching {
                start_configuration_baseline(&tx, &run.id, &target.id)?;
            }
            tx.commit()?;
        }
        Ok(Ok(basis))
    })
    .map_err(engine_repository_error_from_database)
}

/// Records the new frozen configuration baseline with its monotonically increasing revision.
fn start_configuration_baseline(
    tx: &Transaction<'_>,
    run_id: &WorkflowRunId,
    snapshot_id: &WorkflowSnapshotId,
) -> Result<(), crate::DatabaseError> {
    tx.execute(
        "INSERT INTO workflow_debug_baselines(run_id,revision,snapshot_id)
         SELECT ?1,COALESCE((SELECT MAX(revision) FROM workflow_debug_revisions WHERE run_id=?1),0)+1,?2",
        params![run_id.as_ref(), snapshot_id.as_ref()],
    )?;
    Ok(())
}

/// Recreates a historical switch that points a Failed/Cancelled run at another snapshot, stores the migrated payload and starts
/// a new configuration baseline in the same transaction, even before the first debug edit.
///
/// Returns `false` when the run is missing or not in a resumable status.
#[cfg(test)]
pub(super) fn switch_run_snapshot(
    pool: &RepositoryPool,
    run_id: &WorkflowRunId,
    snapshot_id: &WorkflowSnapshotId,
    payload_json: &str,
    now: i64,
) -> Result<bool, RepositoryError> {
    pool.with_connection_mut(|connection| {
        let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
        crate::repository::ensure_workflow_live(&transaction, run_id.as_ref())?;
        // A switch starts a new configuration baseline; it must not overtake a confirmation that
        // is still stopping or holds an unreleased fence.
        crate::workflow_debug::fence::ensure_inactive(&transaction, run_id.as_ref())?;
        let updated = transaction.execute(
            "UPDATE workflow_runs SET snapshot_id = ?2, payload = ?3, updated_at = ?4
             WHERE id = ?1 AND is_deleted = 0 AND run_status IN (?5, ?6)",
            params![
                run_id.as_ref(),
                snapshot_id.as_ref(),
                payload_json,
                now,
                WorkflowRunStatus::Failed.database_value(),
                WorkflowRunStatus::Cancelled.database_value(),
            ],
        )?;
        // The switch is the only event that resets the configuration baseline. It commits the
        // new snapshot together with a new run revision, so earlier run-local edits stay
        // readable as history and are never replayed again.
        if updated > 0 {
            start_configuration_baseline(&transaction, run_id, snapshot_id)?;
        }
        transaction.commit()?;
        Ok(updated > 0)
    })
    .map_err(engine_repository_error_from_database)
}
