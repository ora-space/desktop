use super::*;
use crate::MigrationCatalog;
use pretty_assertions::assert_eq;

/// Opens the same file using only the migrations actually shipped by that version.
fn open_version(path: &DatabaseLocation, version: &str) -> WorkflowDebugStore {
    WorkflowDebugStore::new(
        DatabaseBootstrapper::system()
            .bootstrap_repository_pool(path, &catalog_through(version))
            .unwrap(),
    )
}

/// Restricts the production catalog to the exact prefix understood by a historical binary.
fn catalog_through(version: &str) -> MigrationCatalog {
    let latest = default_migration_catalog().unwrap();
    MigrationCatalog::new(
        latest
            .target_versions()
            .iter()
            .copied()
            .take_while(|v| *v <= version)
            .map(|v| latest.migration(v).unwrap().clone())
            .collect(),
    )
    .unwrap()
}

/// Reads the actual admission and dispatch documents through the production unpacking view.
fn evidence(store: &WorkflowDebugStore) -> (String, String) {
    store
        .pool
        .with_connection(|db| {
            Ok(db.query_row(
        "SELECT entry_state,dispatch_input FROM workflow_debug_entries WHERE node_run_id='t3'",
        [], |r| Ok((r.get(0)?,r.get(1)?)))?)
        })
        .unwrap()
}

/// Exercises the persisted rollback, an intermediate writer, legacy work and repeated reopens.
#[test]
fn deep_downgrade_preserves_evidence_and_expires_authority() {
    let (_dir, path, latest) = fixture();
    let input = json!({"variablePool": WorkflowVariablePool::default(), "prompt":"as dispatched"});
    assert!(latest.record_agent_dispatch("F", "t3", &input).unwrap());
    let original_evidence = evidence(&latest);
    let first = CommitWorkflowDebugRequest {
        run_id: "F".into(),
        request_id: "applied".into(),
        preview_id: latest
            .preview(&edit("amended", 0), impact)
            .unwrap()
            .preview_id,
    };
    latest.claim(&first).unwrap();
    latest
        .apply_after_stop("F", "applied", 1, |_, _| Ok(()))
        .unwrap();
    let receipt = latest.history("F").unwrap().remove(0);
    drop(latest);

    let intermediate = open_version(&path, "0028");
    let unused = intermediate
        .preview(&edit("never accepted", 1), impact)
        .unwrap();
    let pending = intermediate
        .preview(&edit("unfinished", 1), impact)
        .unwrap();
    intermediate
        .claim(&CommitWorkflowDebugRequest {
            run_id: "F".into(),
            request_id: "unfinished".into(),
            preview_id: pending.preview_id.clone(),
        })
        .unwrap();
    assert!(intermediate.dispatch_fence("F").unwrap().is_some());
    // A trip that keeps the debug schema keeps the live owner and all intervening writes.
    drop(intermediate);
    let latest = open_version(&path, "0030");
    assert!(latest.dispatch_fence("F").unwrap().is_some());
    drop(latest);
    let intermediate = open_version(&path, "0026");
    intermediate.pool.with_connection(|db| {
        db.execute("UPDATE workflow_node_runs SET is_deleted=1 WHERE id='t3'", [])?;
        db.execute("INSERT INTO workflow_node_runs(id,run_id,scope_id,node_id,node_type,status,created_at,updated_at)
            VALUES('later','F','root:F','agent','agent',1,2,2)",[])?;
        Ok(())
    }).unwrap();
    assert!(
        intermediate
            .record_agent_dispatch("F", "later", &input)
            .unwrap()
    );
    let attempt_request = GetWorkflowDebugAttemptRequest {
        run_id: "F".into(),
        node_run_id: "later".into(),
    };
    let later = intermediate.attempt(&attempt_request).unwrap();
    assert_eq!(
        later.configuration.as_ref().unwrap()["agentConfig"]["prompt"],
        "amended"
    );
    drop(intermediate);

    let old = open_version(&path, "0025");
    old.pool
        .with_connection(|db| {
            assert!(!db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='workflow_debug_attempts')",
                [],
                |r| r.get::<_, bool>(0)
            )?);
            insert_attempt(db, "legacy", "agent", "agent", None)?;
            Ok(())
        })
        .unwrap();
    drop(old);
    for expected_revision in [1, 2] {
        let store = open_version(&path, "0030");
        assert_eq!(evidence(&store), original_evidence);
        assert_eq!(store.attempt(&attempt_request).unwrap(), later);
        let history = store.history("F").unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0], receipt);
        assert_eq!(history[1].preview, pending);
        assert_eq!(
            history[1].operation.phase,
            WorkflowDebugPhase::StopFailed {
                reason: "interrupted_by_downgrade".into(),
                unsettled_node_run_ids: vec![],
            }
        );
        assert!(store.dispatch_fence("F").unwrap().is_none());
        assert!(!store.has_dispatch("F").unwrap());
        assert!(store.protected_attempts("F").unwrap().is_empty());
        store
            .recover_stopping("F", 3, |_, _| panic!("expired operation resumed"))
            .unwrap();
        assert!(matches!(
            store.claim(&CommitWorkflowDebugRequest {
                run_id: "F".into(),
                request_id: "new".into(),
                preview_id: unused.preview_id.clone()
            }),
            Err(DatabaseError::WorkflowDebug(DebugRejection::StalePreview))
        ));
        assert!(
            !store
                .attempt(&GetWorkflowDebugAttemptRequest {
                    run_id: "other".into(),
                    node_run_id: "legacy".into()
                })
                .unwrap()
                .input_recorded
        );
        store
            .pool
            .with_connection(|db| {
                assert_eq!(
                    db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
                    "ok"
                );
                assert_eq!(run_version(db, "F")?, expected_revision);
                assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
                Ok(())
            })
            .unwrap();
        drop(store);
        if expected_revision == 1 {
            let legacy = open_version(&path, "0025");
            legacy.pool.with_connection(|db| {
                db.execute_batch("INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at)
                    SELECT 'replacement',workflow_id,'2',graph,2 FROM workflow_snapshots WHERE id='snap';
                    UPDATE workflow_runs SET snapshot_id='replacement' WHERE id='F';
                    UPDATE workflow_runs SET snapshot_id='snap' WHERE id='F';")?;
                Ok(())
            }).unwrap();
        }
    }
}

/// The rollback runs inside the old client's transaction and preserves a rejected operation.
#[test]
fn downgrade_requires_proven_stop_and_can_retry_after_recovery() {
    for in_backoff in [false, true] {
        let (_dir, path, store) = fixture();
        assert!(
            store
                .record_agent_dispatch(
                    "F",
                    "t3",
                    &json!({"variablePool":WorkflowVariablePool::default()})
                )
                .unwrap()
        );
        let preview = store
            .preview(&edit("change", 0), |input| {
                let (mut plan, nodes) = impact(input)?;
                plan.stop.push("t3".into());
                Ok((plan, nodes))
            })
            .unwrap();
        store
            .claim(&CommitWorkflowDebugRequest {
                run_id: "F".into(),
                request_id: "pending".into(),
                preview_id: preview.preview_id,
            })
            .unwrap();
        if in_backoff {
            store.pool.with_connection(|db| {
                db.execute("UPDATE workflow_node_runs SET started_at=NULL,session_id=NULL,payload='{\"retry_wait\":{}}' WHERE id='t3'",[])?;
                Ok(())
            }).unwrap();
        }
        let history = store.history("F").unwrap();
        let input = evidence(&store);
        drop(store);
        if !in_backoff {
            let refused = || {
                let error = DatabaseBootstrapper::system()
                    .bootstrap_repository_pool(&path, &catalog_through("0025"))
                    .err()
                    .expect("unsafe downgrade succeeded");
                assert!(
                    matches!(&error, DatabaseError::MigrationStepFailed {version, source, ..} if version == "0026" && source.to_string().contains("newer Desktop")),
                    "{error:?}"
                );
            };
            refused();
            let latest = open_version(&path, "0030");
            assert_eq!(latest.history("F").unwrap(), history);
            assert_eq!(evidence(&latest), input);
            assert!(latest.dispatch_fence("F").unwrap().is_some());
            latest
                .recover_stopping("F", 1, |_, _| panic!("unproven attempt settled"))
                .unwrap();
            drop(latest);
            refused();
            let latest = open_version(&path, "0030");
            assert!(latest.release_failed_stop("F", "pending").unwrap());
        }
        drop(open_version(&path, "0025"));
        let latest = open_version(&path, "0030");
        assert_eq!(evidence(&latest), input);
        assert!(latest.dispatch_fence("F").unwrap().is_none());
        assert!(matches!(
            latest.history("F").unwrap()[0].operation.phase,
            WorkflowDebugPhase::StopFailed { .. }
        ));
    }
}
