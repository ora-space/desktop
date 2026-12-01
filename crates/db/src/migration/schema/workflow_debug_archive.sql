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
CREATE TABLE debug_archive_boundary(crossed INTEGER PRIMARY KEY);
CREATE TRIGGER debug_archive_guard BEFORE DELETE ON migrations WHEN OLD.version='0026'
BEGIN
    -- Recreating 0026 with an old executable does not recreate its archive mirrors.
    -- Its new writes must reach 0030 before another destructive rollback.
    SELECT RAISE(ABORT,'Open the database with the newer Desktop first to preserve intervening workflow debug history, then retry the downgrade.')
    WHERE EXISTS(SELECT 1 FROM debug_archive_boundary);
    SELECT RAISE(ABORT,'Unsettled workflow debug operation. Open the database with the newer Desktop first and let the debug operation finish, then retry the downgrade.')
    WHERE EXISTS (
        SELECT 1 FROM debug_archive_operations o
        LEFT JOIN debug_archive_previews p ON p.id=o.preview_id AND p.run_id=o.run_id
        WHERE (o.state='stopping' OR (o.state='stop_failed' AND o.released=0))
          AND (p.id IS NULL OR CASE WHEN o.state='stopping' THEN json_type(p.plan,'$.stop')
                                    ELSE json_type(o.unsettled_attempts) END IS NOT 'array' OR EXISTS (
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

-- The old runner's deletion of 0026 commits together with the schema teardown.
-- Record that fact without installing an INSERT trigger on the migration ledger:
-- older builds must still be able to prepare their own migration bookkeeping.
CREATE TRIGGER debug_archive_crossed AFTER DELETE ON migrations WHEN OLD.version='0026'
BEGIN
    INSERT OR IGNORE INTO debug_archive_boundary VALUES(1);
    UPDATE workflow_execution_scopes SET state=json_remove(state,'$.debugAwaitingReplay')
    WHERE json_type(CASE WHEN json_valid(state) THEN state END,'$.debugAwaitingReplay') IS NOT NULL;
END;
