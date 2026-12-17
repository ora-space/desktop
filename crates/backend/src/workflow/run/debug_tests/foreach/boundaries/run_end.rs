//! Run-end facts for a debug projection the coordinator cannot prove (ADR "workflow run end
//! attention" D2): only a rejection that fails a still-running run is a new end, announced with
//! no node; a rejection against a run that had already ended changes nothing.
use super::*;
use crate::workflow::run::debug_tests::run_end::failed_on;
use ora_application::{RunTransition, WorkflowRunEndOutcome};
use pretty_assertions::assert_eq;

/// Drops the dispatch evidence of `row`, so applying an edit to it cannot be proven.
fn lose_evidence(f: &Fixture, row: &WorkflowNodeRun) {
    rusqlite::Connection::open(f._temp.path().join("repository.sqlite3"))
        .unwrap()
        .execute(
            "DELETE FROM workflow_debug_documents WHERE node_run_id=?1 AND kind='dispatch'",
            [row.id.as_ref()],
        )
        .unwrap();
}

/// Whether a confirmation was refused because its projection could not be proven.
fn rejected(phase: &WorkflowDebugPhase) -> bool {
    matches!(phase, WorkflowDebugPhase::StopFailed { reason, .. } if reason.contains("missing_input_evidence"))
}

/// A projection rejected while the run is still running fails it, and that end is announced once
/// with no node; replaying the confirmation announces nothing more.
#[test]
fn a_projection_rejected_on_a_running_run_announces_one_failure() {
    run_test(async {
        let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
        let f = batch(barrier.clone());
        complete(&f, "member", "one");
        let row = active(&f, "member");
        bind(&f, &row);
        evidence(&f, &row, &payload(&f).variable_pool);
        let request = f.commit_request(&f.preview(row.id.as_ref(), 0), "broken");
        let (receipt, ()) = tokio::join!(f.coordinator.commit(request.clone()), async {
            barrier.entered.notified().await;
            lose_evidence(&f, &row);
            barrier.release.notify_one();
        });
        assert!(rejected(&receipt.unwrap().phase));
        assert!(rejected(
            &f.coordinator.commit(request).await.unwrap().phase
        ));
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
        assert_eq!(
            f.run_events.run_ends(),
            vec![f.ended(WorkflowRunEndOutcome::Failed { failed: None })]
        );
    });
}

/// A rejection against a run that already ended — before the confirmation, or by an independent
/// failure while its stop was in flight — keeps that end as the only one.
#[test]
fn a_projection_rejected_after_the_run_ended_announces_nothing_more() {
    run_test(async {
        // The run failed before the confirmation, which is refused before anything is claimed.
        let f = batch(Arc::new(NoSessions));
        complete(&f, "member", "one");
        let row = active(&f, "member");
        evidence(&f, &row, &payload(&f).variable_pool);
        f.fail(&row);
        let first = f.ended(failed_on(&row));
        let request = f.commit_request(&f.preview(row.id.as_ref(), 0), "broken");
        lose_evidence(&f, &row);
        let refused = f.coordinator.commit(request.clone()).await.unwrap_err();
        assert!(format!("{refused:?}").contains("MissingInputEvidence"));
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);

        // Evidence lost after that admission check reaches the projection instead: the reopen
        // rolls back with the rejection, so the commit reports no end.
        f.store.claim(&request).unwrap();
        let applied = f
            .store
            .apply_after_stop_with_run_end(
                &request.run_id,
                &request.request_id,
                /*now*/ 70,
                |tx, preview| {
                    crate::workflow::run::debug::strategy::settle(tx, &request.run_id, 70, preview)
                },
            )
            .unwrap();
        assert!(rejected(&applied.operation.phase));
        assert_eq!(applied.run, RunTransition::Unchanged);
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
        assert_eq!(f.run_events.run_ends(), vec![first]);

        // An independent failure ends the run while the confirmation is stopping.
        let barrier = Arc::new(super::super::lifecycle::StopBarrier::default());
        let f = batch_graph(barrier.clone(), true);
        let target = active(&f, "member");
        bind(&f, &target);
        evidence(&f, &target, &payload(&f).variable_pool);
        let sibling = active(&f, "sibling");
        let request = f.commit_request(&f.preview(target.id.as_ref(), 0), "lost-evidence");
        let (receipt, ()) = tokio::join!(f.coordinator.commit(request), async {
            barrier.entered.notified().await;
            f.fail(&sibling);
            lose_evidence(&f, &target);
            barrier.release.notify_one();
        });
        assert!(rejected(&receipt.unwrap().phase));
        assert_eq!(f.run_events.run_ends(), vec![f.ended(failed_on(&sibling))]);
    });
}

/// Boot applies a claim left behind by the previous process and may reject its projection. That
/// fails the run, but the interruption happened while Ora was not running, so it is not announced.
/// The claimed attempt only waits for a retry: one with a live writer would be swept instead.
#[test]
fn a_projection_rejected_by_boot_recovery_announces_nothing() {
    run_test(async {
        let f = batch(Arc::new(NoSessions));
        let row = active(&f, "member");
        evidence(&f, &row, &payload(&f).variable_pool);
        let waiting = WorkflowNodeRunId::new("waiting");
        SqliteWorkflowRunEngineRepository::new(f.pool.clone())
            .schedule_node_retry(
                &row.id,
                &NodeFailure::new(NodeFailureKind::Session, "retry"),
                &NodeRetryToSchedule {
                    node_run_id: waiting.clone(),
                    retry: 1,
                    max_retries: 1,
                    delay_ms: 20,
                    due_at: 30,
                },
                /*now*/ 10,
            )
            .unwrap();
        let request = f.commit_request(&f.preview(waiting.as_ref(), 0), "broken");
        f.store.claim(&request).unwrap();
        lose_evidence(&f, &row);

        crate::workflow::run::recovery::run_workflow_run_boot_sweep(
            &f.pool,
            &f.engine,
            &f.run_locks,
            SystemClock,
        );

        let receipt = f.store.existing_operation(&request).unwrap().unwrap();
        assert!(rejected(&receipt.phase));
        assert_eq!(f.run_status(), WorkflowRunStatus::Failed);
        assert_eq!(f.run_events.run_ends(), Vec::new());
    });
}
