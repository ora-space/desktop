//! Combinations that prove the public cancellation guarantees across operation boundaries.

use super::*;
use ora_contracts::{
    CommitWorkflowDebugRequest, PreviewWorkflowDebugRequest, WorkflowDebugPatch,
    WorkflowDebugPhase, WorkflowDebugSelection, WorkflowRunStatus,
};

type LateExit = (oneshot::Sender<()>, watch::Receiver<bool>);

/// Return the first stop failure without allowing the controlled actual process tree to exit.
async fn cancel_unconfirmed(
    runs: &WorkflowRuns,
    run: &str,
    control: ControlledAttempt,
) -> LateExit {
    let control = control.report();
    runs.cancel(CancelWorkflowRunRequest { run_id: run.into() })
        .await
        .unwrap();
    assert_eq!(
        detail(runs, run).cancel_teardown,
        Some(WorkflowRunCancelTeardown::StopUnconfirmed)
    );
    control
}

/// A valid edit of the script's inline source through public debug preview.
fn script_debug_request(runs: &WorkflowRuns, run: &str) -> PreviewWorkflowDebugRequest {
    let script = detail(runs, run)
        .nodes
        .into_iter()
        .find(|node| node.node_id == "s0")
        .unwrap();
    PreviewWorkflowDebugRequest {
        run_id: run.into(),
        selection: WorkflowDebugSelection::NodeRunId(script.id),
        base_revision: 0,
        patch: vec![WorkflowDebugPatch::Replace {
            path: "/scriptConfig/source".into(),
            value: serde_json::json!({"kind":"inline","code":"function main(){return {}; /* edited */ }"}),
        }],
    }
}

/// Await normal dispatch completion after the user explicitly admits a new execution.
async fn wait_succeeded(runs: &WorkflowRuns, run: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let status = detail(runs, run).run.status;
            match status {
                WorkflowRunStatus::Succeeded => break,
                WorkflowRunStatus::Failed | WorkflowRunStatus::Cancelled => {
                    panic!("unexpected restarted status {status:?}")
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
}

/// Each run is a single actual script, so no other attempt can accidentally satisfy the fence.
#[test]
fn single_stop_failed_then_real_exit_allows_public_resume_recovery_restart_and_debug() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (restart, mut first) = fixture.start(1).await;
        let (resume, mut second) = fixture.start(1).await;
        let runs = fixture.backend.workflow_runs();
        let first = cancel_unconfirmed(&runs, &restart, first.pop().unwrap()).await;
        let second = cancel_unconfirmed(&runs, &resume, second.pop().unwrap()).await;
        assert_eq!(
            runs.debug_preview(script_debug_request(&runs, &restart))
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        terminate(first).await;
        wait_open(&runs, &restart).await;
        let db = fixture.temp.path().join("ora.sqlite3");
        let recovery = prepare_cancelled_recovery(&fixture.root, &db, &runs, &restart);
        let before = detail(&runs, &restart);
        let refs = git_refs(&fixture.root);
        let bytes = std::fs::read(fixture.root.join("README.md")).unwrap();
        let rejected = runs.resume_from_failure(recovery.clone()).unwrap_err();
        assert!(
            matches!(rejected.public_error(), PublicError::WorkspaceBusy(params)
                if params.holders.iter().any(|holder| holder.id == resume))
        );
        assert_eq!(detail(&runs, &restart), before);
        assert_eq!(git_refs(&fixture.root), refs);
        assert_eq!(
            std::fs::read(fixture.root.join("README.md")).unwrap(),
            bytes
        );
        terminate(second).await;
        wait_open(&runs, &resume).await;
        let region = crate::worktree_admission::WorktreeRegion::resolve(&fixture.root).unwrap();
        let observer = crate::worktree_admission::Holder {
            kind: "run".into(),
            id: "probe".into(),
            name: "Recovery".into(),
            status: "recovering".into(),
        };
        tokio::time::timeout(TIMEOUT, async {
            while runs
                .worktree_admission_for_test()
                .try_exclusive(region.clone(), observer.clone())
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        rollback_and_restore(&fixture.root, &db, &runs, recovery);
        runs.debug_preview(script_debug_request(&runs, &restart))
            .unwrap();
        runs.script_attempts_for_test().set_backend_override(None);
        runs.restart(RestartWorkflowRunRequest {
            run_id: restart.clone(),
        })
        .unwrap();
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            run_id: resume.clone(),
            rollback: Some(ResumeRollbackMode::Keep),
            snapshot_id: None,
            script_confirmation_fingerprint: None,
            rollback_confirmation: None,
        })
        .unwrap();
        wait_succeeded(&runs, &restart).await;
        wait_succeeded(&runs, &resume).await;
    });
}

/// A valid debug commit must check the ordinary cancel fence and admit a new dispatch after exit.
#[test]
fn public_debug_commit_is_rejected_until_late_script_exit() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (run, mut controls) = fixture.start(1).await;
        let runs = fixture.backend.workflow_runs();
        let preview = runs
            .debug_preview(script_debug_request(&runs, &run))
            .unwrap();
        let commit = CommitWorkflowDebugRequest {
            run_id: run.clone(),
            preview_id: preview.preview_id,
            request_id: "late-cancel-debug".into(),
        };
        let stopped = cancel_unconfirmed(&runs, &run, controls.pop().unwrap()).await;
        assert_eq!(
            runs.debug_commit(commit.clone())
                .await
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        let admission = runs.worktree_admission_for_test();
        let region = crate::worktree_admission::WorktreeRegion::resolve(&fixture.root).unwrap();
        let observer = crate::worktree_admission::Holder {
            kind: "run",
            id: "probe".into(),
            name: "Recovery".into(),
            status: "recovering",
        };
        let busy = admission
            .try_exclusive(region.clone(), observer.clone())
            .err()
            .expect("the real script tree still holds the checkout");
        assert!(
            busy.holders
                .iter()
                .any(|holder| { holder.id == run && holder.status == "stop_unconfirmed" })
        );
        let before = detail(&runs, &run);
        let refs = git_refs(&fixture.root);
        let bytes = std::fs::read(fixture.root.join("README.md")).unwrap();

        // The physical watcher can release the actual script reservation independently of
        // the fence waiter, whose final identity check still needs this run gate.
        let run_gate = runs.run_locks_for_test().acquire_exclusive(run.clone());
        terminate(stopped).await;
        let exclusive = tokio::time::timeout(TIMEOUT, async {
            loop {
                if let Ok(ticket) = admission.try_exclusive(region.clone(), observer.clone()) {
                    break ticket;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        drop(exclusive);
        assert_eq!(detail(&runs, &run), before);
        assert_eq!(
            runs.debug_preview(script_debug_request(&runs, &run))
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        assert_eq!(detail(&runs, &run), before);
        assert_eq!(git_refs(&fixture.root), refs);
        assert_eq!(
            std::fs::read(fixture.root.join("README.md")).unwrap(),
            bytes
        );
        drop(run_gate);
        wait_open(&runs, &run).await;
        runs.script_attempts_for_test().set_backend_override(None);
        // Cancelling the running attempt changes its preview basis. The old request is now
        // rejected by the normal stale-preview check instead of the cancellation fence.
        assert!(matches!(
            runs.debug_commit(commit).await.unwrap_err().public_error(),
            PublicError::WorkflowDebugStalePreview(_)
        ));
        let fresh = runs
            .debug_preview(script_debug_request(&runs, &run))
            .unwrap();
        let applied = runs
            .debug_commit(CommitWorkflowDebugRequest {
                run_id: run.clone(),
                preview_id: fresh.preview_id,
                request_id: "late-cancel-debug-fresh".into(),
            })
            .await
            .unwrap();
        assert!(matches!(applied.phase, WorkflowDebugPhase::Applied { .. }));
        wait_succeeded(&runs, &run).await;
    });
}

/// The driver has returned its failed initial wait before the process exits, and settlement is
/// held at the actual run gate. The late true fact must be read when first cleanup settles.
#[test]
fn timeout_report_then_real_exit_before_fence_settlement_is_observed() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (run, mut controls) = fixture.start(1).await;
        let ControlledAttempt {
            report,
            terminate: release,
            exited,
        } = controls.pop().unwrap();
        let runs = fixture.backend.workflow_runs();
        let task_runs = runs.clone();
        let id = run.clone();
        let cancel = tokio::spawn(async move {
            task_runs
                .cancel(CancelWorkflowRunRequest { run_id: id })
                .await
                .unwrap()
        });
        tokio::time::timeout(TIMEOUT, async {
            while detail(&runs, &run).cancel_teardown != Some(WorkflowRunCancelTeardown::Stopping) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // The public cancel transition already committed, but its final settlement cannot cross
        // this gate. A retired driver proves that its failed outcome has actually been published.
        let gate = runs.run_locks_for_test().acquire_exclusive(run.clone());
        let generation = runs
            .cancel_fences_for_test()
            .generation_for_test(&run)
            .unwrap();
        report.send(()).unwrap();
        tokio::time::timeout(TIMEOUT, async {
            while !runs.script_attempts_for_test().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!*exited.borrow());
        terminate((release, exited)).await;
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::Stopping)
        );
        assert_eq!(
            runs.cancel_fences_for_test().generation_for_test(&run),
            Some(generation)
        );
        assert!(!cancel.is_finished());
        drop(gate);
        cancel.await.unwrap();
        wait_open(&runs, &run).await;
        assert!(
            runs.cancel_fences_for_test()
                .generation_for_test(&run)
                .is_none()
        );
    });
}

/// The public gate prevents a restart while the first cancel is outstanding. After it opens,
/// a real second attempt gets a distinct generation and cannot consume the old confirmed fact.
#[test]
fn public_restart_and_second_cancel_preserve_distinct_generation_and_run_isolation() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (run, mut controls) = fixture.start(1).await;
        let runs = fixture.backend.workflow_runs();
        let old_control = controls.pop().unwrap();
        let old_exit = old_control.exited.clone();
        let old = cancel_unconfirmed(&runs, &run, old_control).await;
        let old_generation = runs
            .cancel_fences_for_test()
            .generation_for_test(&run)
            .unwrap();
        assert_eq!(
            runs.restart(RestartWorkflowRunRequest {
                run_id: run.clone()
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            runs.cancel_fences_for_test().generation_for_test(&run),
            Some(old_generation)
        );
        terminate(old).await;
        wait_open(&runs, &run).await;
        assert!(*old_exit.borrow());
        let old_node = detail(&runs, &run)
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s0")
            .unwrap()
            .id;
        runs.restart(RestartWorkflowRunRequest {
            run_id: run.clone(),
        })
        .unwrap();
        let new_control = tokio::time::timeout(TIMEOUT, fixture.entered.recv())
            .await
            .unwrap()
            .unwrap();
        let new_node = detail(&runs, &run)
            .nodes
            .into_iter()
            .find(|node| node.node_id == "s0")
            .unwrap()
            .id;
        assert_ne!(old_node, new_node);
        let (other, mut other_controls) = fixture.start(1).await;
        let second = cancel_unconfirmed(&runs, &run, new_control).await;
        let other_control = cancel_unconfirmed(&runs, &other, other_controls.pop().unwrap()).await;
        let new_generation = runs
            .cancel_fences_for_test()
            .generation_for_test(&run)
            .unwrap();
        let other_generation = runs
            .cancel_fences_for_test()
            .generation_for_test(&other)
            .unwrap();
        assert_ne!(old_generation, new_generation);
        assert_ne!(other_generation, new_generation);
        // The old producer has confirmed. Its retained fact must not discharge the new attempt.
        assert!(*old_exit.borrow());
        assert!(!*second.1.borrow());
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            runs.cancel_fences_for_test().generation_for_test(&run),
            Some(new_generation)
        );
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        terminate(second).await;
        wait_open(&runs, &run).await;
        assert_eq!(
            runs.cancel_fences_for_test().generation_for_test(&other),
            Some(other_generation)
        );
        assert_eq!(
            detail(&runs, &other).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        terminate(other_control).await;
        wait_open(&runs, &other).await;
    });
}
