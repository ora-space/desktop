//! Admission for task-blocked and interactive attempts at their persisted execution position.

use super::*;
use crate::{DatabaseError, repository::workflow_run::find_node_run_by_id};
use ora_application::{BlockedTaskOutcome, BlockedTaskVerdict, WorkflowGraph};
use ora_domain::SessionHostCapabilities;
use rusqlite::Connection;

/// Identifies the owning foreach item when a failed or parked node is in a region.
pub(super) struct IterationPosition {
    pub owner: String,
    pub index: u32,
    pub members: Vec<String>,
}

/// Loads the effective graph for this exact attempt, including an applied debug revision.
fn effective_graph(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<Option<WorkflowGraph>, DatabaseError> {
    match crate::workflow_debug::revised_graph_at(db, row.run_id.as_ref(), row.id.as_ref()) {
        Ok(Some(graph)) => return Ok(Some(graph)),
        Ok(None) => {}
        Err(DatabaseError::WorkflowDebug(_) | DatabaseError::CorruptWorkflowRunState(_)) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    let raw: Option<String> = db
        .query_row(
            "SELECT s.graph FROM workflow_runs r JOIN workflow_snapshots s ON s.id=r.snapshot_id
         WHERE r.id=?1 AND r.is_deleted=0 AND s.is_deleted=0",
            [row.run_id.as_ref()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|raw| WorkflowGraph::parse(&raw).ok()))
}

/// Resolves the region owner and exact iteration from persisted node ownership.
pub(super) fn iteration_position(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<Option<IterationPosition>, DatabaseError> {
    if row.iteration.is_none() {
        return Ok(None);
    }
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(None);
    };
    Ok(iteration_position_in_graph(&graph, row))
}

/// Uses already resolved graph ownership without reparsing the attempt revision.
fn iteration_position_in_graph(
    graph: &WorkflowGraph,
    row: &WorkflowNodeRun,
) -> Option<IterationPosition> {
    let index = row.iteration?;
    let owner = graph.region_owner(&row.node_id)?;
    let region = graph.region(owner)?;
    Some(IterationPosition {
        owner: owner.to_owned(),
        index,
        members: region.member_ids.clone(),
    })
}

/// A live iteration member with an unhandled failed sibling has no valid task-wait destination.
pub(super) fn iteration_has_failed(
    db: &Connection,
    row: &WorkflowNodeRun,
    position: &IterationPosition,
) -> Result<bool, DatabaseError> {
    let members = serde_json::to_string(&position.members)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workflow_node_runs n WHERE n.scope_id=?1 AND n.iteration=?2
          AND n.node_id IN (SELECT value FROM json_each(?3)) AND n.is_deleted=0 AND n.status=?4
          AND NOT EXISTS(SELECT 1 FROM workflow_debug_attempts a, workflow_debug_attempts b
              WHERE a.node_run_id=?5 AND b.node_run_id=n.id AND a.container_attempt IS NOT NULL
                AND b.container_attempt IS NOT NULL AND a.container_attempt<>b.container_attempt))",
        params![
            row.scope_id.as_ref(),
            position.index,
            members,
            WorkflowNodeStatus::Failed.database_value(),
            row.id.as_ref()
        ],
        |r| r.get(0),
    )?)
}

/// Resolves the unbooked current item's physical owner, including during terminal run convergence.
pub(super) fn current_iteration_owner(
    db: &Connection,
    row: &WorkflowNodeRun,
    position: &IterationPosition,
    payload: Option<&str>,
) -> Result<Option<String>, DatabaseError> {
    let Some(payload) =
        payload.and_then(|raw| serde_json::from_str::<WorkflowRunPayload>(raw).ok())
    else {
        return Ok(None);
    };
    if payload
        .iteration_ledger(&position.owner)
        .is_some_and(|ledger| ledger.contains_key(&position.index))
    {
        return Ok(None);
    }
    let members = serde_json::to_string(&position.members)?;
    Ok(db
        .query_row(
            "SELECT n.id FROM workflow_node_runs n
         JOIN workflow_run_root_scopes root ON root.scope_id=n.scope_id
         WHERE n.scope_id=?1 AND n.node_id=?2
           AND n.iteration IS NULL AND n.status=?3 AND n.is_deleted=0
           AND NOT EXISTS(SELECT 1 FROM workflow_debug_attempts a WHERE a.node_run_id=?6
               AND a.container_attempt IS NOT NULL AND a.container_attempt<>n.id)
           AND (SELECT MAX(iteration) FROM workflow_node_runs WHERE scope_id=?1 AND is_deleted=0
               AND node_id IN (SELECT value FROM json_each(?4)))=?5",
            params![
                row.scope_id.as_ref(),
                position.owner,
                WorkflowNodeStatus::Running.database_value(),
                members,
                position.index,
                row.id.as_ref(),
            ],
            |row| row.get(0),
        )
        .optional()?)
}

/// Proves that `row` sits at a live execution position in `graph` without changing any state.
///
/// When `require_no_failed_iteration` is false (used for stopping an in-flight interactive turn
/// inside a doomed `foreach` item), a sibling failure does not block admission.
fn active_execution_position_in_graph(
    db: &Connection,
    row: &WorkflowNodeRun,
    graph: &WorkflowGraph,
    require_no_failed_iteration: bool,
) -> Result<bool, DatabaseError> {
    let Some((root, payload, parent, state, scope_status)) = db
        .query_row(
            "SELECT root.scope_id, r.payload, s.parent_loop_node_run_id, s.state,s.status
         FROM workflow_runs r JOIN workflow_run_root_scopes root ON root.run_id=r.id
         JOIN workflow_execution_scopes s ON s.id=?2 AND s.run_id=r.id
         JOIN workflows w ON w.id=r.workflow_id AND w.is_deleted=0
         WHERE r.id=?1 AND r.run_status=?3 AND r.is_deleted=0",
            params![
                row.run_id.as_ref(),
                row.scope_id.as_ref(),
                WorkflowRunStatus::Running.database_value()
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(false);
    };
    if row.scope_id.as_ref() == root {
        if row.iteration.is_none() {
            return Ok(parent.is_none()
                && graph.region_owner(&row.node_id).is_none()
                && graph.loop_owner(&row.node_id).is_none());
        }
        let Some(position) = iteration_position_in_graph(graph, row) else {
            return Ok(false);
        };
        if parent.is_some()
            || (require_no_failed_iteration && iteration_has_failed(db, row, &position)?)
        {
            return Ok(false);
        }
        return Ok(current_iteration_owner(db, row, &position, payload.as_deref())?.is_some());
    }
    let Some(parent) = parent else {
        return Ok(false);
    };
    let Some(owner) = graph.loop_owner(&row.node_id) else {
        return Ok(false);
    };
    if row.iteration.is_some()
        || scope_status != Some(WorkflowScopeStatus::Running.database_value())
        || state
            .and_then(|raw| serde_json::from_str::<LoopRoundExecutionState>(&raw).ok())
            .is_none_or(|state| state.exit.is_some())
    {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workflow_node_runs n WHERE n.id=?1 AND n.scope_id=?2 AND n.node_id=?3
           AND n.status=?4 AND n.is_deleted=0)",
        params![
            parent,
            root,
            owner,
            WorkflowNodeStatus::Running.database_value()
        ],
        |r| r.get(0),
    )?)
}

/// Proves live execution position without restricting node semantics (used by park compensation
/// and deferred attention re-verification).
pub(super) fn active_execution_position(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(false);
    };
    active_execution_position_in_graph(db, row, &graph, /*require_no_failed_iteration*/ true)
}

/// Proves live automatic task-blocking ownership without publishing any output or changing state.
pub(super) fn active_position(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(false);
    };
    if !graph
        .execution_node(&row.node_id)
        .and_then(|node| node.agent_config.as_ref())
        .is_some_and(|config| !config.interactive && config.failure_block_criteria.is_some())
    {
        return Ok(false);
    }
    active_execution_position_in_graph(db, row, &graph, /*require_no_failed_iteration*/ true)
}

/// Proves live interactive ownership at the row's current execution position.
pub(super) fn active_interactive_position(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(false);
    };
    if !graph
        .execution_node(&row.node_id)
        .and_then(|node| node.agent_config.as_ref())
        .is_some_and(|config| config.interactive)
    {
        return Ok(false);
    }
    active_execution_position_in_graph(db, row, &graph, /*require_no_failed_iteration*/ true)
}

/// Proves that an in-flight interactive turn may be stopped by the user.
///
/// Stopping does not require a `foreach` item to be failure-free: a doomed item's running
/// interactive turn must still be stoppable so it does not keep writing to the shared worktree.
pub(super) fn active_stop_position(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    if row.status != WorkflowNodeStatus::Running || row.node_type != "agent" {
        return Ok(false);
    }
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(false);
    };
    if !graph
        .execution_node(&row.node_id)
        .and_then(|node| node.agent_config.as_ref())
        .is_some_and(|config| config.interactive)
    {
        return Ok(false);
    }
    active_execution_position_in_graph(db, row, &graph, /*require_no_failed_iteration*/ false)
}

/// Validates a persisted interactive `Pending` wait for boot sweep and reconcile.
///
/// Scoped (`foreach` / `while`) waits must prove all four D4.1 conditions: parseable effective
/// graph declaring `interactive: true`, live `active_execution_position`, existing non-deleted
/// `sessions` row with required host capabilities, and a parseable `payload.completion` object.
/// Root-level waits preserve pre-upgrade compatibility for rows parked before snapshots existed.
pub(super) fn active_interactive_waiting(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    if row.status != WorkflowNodeStatus::Pending || row.node_type != "agent" {
        return Ok(false);
    }
    let Some(session_id) = row.session_id.as_ref() else {
        return Ok(false);
    };
    let Some(graph) = effective_graph(db, row)? else {
        return Ok(false);
    };
    let Some(config) = graph
        .execution_node(&row.node_id)
        .and_then(|node| node.agent_config.as_ref())
        .filter(|config| config.interactive)
    else {
        return Ok(false);
    };
    let root_scope_id: Option<String> = db
        .query_row(
            "SELECT scope_id FROM workflow_run_root_scopes WHERE run_id = ?1",
            [row.run_id.as_ref()],
            |r| r.get(0),
        )
        .optional()?;
    let is_scoped =
        row.iteration.is_some() || root_scope_id.as_deref() != Some(row.scope_id.as_ref());
    // Root-level waits keep pre-upgrade compatibility (including surviving boot sweep on a
    // Failed run so resume can reconnect the user's session); ADR D4.1's four conditions apply
    // to scoped (`foreach` / `while`) waits.
    if !is_scoped {
        return Ok(true);
    }
    if !active_execution_position_in_graph(
        db, row, &graph, /*require_no_failed_iteration*/ true,
    )? {
        return Ok(false);
    }
    // Scoped interactive waits require a valid CompletionSnapshot and a live session with
    // matching host capabilities (no silent session recreation after restart).
    if ora_application::parse_completion_snapshot(row.payload.as_deref()).is_none() {
        return Ok(false);
    }
    let Some(raw_caps): Option<String> = db
        .query_row(
            "SELECT host_capabilities FROM sessions WHERE id = ?1 AND is_deleted = 0",
            [session_id.as_ref()],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let Ok(caps) = SessionHostCapabilities::from_database_value(&raw_caps) else {
        return Ok(false);
    };
    if config.failure_block_criteria.is_some()
        && !caps.contains(SessionHostCapabilities::WorkflowTaskVerdict)
    {
        return Ok(false);
    }
    if config.handoff && !caps.contains(SessionHostCapabilities::WorkflowHandoff) {
        return Ok(false);
    }
    Ok(true)
}

/// Checks the complete parked candidate for admission by retry, force, and boot recovery.
pub(super) fn active_task_block(
    db: &Connection,
    row: &WorkflowNodeRun,
) -> Result<bool, DatabaseError> {
    Ok(row.status == WorkflowNodeStatus::Pending
        && row.node_type == "agent"
        && BlockedTaskVerdict::from_payload(row.payload.as_deref()).is_some()
        && BlockedTaskOutcome::from_payload(row.payload.as_deref()).is_some()
        && active_position(db, row)?)
}

impl SqliteWorkflowRunEngineRepository {
    /// Validates one observed task-blocked attempt against its current execution position.
    pub fn active_task_block_position(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let Some(row) = find_node_run_by_id(db, node_run_id)? else {
                    return Ok(false);
                };
                active_task_block(db, &row)
            })
            .map_err(engine_repository_error_from_database)
    }

    /// Validates one observed attempt against its current execution position (shared layer).
    pub fn active_execution_position(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let Some(row) = find_node_run_by_id(db, node_run_id)? else {
                    return Ok(false);
                };
                active_execution_position(db, &row)
            })
            .map_err(engine_repository_error_from_database)
    }

    /// Validates one observed interactive attempt against its current execution position.
    pub fn active_interactive_position(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let Some(row) = find_node_run_by_id(db, node_run_id)? else {
                    return Ok(false);
                };
                active_interactive_position(db, &row)
            })
            .map_err(engine_repository_error_from_database)
    }

    /// Validates one persisted interactive `Pending` row for boot sweep and reconcile.
    pub fn active_interactive_waiting(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let Some(row) = find_node_run_by_id(db, node_run_id)? else {
                    return Ok(false);
                };
                active_interactive_waiting(db, &row)
            })
            .map_err(engine_repository_error_from_database)
    }

    /// Validates whether a running interactive turn may be stopped by the user.
    pub fn active_stop_position(
        &self,
        node_run_id: &WorkflowNodeRunId,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|db| {
                let Some(row) = find_node_run_by_id(db, node_run_id)? else {
                    return Ok(false);
                };
                active_stop_position(db, &row)
            })
            .map_err(engine_repository_error_from_database)
    }
}
