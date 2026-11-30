-- Only accepted previews describe history. An unused preview and its read set are credentials.
CREATE TABLE debug_archive_previews AS
SELECT p.id,p.run_id,p.snapshot_id,p.root_scope,p.node_type,p.base_revision,p.patch,p.plan
FROM workflow_debug_operations o JOIN workflow_debug_previews p ON p.id=o.preview_id;
CREATE UNIQUE INDEX debug_archive_preview_id ON debug_archive_previews(id);
CREATE TRIGGER debug_archive_accepted AFTER INSERT ON workflow_debug_operations
BEGIN
    INSERT OR REPLACE INTO debug_archive_previews
    SELECT id,run_id,snapshot_id,root_scope,node_type,base_revision,patch,plan
    FROM workflow_debug_previews WHERE id=NEW.preview_id;
END;

-- The old runner deletes the version row inside the same transaction as its
-- destructive statements. ABORT therefore restores the entire 0026 schema.
-- Mirror the coordinator's persisted-backoff proof, including the attempt owner.
CREATE TRIGGER debug_archive_guard BEFORE DELETE ON migrations WHEN OLD.version='0026'
BEGIN
    SELECT RAISE(ABORT,'Unsettled workflow debug operation. Open the database with the newer Desktop first and let the debug operation finish, then retry the downgrade.')
    WHERE EXISTS (
        SELECT 1 FROM debug_archive_operations o
        LEFT JOIN debug_archive_previews p ON p.id=o.preview_id AND p.run_id=o.run_id
        WHERE (o.state='stopping' OR (o.state='stop_failed' AND o.released=0))
          AND (p.id IS NULL OR EXISTS (
              SELECT 1 FROM json_each(CASE WHEN o.state='stopping' THEN p.plan -> '$.stop'
                                           ELSE o.unsettled_attempts END) stop
              WHERE NOT EXISTS (
                  SELECT 1 FROM workflow_node_runs n WHERE n.run_id=o.run_id AND n.id=stop.value
                    AND n.is_deleted=0 AND n.started_at IS NULL AND n.session_id IS NULL
                    AND json_type(n.payload,'$.retry_wait')='object'
              )
          ))
    );
END;

-- A 0025 writer cannot record a debug baseline. Remember even an away-and-back
-- switch while the debug schema is absent.
CREATE TABLE debug_archive_switched_runs(run_id TEXT PRIMARY KEY);
CREATE TRIGGER debug_archive_snapshot_switch AFTER UPDATE OF snapshot_id ON workflow_runs
WHEN OLD.snapshot_id <> NEW.snapshot_id AND NOT EXISTS(SELECT 1 FROM migrations WHERE version='0026')
BEGIN
    INSERT OR IGNORE INTO debug_archive_switched_runs VALUES(NEW.id);
END;

-- This fires in the transaction that recreates 0026, before any intermediate build
-- can allocate a conflicting operation or content ID. A shallow rollback leaves its
-- live tables and authority alone. 0029 up only discards the now-redundant archive.
CREATE TRIGGER debug_archive_restore AFTER INSERT ON migrations WHEN NEW.version='0026'
BEGIN
    INSERT INTO workflow_debug_previews
        (id,run_id,snapshot_id,root_scope,node_type,base_revision,patch,plan,read_nodes,read_facts)
    SELECT p.id,p.run_id,p.snapshot_id,p.root_scope,p.node_type,p.base_revision,p.patch,p.plan,'[]','null'
    FROM debug_archive_previews p
    JOIN debug_archive_operations o ON o.preview_id=p.id AND o.run_id=p.run_id
    JOIN workflow_execution_scopes s ON s.id=p.root_scope AND s.run_id=p.run_id
    JOIN workflow_runs r ON r.id=p.run_id
    JOIN workflow_snapshots snap ON snap.id=p.snapshot_id;

    INSERT INTO workflow_debug_operations
        (id,run_id,request_id,preview_id,state,revision,failure,unsettled_attempts,
         prior_status,prior_error,prior_output,prior_finished_at,released)
    SELECT o.id,o.run_id,o.request_id,o.preview_id,
           CASE WHEN o.state='stopping' THEN 'stop_failed' ELSE o.state END,
           o.revision,CASE WHEN o.state='stopping' THEN 'interrupted_by_downgrade' ELSE o.failure END,
           CASE WHEN o.state='stopping' THEN COALESCE(p.plan -> '$.stop','[]') ELSE o.unsettled_attempts END,
           o.prior_status,o.prior_error,o.prior_output,o.prior_finished_at,1
    FROM debug_archive_operations o JOIN workflow_debug_previews p ON p.id=o.preview_id;

    INSERT INTO workflow_debug_baselines
    SELECT b.* FROM debug_archive_baselines b JOIN workflow_runs r ON r.id=b.run_id
    JOIN workflow_snapshots snap ON snap.id=b.snapshot_id;
    INSERT INTO workflow_debug_baselines
    SELECT r.id,COALESCE(MAX(v.revision),0)+1,r.snapshot_id FROM debug_archive_switched_runs switched
    JOIN workflow_runs r ON r.id=switched.run_id
    LEFT JOIN workflow_debug_revisions v ON v.run_id=r.id GROUP BY r.id;
    DELETE FROM debug_archive_switched_runs;

    INSERT INTO workflow_debug_outcomes
    SELECT o.* FROM debug_archive_outcomes o JOIN workflow_runs r ON r.id=o.run_id;
    INSERT INTO workflow_debug_documents
    SELECT d.* FROM debug_archive_documents d JOIN workflow_node_runs n ON n.id=d.node_run_id;
    -- These are the already-packed records. INSERT avoids invoking the dispatch UPDATE codec.
    INSERT INTO workflow_debug_attempts
    SELECT a.node_run_id,a.snapshot_id,a.revision,owner.id,a.entry_state,a.dispatch_input
    FROM debug_archive_attempts a JOIN workflow_node_runs n ON n.id=a.node_run_id
    JOIN workflow_snapshots snap ON snap.id=a.snapshot_id
    LEFT JOIN workflow_node_runs owner ON owner.id=a.container_attempt AND owner.run_id=n.run_id;

    INSERT INTO workflow_debug_first_attempts
    SELECT f.* FROM debug_archive_first_attempts f JOIN workflow_debug_operations o ON o.id=f.operation_id
    JOIN workflow_node_runs n ON n.id=f.node_run_id AND n.run_id=o.run_id;
    INSERT INTO workflow_debug_retired_attempts
    SELECT t.* FROM debug_archive_retired_attempts t JOIN workflow_debug_operations o ON o.id=t.operation_id
    JOIN workflow_node_runs n ON n.id=t.node_run_id AND n.run_id=o.run_id;

    -- 0028 down left these markers for a 0027 coordinator. Once 0026 was also
    -- removed, that coordinator lost its dispatch authority.
    UPDATE workflow_execution_scopes SET state=json_remove(state,'$.debugAwaitingReplay')
    WHERE json_type(CASE WHEN json_valid(state) THEN state END,'$.debugAwaitingReplay') IS NOT NULL;
END;
