use ora_application::{
    DeleteWorkflowRunResult, RepositoryError, WorkflowRunCreateOutcome, WorkflowRunRepository,
};
use ora_domain::{
    AuditFields, ProjectId, SessionId, SessionStatus, WorkflowId, WorkflowNodeRun,
    WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRun, WorkflowRunDetail, WorkflowRunId,
    WorkflowRunStatus, WorkflowScopeStatus, WorkflowSnapshotId, WorkspaceId,
};
use rusqlite::{OptionalExtension, Row, ToSql, Transaction, TransactionBehavior, params};

use crate::repository::RepositoryPool;

mod failed_attempts;
mod iteration_totals;

/// Persists workflow runs directly under workspaces and keeps node history under each run.
#[derive(Clone, Debug)]
pub struct SqliteWorkflowRunRepository {
    pool: RepositoryPool,
}

impl SqliteWorkflowRunRepository {
    /// Builds a run repository from the shared repository pool.
    pub fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Reads only pending identities and payloads when an in-flight completion may
    /// mask a run's waiting flag. Never load the full execution history for a list row.
    pub fn pending_node_payloads(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<Vec<(String, Option<String>)>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let mut statement = connection.prepare(
                    "SELECT id, payload FROM workflow_node_runs
                 WHERE run_id = ?1 AND status = 0 AND is_deleted = 0",
                )?;
                let rows = statement.query_map(params![run_id.as_ref()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Checks historical execution overlap, including deleted runs whose files remain on disk.
    pub fn other_run_ran_since(
        &self,
        workspace_id: &WorkspaceId,
        run_id: &WorkflowRunId,
        earliest: i64,
    ) -> Result<bool, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM workflow_runs
                 WHERE workspace_id = ?1 AND id <> ?2 AND started_at IS NOT NULL
                   AND (finished_at IS NULL OR finished_at >= ?3))",
                        params![workspace_id.as_ref(), run_id.as_ref(), earliest],
                        |row| row.get(0),
                    )
                    .map_err(Into::into)
            })
            .map_err(workflow_run_repository_error_from_database)
    }
}

impl WorkflowRunRepository for SqliteWorkflowRunRepository {
    /// Inserts a run after validating its workspace admission in the same transaction.
    fn create_run(&self, run: WorkflowRun) -> Result<WorkflowRunCreateOutcome, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                let workspace_visible = transaction
                    .query_row(
                        "SELECT 1 FROM workspaces w
                         JOIN projects p ON p.id = w.project_id AND p.is_deleted = 0
                         JOIN workspace_provisioning wp ON wp.workspace_id = w.id
                         WHERE w.id = ?1 AND w.is_deleted = 0 AND w.lifecycle = 'active'
                           AND wp.state = 'ready'",
                        params![run.workspace_id.as_ref()],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                if !workspace_visible {
                    return Ok(WorkflowRunCreateOutcome::WorkspaceNotVisible);
                }
                let inserted = transaction.execute(
                    "INSERT INTO workflow_runs (id, workspace_id, workflow_id, snapshot_id, name, run_status, state, input, output, error, payload, started_at, finished_at, created_at, updated_at, is_deleted)
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16
                     WHERE EXISTS (
                         SELECT 1 FROM workflows w JOIN workflow_snapshots s ON s.workflow_id = w.id
                         WHERE w.id = ?3 AND s.id = ?4 AND w.is_deleted = 0 AND s.is_deleted = 0
                     )",
                    params![
                        run.id.as_ref(),
                        run.workspace_id.as_ref(),
                        run.workflow_id.as_ref(),
                        run.snapshot_id.as_ref(),
                        &run.name,
                        run.status.database_value(),
                        run.state.as_deref(),
                        run.input.as_deref(),
                        run.output.as_deref(),
                        run.error.as_deref(),
                        run.payload.as_deref(),
                        run.started_at,
                        run.finished_at,
                        run.audit_fields.created_at,
                        run.audit_fields.updated_at,
                        i64::from(run.audit_fields.is_deleted),
                    ],
                )?;
                if inserted == 0 {
                    return Ok(WorkflowRunCreateOutcome::WorkflowNotVisible);
                }
                transaction.commit()?;
                Ok(WorkflowRunCreateOutcome::Created(Box::new(run)))
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Loads one visible workflow run without consulting any task row.
    fn find_run(&self, run_id: &WorkflowRunId) -> Result<Option<WorkflowRun>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                let mut statement = connection.prepare(run_select_sql())?;
                let mut rows = statement.query(params![run_id.as_ref()])?;
                rows.next()?.map(map_run_row).transpose()
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Loads a run, its direct workspace identity, its project, and node history from one
    /// consistent read snapshot.
    fn get_run_detail(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<Option<WorkflowRunDetail>, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Deferred)?;
                let Some(run) = load_run(&transaction, run_id)? else {
                    return Ok(None);
                };
                let project_id = transaction.query_row(
                    "SELECT project_id FROM workspaces WHERE id = ?1",
                    params![run.workspace_id.as_ref()],
                    |row| row.get::<_, String>(0),
                )?;
                let nodes = list_node_runs(&transaction, run_id)?;
                let iteration_total_items = iteration_totals::resolve(&transaction, &run, &nodes)?;
                let detail = WorkflowRunDetail {
                    workflow_deleted: workflow_deleted(&transaction, run.id.as_ref())?,
                    root_scope_id: super::workflow_scope::current_root_scope(&transaction, run_id)?,
                    name: run.name.clone(),
                    workspace_id: run.workspace_id.clone(),
                    project_id: ProjectId::new(project_id),
                    nodes,
                    iteration_total_items,
                    scopes: super::workflow_scope::list_rounds(&transaction, run_id)?,
                    failed_attempts: failed_attempts::list_failed_attempts(&transaction, run_id)?,
                    run,
                };
                transaction.commit()?;
                Ok(Some(detail))
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Lists visible runs by their workspace's project without traversing Task.
    fn list_runs_by_project(
        &self,
        project_id: &ProjectId,
    ) -> Result<Vec<ora_domain::WorkflowRunSummary>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                list_summary_rows(
                    connection,
                    "wr.workspace_id IN (SELECT id FROM workspaces WHERE project_id = ?1 AND is_deleted = 0)",
                    &[&project_id.as_ref()],
                )
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Lists visible runs for one workflow while retaining their direct workspace ids.
    fn list_runs_by_workflow(
        &self,
        workflow_id: &WorkflowId,
    ) -> Result<Vec<ora_domain::WorkflowRunSummary>, RepositoryError> {
        self.pool
            .with_connection(|connection| {
                list_summary_rows(connection, "wr.workflow_id = ?1", &[&workflow_id.as_ref()])
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Lists the node-run records of one visible run in stable ascending order.
    fn list_node_runs(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<Vec<WorkflowNodeRun>, RepositoryError> {
        self.pool
            .with_connection(|connection| list_node_runs(connection, run_id))
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Renames a visible run in place while keeping its workspace-owned execution identity.
    fn rename_run(
        &self,
        run_id: &WorkflowRunId,
        name: String,
        updated_at: i64,
    ) -> Result<Option<WorkflowRun>, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                let changed = transaction.execute(
                    "UPDATE workflow_runs SET name = ?2, updated_at = ?3
                     WHERE id = ?1 AND is_deleted = 0",
                    params![run_id.as_ref(), name, updated_at],
                )?;
                transaction.commit()?;
                if changed == 0 {
                    Ok(None)
                } else {
                    load_run(connection, run_id)
                }
            })
            .map_err(workflow_run_repository_error_from_database)
    }

    /// Soft-deletes the run, node rows, and sessions owned by its node bindings after refusing active execution.
    fn soft_delete_run(
        &self,
        run_id: &WorkflowRunId,
        deleted_at: i64,
    ) -> Result<DeleteWorkflowRunResult, RepositoryError> {
        self.pool
            .with_connection_mut(|connection| {
                let transaction = Transaction::new(connection, TransactionBehavior::Immediate)?;
                let Some(_workspace_id) = transaction
                    .query_row(
                        "SELECT workspace_id FROM workflow_runs WHERE id = ?1 AND is_deleted = 0",
                        params![run_id.as_ref()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                else {
                    return Ok(DeleteWorkflowRunResult::NotFound);
                };
                // `Pending` is both "created, not started" and a HITL pause. Only the
                // latter is active: it has non-terminal node rows. Treating every
                // Pending run as live blocked deleting a run the user created but
                // never executed.
                let active = transaction.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM workflow_runs
                        WHERE id = ?1 AND run_status = ?2 AND is_deleted = 0
                    ) OR EXISTS(
                        SELECT 1 FROM workflow_node_runs
                        WHERE run_id = ?1 AND status IN (?3, ?4) AND is_deleted = 0
                    ) OR EXISTS(
                        SELECT 1
                        FROM sessions s
                        JOIN workflow_node_runs n ON n.session_id = s.id
                        WHERE n.run_id = ?1
                          AND n.is_deleted = 0
                          AND s.status = ?5
                          AND s.is_deleted = 0
                    )",
                    params![
                        run_id.as_ref(),
                        WorkflowRunStatus::Running.database_value(),
                        WorkflowNodeStatus::Pending.database_value(),
                        WorkflowNodeStatus::Running.database_value(),
                        SessionStatus::Running.database_value(),
                    ],
                    |row| row.get::<_, i64>(0),
                )? != 0;
                if active {
                    return Ok(DeleteWorkflowRunResult::ActiveRun);
                }
                transaction.execute(
                    "UPDATE workflow_node_runs SET updated_at = ?2, is_deleted = 1
                     WHERE run_id = ?1 AND is_deleted = 0",
                    params![run_id.as_ref(), deleted_at],
                )?;
                reclaim_archived_snapshots(&transaction, RunDeletion::One(run_id.as_ref()))?;
                transaction.execute(
                    "UPDATE workflow_runs SET updated_at = ?2, is_deleted = 1
                     WHERE id = ?1 AND is_deleted = 0",
                    params![run_id.as_ref(), deleted_at],
                )?;
                // Node-bound sessions are the only sessions this run owns. Keep
                // a session alive when another non-deleted node run still
                // references it, because Workspace sharing makes unrelated
                // sessions independent of this run.
                transaction.execute(
                    "UPDATE sessions SET updated_at = ?2, is_deleted = 1
                     WHERE id IN (
                         SELECT n.session_id
                         FROM workflow_node_runs n
                         WHERE n.run_id = ?1 AND n.session_id IS NOT NULL
                     )
                       AND is_deleted = 0
                       AND NOT EXISTS (
                           SELECT 1 FROM workflow_node_runs other
                           WHERE other.session_id = sessions.id
                             AND other.run_id <> ?1
                             AND other.is_deleted = 0
                       )",
                    params![run_id.as_ref(), deleted_at],
                )?;
                transaction.commit()?;
                Ok(DeleteWorkflowRunResult::Deleted)
            })
            .map_err(workflow_run_repository_error_from_database)
    }
}

/// Returns the run columns shared by the detail and single-run readers.
fn run_select_sql() -> &'static str {
    "SELECT id, workspace_id, workflow_id, snapshot_id, name, run_status, state, input, output,
            error, payload, started_at, finished_at, created_at, updated_at, is_deleted
     FROM workflow_runs
     WHERE id = ?1 AND is_deleted = 0"
}

/// Loads one run from a connection without applying transport mapping.
fn load_run(
    connection: &rusqlite::Connection,
    run_id: &WorkflowRunId,
) -> Result<Option<WorkflowRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(run_select_sql())?;
    let mut rows = statement.query(params![run_id.as_ref()])?;
    rows.next()?.map(map_run_row).transpose()
}

/// Reads summary rows using a caller-supplied workspace or workflow predicate.
fn list_summary_rows(
    connection: &rusqlite::Connection,
    predicate: &str,
    predicate_params: &[&dyn ToSql],
) -> Result<Vec<ora_domain::WorkflowRunSummary>, crate::DatabaseError> {
    let sql = format!(
        "SELECT wr.id, wr.workspace_id, w.project_id, wr.name, wr.workflow_id, wr.run_status,
                wr.started_at, wr.finished_at, wr.created_at,
                ws.version AS snapshot_version, wf.is_deleted AS workflow_deleted,
                EXISTS(SELECT 1 FROM workflow_node_runs n
                       WHERE n.run_id = wr.id AND n.status = 0 AND n.is_deleted = 0) AS has_awaiting_node
         FROM workflow_runs wr
         JOIN workspaces w ON w.id = wr.workspace_id AND w.is_deleted = 0
         JOIN workflows wf ON wf.id = wr.workflow_id
         LEFT JOIN workflow_snapshots ws ON ws.id = wr.snapshot_id
         WHERE {predicate} AND wr.is_deleted = 0
         ORDER BY wr.created_at ASC, wr.id ASC"
    );
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(predicate_params)?;
    let mut summaries = Vec::new();
    while let Some(row) = rows.next()? {
        summaries.push(ora_domain::WorkflowRunSummary {
            id: WorkflowRunId::new(row.get::<_, String>("id")?),
            name: row.get::<_, String>("name")?,
            workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
            project_id: ProjectId::new(row.get::<_, String>("project_id")?),
            workflow_id: WorkflowId::new(row.get::<_, String>("workflow_id")?),
            // The foreign key guarantees the snapshot row, so the fallback only tolerates a
            // manually corrupted database instead of dropping the run from the list.
            version: row
                .get::<_, Option<String>>("snapshot_version")?
                .unwrap_or_default(),
            status: WorkflowRunStatus::from_database_value(row.get("run_status")?)?,
            workflow_deleted: row.get("workflow_deleted")?,
            has_awaiting_node: row.get("has_awaiting_node")?,
            started_at: row.get("started_at")?,
            finished_at: row.get("finished_at")?,
            created_at: row.get("created_at")?,
        });
    }
    Ok(summaries)
}

/// Reconstructs a domain run from the selected direct-workspace columns.
pub(super) fn map_run_row(row: &Row<'_>) -> Result<WorkflowRun, crate::DatabaseError> {
    Ok(WorkflowRun::new(
        WorkflowRunId::new(row.get::<_, String>("id")?),
        WorkspaceId::new(row.get::<_, String>("workspace_id")?),
        WorkflowId::new(row.get::<_, String>("workflow_id")?),
        WorkflowSnapshotId::new(row.get::<_, String>("snapshot_id")?),
        row.get::<_, String>("name")?,
        WorkflowRunStatus::from_database_value(row.get("run_status")?)?,
        row.get("state")?,
        row.get("input")?,
        row.get("output")?,
        row.get("error")?,
        row.get("payload")?,
        row.get("started_at")?,
        row.get("finished_at")?,
        AuditFields::new(
            row.get("created_at")?,
            row.get("updated_at")?,
            row.get::<_, i64>("is_deleted")? != 0,
        ),
    ))
}

/// Reconstructs a node-run snapshot from one selected row.
pub(super) fn map_node_run_row(row: &Row<'_>) -> Result<WorkflowNodeRun, crate::DatabaseError> {
    Ok(WorkflowNodeRun::new(
        WorkflowNodeRunId::new(row.get::<_, String>("id")?),
        WorkflowRunId::new(row.get::<_, String>("run_id")?),
        ora_domain::WorkflowScopeId::new(row.get::<_, String>("scope_id")?),
        row.get::<_, String>("node_id")?,
        row.get::<_, String>("node_type")?,
        row.get::<_, Option<String>>("session_id")?
            .map(SessionId::new),
        WorkflowNodeStatus::from_database_value(row.get("status")?)?,
        row.get("input")?,
        row.get("output")?,
        row.get("error")?,
        row.get("payload")?,
        row.get("started_at")?,
        row.get("finished_at")?,
        AuditFields::new(
            row.get("created_at")?,
            row.get("updated_at")?,
            row.get::<_, i64>("is_deleted")? != 0,
        ),
    )
    .in_iteration(row.get::<_, Option<u32>>("iteration")?))
}

/// Lists node-run rows of one run in stable ascending order.
pub(crate) fn list_node_runs(
    connection: &rusqlite::Connection,
    run_id: &WorkflowRunId,
) -> Result<Vec<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM workflow_node_runs
         WHERE run_id = ?1 AND is_deleted = 0
         ORDER BY created_at, id",
    )?;
    let mut rows = statement.query(params![run_id.as_ref()])?;
    let mut node_runs = Vec::new();
    while let Some(row) = rows.next()? {
        node_runs.push(map_node_run_row(row)?);
    }
    Ok(node_runs)
}

/// Returns the most recent soft-deleted failure at the requested execution position.
///
/// A successful attempt or a handled failure consumes earlier failures of that position. Those
/// rows remain historical after being soft-deleted. Fresh composite owners can inspect only the
/// predecessor explicitly bound by ordinary resume, and only its unfinished item or round.
/// Debug replays keep the existing scope identity, so they need no cross-owner inference.
///
/// Only attempts that started count: a waiting retry that a restart failed before it ran
/// (`started_at` NULL) must not hide the attempt that really failed.
pub(super) fn find_last_failed_attempt(
    connection: &rusqlite::Connection,
    run_id: &WorkflowRunId,
    node_id: &str,
    iteration: Option<u32>,
    scope_id: &ora_domain::WorkflowScopeId,
) -> Result<Option<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "WITH related_scopes(id) AS (
             SELECT id FROM workflow_execution_scopes WHERE id = ?6 AND run_id = ?1
             UNION
             SELECT historical.id FROM workflow_execution_scopes current_round
             JOIN workflow_node_runs current_owner ON current_owner.id = current_round.parent_loop_node_run_id
             JOIN workflow_node_runs retired_owner ON retired_owner.id = CASE WHEN json_valid(current_owner.payload)
                    THEN json_extract(current_owner.payload, '$.resumePredecessor') END
                  AND retired_owner.run_id = current_owner.run_id
                  AND retired_owner.scope_id = current_owner.scope_id
                  AND retired_owner.node_id = current_owner.node_id
                  AND retired_owner.is_deleted = 1
             JOIN workflow_execution_scopes historical ON historical.parent_loop_node_run_id = retired_owner.id
                  AND historical.round_index = current_round.round_index
                  AND historical.status IN (?8, ?9)
             WHERE current_round.id = ?6 AND current_round.run_id = ?1
         ), live_position(id, payload, container_attempt) AS (
             SELECT live.id, live.payload, binding.container_attempt FROM workflow_node_runs live
             LEFT JOIN workflow_debug_attempts binding ON binding.node_run_id = live.id
             WHERE live.run_id = ?1 AND live.node_id = ?2 AND live.scope_id = ?6
                   AND live.iteration IS ?4 AND live.is_deleted = 0
         ), related_owners(id) AS (
             SELECT container_attempt FROM live_position
             UNION
             SELECT prior.id FROM live_position
             JOIN workflow_node_runs current_owner ON current_owner.id = live_position.container_attempt
             JOIN workflow_node_runs prior ON prior.id = CASE WHEN json_valid(current_owner.payload)
                    THEN json_extract(current_owner.payload, '$.resumePredecessor') END
                  AND prior.run_id = current_owner.run_id
                  AND prior.scope_id = current_owner.scope_id AND prior.node_id = current_owner.node_id
                  AND prior.is_deleted = 1
             WHERE ?4 = CASE WHEN json_valid(current_owner.payload)
                    THEN json_extract(current_owner.payload, '$.resumePredecessorIndex') END
         ), direct_chain(id, ordinal) AS (
             SELECT chain.value, chain.key FROM live_position,
                  json_each(CASE WHEN json_valid(live_position.payload) THEN
                      CASE WHEN json_type(live_position.payload, '$.retry_chain') = 'array'
                           THEN json_extract(live_position.payload, '$.retry_chain') END END) chain
         ), eligible_attempts AS (
             SELECT n.* FROM workflow_node_runs n
             LEFT JOIN workflow_debug_attempts binding ON binding.node_run_id = n.id
             WHERE n.run_id = ?1 AND n.node_id = ?2 AND n.iteration IS ?4
               AND n.scope_id IN (SELECT id FROM related_scopes)
               AND (?4 IS NULL OR n.id IN (SELECT id FROM direct_chain)
                    OR binding.container_attempt IN (SELECT id FROM related_owners)
                    OR (binding.container_attempt IS NULL AND NOT EXISTS (
                        SELECT 1 FROM workflow_node_runs owner WHERE owner.run_id = ?1
                          AND owner.scope_id = ?6 AND owner.node_type = 'iteration')))
         )
         SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM eligible_attempts failed
         WHERE is_deleted = 1 AND status = ?3
           AND started_at IS NOT NULL
           AND (id IN (SELECT id FROM direct_chain) OR NOT EXISTS (
               SELECT 1 FROM eligible_attempts later WHERE later.status IN (?5, ?7)
                 AND later.created_at >= failed.created_at))
         ORDER BY COALESCE((SELECT MAX(ordinal) FROM direct_chain WHERE direct_chain.id = failed.id), -1) DESC,
                  created_at DESC, id DESC
         LIMIT 1",
    )?;
    let mut rows = statement.query(params![
        run_id.as_ref(),
        node_id,
        WorkflowNodeStatus::Failed.database_value(),
        iteration,
        WorkflowNodeStatus::Succeeded.database_value(),
        scope_id.as_ref(),
        WorkflowNodeStatus::FailedHandled.database_value(),
        WorkflowScopeStatus::Failed.database_value(),
        WorkflowScopeStatus::Cancelled.database_value(),
    ])?;
    match rows.next()? {
        Some(row) => Ok(Some(map_node_run_row(row)?)),
        None => Ok(None),
    }
}

/// Prefers a live binding and retains the last retired owner for prompt admission.
pub(super) fn find_node_run_by_session_id(
    connection: &rusqlite::Connection,
    session_id: &SessionId,
) -> Result<Option<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM workflow_node_runs
         WHERE session_id = ?1
         ORDER BY is_deleted, created_at DESC, id DESC
         LIMIT 1",
    )?;
    let mut rows = statement.query(params![session_id.as_ref()])?;
    match rows.next()? {
        Some(row) => Ok(Some(map_node_run_row(row)?)),
        None => Ok(None),
    }
}

/// Finds one live node run by id.
pub(super) fn find_node_run_by_id(
    connection: &rusqlite::Connection,
    node_run_id: &WorkflowNodeRunId,
) -> Result<Option<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM workflow_node_runs
         WHERE id = ?1 AND is_deleted = 0",
    )?;
    let mut rows = statement.query(params![node_run_id.as_ref()])?;
    match rows.next()? {
        Some(row) => Ok(Some(map_node_run_row(row)?)),
        None => Ok(None),
    }
}

/// Lists node instances within one execution scope in stable creation order.
pub(super) fn list_node_runs_in_scope(
    connection: &rusqlite::Connection,
    scope_id: &ora_domain::WorkflowScopeId,
) -> Result<Vec<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM workflow_node_runs
         WHERE scope_id = ?1 AND is_deleted = 0
         ORDER BY created_at, id",
    )?;
    let mut rows = statement.query(params![scope_id.as_ref()])?;
    let mut node_runs = Vec::new();
    while let Some(row) = rows.next()? {
        node_runs.push(map_node_run_row(row)?);
    }
    Ok(node_runs)
}

/// Lists every node instance in one scope including soft-deleted earlier attempts.
pub(super) fn list_node_run_history_in_scope(
    connection: &rusqlite::Connection,
    scope_id: &ora_domain::WorkflowScopeId,
) -> Result<Vec<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT id, run_id, scope_id, node_id, node_type, session_id, status, input, output, error, payload, iteration,
                started_at, finished_at, created_at, updated_at, is_deleted
         FROM workflow_node_runs
         WHERE scope_id = ?1
         ORDER BY created_at, id",
    )?;
    let mut rows = statement.query(params![scope_id.as_ref()])?;
    let mut node_runs = Vec::new();
    while let Some(row) = rows.next()? {
        node_runs.push(map_node_run_row(row)?);
    }
    Ok(node_runs)
}

/// Lists every node attempt that may share `run_id`'s worktree, including soft-deleted attempts.
///
/// A run executes in its workspace's working directory and worktree admission is shared rather
/// than exclusive, so another live run of the same workspace can change files during this run's
/// node windows. Every scope of `run_id` is returned (retry chains reference earlier attempts by
/// id); other runs contribute only the Agent and Script attempts whose window overlaps `run_id`'s
/// own window, which keeps the read bounded by concurrent work instead of workspace history.
pub(super) fn list_shared_worktree_attempts(
    connection: &rusqlite::Connection,
    workspace_id: &str,
    run_id: &WorkflowRunId,
) -> Result<Vec<WorkflowNodeRun>, crate::DatabaseError> {
    let mut statement = connection.prepare(
        "SELECT n.id, n.run_id, n.scope_id, n.node_id, n.node_type, n.session_id, n.status, n.input,
                n.output, n.error, n.payload, n.iteration, n.started_at, n.finished_at, n.created_at,
                n.updated_at, n.is_deleted
         FROM workflow_node_runs n
         JOIN workflow_runs r ON r.id = n.run_id
         WHERE r.workspace_id = ?1
           AND r.is_deleted = 0
           AND (
                 n.run_id = ?2
                 OR (
                   n.node_type IN ('agent', 'script')
                   AND n.started_at IS NOT NULL
                   AND n.started_at < COALESCE(
                         (SELECT finished_at FROM workflow_runs WHERE id = ?2), 9223372036854775807)
                   AND (
                     n.finished_at IS NULL
                     OR n.finished_at > COALESCE(
                           (SELECT started_at FROM workflow_runs WHERE id = ?2), 0)
                   )
                 )
               )
         ORDER BY n.created_at, n.id",
    )?;
    let mut rows = statement.query(params![workspace_id, run_id.as_ref()])?;
    let mut node_runs = Vec::new();
    while let Some(row) = rows.next()? {
        node_runs.push(map_node_run_row(row)?);
    }
    Ok(node_runs)
}

/// Converts database failures into application-port errors.
fn workflow_run_repository_error_from_database(error: crate::DatabaseError) -> RepositoryError {
    RepositoryError::new(error)
}

/// Reads archival state without filtering out the deleted definition.
pub(crate) fn workflow_deleted(db: &rusqlite::Connection, run_id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT w.is_deleted FROM workflow_runs r JOIN workflows w ON w.id = r.workflow_id
         WHERE r.id = ?1 AND r.is_deleted = 0",
        [run_id],
        |row| row.get(0),
    )
    .optional()
    .map(|deleted| deleted.unwrap_or(false))
}

/// Identifies the set of live run references about to be removed in this transaction.
pub(super) enum RunDeletion<'a> {
    One(&'a str),
    Workspace(&'a str),
}

/// Reclaims affected snapshots when all remaining references belong to the deletion.
pub(super) fn reclaim_archived_snapshots(
    transaction: &Transaction<'_>,
    deletion: RunDeletion<'_>,
) -> rusqlite::Result<()> {
    let (column, id) = match deletion {
        RunDeletion::One(id) => ("id", id),
        RunDeletion::Workspace(id) => ("workspace_id", id),
    };
    transaction.execute(&format!(
        "UPDATE workflow_snapshots SET is_deleted = 1
         WHERE is_deleted = 0
           AND id IN (SELECT snapshot_id FROM workflow_runs WHERE {column} = ?1 AND is_deleted = 0)
           AND EXISTS (SELECT 1 FROM workflows w WHERE w.id = workflow_snapshots.workflow_id AND w.is_deleted = 1)
           AND NOT EXISTS (SELECT 1 FROM workflow_runs r
                           WHERE r.snapshot_id = workflow_snapshots.id AND r.is_deleted = 0
                             AND r.{column} <> ?1)"
    ), [id])?;
    Ok(())
}

/// Guards execution entry points in the same SQLite transaction that admits work.
pub(crate) fn ensure_workflow_live(
    db: &rusqlite::Connection,
    run_id: &str,
) -> Result<(), crate::DatabaseError> {
    if workflow_deleted(db, run_id)? {
        return Err(crate::DatabaseError::WorkflowRunWorkflowDeleted);
    }
    Ok(())
}

impl SqliteWorkflowRunRepository {
    /// Determines whether a live node or its bound session can still mutate a run's worktree.
    pub fn has_active_worktree_users(
        &self,
        run_id: &WorkflowRunId,
    ) -> Result<bool, crate::DatabaseError> {
        self.pool.with_connection(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workflow_node_runs
                  WHERE run_id = ?1 AND status IN (?2, ?3) AND is_deleted = 0)
                  OR EXISTS(SELECT 1 FROM sessions s JOIN workflow_node_runs n ON n.session_id = s.id
                  WHERE n.run_id = ?1 AND n.is_deleted = 0 AND s.status = ?4 AND s.is_deleted = 0)",
                params![run_id.as_ref(), WorkflowNodeStatus::Pending.database_value(), WorkflowNodeStatus::Running.database_value(), SessionStatus::Running.database_value()],
                |row| row.get(0),
            )?)
        })
    }

    /// Rejects archived runs before dependency checks or worktree effects.
    pub fn ensure_workflow_live(&self, run_id: &str) -> Result<(), crate::DatabaseError> {
        self.pool
            .with_connection(|db| ensure_workflow_live(db, run_id))
    }
}
