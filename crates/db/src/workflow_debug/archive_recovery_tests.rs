use super::*;
use crate::SqliteWorkflowRunEngineRepository;
use ora_domain::{WorkflowRunId, WorkflowSnapshotId};
use pretty_assertions::assert_eq;

/// Records the input evidence required to preview an edit against this physical attempt.
fn dispatch(store: &WorkflowDebugStore, node: &str) {
    assert!(
        store
            .record_agent_dispatch(
                "F",
                node,
                &json!({"variablePool": WorkflowVariablePool::default()})
            )
            .unwrap()
    );
}

/// Admits a fresh attempt so the production trigger records this generation's active revision.
fn replace_attempt(store: &WorkflowDebugStore, next: &str) {
    store.pool.with_connection(|db| {
        db.execute("UPDATE workflow_node_runs SET is_deleted=1 WHERE run_id='F' AND node_id='agent'", [])?;
        db.execute("INSERT INTO workflow_node_runs(id,run_id,scope_id,node_id,node_type,status,created_at,updated_at)
                    VALUES(?1,'F','root:F','agent','agent',1,2,2)", [next])?;
        Ok(())
    }).unwrap();
}

/// Leaves an accepted confirmation at the point a Desktop shutdown can interrupt it.
fn claim_edit(store: &WorkflowDebugStore, node: &str, key: &str, revision: u32) {
    let mut request = edit(key, revision);
    request.selection = WorkflowDebugSelection::NodeRunId(node.into());
    let preview = store.preview(&request, impact).unwrap();
    store
        .claim(&CommitWorkflowDebugRequest {
            run_id: "F".into(),
            preview_id: preview.preview_id,
            request_id: key.into(),
        })
        .unwrap();
}

/// Creates the first generation's applied revision before the rollback.
fn applied_archive(store: &WorkflowDebugStore) {
    dispatch(store, "t3");
    claim_edit(store, "t3", "archived", 0);
    store
        .apply_after_stop("F", "archived", 1, |_, _| Ok(()))
        .unwrap();
}

/// The intermediate build can stop after acceptance, before creating its first or next revision.
#[test]
fn boot_finishes_the_intermediate_confirmation_with_its_own_preview() {
    for (intermediate_revision, resume_at) in [(0, "0030"), (0, "0028"), (1, "0030")] {
        let (_dir, path, store) = fixture();
        applied_archive(&store);
        drop(store);
        drop(open_version(&path, "0025"));
        let legacy = open_version(&path, "0028");
        replace_attempt(&legacy, "legacy");
        dispatch(&legacy, "legacy");
        if intermediate_revision == 1 {
            claim_edit(&legacy, "legacy", "first legacy edit", 0);
            legacy
                .apply_after_stop("F", "first legacy edit", 2, |_, _| Ok(()))
                .unwrap();
        }
        let mut request = edit("in flight", intermediate_revision);
        request.selection = WorkflowDebugSelection::NodeRunId("legacy".into());
        request.patch = vec![WorkflowDebugPatch::Replace {
            path: "/agentConfig/executor/modelId".into(),
            value: json!("intermediate model"),
        }];
        let preview = legacy.preview(&request, impact).unwrap();
        legacy
            .claim(&CommitWorkflowDebugRequest {
                run_id: "F".into(),
                preview_id: preview.preview_id,
                request_id: "in flight".into(),
            })
            .unwrap();
        drop(legacy);
        drop(open_version(&path, "0030"));
        // The persisted migration must also work if the next boot uses the older coordinator.
        let restored = open_version(&path, resume_at);
        let base = intermediate_revision + 2;
        restored.pool.with_connection(|db| {
            db.execute("INSERT INTO workflow_node_runs(id,run_id,scope_id,node_id,node_type,iteration,status,created_at,updated_at)
                VALUES('alongside','F','root:F','agent','agent',1,1,2,2)", [])?;
            Ok(())
        }).unwrap();
        let sibling = GetWorkflowDebugAttemptRequest {
            run_id: "F".into(),
            node_run_id: "alongside".into(),
        };
        let before = restored.attempt(&sibling).unwrap();
        let prior_prompt = if intermediate_revision == 0 {
            "archived"
        } else {
            "first legacy edit"
        };
        assert_eq!(
            before.configuration.as_ref().unwrap()["agentConfig"]["prompt"],
            prior_prompt
        );
        assert!(restored.dispatch_fence("F").unwrap().is_some());
        restored
            .recover_stopping("F", 3, |_, preview| {
                assert_eq!(preview.base_revision, base);
                Ok(())
            })
            .unwrap();
        drop(restored);
        let reopened = open_version(&path, "0030");
        reopened
            .recover_stopping("F", 4, |_, _| panic!("confirmation settled twice"))
            .unwrap();
        assert!(reopened.dispatch_fence("F").unwrap().is_none());
        let receipt = reopened.history("F").unwrap().pop().unwrap();
        assert_eq!(receipt.operation.request_id, "in flight");
        assert_eq!(
            receipt.operation.phase,
            WorkflowDebugPhase::Applied { revision: base + 1 }
        );
        assert_eq!(reopened.attempt(&sibling).unwrap(), before);
        replace_attempt(&reopened, "after");
        let attempt = reopened
            .attempt(&GetWorkflowDebugAttemptRequest {
                run_id: "F".into(),
                node_run_id: "after".into(),
            })
            .unwrap();
        let config = attempt.configuration.unwrap();
        assert_eq!(
            config["agentConfig"]["executor"]["modelId"],
            "intermediate model"
        );
        let previewed_prompt = if intermediate_revision == 0 {
            "old"
        } else {
            "first legacy edit"
        };
        assert_eq!(config["agentConfig"]["prompt"], previewed_prompt);
    }
}

/// A rejected or cancelled intermediate confirmation cannot replace an applied archived edit.
#[test]
fn unapplied_intermediate_confirmation_keeps_the_archived_configuration() {
    enum Outcome {
        StopFailedBeforeRestore,
        StopFailedAfterRestore,
        Cancelled,
        ProjectionRejected,
    }
    for outcome in [
        Outcome::StopFailedBeforeRestore,
        Outcome::StopFailedAfterRestore,
        Outcome::Cancelled,
        Outcome::ProjectionRejected,
    ] {
        let (_dir, path, original) = fixture();
        applied_archive(&original);
        drop(original);
        drop(open_version(&path, "0025"));
        let legacy = open_version(&path, "0028");
        replace_attempt(&legacy, "legacy");
        dispatch(&legacy, "legacy");
        let mut edit = edit("never applied", 0);
        edit.selection = WorkflowDebugSelection::NodeRunId("legacy".into());
        let preview = legacy
            .preview(&edit, |input| {
                let (mut plan, nodes) = impact(input)?;
                if matches!(
                    outcome,
                    Outcome::StopFailedBeforeRestore | Outcome::StopFailedAfterRestore
                ) {
                    plan.stop.push("legacy".into());
                }
                Ok((plan, nodes))
            })
            .unwrap();
        legacy
            .claim(&CommitWorkflowDebugRequest {
                run_id: "F".into(),
                preview_id: preview.preview_id,
                request_id: "pending".into(),
            })
            .unwrap();
        if matches!(outcome, Outcome::StopFailedBeforeRestore) {
            legacy
                .recover_stopping("F", 2, |_, _| panic!("unsafe stop"))
                .unwrap();
        }
        drop(legacy);
        let restored = open_version(&path, "0030");
        match outcome {
            Outcome::Cancelled => {
                SqliteWorkflowRunEngineRepository::new(restored.pool.clone())
                    .cancel_run(&WorkflowRunId::new("F"), 3)
                    .unwrap();
            }
            Outcome::ProjectionRejected => {
                restored
                    .recover_stopping("F", 3, |_, _| {
                        Err(DatabaseError::ForeachProjection(Box::new(
                            DebugRejection::InvalidTarget.into(),
                        )))
                    })
                    .unwrap();
            }
            Outcome::StopFailedAfterRestore | Outcome::StopFailedBeforeRestore => {
                restored
                    .recover_stopping("F", 3, |_, _| panic!("unsafe stop"))
                    .unwrap();
                assert!(restored.release_failed_stop("F", "pending").unwrap());
            }
        }
        drop(restored);
        let store = open_version(&path, "0030");
        let receipt = store.history("F").unwrap().pop().unwrap();
        assert!(matches!(
            receipt.operation.phase,
            WorkflowDebugPhase::StopFailed { .. }
        ));
        if matches!(outcome, Outcome::StopFailedBeforeRestore) {
            assert_eq!(receipt.preview.base_revision, 0);
        }
        assert!(store.dispatch_fence("F").unwrap().is_none());
        assert_eq!(
            store
                .pool
                .with_connection(|db| run_version(db, "F"))
                .unwrap(),
            1
        );
        replace_attempt(&store, "after");
        let attempt = store
            .attempt(&GetWorkflowDebugAttemptRequest {
                run_id: "F".into(),
                node_run_id: "after".into(),
            })
            .unwrap();
        assert_eq!(
            attempt.configuration.unwrap()["agentConfig"]["prompt"],
            "archived"
        );
    }
}

/// A committed 0027 rollback precedes the refusal and removes the scheduler's dispatch table.
#[test]
fn refused_downgrade_preserves_the_terminal_debug_schedule_and_outcome() {
    let (_dir, path, store) = fixture();
    store.pool.with_connection(|db| {
        db.execute("UPDATE workflow_runs SET run_status=3,error='original error',finished_at=7 WHERE id='F'", [])?;
        Ok(())
    }).unwrap();
    applied_archive(&store);
    let run = WorkflowRunId::new("F");
    let repo = SqliteWorkflowRunEngineRepository::new(store.pool.clone());
    let schedule = repo.terminal_debug_schedule(&run).unwrap();
    assert_eq!(schedule, Some(vec!["agent".into()]));
    drop(repo);
    let preview = store
        .preview(&edit("next", 1), |input| {
            let (mut plan, nodes) = impact(input)?;
            plan.stop.push("t3".into());
            Ok((plan, nodes))
        })
        .unwrap();
    store
        .claim(&CommitWorkflowDebugRequest {
            run_id: "F".into(),
            request_id: "next".into(),
            preview_id: preview.preview_id,
        })
        .unwrap();
    store.pool.with_connection(|db| {
        db.execute("UPDATE workflow_node_runs SET started_at=4,session_id=NULL,payload='{\"retry_wait\":{}}' WHERE id='t3'", [])?;
        Ok(())
    }).unwrap();
    drop(store);
    let error = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(&path, &catalog_through("0025"))
        .err()
        .unwrap();
    assert!(
        matches!(&error, DatabaseError::MigrationStepFailed {version, source, ..}
        if version == "0026" && source.to_string().contains("Unsettled")),
        "{error:?}"
    );
    let restored = open_version(&path, "0030");
    assert!(restored.dispatch_fence("F").unwrap().is_some());
    let repo = SqliteWorkflowRunEngineRepository::new(restored.pool.clone());
    assert_eq!(repo.terminal_debug_schedule(&run).unwrap(), schedule);
    repo.restore_debug_outcome(&run, 8).unwrap();
    restored
        .pool
        .with_connection(|db| {
            let prior = db.query_row(
                "SELECT run_status,error,finished_at FROM workflow_runs WHERE id='F'",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )?;
            assert_eq!(prior, (3, "original error".into(), 7));
            Ok(())
        })
        .unwrap();
}

/// An ordinary restart at 0026 must not inherit an earlier dispatch restriction.
#[test]
fn ending_the_run_at_0026_expires_the_saved_dispatch_pointer() {
    use ora_domain::WorkflowRunStatus::{Cancelled, Failed, Succeeded};
    for status in [Succeeded, Failed, Cancelled] {
        let (_dir, path, store) = fixture();
        applied_archive(&store);
        assert!(store.has_dispatch("F").unwrap());
        drop(store);
        let legacy = open_version(&path, "0026");
        legacy
            .pool
            .with_connection(|db| {
                db.execute(
                    "UPDATE workflow_runs SET run_status=?1 WHERE id='F'",
                    [status.database_value()],
                )?;
                db.execute("UPDATE workflow_runs SET run_status=1 WHERE id='F'", [])?;
                Ok(())
            })
            .unwrap();
        drop(legacy);
        let restored = open_version(&path, "0030");
        assert!(!restored.has_dispatch("F").unwrap());
        assert_eq!(restored.history("F").unwrap().len(), 1);
    }
}

/// Switching away and back resets the lineage even when both generations end on the same snapshot.
#[test]
fn intermediate_snapshot_switch_without_an_edit_starts_a_new_baseline() {
    let (_dir, path, store) = fixture();
    applied_archive(&store);
    drop(store);
    drop(open_version(&path, "0025"));
    let legacy = open_version(&path, "0028");
    legacy
        .pool
        .with_connection(|db| {
            db.execute_batch(
                "INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at)
            SELECT 'replacement',workflow_id,'2',graph,2 FROM workflow_snapshots WHERE id='snap';
            UPDATE workflow_runs SET run_status=3 WHERE id='F';",
            )?;
            Ok(())
        })
        .unwrap();
    let repo = SqliteWorkflowRunEngineRepository::new(legacy.pool.clone());
    for id in ["replacement", "snap"] {
        assert!(
            repo.switch_run_snapshot(
                &WorkflowRunId::new("F"),
                &WorkflowSnapshotId::new(id),
                "{}",
                5
            )
            .unwrap()
        );
    }
    drop(repo);
    drop(legacy);
    let restored = open_version(&path, "0030");
    assert_eq!(
        restored
            .pool
            .with_connection(|db| run_version(db, "F"))
            .unwrap(),
        4
    );
    replace_attempt(&restored, "after-switch");
    let attempt = restored
        .attempt(&GetWorkflowDebugAttemptRequest {
            run_id: "F".into(),
            node_run_id: "after-switch".into(),
        })
        .unwrap();
    assert_eq!(
        attempt.configuration.unwrap()["agentConfig"]["prompt"],
        "old"
    );
    assert_eq!(
        restored.history("F").unwrap()[0].operation.phase,
        WorkflowDebugPhase::Applied { revision: 1 }
    );
}

/// An away-and-back switch at 0025 separates even a revision-zero attempt from the new lineage.
#[test]
fn snapshot_switch_at_0025_advances_a_run_without_archived_revisions() {
    let (_dir, path, store) = fixture();
    dispatch(&store, "t3");
    let context = GetWorkflowDebugContextRequest {
        run_id: "F".into(),
        selection: WorkflowDebugSelection::NodeRunId("t3".into()),
    };
    assert_eq!(store.edit_context(&context).unwrap().base_revision, 0);
    let history = GetWorkflowDebugAttemptRequest {
        run_id: "F".into(),
        node_run_id: "t3".into(),
    };
    let historical_attempt = store.attempt(&history).unwrap();
    drop(store);

    let legacy = open_version(&path, "0025");
    legacy
        .pool
        .with_connection(|db| {
            // The older executable changes the run's snapshot without a debug baseline table.
            db.execute_batch(
                "INSERT INTO workflow_snapshots(id,workflow_id,version,graph,created_at)
                 SELECT 'replacement',workflow_id,'2',graph,2 FROM workflow_snapshots WHERE id='snap';
                 UPDATE workflow_runs SET run_status=3 WHERE id='F';
                 UPDATE workflow_runs SET snapshot_id='replacement' WHERE id='F';
                 UPDATE workflow_runs SET snapshot_id='snap' WHERE id='F';",
            )?;
            Ok(())
        })
        .unwrap();
    drop(legacy);

    let restored = open_version(&path, "0030");
    assert_eq!(restored.attempt(&history).unwrap(), historical_attempt);
    assert!(matches!(
        restored.edit_context(&context),
        Err(DatabaseError::WorkflowDebug(DebugRejection::MissingFact(reason)))
            if reason.contains("before the current snapshot baseline 1")
    ));
    replace_attempt(&restored, "after-switch");
    dispatch(&restored, "after-switch");
    let context = GetWorkflowDebugContextRequest {
        selection: WorkflowDebugSelection::NodeRunId("after-switch".into()),
        ..context
    };
    assert_eq!(restored.edit_context(&context).unwrap().base_revision, 1);
}
