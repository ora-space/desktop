//! Public recovery and execution admission boundary evidence.

use super::{Backend, Fixture, backend_paths, run_test, wait_for_run_terminal};
#[cfg(unix)]
use ora_contracts::RollbackBackupFailureReason;
use ora_contracts::{
    CreateWorkflowRunRequest, PublicError, ResumeRollbackMode, ResumeWorkflowRunRequest,
    StartWorkflowRunRequest, WorkflowRunLocale, WorkflowRunStatus,
};
use pretty_assertions::assert_eq;

/// A newly added symlink (including a dangling one) cannot authorize checkpoint or node-file
/// rollback. Both fresh preview and stale confirmation identify the exact unsupported path.
#[cfg(unix)]
#[test]
fn newly_added_symlink_reports_path_and_refuses_both_rollback_modes() {
    run_test(async {
        for target_exists in [true, false] {
            let f = Fixture::new().await;
            let link_path = "ZZZ.link";
            let link = f.root.join(link_path);
            let outside = f.temp.path().join("outside-symlink-target");
            std::fs::write(f.root.join("README.md"), b"preserve current bytes\n").unwrap();
            std::fs::write(&link, b"ordinary new file\n").unwrap();
            if target_exists {
                std::fs::write(&outside, b"outside bytes\n").unwrap();
            }
            f.record_changes(&["README.md", link_path]);
            let runs = f.backend.workflow_runs();
            let modes = [
                ResumeRollbackMode::NodeFiles,
                ResumeRollbackMode::Checkpoint,
            ];
            let confirmations = modes.map(|mode| runs.confirm_resume_for_test(&f.id, mode));
            assert!(confirmations.iter().all(Option::is_some));

            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let before = f.detail();
            let index = std::fs::read(f.root.join(".git/index")).unwrap();
            let refs = f.git(&["show-ref"]);
            let preview = runs
                .preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
                    run_id: f.id.clone(),
                })
                .unwrap();
            assert!(!preview.node_files_available && !preview.checkpoint_available);
            assert_eq!(preview.node_files_unbacked_path.as_deref(), Some(link_path));
            assert_eq!(preview.checkpoint_unbacked_path.as_deref(), Some(link_path));
            assert!(preview.node_files_confirmation.is_none());
            assert!(preview.checkpoint_confirmation.is_none());

            for (mode, confirmation) in modes.into_iter().zip(confirmations) {
                let error = runs
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        run_id: f.id.clone(),
                        rollback: Some(mode),
                        rollback_confirmation: confirmation,
                        snapshot_id: None,
                        script_confirmation_fingerprint: None,
                    })
                    .unwrap_err();
                assert!(
                    matches!(error.public_error(), PublicError::InternalError(params)
                    if params.unbacked_path.as_deref() == Some(link_path)
                    && params.unbacked_reason == Some(RollbackBackupFailureReason::UnsupportedPath)
                    && params.pre_rollback_checkpoint.is_none()),
                    "{error:?}"
                );
                assert_eq!(f.detail(), before);
                assert_eq!(
                    std::fs::read(f.root.join("README.md")).unwrap(),
                    b"preserve current bytes\n"
                );
                assert_eq!(std::fs::read_link(&link).unwrap(), outside);
                assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
                assert_eq!(f.git(&["show-ref"]), refs);
                if target_exists {
                    assert_eq!(std::fs::read(&outside).unwrap(), b"outside bytes\n");
                } else {
                    assert!(!outside.exists());
                }
            }
            assert!(f.resume(ResumeRollbackMode::Keep).is_ok());
        }
    });
}

/// A script's delayed process-tree stop evidence must travel through the real attempt registry
/// and release its worktree occupancy, so another failed run can retry its public rollback.
#[test]
fn late_script_stop_evidence_releases_other_runs_public_rollback() {
    use crate::workflow::run::script::{
        RawProcessOutput, ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
    };
    use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
    use tokio::sync::{Notify, watch};
    use tokio_util::sync::CancellationToken;

    struct DelayedStopBackend {
        entered: Notify,
        confirmation: watch::Receiver<bool>,
    }

    impl ScriptExecutionBackend for DelayedStopBackend {
        fn execute<'a>(
            &'a self,
            _request: ScriptBackendRequest,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
        {
            Box::pin(async move {
                self.entered.notify_one();
                cancel.cancelled().await;
                Err(ScriptBackendError::TreeTerminationPending {
                    message: "fault-injected delayed tree exit".into(),
                    confirmation: self.confirmation.clone(),
                })
            })
        }
    }

    run_test(async {
        let f = Fixture::new().await;
        let original = std::fs::read(f.root.join("README.md")).unwrap();
        std::fs::write(f.root.join("README.md"), b"rollback candidate\n").unwrap();
        f.record_changes(&["README.md"]);
        let runs = f.backend.workflow_runs();
        let confirmation = runs.confirm_resume_for_test(&f.id, ResumeRollbackMode::Checkpoint);
        assert!(confirmation.is_some());
        let before = f.detail();
        let (confirmed, confirmation_signal) = watch::channel(false);
        let stub = Arc::new(DelayedStopBackend {
            entered: Notify::new(),
            confirmation: confirmation_signal,
        });
        runs.script_attempts_for_test()
            .set_backend_override(Some(stub.clone()));
        let stopping = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: before.run.workspace_id.clone(),
                workflow_id: before.run.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: stopping.clone(),
        })
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), stub.entered.notified())
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            runs.cancel(ora_contracts::CancelWorkflowRunRequest {
                run_id: stopping.clone(),
            }),
        )
        .await
        .expect("cancel did not return after the script reported pending termination")
        .unwrap();
        let refs = f.git(&["show-ref"]);

        let resume = || {
            runs.resume_from_failure(ResumeWorkflowRunRequest {
                run_id: f.id.clone(),
                rollback: Some(ResumeRollbackMode::Checkpoint),
                rollback_confirmation: confirmation.clone(),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
        };
        let error = resume().unwrap_err();
        assert!(
            matches!(error.public_error(), PublicError::WorkspaceBusy(params)
            if params.holders.iter().any(|holder| holder.id == stopping && holder.status == "stop_unconfirmed")),
            "{error:?}"
        );
        assert_eq!(f.detail(), before);
        assert_eq!(f.git(&["show-ref"]), refs);
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"rollback candidate\n"
        );

        // Only the evidence channel releases the B attempt's reservation. The run A retry uses
        // the public operation and can proceed as soon as the real admission owner observes it.
        runs.script_attempts_for_test().set_backend_override(None);
        confirmed.send_replace(true);
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match resume() {
                    Ok(result) => break result,
                    Err(error) if matches!(error.public_error(), PublicError::WorkspaceBusy(_)) => {
                        tokio::task::yield_now().await;
                    }
                    Err(error) => panic!("rollback after stop evidence failed: {error:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert!(result.pre_rollback_checkpoint.is_some());
        assert_eq!(std::fs::read(f.root.join("README.md")).unwrap(), original);
        assert_eq!(
            wait_for_run_terminal(&f.backend, &f.id).await,
            WorkflowRunStatus::Failed
        );
    });
}

/// Reopening the real backend and SQLite database must retain the older generation exclusion
/// across its startup cleanup, allow ordinary execution, and permit recovery after lock release.
#[test]
fn reopened_backend_preserves_old_reaper_generation_gate() {
    run_test(async {
        use ora_utils::fs::ExclusiveFileLock;

        let Fixture {
            temp,
            root,
            backend,
            id,
            origin,
        } = Fixture::new().await;
        let original = std::fs::read(root.join("README.md")).unwrap();
        std::fs::write(root.join("README.md"), b"pending recovery\n").unwrap();
        let generations = temp.path().join("reaper-generations");
        std::fs::create_dir_all(&generations).unwrap();
        let old_reaper =
            ExclusiveFileLock::try_acquire(&generations.join("generation-old.lock")).unwrap();
        // Backend::open is invoked by Desktop only once it acquires the data-directory lock.
        // The generation is separate and must remain effective even after this transition.
        let first_instance =
            ExclusiveFileLock::try_acquire(&temp.path().join("instance.lock")).unwrap();
        drop(backend);
        drop(first_instance);
        let _second_instance =
            ExclusiveFileLock::try_acquire(&temp.path().join("instance.lock")).unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let f = Fixture {
            temp,
            root,
            backend,
            id,
            origin,
        };
        let runs = f.backend.workflow_runs();
        let before = f.detail();
        let refs = f.git(&["show-ref"]);
        let confirmation = runs.confirm_resume_for_test(&f.id, ResumeRollbackMode::Checkpoint);
        assert!(confirmation.is_some());
        let resume = || {
            runs.resume_from_failure(ResumeWorkflowRunRequest {
                run_id: f.id.clone(),
                rollback: Some(ResumeRollbackMode::Checkpoint),
                rollback_confirmation: confirmation.clone(),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
        };
        let error = resume().unwrap_err();
        assert!(
            matches!(error.public_error(), PublicError::WorkspaceBusy(params)
            if params.holders.iter().any(|holder| holder.kind == "reaper"
                && holder.id == "generation-old.lock" && holder.status == "stop_unconfirmed")),
            "{error:?}"
        );
        assert_eq!(f.detail(), before);
        assert_eq!(f.git(&["show-ref"]), refs);
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"pending recovery\n"
        );

        let ordinary = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: before.run.workspace_id.clone(),
                workflow_id: before.run.workflow_id.clone(),
                locale: WorkflowRunLocale::EnUs,
                snapshot_id: None,
                kickoff_input: None,
                name: None,
                allow_agent_switch: None,
                preferred_agent: None,
                inject_last_failure: None,
            })
            .unwrap()
            .run
            .id;
        runs.start(StartWorkflowRunRequest {
            run_id: ordinary.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&f.backend, &ordinary).await,
            WorkflowRunStatus::Failed
        );
        let ordinary_detail = runs
            .get(ora_contracts::GetWorkflowRunRequest {
                run_id: ordinary.clone(),
            })
            .unwrap();
        let script = ordinary_detail
            .nodes
            .iter()
            .find(|node| node.node_id == "s1")
            .expect("ordinary run reached its script node");
        let output: serde_json::Value =
            serde_json::from_str(script.output.as_deref().expect("script process output")).unwrap();
        assert_eq!(output["exitCode"], serde_json::json!(1));
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"pending recovery\n"
        );
        assert!(matches!(
            resume().unwrap_err().public_error(),
            PublicError::WorkspaceBusy(_)
        ));

        drop(old_reaper);
        let resumed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match resume() {
                    Ok(resumed) => break resumed,
                    Err(error) => {
                        assert!(
                            matches!(error.public_error(), PublicError::WorkspaceBusy(params)
                            if matches!(params.holders.as_slice(), [holder]
                                if holder.kind == "run" && holder.id == ordinary)),
                            "unexpected rollback error after reaper lock release: {error:?}"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                }
            }
        })
        .await
        .expect("ordinary run did not release its worktree reservation");
        assert!(resumed.pre_rollback_checkpoint.is_some());
        assert_eq!(std::fs::read(f.root.join("README.md")).unwrap(), original);
        assert_eq!(
            wait_for_run_terminal(&f.backend, &f.id).await,
            WorkflowRunStatus::Failed
        );
    });
}

/// A nested checkout created after the source checkpoint is outside its recovery ownership,
/// whether it appears before preview or between preview and a previously valid confirmation.
#[test]
fn new_nested_checkout_is_refused_at_both_public_rollback_boundaries() {
    run_test(async {
        for create_before_preview in [true, false] {
            for recorded_path in ["nested", "nested/inside.txt"] {
                for mode in [
                    ResumeRollbackMode::NodeFiles,
                    ResumeRollbackMode::Checkpoint,
                ] {
                    let f = Fixture::new().await;
                    std::fs::write(f.root.join("README.md"), b"preserve outer bytes\n").unwrap();
                    f.record_changes(&["README.md", recorded_path]);
                    let runs = f.backend.workflow_runs();
                    let confirmation = if create_before_preview {
                        None
                    } else {
                        Some(
                            runs.confirm_resume_for_test(&f.id, mode)
                                .expect("valid confirmation before nested checkout exists"),
                        )
                    };

                    let nested = f.root.join("nested");
                    std::fs::create_dir(&nested).unwrap();
                    std::fs::write(nested.join("inside.txt"), b"nested committed bytes\n").unwrap();
                    f.git(&["-C", "nested", "init", "--initial-branch=main"]);
                    f.git(&["-C", "nested", "add", "inside.txt"]);
                    f.git(&[
                        "-C",
                        "nested",
                        "-c",
                        "user.name=Nested Fixture",
                        "-c",
                        "user.email=fixture@example.invalid",
                        "commit",
                        "-m",
                        "nested baseline",
                    ]);
                    std::fs::write(nested.join("inside.txt"), b"nested uncommitted bytes\n")
                        .unwrap();

                    let before = f.detail();
                    let outer_refs = f.git(&["show-ref"]);
                    let nested_refs = f.git(&["-C", "nested", "show-ref"]);
                    let outer_index = std::fs::read(f.root.join(".git/index")).unwrap();
                    let nested_index = std::fs::read(nested.join(".git/index")).unwrap();
                    let expected = match mode {
                        ResumeRollbackMode::NodeFiles => recorded_path,
                        ResumeRollbackMode::Checkpoint => "nested",
                        ResumeRollbackMode::Keep => unreachable!(),
                    };
                    let preview = runs
                        .preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
                            run_id: f.id.clone(),
                        })
                        .unwrap();
                    match mode {
                        ResumeRollbackMode::NodeFiles => {
                            assert!(!preview.node_files_available);
                            assert_eq!(preview.node_files_unbacked_path.as_deref(), Some(expected));
                            assert!(preview.node_files_confirmation.is_none());
                        }
                        ResumeRollbackMode::Checkpoint => {
                            assert!(!preview.checkpoint_available);
                            assert_eq!(preview.checkpoint_unbacked_path.as_deref(), Some(expected));
                            assert!(preview.checkpoint_confirmation.is_none());
                        }
                        ResumeRollbackMode::Keep => unreachable!(),
                    }
                    let error = runs
                        .resume_from_failure(ResumeWorkflowRunRequest {
                            run_id: f.id.clone(),
                            rollback: Some(mode),
                            rollback_confirmation: confirmation,
                            snapshot_id: None,
                            script_confirmation_fingerprint: None,
                        })
                        .unwrap_err();
                    assert!(
                        matches!(error.public_error(), PublicError::InternalError(params)
                        if params.unbacked_path.as_deref() == Some(expected)
                        && params.unbacked_reason == Some(ora_contracts::RollbackBackupFailureReason::UnsupportedPath)
                        && params.pre_rollback_checkpoint.is_none()),
                        "{mode:?}, {recorded_path}, before_preview={create_before_preview}: {error:?}"
                    );
                    assert_eq!(f.detail(), before);
                    assert_eq!(
                        std::fs::read(f.root.join("README.md")).unwrap(),
                        b"preserve outer bytes\n"
                    );
                    assert_eq!(
                        std::fs::read(nested.join("inside.txt")).unwrap(),
                        b"nested uncommitted bytes\n"
                    );
                    assert_eq!(
                        std::fs::read(f.root.join(".git/index")).unwrap(),
                        outer_index
                    );
                    assert_eq!(
                        std::fs::read(nested.join(".git/index")).unwrap(),
                        nested_index
                    );
                    assert_eq!(f.git(&["show-ref"]), outer_refs);
                    assert_eq!(f.git(&["-C", "nested", "show-ref"]), nested_refs);
                }
            }
        }
    });
}
