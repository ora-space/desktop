//! End-to-end recovery tests using the public workflow operations and actual Git files.

use super::super::test_fixture::{init_git_workspace, run_test, seeded_workflow};
use super::super::{checkpoint, rollback};
use super::{inline_script_graph, wait_for_run_terminal};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_contracts::{
    CreateWorkflowRunRequest, DeleteWorkflowRequest, GetWorkflowRunRequest, PublicError,
    PublishWorkflowRequest, RestartWorkflowRunRequest, ResumeWorkflowRunRequest,
    StartWorkflowRunRequest, UpdateDraftRequest, WorkflowRunLocale, WorkflowRunStatus,
};
use ora_domain::WorkflowRunId;
use pretty_assertions::assert_eq;
use serde_json::json;

/// Validates the actual legacy-attribute capability rejection on old Git and the exact deeper
/// byte/context refusal on modern Git, while the caller checks that no files were written.
fn assert_attribute_recovery_refused(
    workspace: &std::path::Path,
    error: &crate::error::BackendError,
    expected_path: &str,
) {
    let capability = std::process::Command::new("git")
        .args(["--attr-source=HEAD", "--version"])
        .current_dir(workspace)
        .output()
        .unwrap();
    if capability.status.success() {
        assert!(
            matches!(error.public_error(), PublicError::InternalError(params) if params.unbacked_path.as_deref() == Some(expected_path) && params.pre_restore_checkpoint.is_none()),
            "{error:?}"
        );
    } else {
        let version = std::process::Command::new("git")
            .arg("--version")
            .current_dir(workspace)
            .output()
            .unwrap();
        let version = String::from_utf8(version.stdout).unwrap();
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowRecoveryGitUnsupported(Box::new(
                ora_contracts::RecoveryGitUnsupportedParams {
                    git_version: version.trim().strip_prefix("git version ").unwrap().into(),
                    minimum_version: "2.41".into(),
                    path: Some(".gitattributes".into()),
                }
            ))
        );
    }
}

/// Converts the current source to the pre-v2 on-disk alias format, so the legacy recovery
/// contract remains exercised after new checkpoints start restricting the affected paths.
fn legacy_source(root: &std::path::Path, run: &str, oid: &str) {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let refs = git(&[
        "for-each-ref",
        "--format=%(refname) %(symref) %(objectname)",
        "refs/ora/checkpoints/rollback-recovery-latest-*",
    ]);
    let (alias, target) = refs
        .lines()
        .find_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            (fields.len() == 3 && fields[2] == oid)
                .then(|| (fields[0].to_owned(), fields[1].to_owned()))
        })
        .expect("latest alias for this checkpoint");
    let name = format!(
        "refs/ora/checkpoints/pre-rollback-{run}-legacy-{}",
        uuid::Uuid::new_v4()
    );
    git(&["update-ref", &name, oid]);
    git(&["symbolic-ref", &alias, &name]);
    git(&["update-ref", "-d", &target]);
}

/// Uses the same public file recovery entry points as the UI and actual Git checkpoints.
#[test]
fn recovery_rejects_stale_checkpoint_and_confirmation_and_allows_archive() {
    run_test(async {
        use ora_contracts::{
            PreviewRollbackRecoveryRequest, RestoreRollbackRecoveryRequest, ResumeRollbackMode,
            RollbackRecoveryChange, RollbackRecoveryOperation,
        };
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        // Keep the actual script execution witness outside the checkout so rollback cannot erase it.
        let dispatch_log = temp.path().join("recovery-dispatches.log");
        let script = format!(
            "require('fs').appendFileSync({}, 'dispatch\\n'); process.exit(1);",
            json!(dispatch_log)
        );
        let graph = inline_script_graph("javascript", &script, None, json!({}), 15000, false);
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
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
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert_eq!(std::fs::read(&dispatch_log).unwrap(), b"dispatch\n");
        let id = WorkflowRunId::new(&run_id);
        let file = workspace.join("README.md");
        let origin = checkpoint::take_checkpoint(
            &workspace,
            &id,
            "s1",
            &ora_domain::WorkflowNodeRunId::new("recovery-origin"),
        )
        .commit_oid
        .unwrap();
        let db_path = temp.path().join("ora.sqlite3");
        let seed_checkpoint = || {
            assert_eq!(rusqlite::Connection::open(&db_path).unwrap().execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
                rusqlite::params![run_id, origin],
            ).unwrap(), 1);
        };
        seed_checkpoint();
        let git_config = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(&workspace)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
        };
        git_config(&["config", "core.autocrlf", "false"]);
        let attrs = workspace.join(".gitattributes");
        let intermediate = workspace.join("AAA.txt");
        std::fs::write(
            &attrs,
            "README.md filter=rollback-write-failure\n[attr]local-profile filter=local-profile\n",
        )
        .unwrap();
        std::fs::write(&intermediate, "new earlier file\n").unwrap();
        std::fs::write(&file, "failed resume file\n").unwrap();
        git_config(&["config", "filter.rollback-write-failure.clean", "cat"]);
        git_config(&[
            "config",
            "filter.rollback-write-failure.smudge",
            "awk '/^seed$/{exit 1} {print}'",
        ]);
        git_config(&["config", "filter.rollback-write-failure.required", "true"]);
        rusqlite::Connection::open(&db_path).unwrap().execute(
            "UPDATE workflow_node_runs SET payload=json_set(payload,'$.file_changes',json(?2)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
            rusqlite::params![run_id, r#"[{"path":"AAA.txt","additions":1,"deletions":0},{"path":"README.md","additions":1,"deletions":1}]"#],
        ).unwrap();
        let before_partial = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        backend
            .workflows()
            .update_draft(UpdateDraftRequest {
                workflow_id: seeded.workflow_id.clone(),
                graph: graph.clone(),
            })
            .unwrap();
        let published = backend
            .workflows()
            .publish(PublishWorkflowRequest {
                workflow_id: seeded.workflow_id.clone(),
                version: None,
            })
            .unwrap();
        // Fail the real candidate snapshot after obtaining an otherwise valid file confirmation.
        for snapshot_id in [None, Some(published.snapshot.id.clone())] {
            let confirmation = runs.confirm_resume_for_test(&run_id, ResumeRollbackMode::NodeFiles);
            assert!(confirmation.is_some());
            let root = workspace.clone();
            let error = rollback::recovery::with_snapshot_hook(
                move |name, after| {
                    assert!(name.starts_with("pre-rollback-"));
                    assert!(!after, "the failing candidate must never finish saving");
                    let output = std::process::Command::new("git")
                        .current_dir(&root)
                        .args(["config", "filter.rollback-write-failure.clean", "false"])
                        .output()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                },
                || {
                    runs.resume_from_failure(ResumeWorkflowRunRequest {
                        rollback_confirmation: confirmation,
                        run_id: run_id.clone(),
                        rollback: Some(ResumeRollbackMode::NodeFiles),
                        snapshot_id,
                        script_confirmation_fingerprint: None,
                    })
                },
            )
            .unwrap_err();
            git_config(&["config", "filter.rollback-write-failure.clean", "cat"]);
            assert!(
                matches!(error.public_error(), PublicError::InternalError(params) if params.pre_rollback_checkpoint.is_none()),
                "{error:?}"
            );
            assert!(
                error
                    .to_string()
                    .contains("failed to write pre-rollback checkpoint"),
                "{error:?}"
            );
            assert_eq!(std::fs::read(&intermediate).unwrap(), b"new earlier file\n");
            assert_eq!(std::fs::read(&file).unwrap(), b"failed resume file\n");
            assert_eq!(
                runs.get(GetWorkflowRunRequest {
                    run_id: run_id.clone()
                })
                .unwrap(),
                before_partial
            );
        }
        git_config(&["config", "filter.rollback-write-failure.clean", "cat"]);
        // Exercise both public pin choices through the same deterministic partial Git write.
        // Each attempt must return the new checkpoint and leave the run unchanged.
        let mut partial_checkpoint = String::new();
        for snapshot_id in [None, Some(published.snapshot.id.clone())] {
            std::fs::write(&intermediate, "new earlier file\n").unwrap();
            std::fs::write(&file, "failed resume file\n").unwrap();
            let partial = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs
                        .confirm_resume_for_test(&run_id, ResumeRollbackMode::NodeFiles),
                    run_id: run_id.clone(),
                    rollback: Some(ResumeRollbackMode::NodeFiles),
                    snapshot_id,
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            let PublicError::InternalError(params) = partial.public_error() else {
                panic!("{partial:?}");
            };
            let checkpoint = params.pre_rollback_checkpoint.clone().unwrap();
            assert_ne!(partial_checkpoint, checkpoint);
            partial_checkpoint = checkpoint;
            assert!(
                !intermediate.exists(),
                "the first rollback path must have been written before the second failed"
            );
            // Git may unlink the old checkout entry before a required smudge filter fails.
            // The exact recovery source must still retain the failed path's original bytes.
            match std::fs::read(&file) {
                Ok(bytes) => assert_eq!(bytes, b"failed resume file\n"),
                Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
            }
            let failed_path = std::process::Command::new("git")
                .current_dir(&workspace)
                .args(["show", &format!("{partial_checkpoint}:README.md")])
                .output()
                .unwrap();
            assert!(failed_path.status.success(), "{failed_path:?}");
            assert_eq!(failed_path.stdout, b"failed resume file\n");
            let snapshot = std::process::Command::new("git")
                .current_dir(&workspace)
                .args(["show", &format!("{partial_checkpoint}:AAA.txt")])
                .output()
                .unwrap();
            assert!(snapshot.status.success(), "{snapshot:?}");
            assert_eq!(snapshot.stdout, b"new earlier file\n");
            assert_eq!(
                runs.get(GetWorkflowRunRequest {
                    run_id: run_id.clone()
                })
                .unwrap(),
                before_partial
            );
        }
        std::fs::write(&file, "manual after rollback failure\n").unwrap();
        let partial_preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        git_config(&["config", "filter.rollback-write-failure.smudge", "false"]);
        // Reject an unrecoverable snapshot before restoring even the earlier path.
        let failed_restore = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
                confirmation: partial_preview.confirmation,
            })
            .unwrap_err();
        assert!(
            matches!(failed_restore.public_error(), PublicError::InternalError(params) if params.unbacked_path.as_deref() == Some("README.md") && params.pre_restore_checkpoint.is_none())
        );
        assert!(!intermediate.exists());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "manual after rollback failure\n"
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .unwrap(),
            before_partial
        );
        // If Git starts failing after backup verification, the partial write still returns
        // the verified checkpoint so the user can recover the files that were already changed.
        git_config(&["config", "filter.rollback-write-failure.smudge", "cat"]);
        let verified = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        // A separate pending run must be refused even while this explicit recovery has only
        // saved its pre-restore checkpoint and has not made its first file write.
        let pending = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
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
        let pending_before = runs
            .get(GetWorkflowRunRequest {
                run_id: pending.clone(),
            })
            .unwrap();
        let pending_for_hook = pending.clone();
        let recovering_id = run_id.clone();
        let runs_for_hook = runs.clone();
        let root = workspace.clone();
        let write_failed = rollback::recovery::with_snapshot_hook(
            move |_, after| {
                if after {
                    let blocked = runs_for_hook.start(StartWorkflowRunRequest { run_id: pending_for_hook.clone() }).unwrap_err();
                    assert!(matches!(blocked.public_error(), PublicError::WorkspaceBusy(params) if params.holders.iter().any(|holder| holder.id == recovering_id)));
                    let output = std::process::Command::new("git")
                        .current_dir(&root)
                        .args(["config", "filter.rollback-write-failure.smudge", "false"])
                        .output()
                        .unwrap();
                    assert!(output.status.success());
                }
            },
            || {
                runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                    run_id: run_id.clone(),
                    checkpoint: partial_checkpoint.clone(),
                    confirmation: verified.confirmation,
                })
            },
        )
        .unwrap_err();
        assert!(
            matches!(write_failed.public_error(), PublicError::InternalError(params) if params.pre_restore_checkpoint.is_some())
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: pending.clone()
            })
            .unwrap(),
            pending_before
        );
        runs.delete(ora_contracts::DeleteWorkflowRunRequest { run_id: pending })
            .unwrap();
        assert_eq!(std::fs::read(&intermediate).unwrap(), b"new earlier file\n");
        // Recovery after a real partial write must require a fresh confirmation.
        git_config(&["config", "filter.rollback-write-failure.smudge", "cat"]);
        let retry = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        assert!(retry.changes.iter().all(|change| change.path != "AAA.txt"));
        runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
            run_id: run_id.clone(),
            checkpoint: partial_checkpoint.clone(),
            confirmation: retry.confirmation,
        })
        .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"failed resume file\n");
        assert_eq!(std::fs::read(&intermediate).unwrap(), b"new earlier file\n");
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .unwrap(),
            before_partial
        );
        // Subsequent whole-diff scenarios exercise historical sources, not the new fixed scope.
        legacy_source(&workspace, &run_id, &partial_checkpoint);
        std::fs::remove_file(&intermediate).unwrap();
        git_config(&[
            "config",
            "--remove-section",
            "filter.rollback-write-failure",
        ]);
        std::fs::remove_file(&attrs).unwrap();
        std::fs::write(&attrs, "README.md filter=lossy\n").unwrap();
        git_config(&["config", "filter.lossy.clean", "sed '/^local=/d'"]);
        git_config(&["config", "filter.lossy.smudge", "cat"]);
        git_config(&["config", "filter.lossy.required", "true"]);
        let local_edit = b"ordinary setting\nlocal=private\n";
        std::fs::write(&file, local_edit).unwrap();
        let filtered_preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        assert!(
            filtered_preview
                .changes
                .iter()
                .any(|change| change.path == "README.md")
        );
        let filtered_error = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
                confirmation: filtered_preview.confirmation,
            })
            .unwrap_err();
        assert_attribute_recovery_refused(&workspace, &filtered_error, "README.md");
        assert_eq!(std::fs::read(&file).unwrap(), local_edit);
        assert!(!intermediate.exists());
        git_config(&["config", "--remove-section", "filter.lossy"]);
        std::fs::remove_file(&attrs).unwrap();
        // The current checkout can reproduce the UTF-16LE file, but the target
        // checkpoint restores older attributes that would make future checkout UTF-8.
        std::fs::write(&attrs, ".env working-tree-encoding=UTF-16LE\n").unwrap();
        let encoded: Vec<u8> = "manual setting\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded_file = workspace.join(".env");
        std::fs::write(&encoded_file, &encoded).unwrap();
        let attribute_preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        assert!(
            attribute_preview
                .changes
                .iter()
                .any(|change| change.path == ".gitattributes")
        );
        assert!(
            attribute_preview
                .changes
                .iter()
                .any(|change| change.path == ".env")
        );
        let attribute_error = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
                confirmation: attribute_preview.confirmation,
            })
            .unwrap_err();
        assert_attribute_recovery_refused(&workspace, &attribute_error, ".env");
        assert_eq!(std::fs::read(&encoded_file).unwrap(), encoded);
        assert_eq!(
            std::fs::read_to_string(&attrs).unwrap(),
            ".env working-tree-encoding=UTF-16LE\n"
        );
        assert!(!intermediate.exists());
        std::fs::remove_file(&attrs).unwrap();
        std::fs::remove_file(&encoded_file).unwrap();
        let exclude = workspace.join(".git").join("info").join("exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        let previous_exclude = std::fs::read(&exclude).unwrap_or_default();
        // A root attribute macro in the rollback target can activate an ignored
        // nested attribute file absent from both trees. The public restore refuses
        // the incomplete attribute context before activating the lossy checkout.
        let nested = workspace.join(".env-dir");
        std::fs::create_dir_all(&nested).unwrap();
        let local_attrs = nested.join(".gitattributes");
        let settings = nested.join("settings.env");
        std::fs::write(&exclude, ".env-dir/.gitattributes\n").unwrap();
        git_config(&["config", "filter.local-profile.clean", "cat"]);
        git_config(&["config", "filter.local-profile.smudge", "sed '/^local=/d'"]);
        git_config(&["config", "filter.local-profile.required", "true"]);
        std::fs::write(&attrs, "# no macro\n").unwrap();
        std::fs::write(&local_attrs, "settings.env local-profile\n").unwrap();
        let settings_before = b"manual setting\nlocal=private\n";
        std::fs::write(&settings, settings_before).unwrap();
        let mixed_preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        assert!(
            mixed_preview
                .changes
                .iter()
                .any(|change| change.path == ".gitattributes")
        );
        assert!(
            mixed_preview
                .changes
                .iter()
                .any(|change| change.path == ".env-dir/settings.env")
        );
        assert!(
            !mixed_preview
                .changes
                .iter()
                .any(|change| change.path == ".env-dir/.gitattributes")
        );
        let mixed_error = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
                confirmation: mixed_preview.confirmation,
            })
            .unwrap_err();
        assert_attribute_recovery_refused(&workspace, &mixed_error, ".env-dir/settings.env");
        assert_eq!(std::fs::read(&settings).unwrap(), settings_before);
        assert_eq!(std::fs::read_to_string(&attrs).unwrap(), "# no macro\n");
        assert_eq!(
            std::fs::read_to_string(&local_attrs).unwrap(),
            "settings.env local-profile\n"
        );
        assert!(!intermediate.exists());
        std::fs::remove_file(&settings).unwrap();
        std::fs::remove_file(&local_attrs).unwrap();
        std::fs::remove_file(&attrs).unwrap();
        git_config(&["config", "--remove-section", "filter.local-profile"]);
        std::fs::write(&exclude, "AAA.txt\n").unwrap();
        // Isolate the ignored-file gate from the independent tree-attribute capability gate.
        // Reproduce the source's actual attributes so this restore changes only ordinary files.
        let source_attrs = std::process::Command::new("git")
            .current_dir(&workspace)
            .args(["show", &format!("{partial_checkpoint}:.gitattributes")])
            .output()
            .unwrap();
        assert!(source_attrs.status.success());
        std::fs::write(&attrs, source_attrs.stdout).unwrap();
        std::fs::write(&intermediate, "ignored manual edit\n").unwrap();
        std::fs::write(&file, "another confirmed manual edit\n").unwrap();
        let ignored_preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
            })
            .unwrap();
        assert!(
            ignored_preview
                .changes
                .iter()
                .any(|change| change.path == "AAA.txt"
                    && change.operation == RollbackRecoveryOperation::Restore)
        );
        let other_before = std::fs::read(&file).unwrap();
        let ignored_error = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint.clone(),
                confirmation: ignored_preview.confirmation,
            })
            .unwrap_err();
        assert!(
            matches!(ignored_error.public_error(), PublicError::InternalError(params) if params.unbacked_path.as_deref() == Some("AAA.txt") && params.pre_restore_checkpoint.is_none()),
            "{ignored_error:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&intermediate).unwrap(),
            "ignored manual edit\n"
        );
        assert_eq!(std::fs::read(&file).unwrap(), other_before);
        std::fs::write(exclude, previous_exclude).unwrap();
        std::fs::remove_file(&intermediate).unwrap();
        std::fs::remove_file(&attrs).unwrap();
        assert!(
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: partial_checkpoint
            })
            .is_ok()
        );
        let rollback = |contents: &str, switch: bool| {
            std::fs::write(&file, contents).unwrap();
            let path = db_path.clone();
            let run = run_id.clone();
            let marker = contents.to_string();
            let error = rollback::with_after_rollback_for_test(move || {
                assert_eq!(rusqlite::Connection::open(path).unwrap().execute(
                    "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.recoveryTestMarker',?2) WHERE id=?1",
                    rusqlite::params![run, marker],
                ).unwrap(), 1);
            }, || runs.resume_from_failure(ResumeWorkflowRunRequest {
rollback_confirmation: runs.confirm_resume_for_test(&run_id, ResumeRollbackMode::Checkpoint),

                run_id: run_id.clone(), rollback: Some(ResumeRollbackMode::Checkpoint),
                snapshot_id: switch.then(|| published.snapshot.id.clone()), script_confirmation_fingerprint: None,
            })).unwrap_err();
            let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = error.public_error()
            else {
                panic!("{error:?}");
            };
            assert_eq!(params.reason, "snapshot_resume_changed");
            let oid = params.pre_rollback_checkpoint.clone().unwrap();
            legacy_source(&workspace, &run_id, &oid);
            oid
        };
        #[cfg(windows)]
        {
            git_config(&["config", "core.ignorecase", "true"]);
            git_config(&["config", "filter.case-alias.clean", "cat"]);
            git_config(&["config", "filter.case-alias.smudge", "sed '/^local=/d'"]);
            git_config(&["config", "filter.case-alias.required", "true"]);
            let uppercase_attrs = workspace.join(".GITATTRIBUTES");
            std::fs::write(&uppercase_attrs, "README.md filter=case-alias\n").unwrap();
            std::fs::write(&file, "before case recovery\n").unwrap();
            let case_error = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs
                        .confirm_resume_for_test(&run_id, ResumeRollbackMode::Checkpoint),
                    run_id: run_id.clone(),
                    rollback: Some(ResumeRollbackMode::Checkpoint),
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            assert!(
                matches!(case_error.public_error(), PublicError::InternalError(params)
                if params.unbacked_path.as_deref()==Some(".GITATTRIBUTES") && params.pre_rollback_checkpoint.is_none()),
                "{case_error:?}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), b"before case recovery\n");
            assert!(uppercase_attrs.exists());
            std::fs::remove_file(&uppercase_attrs).unwrap();
            git_config(&["config", "--remove-section", "filter.case-alias"]);
        }
        // A deferred foreign-key violation allows every write to execute but rejects COMMIT.
        // The trigger only runs on the final snapshot update, after the preview and real rollback.
        let connection = rusqlite::Connection::open(&db_path).unwrap();
        connection.execute_batch(
            "CREATE TABLE recovery_test_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE recovery_test_child(parent_id INTEGER REFERENCES recovery_test_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER recovery_test_commit_fault AFTER UPDATE OF snapshot_id ON workflow_runs
             BEGIN INSERT INTO recovery_test_child VALUES (1); END;",
        ).unwrap();
        for snapshot_id in [None, Some(published.snapshot.id.clone())] {
            std::fs::write(&file, "before rejected commit\n").unwrap();
            let before = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            let error = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs
                        .confirm_resume_for_test(&run_id, ResumeRollbackMode::Checkpoint),
                    run_id: run_id.clone(),
                    rollback: Some(ResumeRollbackMode::Checkpoint),
                    snapshot_id,
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            let PublicError::InternalError(params) = error.public_error() else {
                panic!("{error:?}");
            };
            assert!(
                format!("{error:?}").contains("FOREIGN KEY constraint failed"),
                "{error:?}"
            );
            let checkpoint = params.pre_rollback_checkpoint.clone().unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"seed\n");
            let retained = std::process::Command::new("git")
                .current_dir(&workspace)
                .args(["show", &format!("{checkpoint}:README.md")])
                .output()
                .unwrap();
            assert!(retained.status.success(), "{retained:?}");
            assert_eq!(retained.stdout, b"before rejected commit\n");
            let preview = runs
                .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                    run_id: run_id.clone(),
                    checkpoint,
                })
                .unwrap();
            assert!(preview.changes.iter().any(|change| {
                change.path == "README.md" && change.operation == RollbackRecoveryOperation::Restore
            }));
            assert_eq!(
                runs.get(GetWorkflowRunRequest {
                    run_id: run_id.clone()
                })
                .unwrap(),
                before
            );
            let inserted: i64 = connection
                .query_row("SELECT COUNT(*) FROM recovery_test_child", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(inserted, 0);
        }
        connection.execute_batch("DROP TRIGGER recovery_test_commit_fault; DROP TABLE recovery_test_child; DROP TABLE recovery_test_parent;").unwrap();
        drop(connection);
        let first = rollback("first file\n", false);
        let latest = rollback("second file\n", true);
        assert_ne!(first, latest);
        let preview = |checkpoint: &str| {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: checkpoint.into(),
            })
        };
        assert!(preview(&first).is_err());
        assert!(preview("unrelated-oid").is_err());
        // No rejected resume or explicit recovery above may execute the script again.
        assert_eq!(std::fs::read(&dispatch_log).unwrap(), b"dispatch\n");
        let other = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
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
            run_id: other.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &other).await,
            WorkflowRunStatus::Failed
        );
        assert!(
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: other,
                checkpoint: latest.clone()
            })
            .is_err()
        );
        assert_eq!(
            std::fs::read(&dispatch_log).unwrap(),
            b"dispatch\ndispatch\n"
        );
        let refs = std::process::Command::new("git")
            .current_dir(&workspace)
            .args([
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/ora/checkpoints/",
            ])
            .output()
            .unwrap();
        assert!(refs.status.success());
        let refs = String::from_utf8(refs.stdout).unwrap();
        let source = refs
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(oid, name)| *oid == latest && name.contains("/pre-rollback-"))
            .unwrap()
            .1;
        git_config(&["update-ref", "-d", source]);
        assert!(
            preview(&latest).is_err(),
            "the alias cannot authorize a missing historical ref"
        );
        git_config(&["update-ref", source, &latest]);

        let connection = rusqlite::Connection::open(&db_path).unwrap();
        connection.execute("UPDATE workflow_node_runs SET status=?2 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, ora_domain::WorkflowNodeStatus::Running.database_value()]).unwrap();
        assert!(
            preview(&latest).is_err(),
            "a running node must prevent recovery"
        );
        connection.execute("UPDATE workflow_node_runs SET status=?2 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, ora_domain::WorkflowNodeStatus::Failed.database_value()]).unwrap();
        use ora_application::SessionRepository;
        let session = ora_domain::SessionId::new("active-recovery-test-session");
        ora_db::SqliteSessionRepository::new(runs.pool_for_test().clone())
            .create_session(ora_domain::Session::new(
                session.clone(),
                ora_domain::WorkspaceId::new(&seeded.workspace_id),
                ora_domain::AgentRef::parse("ora-space.opencode").unwrap(),
                "recovery-provider-session",
                ora_domain::SessionStatus::Running,
                ora_domain::SessionMcpSelection::Automatic,
                ora_domain::AuditFields::new(1, 1, false),
            ))
            .unwrap();
        connection.execute("UPDATE workflow_node_runs SET session_id=?2 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, session.as_ref()]).unwrap();
        assert!(
            preview(&latest).is_err(),
            "a running bound session must prevent recovery"
        );
        connection.execute("UPDATE workflow_node_runs SET session_id=NULL WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", [&run_id]).unwrap();
        connection
            .execute(
                "UPDATE sessions SET status=?2 WHERE id=?1",
                rusqlite::params![
                    session.as_ref(),
                    ora_domain::SessionStatus::Stopped.database_value()
                ],
            )
            .unwrap();
        drop(connection);

        #[cfg(any(unix, windows))]
        {
            let link = workspace.join("hardlink-user-file.txt");
            std::fs::hard_link(&file, &link).unwrap();
            let before = std::fs::read(&file).unwrap();
            assert!(preview(&latest).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), before);
            assert_eq!(std::fs::read(&link).unwrap(), before);
            std::fs::remove_file(link).unwrap();
        }
        let original = preview(&latest).unwrap();
        assert_eq!(
            original.changes,
            vec![RollbackRecoveryChange {
                path: "README.md".into(),
                operation: RollbackRecoveryOperation::Restore
            }]
        );
        let restore = |checkpoint: &str, confirmation: String| {
            runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run_id.clone(),
                checkpoint: checkpoint.to_string(),
                confirmation,
            })
        };
        // A valid confirmation must not outlive a later transition to an active node.
        let connection = rusqlite::Connection::open(&db_path).unwrap();
        connection.execute("UPDATE workflow_node_runs SET status=?2 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, ora_domain::WorkflowNodeStatus::Running.database_value()]).unwrap();
        let active_before = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        let before = std::fs::read(&file).unwrap();
        let rejected = rollback::recovery::with_snapshot_hook(
            |_, _| panic!("an inactive-run admission failure must precede the snapshot"),
            || restore(&latest, original.confirmation.clone()),
        )
        .unwrap_err();
        assert!(
            matches!(
                rejected.public_error(),
                PublicError::WorkflowRunNotResumable(_)
            ),
            "{rejected:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: run_id.clone()
            })
            .unwrap(),
            active_before
        );
        connection.execute("UPDATE workflow_node_runs SET status=?2 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, ora_domain::WorkflowNodeStatus::Failed.database_value()]).unwrap();
        drop(connection);
        std::fs::write(&file, "user edit\n").unwrap();
        assert!(restore(&latest, original.confirmation).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "user edit\n");
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: Some(ResumeRollbackMode::Keep),
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert!(
            preview(&latest).is_err(),
            "a successful resume invalidates the old generation"
        );
        seed_checkpoint();
        let before_restart = rollback("before restart\n", false);
        runs.restart(RestartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert!(
            preview(&before_restart).is_err(),
            "a full restart invalidates the old generation"
        );
        seed_checkpoint();
        std::fs::write(&file, "archived file\n").unwrap();
        let workflows = backend.workflows();
        let workflow_id = seeded.workflow_id.clone();
        let error = rollback::with_after_rollback_for_test(
            move || {
                workflows
                    .delete(DeleteWorkflowRequest { workflow_id })
                    .unwrap();
            },
            || {
                runs.resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs
                        .confirm_resume_for_test(&run_id, ResumeRollbackMode::Checkpoint),

                    run_id: run_id.clone(),
                    rollback: Some(ResumeRollbackMode::Checkpoint),
                    snapshot_id: None,
                    script_confirmation_fingerprint: None,
                })
            },
        )
        .unwrap_err();
        let PublicError::WorkflowRunWorkflowDeleted(params) = error.public_error() else {
            panic!("{error:?}");
        };
        let archived_checkpoint = params.pre_rollback_checkpoint.clone().unwrap();
        legacy_source(&workspace, &run_id, &archived_checkpoint);
        let archived = runs
            .get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
        assert!(archived.workflow_deleted);
        let before_diff = std::fs::read(&file).unwrap();
        std::fs::write(&attrs, "README.md filter=recovery-failure\n").unwrap();
        git_config(&["config", "filter.recovery-failure.clean", "false"]);
        git_config(&["config", "filter.recovery-failure.required", "true"]);
        assert!(
            preview(&archived_checkpoint).is_err(),
            "a Git diff failure must be surfaced"
        );
        assert_eq!(std::fs::read(&file).unwrap(), before_diff);
        std::fs::remove_file(attrs).unwrap();
        git_config(&["config", "--remove-section", "filter.recovery-failure"]);
        let fresh = preview(&archived_checkpoint).unwrap();
        let lock = std::rc::Rc::new(std::cell::RefCell::new(None));
        let lock_slot = lock.clone();
        let root = workspace.clone();
        let before = std::fs::read(&file).unwrap();
        let failed = rollback::recovery::with_snapshot_hook(
            move |name, after| {
                assert!(!after, "a failed checkpoint must not enter the write phase");
                let path = root
                    .join(".git")
                    .join("refs")
                    .join("ora")
                    .join("checkpoints")
                    .join(format!("{name}.lock"));
                std::fs::write(&path, "held lock").unwrap();
                lock_slot.replace(Some(path));
            },
            || restore(&archived_checkpoint, fresh.confirmation.clone()),
        )
        .unwrap_err();
        assert!(
            matches!(failed.public_error(), PublicError::InternalError(params) if params.pre_restore_checkpoint.is_none())
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        std::fs::remove_file(lock.borrow_mut().take().unwrap()).unwrap();
        let changed_file = file.clone();
        let new_file = workspace.join("unconfirmed.txt");
        let created = new_file.clone();
        let failed = rollback::recovery::with_snapshot_hook(
            move |_, after| {
                if after {
                    std::fs::write(&changed_file, "external save\n").unwrap();
                    std::fs::write(&created, "unconfirmed\n").unwrap();
                }
            },
            || restore(&archived_checkpoint, fresh.confirmation),
        )
        .unwrap_err();
        assert!(
            matches!(failed.public_error(), PublicError::InternalError(params) if params.pre_restore_checkpoint.is_some())
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "external save\n");
        assert_eq!(std::fs::read_to_string(&new_file).unwrap(), "unconfirmed\n");
        let fresh = preview(&archived_checkpoint).unwrap();
        assert!(
            fresh
                .changes
                .iter()
                .any(|change| change.path == "unconfirmed.txt"
                    && change.operation == RollbackRecoveryOperation::Delete)
        );
        let late = workspace.join("late-unconfirmed.txt");
        let late_created = late.clone();
        let recovered = rollback::recovery::with_snapshot_hook(
            move |_, after| {
                if after {
                    std::fs::write(&late_created, "not confirmed\n").unwrap();
                }
            },
            || restore(&archived_checkpoint, fresh.confirmation),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(late).unwrap(), "not confirmed\n");
        assert!(!recovered.pre_restore_checkpoint.is_empty());
        assert!(
            !new_file.exists(),
            "the newly confirmed deletion must execute"
        );
        assert_eq!(
            std::fs::read_to_string(&file)
                .unwrap()
                .replace("\r\n", "\n"),
            "archived file\n"
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest { run_id }).unwrap(),
            archived
        );
    });
}

/// Two public destructive requests contend over a real shared checkout while the winning
/// request is stopped at its actual checkpoint boundary. Starts, Keep and restart refuse too.
#[test]
fn shared_worktree_recovery_excludes_other_public_admissions() {
    run_test(async {
        use crate::worktree_admission::{Holder, WorktreeRegion};
        use ora_contracts::{PreviewWorkflowRunResumeRequest, ResumeRollbackMode};
        use std::time::Duration;
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "process.exit(1);",
            None,
            json!({}),
            15000,
            false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let create = || {
            runs.create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id.clone(),
                workflow_id: seeded.workflow_id.clone(),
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
            .id
        };
        let first = create();
        let second = create();
        let pending = create();
        let origin = checkpoint::take_checkpoint(
            &workspace,
            &WorkflowRunId::new(&first),
            "s1",
            &ora_domain::WorkflowNodeRunId::new("two-recoveries-origin"),
        )
        .commit_oid
        .unwrap();
        for run_id in [&first, &second] {
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, run_id).await,
                WorkflowRunStatus::Failed
            );
            // Existing script nodes do not record their own pre-node checkpoint. Bind the real
            // pre-execution checkpoint so this test can exercise the public rollback contract.
            assert_eq!(rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap().execute("UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, origin, r#"[{"path":"README.md","additions":1,"deletions":1}]"#]).unwrap(), 1);
        }
        let region = WorktreeRegion::resolve(&workspace).unwrap();
        let gate = runs.worktree_admission_for_test();
        let holder = Holder {
            kind: "run",
            id: "test-probe".into(),
            name: "test-probe".into(),
            status: "recovering",
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while gate.try_exclusive(region.clone(), holder.clone()).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let file = workspace.join("README.md");
        std::fs::write(&file, b"modified bytes").unwrap();
        let request = |id: &str, mode: ResumeRollbackMode| {
            let preview = runs
                .preview_resume(PreviewWorkflowRunResumeRequest {
                    run_id: id.to_owned(),
                })
                .unwrap();
            let confirmation = match mode {
                ResumeRollbackMode::Checkpoint => preview.checkpoint_confirmation,
                ResumeRollbackMode::NodeFiles => preview.node_files_confirmation,
                ResumeRollbackMode::Keep => None,
            };
            ResumeWorkflowRunRequest {
                run_id: id.to_owned(),
                rollback: Some(mode),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
                rollback_confirmation: confirmation.map(|value| value.confirmation),
            }
        };
        let first_request = request(&first, ResumeRollbackMode::Checkpoint);
        let second_request = request(&second, ResumeRollbackMode::Checkpoint);
        let node_files_request = request(&second, ResumeRollbackMode::NodeFiles);
        assert!(node_files_request.rollback_confirmation.is_some());
        let second_before = runs
            .get(GetWorkflowRunRequest {
                run_id: second.clone(),
            })
            .unwrap();
        let pending_before = runs
            .get(GetWorkflowRunRequest {
                run_id: pending.clone(),
            })
            .unwrap();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let winner = tokio::task::spawn_blocking({
            let runs = runs.clone();
            move || {
                let mut entered_tx = Some(entered_tx);
                rollback::recovery::with_snapshot_hook(
                    move |_, after| {
                        if !after {
                            entered_tx.take().unwrap().send(()).unwrap();
                            release_rx.recv_timeout(Duration::from_secs(15)).unwrap();
                        }
                    },
                    || runs.resume_from_failure(first_request),
                )
            }
        });
        tokio::time::timeout(Duration::from_secs(10), entered_rx)
            .await
            .unwrap()
            .unwrap();
        let refs = || {
            std::process::Command::new("git")
                .current_dir(&workspace)
                .args([
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/ora/checkpoints",
                ])
                .output()
                .unwrap()
                .stdout
        };
        let refs_before = refs();
        let keep = ResumeWorkflowRunRequest {
            rollback: Some(ResumeRollbackMode::Keep),
            rollback_confirmation: None,
            ..second_request.clone()
        };
        let attempts = [
            runs.resume_from_failure(second_request.clone()).map(drop),
            runs.resume_from_failure(node_files_request.clone())
                .map(drop),
            runs.resume_from_failure(keep).map(drop),
            runs.restart(RestartWorkflowRunRequest {
                run_id: second.clone(),
            })
            .map(drop),
            runs.start(StartWorkflowRunRequest {
                run_id: pending.clone(),
            })
            .map(drop),
        ];
        for attempt in attempts {
            assert!(
                matches!(attempt.unwrap_err().public_error(), PublicError::WorkspaceBusy(params) if params.holders.iter().any(|h| h.id == first))
            );
        }
        assert_eq!(refs(), refs_before);
        assert_eq!(std::fs::read(&file).unwrap(), b"modified bytes");
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: second.clone()
            })
            .unwrap(),
            second_before
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: pending.clone()
            })
            .unwrap(),
            pending_before
        );
        release_tx.send(()).unwrap();
        assert!(
            winner
                .await
                .unwrap()
                .unwrap()
                .pre_rollback_checkpoint
                .is_some()
        );
        assert_eq!(
            wait_for_run_terminal(&backend, &first).await,
            WorkflowRunStatus::Failed
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while gate.try_exclusive(region.clone(), holder.clone()).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        for stale in [second_request, node_files_request] {
            let error = runs.resume_from_failure(stale).unwrap_err();
            assert!(matches!(
                error.public_error(),
                PublicError::WorkflowRunNotResumable(_)
            ));
        }
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: second.clone()
            })
            .unwrap(),
            second_before
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "seed");
        assert!(
            runs.resume_from_failure(request(&second, ResumeRollbackMode::NodeFiles))
                .is_ok()
        );
        assert_eq!(
            wait_for_run_terminal(&backend, &second).await,
            WorkflowRunStatus::Failed
        );
    });
}

/// Rejects a recovery point belonging to a different real checkout, a deleted run,
/// and a workspace that disappears after a valid preview.
#[test]
fn recovery_rejects_foreign_checkout_and_deleted_sources() {
    run_test(async {
        use ora_application::ProjectRepository;
        use ora_contracts::{
            DeleteWorkflowRunRequest, PreviewRollbackRecoveryRequest,
            RestoreRollbackRecoveryRequest, ResumeRollbackMode,
        };
        use ora_domain::{AuditFields, Project, ProjectId, WorkspaceLocation};
        let temp = tempfile::TempDir::new().unwrap();
        let foreign_temp = tempfile::TempDir::new().unwrap();
        let workspace = init_git_workspace(&temp);
        let foreign_workspace = init_git_workspace(&foreign_temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let graph = inline_script_graph(
            "javascript",
            "process.exit(1);",
            None,
            json!({}),
            15000,
            false,
        );
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let foreign_project = ProjectId::new("foreign-project");
        ora_db::SqliteProjectRepository::new(runs.pool_for_test().clone())
            .create_project(
                Project::new(
                    foreign_project.clone(),
                    "Foreign project",
                    AuditFields::new(1, 1, false),
                ),
                WorkspaceLocation::local_filesystem(foreign_workspace.to_string_lossy()),
            )
            .unwrap();
        let foreign_id = ora_db::SqliteWorkspaceRepository::new(runs.pool_for_test().clone())
            .find_main_workspace(&foreign_project)
            .unwrap()
            .unwrap()
            .id
            .to_string();
        let create = |workspace_id: &str| {
            runs.create(CreateWorkflowRunRequest {
                workspace_id: workspace_id.to_string(),
                workflow_id: seeded.workflow_id.clone(),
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
            .id
        };
        let own = create(&seeded.workspace_id);
        let foreign = create(&foreign_id);
        let db_path = temp.path().join("ora.sqlite3");
        let saved = |run_id: &str, root: &std::path::Path| {
            let origin = checkpoint::take_checkpoint(
                root,
                &WorkflowRunId::new(run_id),
                "s1",
                &ora_domain::WorkflowNodeRunId::new("identity-origin"),
            )
            .commit_oid
            .unwrap();
            assert_eq!(rusqlite::Connection::open(&db_path).unwrap().execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
                rusqlite::params![run_id, origin, r#"[{"path":"README.md","additions":1,"deletions":1}]"#],
            ).unwrap(), 1);
            std::fs::write(root.join("README.md"), format!("original {run_id}\n")).unwrap();
            let confirmation = runs.confirm_resume_for_test(run_id, ResumeRollbackMode::NodeFiles);
            let path = db_path.clone();
            let id = run_id.to_string();
            let rejected = rollback::with_after_rollback_for_test(move || {
                assert_eq!(rusqlite::Connection::open(path).unwrap().execute(
                    "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.identityTestMarker',1) WHERE id=?1", [&id],
                ).unwrap(), 1);
            }, || runs.resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: confirmation, run_id: run_id.to_string(),
                rollback: Some(ResumeRollbackMode::NodeFiles), snapshot_id: None, script_confirmation_fingerprint: None,
            })).unwrap_err();
            let PublicError::WorkflowSnapshotIncompatibleWithResume(params) =
                rejected.public_error()
            else {
                panic!("{rejected:?}");
            };
            params.pre_rollback_checkpoint.clone().unwrap()
        };
        for run_id in [&own, &foreign] {
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, run_id).await,
                WorkflowRunStatus::Failed
            );
        }
        let own_checkpoint = saved(&own, &workspace);
        let foreign_checkpoint = saved(&foreign, &foreign_workspace);
        let preview = |id: &str, oid: &str| {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: id.to_string(),
                checkpoint: oid.to_string(),
            })
        };
        let restore = |id: &str, oid: &str, confirmation: String| {
            runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: id.to_string(),
                checkpoint: oid.to_string(),
                confirmation,
            })
        };
        let own_preview = preview(&own, &own_checkpoint).unwrap();
        assert!(preview(&foreign, &foreign_checkpoint).is_ok());
        std::fs::write(workspace.join("README.md"), "own manual edit\n").unwrap();
        std::fs::write(foreign_workspace.join("README.md"), "foreign manual edit\n").unwrap();
        assert!(preview(&foreign, &own_checkpoint).is_err());
        assert!(restore(&foreign, &own_checkpoint, own_preview.confirmation).is_err());
        assert_eq!(
            std::fs::read(workspace.join("README.md")).unwrap(),
            b"own manual edit\n"
        );
        assert_eq!(
            std::fs::read(foreign_workspace.join("README.md")).unwrap(),
            b"foreign manual edit\n"
        );
        // An operation disappearing from the real diff invalidates the original confirmation.
        let changed = preview(&own, &own_checkpoint).unwrap();
        assert!(
            changed
                .changes
                .iter()
                .any(|change| change.path == "README.md")
        );
        let recovered_bytes = format!("original {own}\n");
        std::fs::write(workspace.join("README.md"), &recovered_bytes).unwrap();
        let already_recovered = preview(&own, &own_checkpoint).unwrap();
        assert!(
            !already_recovered
                .changes
                .iter()
                .any(|change| change.path == "README.md")
        );
        assert!(restore(&own, &own_checkpoint, changed.confirmation).is_err());
        assert_eq!(
            std::fs::read(workspace.join("README.md")).unwrap(),
            recovered_bytes.as_bytes()
        );
        std::fs::write(workspace.join("README.md"), "own manual edit\n").unwrap();
        // Obtain a fresh confirmation so rejection after deletion cannot be caused by stale files.
        let own_preview = preview(&own, &own_checkpoint).unwrap();
        runs.delete(DeleteWorkflowRunRequest {
            run_id: own.clone(),
        })
        .unwrap();
        assert!(preview(&own, &own_checkpoint).is_err());
        assert!(restore(&own, &own_checkpoint, own_preview.confirmation).is_err());
        assert_eq!(
            std::fs::read(workspace.join("README.md")).unwrap(),
            b"own manual edit\n"
        );
        let foreign_preview = preview(&foreign, &foreign_checkpoint).unwrap();
        let connection = rusqlite::Connection::open(&db_path).unwrap();
        // Isolate workspace deletion from a cascading project deletion, which also deletes the run.
        assert_eq!(
            connection
                .execute(
                    "UPDATE workspaces SET is_deleted=1 WHERE id=?1",
                    [&foreign_id]
                )
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT is_deleted FROM workflow_runs WHERE id=?1",
                    [&foreign],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert!(preview(&foreign, &foreign_checkpoint).is_err());
        assert!(restore(&foreign, &foreign_checkpoint, foreign_preview.confirmation).is_err());
        assert_eq!(
            std::fs::read(foreign_workspace.join("README.md")).unwrap(),
            b"foreign manual edit\n"
        );
    });
}
