-- These shapes are empty on first installation. A committed removal of 0026 is
-- the only event that permits restoring its archive. Shallow rollbacks keep live authority.
CREATE TABLE IF NOT EXISTS debug_archive_boundary(crossed INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS debug_archive_switched_runs(run_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS debug_archive_previews AS
SELECT id,run_id,snapshot_id,root_scope,node_type,base_revision,patch,plan FROM workflow_debug_previews WHERE 0;

-- A failed 0026 rollback may already have committed the 0027 step that removed
-- dispatch pointers. Prefer any live pointer created since reopening at 0027.
INSERT INTO workflow_debug_dispatch(run_id,operation_id)
SELECT d.run_id,d.operation_id FROM debug_archive_dispatch d
JOIN workflow_runs r ON r.id=d.run_id AND r.run_status=1 AND r.is_deleted=0
JOIN workflow_debug_operations o ON o.id=d.operation_id AND o.run_id=d.run_id AND o.state='applied'
WHERE NOT EXISTS(SELECT 1 FROM debug_archive_boundary)
ON CONFLICT(run_id) DO NOTHING;

-- A pre-0030 client may have recreated 0026 and written new records since the
-- archive was taken. Its receipts stay in acceptance order after the older epoch.
CREATE TEMP TABLE debug_restore_operations AS
SELECT a.id AS original, CASE WHEN (SELECT MIN(id) FROM workflow_debug_operations)
    <= (SELECT MAX(id) FROM debug_archive_operations)
    THEN (SELECT MIN(id) FROM workflow_debug_operations) - row_number() OVER (ORDER BY a.id DESC)
    ELSE a.id END AS restored
FROM debug_archive_operations a WHERE EXISTS(SELECT 1 FROM debug_archive_boundary);
CREATE UNIQUE INDEX temp.debug_restore_operations_id ON debug_restore_operations(original);

-- Content IDs occur inside the packed documents. Reuse matching contents and
-- allocate a free ID when an independent writer used the same integer for another value.
CREATE TEMP TABLE debug_restore_values AS
SELECT a.id AS original, COALESCE(live.id,CASE WHEN taken.id IS NULL THEN a.id ELSE
    MAX((SELECT MAX(id) FROM workflow_debug_outcomes),(SELECT MAX(id) FROM debug_archive_outcomes))
    + row_number() OVER (ORDER BY a.id) END) AS restored
FROM debug_archive_outcomes a
LEFT JOIN workflow_debug_outcomes live ON live.run_id=a.run_id AND live.digest=a.digest
LEFT JOIN workflow_debug_outcomes taken ON taken.id=a.id
WHERE EXISTS(SELECT 1 FROM debug_archive_boundary);
CREATE UNIQUE INDEX temp.debug_restore_values_id ON debug_restore_values(original);

-- The older writer could only execute its freshly created revision zero. Place
-- that baseline after archived revisions so both sets of attempts replay their actual patches.
CREATE TEMP TABLE debug_restore_epochs AS
WITH archived(run_id,revision) AS (
    SELECT run_id,revision FROM debug_archive_operations WHERE revision IS NOT NULL
    UNION ALL SELECT run_id,revision FROM debug_archive_baselines
    UNION ALL SELECT run_id,0 FROM debug_archive_switched_runs
), live(run_id) AS (
    -- A snapshot switch at 0025 precedes every admission by a rebuilt 0026.
    SELECT run_id FROM workflow_debug_revisions UNION SELECT run_id FROM debug_archive_switched_runs
)
SELECT a.run_id,MAX(a.revision)+1 AS offset FROM archived a JOIN live USING(run_id)
WHERE EXISTS(SELECT 1 FROM debug_archive_boundary) GROUP BY a.run_id;
CREATE UNIQUE INDEX temp.debug_restore_epochs_run ON debug_restore_epochs(run_id);

-- The temporary trigger belongs to this upgrade transaction. No legacy INSERT
-- into migrations can prepare it while the 0026 debug tables are absent.
CREATE TEMP TABLE debug_restore_start(token INTEGER);
CREATE TEMP TRIGGER debug_restore_generation AFTER INSERT ON debug_restore_start
BEGIN
    -- A negative staging value avoids transient collisions with the unique revision keys.
    UPDATE workflow_debug_baselines SET revision=-1-revision WHERE run_id IN (SELECT run_id FROM debug_restore_epochs);
    UPDATE workflow_debug_baselines SET revision=ep.offset-1-workflow_debug_baselines.revision
    FROM debug_restore_epochs ep WHERE ep.run_id=workflow_debug_baselines.run_id;
    UPDATE workflow_debug_operations SET revision=-1-revision WHERE revision IS NOT NULL AND run_id IN (SELECT run_id FROM debug_restore_epochs);
    UPDATE workflow_debug_operations SET revision=ep.offset-1-workflow_debug_operations.revision
    FROM debug_restore_epochs ep WHERE ep.run_id=workflow_debug_operations.run_id AND revision IS NOT NULL;
    UPDATE workflow_debug_attempts SET revision=revision+ep.offset FROM workflow_node_runs n
    JOIN debug_restore_epochs ep ON ep.run_id=n.run_id WHERE workflow_debug_attempts.node_run_id=n.id;
    UPDATE workflow_debug_previews SET base_revision=base_revision+ep.offset,
        plan=json_set(plan,'$.baseRevision',base_revision+ep.offset)
    FROM debug_restore_epochs ep WHERE ep.run_id=workflow_debug_previews.run_id;
    INSERT INTO workflow_debug_baselines(run_id,revision,snapshot_id)
    SELECT r.id,ep.offset,r.snapshot_id FROM debug_restore_epochs ep JOIN workflow_runs r ON r.id=ep.run_id;

    UPDATE debug_archive_documents SET refs=(
        SELECT json_group_object(v.key,ids.restored) FROM json_each(debug_archive_documents.refs) v
        JOIN debug_restore_values ids ON ids.original=v.value
    ) WHERE refs IS NOT NULL AND EXISTS(SELECT 1 FROM debug_restore_values WHERE original<>restored);
    UPDATE debug_archive_attempts SET entry_state=json_set(entry_state,'$.inputRef',(
        SELECT restored FROM debug_restore_values WHERE original=json_extract(entry_state,'$.inputRef')
    )) WHERE json_type(entry_state,'$.inputRef')='integer' AND EXISTS(SELECT 1 FROM debug_restore_values WHERE original<>restored);
    UPDATE debug_archive_attempts SET entry_state=json_set(entry_state,'$.ledgerRefs',json((
        SELECT json_group_object(owner.key,json((
            SELECT json_group_object(item.key,ids.restored) FROM json_each(owner.value) item
            JOIN debug_restore_values ids ON ids.original=item.value
        ))) FROM json_each(debug_archive_attempts.entry_state,'$.ledgerRefs') owner
    ))) WHERE json_type(entry_state,'$.ledgerRefs')='object' AND EXISTS(SELECT 1 FROM debug_restore_values WHERE original<>restored);

    INSERT INTO workflow_debug_previews
        (id,run_id,snapshot_id,root_scope,node_type,base_revision,patch,plan,read_nodes,read_facts)
    SELECT p.id,p.run_id,p.snapshot_id,p.root_scope,p.node_type,p.base_revision,p.patch,
           CASE WHEN EXISTS(SELECT 1 FROM workflow_debug_operations live WHERE live.run_id=o.run_id AND live.request_id=o.request_id)
                THEN json_set(p.plan,'$.archivedRequestId',COALESCE(p.plan ->> '$.archivedRequestId',o.request_id))
                ELSE p.plan END,'[]','null'
    FROM debug_archive_previews p
    JOIN debug_archive_operations o ON o.preview_id=p.id AND o.run_id=p.run_id
    JOIN workflow_execution_scopes s ON s.id=p.root_scope AND s.run_id=p.run_id
    JOIN workflow_runs r ON r.id=p.run_id
    JOIN workflow_snapshots snap ON snap.id=p.snapshot_id;

    INSERT INTO workflow_debug_operations
        (id,run_id,request_id,preview_id,state,revision,failure,unsettled_attempts,
         prior_status,prior_error,prior_output,prior_finished_at,released)
    SELECT ids.restored,o.run_id,
           CASE WHEN EXISTS(SELECT 1 FROM workflow_debug_operations live WHERE live.run_id=o.run_id AND live.request_id=o.request_id)
                THEN lower(hex(randomblob(32))) ELSE o.request_id END,o.preview_id,
           CASE WHEN o.state='stopping' THEN 'stop_failed' ELSE o.state END,
           o.revision,CASE WHEN o.state='stopping' THEN 'interrupted_by_downgrade' ELSE o.failure END,
           CASE WHEN o.state='stopping' THEN '[]' ELSE o.unsettled_attempts END,
           o.prior_status,o.prior_error,o.prior_output,o.prior_finished_at,1
    FROM debug_archive_operations o JOIN debug_restore_operations ids ON ids.original=o.id
    JOIN workflow_debug_previews p ON p.id=o.preview_id;

    INSERT INTO workflow_debug_baselines
    SELECT b.* FROM debug_archive_baselines b JOIN workflow_runs r ON r.id=b.run_id
    JOIN workflow_snapshots snap ON snap.id=b.snapshot_id;

    -- A confirmation accepted on revision zero still needs its own baseline if it
    -- succeeds. Capture the intermediate attempts before inserting archived rows.
    -- Attempts dispatched while the restored confirmation is stopping keep the archived configuration.
    UPDATE workflow_debug_previews SET base_revision=top.revision+1,
        plan=json_set(plan,'$.baseRevision',top.revision+1,'$.deferredArchiveBase',top.revision,
            '$.deferredArchiveAttempts',json((
                SELECT json_group_array(a.node_run_id)
                FROM workflow_debug_attempts a JOIN workflow_node_runs n ON n.id=a.node_run_id
                WHERE n.run_id=o.run_id AND a.snapshot_id=workflow_debug_previews.snapshot_id AND a.revision=0
            )))
    FROM workflow_debug_operations o
    JOIN (SELECT run_id,MAX(revision) AS revision FROM workflow_debug_revisions GROUP BY run_id) top
        ON top.run_id=o.run_id
    WHERE o.state='stopping' AND workflow_debug_previews.id=o.preview_id
      AND NOT EXISTS(SELECT 1 FROM debug_restore_epochs ep WHERE ep.run_id=o.run_id);
    DELETE FROM debug_archive_switched_runs;

    INSERT OR IGNORE INTO workflow_debug_outcomes(id,run_id,outcome,digest)
    SELECT ids.restored,o.run_id,o.outcome,o.digest FROM debug_archive_outcomes o
    JOIN debug_restore_values ids ON ids.original=o.id JOIN workflow_runs r ON r.id=o.run_id;
    INSERT INTO workflow_debug_documents
    SELECT d.* FROM debug_archive_documents d JOIN workflow_node_runs n ON n.id=d.node_run_id;
    -- These are the already-packed records. INSERT avoids invoking the dispatch UPDATE codec.
    INSERT INTO workflow_debug_attempts
    SELECT a.node_run_id,a.snapshot_id,a.revision,owner.id,a.entry_state,a.dispatch_input
    FROM debug_archive_attempts a JOIN workflow_node_runs n ON n.id=a.node_run_id
    JOIN workflow_snapshots snap ON snap.id=a.snapshot_id
    LEFT JOIN workflow_node_runs owner ON owner.id=a.container_attempt AND owner.run_id=n.run_id;

    INSERT INTO workflow_debug_first_attempts
    SELECT o.id,f.node_run_id FROM debug_archive_first_attempts f JOIN debug_restore_operations ids ON ids.original=f.operation_id
    JOIN workflow_debug_operations o ON o.id=ids.restored
    JOIN workflow_node_runs n ON n.id=f.node_run_id AND n.run_id=o.run_id;
    INSERT OR IGNORE INTO workflow_debug_retired_attempts
    SELECT t.node_run_id,o.id FROM debug_archive_retired_attempts t JOIN debug_restore_operations ids ON ids.original=t.operation_id
    JOIN workflow_debug_operations o ON o.id=ids.restored
    JOIN workflow_node_runs n ON n.id=t.node_run_id AND n.run_id=o.run_id;
END;
INSERT INTO debug_restore_start SELECT crossed FROM debug_archive_boundary;
DROP TABLE debug_restore_start;
DROP TABLE debug_restore_epochs;
DROP TABLE debug_restore_values;
DROP TABLE debug_restore_operations;

-- All supported coordinators read this view to validate a confirmation and assign
-- its next revision. A reservation counts for that check, but never for patch replay.
DROP VIEW workflow_debug_revisions;
CREATE VIEW workflow_debug_revisions AS
    SELECT run_id,revision FROM workflow_debug_baselines
    UNION ALL SELECT run_id,revision FROM workflow_debug_operations WHERE revision IS NOT NULL
    UNION ALL SELECT o.run_id,p.base_revision FROM workflow_debug_operations o
        JOIN workflow_debug_previews p ON p.id=o.preview_id
        WHERE o.state='stopping' AND p.plan ->> '$.deferredArchiveBase' IS NOT NULL;

-- An independent attempt admitted while the stop is pending used the archived
-- configuration. Keep that historical binding even if the confirmation later applies.
CREATE TRIGGER IF NOT EXISTS workflow_debug_bind_before_deferred_edit
AFTER INSERT ON workflow_debug_attempts
WHEN NEW.revision>0 AND EXISTS(SELECT 1 FROM workflow_node_runs n JOIN workflow_debug_operations o ON o.run_id=n.run_id
    JOIN workflow_debug_previews p ON p.id=o.preview_id
    WHERE n.id=NEW.node_run_id AND o.state='stopping' AND p.base_revision=NEW.revision
      AND p.plan ->> '$.deferredArchiveBase' IS NOT NULL)
BEGIN
    UPDATE workflow_debug_attempts SET revision=NEW.revision-1 WHERE node_run_id=NEW.node_run_id;
END;

-- This update is inside the coordinator's projection savepoint, including in
-- older builds after a shallow downgrade. A rejected projection rolls the baseline back.
DROP TRIGGER IF EXISTS workflow_debug_apply_deferred_baseline;
CREATE TRIGGER workflow_debug_apply_deferred_baseline AFTER UPDATE OF state ON workflow_debug_operations
WHEN OLD.state='stopping' AND NEW.state='applied' AND EXISTS(
    SELECT 1 FROM workflow_debug_previews WHERE id=NEW.preview_id AND plan ->> '$.deferredArchiveBase' IS NOT NULL)
BEGIN
    INSERT INTO workflow_debug_baselines(run_id,revision,snapshot_id)
    SELECT run_id,base_revision,snapshot_id FROM workflow_debug_previews WHERE id=NEW.preview_id;

    -- The new baseline represents the same configuration as these attempts.
    -- Rebind the retry source before projection and keep retained attempts selectable.
    UPDATE workflow_debug_attempts SET revision=p.base_revision FROM workflow_debug_previews p
    WHERE p.id=NEW.preview_id AND workflow_debug_attempts.snapshot_id=p.snapshot_id
      AND workflow_debug_attempts.revision=0 AND workflow_debug_attempts.node_run_id IN
          (SELECT value FROM json_each(p.plan,'$.deferredArchiveAttempts'));
END;
