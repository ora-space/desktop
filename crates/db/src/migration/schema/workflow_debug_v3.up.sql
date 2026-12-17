-- The existing admission trigger reads a flat document. Correct its attempt record before it
-- binds a queued debug operation, without rewriting migrations already stored in user databases.
CREATE TRIGGER workflow_debug_bind_v3_attempt AFTER INSERT ON workflow_debug_attempts
WHEN EXISTS (
    SELECT 1 FROM workflow_snapshots snapshot
    WHERE snapshot.id = NEW.snapshot_id
      AND CASE WHEN json_valid(snapshot.graph)
               THEN json_extract(snapshot.graph, '$.schemaVersion') = 3 ELSE 0 END
)
BEGIN
    UPDATE workflow_debug_attempts
    SET container_attempt = COALESCE(NEW.container_attempt, (
        SELECT owner.id
        FROM workflow_node_runs attempt
        JOIN workflow_snapshots snapshot ON snapshot.id = NEW.snapshot_id
        JOIN json_each(snapshot.graph, '$.graph.nodes') member
        JOIN workflow_node_runs owner
          ON owner.run_id = attempt.run_id AND owner.scope_id = attempt.scope_id
         AND owner.node_id = COALESCE(json_extract(member.value, '$.parentId'),
                                      json_extract(member.value, '$.data.containerId'))
         AND owner.node_type = 'iteration' AND owner.is_deleted = 0
        WHERE attempt.id = NEW.node_run_id AND attempt.iteration IS NOT NULL
          AND json_extract(member.value, '$.id') = attempt.node_id
    )),
    entry_state = CASE WHEN NEW.entry_state IS NOT NULL THEN
        json_set(NEW.entry_state, '$.completedAttempts', (
            SELECT json_group_array(writer.id)
            FROM workflow_node_runs attempt
            JOIN workflow_node_runs writer
              ON writer.run_id = attempt.run_id AND writer.scope_id = attempt.scope_id
             AND writer.is_deleted = 0 AND writer.status IN (2, 5)
            WHERE attempt.id = NEW.node_run_id
        ))
    END
    WHERE node_run_id = NEW.node_run_id;
END;
