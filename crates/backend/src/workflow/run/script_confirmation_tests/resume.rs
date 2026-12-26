use super::super::test_fixture::{run_test, seeded_workflow};
use super::{set_workflow_origin, wait_for_run_terminal, workspace_file_script_graph};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_application::WorkflowRepository;
use ora_contracts::{
    ConfirmWorkflowRunScriptsRequest, CreateWorkflowRunRequest, GetWorkflowRunRequest,
    PreviewWorkflowRunScriptConfirmationRequest, ResumeRollbackMode, ResumeWorkflowRunRequest,
    StartWorkflowRunRequest, WorkflowRunLocale, WorkflowRunStatus, WorkflowScriptNodeConfirmation,
};
use ora_domain::{WorkflowOrigin, WorkflowRunId};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// An unchanged entry symlink may be dangling after the failed attempt deletes its target.
/// Confirmation must show the bytes the rollback will restore, without repairing the link yet.
#[cfg(unix)]
#[test]
fn rollback_preview_reads_planned_target_of_dangling_script_alias() {
    run_test(async {
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let seeded = seeded_workflow(
                &temp,
                runs.pool_for_test(),
                &workspace_file_script_graph("link/entry.cjs", &[]),
            );
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let root = super::super::test_fixture::init_git_workspace(&temp);
            std::fs::create_dir(root.join("real")).unwrap();
            std::fs::create_dir(root.join("alternate")).unwrap();
            let target = root.join("real/target.cjs");
            let alias = root.join("real/entry.cjs");
            let directory_link = root.join("link");
            let code =
                "require('node:fs').unlinkSync(process.env.ORA_SCRIPT_PATH); process.exit(1);";
            std::fs::write(&target, code).unwrap();
            std::os::unix::fs::symlink("target.cjs", &alias).unwrap();
            std::fs::write(
                root.join("alternate/entry.cjs"),
                "throw Error('wrong entry');",
            )
            .unwrap();
            std::os::unix::fs::symlink("real", &directory_link).unwrap();
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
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
            let checkpoint = super::super::checkpoint::take_checkpoint(
                &root,
                &WorkflowRunId::new(&run_id),
                "s1",
                &ora_domain::WorkflowNodeRunId::new("link-rollback-fixture"),
            )
            .commit_oid
            .unwrap();
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: None,
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: None,
                resume_plan_fingerprint: None,
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Failed
            );
            assert!(!target.exists());
            assert_eq!(
                std::fs::read_link(&alias).unwrap(),
                std::path::PathBuf::from("target.cjs")
            );
            let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            let record_paths = |include_link: bool| {
                let mut paths = vec![json!({"path":"real/target.cjs","additions":0,"deletions":1})];
                if include_link {
                    paths.push(json!({"path":"link","additions":1,"deletions":1}));
                }
                db.execute("UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0", rusqlite::params![run_id, checkpoint, json!(paths).to_string()]).unwrap();
            };
            record_paths(true);
            std::fs::remove_file(&directory_link).unwrap();
            std::os::unix::fs::symlink("alternate", &directory_link).unwrap();
            let preview =
                runs.preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: Some(mode),
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                });
            if let Ok(preview) = preview {
                assert_eq!(
                    preview.scripts[0].fingerprint, None,
                    "rollback that rewrites an intermediate link is unreviewable"
                );
            }
            assert_eq!(
                std::fs::read_link(&directory_link).unwrap(),
                std::path::PathBuf::from("alternate")
            );
            assert!(!target.exists());
            std::fs::remove_file(&directory_link).unwrap();
            std::os::unix::fs::symlink("real", &directory_link).unwrap();
            record_paths(false);
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    rollback: Some(mode),
                    run_id: run_id.clone(),
                    intent: None,
                    snapshot_id: None,
                    preview_id: None,
                })
                .unwrap();
            assert_eq!(preview.scripts[0].file_content.as_deref(), Some(code));
            assert!(!target.exists());
            let fingerprint = preview.resume_plan_fingerprint.clone().unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                rollback: Some(mode),
                resume_plan_fingerprint: Some(fingerprint.clone()),
                run_id: run_id.clone(),
                intent: None,
                snapshot_id: None,
                preview_id: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            assert!(
                runs.resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs.confirm_resume_for_test(&run_id, mode),
                    run_id: run_id.clone(),
                    rollback: Some(mode),
                    snapshot_id: None,
                    script_confirmation_fingerprint: Some(fingerprint)
                })
                .is_ok()
            );
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Failed
            );
            assert!(!target.exists());
            assert_eq!(
                std::fs::read_link(&alias).unwrap(),
                std::path::PathBuf::from("target.cjs")
            );
        }
    });
}

/// The planned file bytes, even when the failed attempt has rewritten its own entry, are the
/// review material for either file restoration mode. The receipt cannot authorize another plan.
#[test]
fn rollback_resume_previews_restored_entry_and_rejects_stale_plan_before_writing() {
    run_test(async {
        for (mode, nested) in [
            (ResumeRollbackMode::Checkpoint, false),
            (ResumeRollbackMode::NodeFiles, false),
            (ResumeRollbackMode::Checkpoint, true),
            (ResumeRollbackMode::NodeFiles, true),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let graph = workspace_file_script_graph("entry.js", &[]);
            let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let checkout = super::super::test_fixture::init_git_workspace(&temp);
            let root = if nested {
                let nested_root = checkout.join("nested");
                std::fs::create_dir(&nested_root).unwrap();
                let db = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
                assert_eq!(db.execute("UPDATE workspace_locations SET locator_json=?2 WHERE id=(SELECT location_id FROM workspaces WHERE id=?1)", rusqlite::params![seeded.workspace_id, json!({"path":nested_root}).to_string()]).unwrap(), 1);
                nested_root
            } else {
                checkout.clone()
            };
            let entry = root.join("entry.js");
            let original = "require('fs').writeFileSync(process.env.ORA_SCRIPT_PATH, 'changed'); process.exit(1);";
            std::fs::write(&entry, original).unwrap();
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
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
            // The test seeds rollback provenance explicitly: the Script driver does not currently
            // record a pre-node checkpoint, unlike the Agent driver.
            let checkpoint = super::super::checkpoint::take_checkpoint(
                &checkout,
                &WorkflowRunId::new(&run_id),
                "s1",
                &ora_domain::WorkflowNodeRunId::new("rollback-fixture"),
            )
            .commit_oid
            .unwrap();
            let preview = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    intent: None,
                    preview_id: None,

                    run_id: run_id.clone(),
                    snapshot_id: None,
                    rollback: None,
                })
                .unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                intent: None,
                preview_id: None,

                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: None,
                resume_plan_fingerprint: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Failed
            );
            assert_eq!(std::fs::read_to_string(&entry).unwrap(), "changed");
            let connection = rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap();
            connection.execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
                rusqlite::params![run_id, checkpoint, json!([{"path":if nested {"nested/entry.js"} else {"entry.js"},"additions":1,"deletions":1}]).to_string()],
            ).unwrap();
            let restored = runs
                .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                    intent: None,
                    preview_id: None,

                    run_id: run_id.clone(),
                    snapshot_id: None,
                    rollback: Some(mode),
                })
                .unwrap();
            assert_eq!(restored.scripts[0].file_content.as_deref(), Some(original));
            let receipt = restored.resume_plan_fingerprint.clone().unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                intent: None,
                preview_id: None,

                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: Some(mode),
                resume_plan_fingerprint: Some(receipt.clone()),
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: restored.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            let wrong_mode = if mode == ResumeRollbackMode::NodeFiles {
                ResumeRollbackMode::Checkpoint
            } else {
                ResumeRollbackMode::NodeFiles
            };
            let refs = || {
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args([
                        "for-each-ref",
                        "--format=%(refname)",
                        "refs/ora/checkpoints/",
                    ])
                    .output()
                    .unwrap()
                    .stdout
            };
            let before_refs = refs();
            let rejected = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs.confirm_resume_for_test(&run_id, wrong_mode),

                    run_id: run_id.clone(),
                    rollback: Some(wrong_mode),
                    snapshot_id: None,
                    script_confirmation_fingerprint: Some(receipt.clone()),
                })
                .unwrap_err();
            assert_eq!(
                rejected.public_error().code(),
                "workflow_script_origin_blocked"
            );
            assert_eq!(std::fs::read_to_string(&entry).unwrap(), "changed");
            assert_eq!(refs(), before_refs);
            if mode == ResumeRollbackMode::Checkpoint {
                let new_file = root.join("new-after-preview.txt");
                std::fs::write(&new_file, "preserve").unwrap();
                let rejected = runs
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        rollback_confirmation: runs.confirm_resume_for_test(&run_id, mode),
                        run_id: run_id.clone(),
                        rollback: Some(mode),
                        snapshot_id: None,
                        script_confirmation_fingerprint: Some(receipt.clone()),
                    })
                    .unwrap_err();
                assert_eq!(
                    rejected.public_error().code(),
                    "workflow_script_origin_blocked"
                );
                assert_eq!(std::fs::read_to_string(&entry).unwrap(), "changed");
                assert_eq!(std::fs::read_to_string(&new_file).unwrap(), "preserve");
                assert_eq!(refs(), before_refs);
                std::fs::remove_file(new_file).unwrap();
            }
            let repository = ora_db::SqliteWorkflowRepository::new(runs.pool_for_test().clone());
            let workflow = ora_domain::WorkflowId::new("workflow-1");
            repository
                .update_draft(&workflow, graph.clone(), 30)
                .unwrap();
            repository
                .publish_snapshot(
                    &workflow,
                    ora_domain::WorkflowSnapshotId::new("snapshot-2"),
                    "v2".into(),
                    31,
                )
                .unwrap();
            let rejected = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs.confirm_resume_for_test(&run_id, mode),

                    run_id: run_id.clone(),
                    rollback: Some(mode),
                    snapshot_id: Some("snapshot-2".into()),
                    script_confirmation_fingerprint: Some(receipt.clone()),
                })
                .unwrap_err();
            assert_eq!(
                rejected.public_error().code(),
                "workflow_script_origin_blocked"
            );
            assert_eq!(refs(), before_refs);
            assert_eq!(std::fs::read_to_string(&entry).unwrap(), "changed");
            let resumed = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    rollback_confirmation: runs.confirm_resume_for_test(&run_id, mode),

                    run_id: run_id.clone(),
                    rollback: Some(mode),
                    snapshot_id: None,
                    script_confirmation_fingerprint: Some(receipt),
                })
                .unwrap();
            assert!(resumed.pre_rollback_checkpoint.is_some());
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Failed
            );
            assert_eq!(std::fs::read_to_string(&entry).unwrap(), "changed");
        }
    });
}

/// The rollback plan cannot authorize a restored script that exceeds the review limit or is
/// not UTF-8, even when the current entry is a valid, previously confirmed script.
#[test]
fn rollback_confirmation_rejects_invalid_restored_encoding_and_oversized_entries() {
    run_test(async {
        for (bytes, expected_status) in [
            (vec![0xff, 0xfe, 0x00], "invalid_encoding"),
            (vec![b'x'; 64 * 1024 + 1], "too_large"),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let root = super::super::test_fixture::init_git_workspace(&temp);
            let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
            let runs = backend.workflow_runs();
            let seeded = seeded_workflow(
                &temp,
                runs.pool_for_test(),
                &workspace_file_script_graph("entry.js", &[]),
            );
            set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
            let entry = root.join("entry.js");
            std::fs::write(&entry, bytes).unwrap();
            let run_id = runs
                .create(CreateWorkflowRunRequest {
                    workspace_id: seeded.workspace_id,
                    workflow_id: seeded.workflow_id,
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
            let checkpoint = super::super::checkpoint::take_checkpoint(
                &root,
                &WorkflowRunId::new(&run_id),
                "s1",
                &ora_domain::WorkflowNodeRunId::new("unreviewable-entry"),
            )
            .commit_oid
            .unwrap();
            let current = "console.error('fixture failure'); process.exit(1);";
            std::fs::write(&entry, current).unwrap();
            let request = PreviewWorkflowRunScriptConfirmationRequest {
                intent: None,
                preview_id: None,
                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: None,
            };
            let initial = runs.preview_script_confirmation(request.clone()).unwrap();
            runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                intent: None,
                preview_id: None,
                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: None,
                resume_plan_fingerprint: None,
                confirmations: vec![WorkflowScriptNodeConfirmation {
                    node_id: "s1".into(),
                    fingerprint: initial.scripts[0].fingerprint.clone().unwrap(),
                }],
            })
            .unwrap();
            runs.start(StartWorkflowRunRequest {
                run_id: run_id.clone(),
            })
            .unwrap();
            assert_eq!(
                wait_for_run_terminal(&backend, &run_id).await,
                WorkflowRunStatus::Failed
            );
            // The Agent driver normally supplies rollback provenance; seed the historical file
            // entry explicitly to test the real restoration and confirmation boundary.
            rusqlite::Connection::open(temp.path().join("ora.sqlite3")).unwrap().execute(
                "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
                rusqlite::params![run_id, checkpoint, r#"[{"path":"entry.js","additions":1,"deletions":1}]"#],
            ).unwrap();
            let before = runs
                .get(GetWorkflowRunRequest {
                    run_id: run_id.clone(),
                })
                .unwrap();
            for mode in [
                ResumeRollbackMode::Checkpoint,
                ResumeRollbackMode::NodeFiles,
            ] {
                let preview = runs
                    .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                        rollback: Some(mode),
                        ..request.clone()
                    })
                    .unwrap();
                assert!(preview.requires_confirmation);
                assert_eq!(preview.scripts[0].file_status, expected_status);
                assert_eq!(preview.scripts[0].file_content, None);
                assert_eq!(preview.scripts[0].fingerprint, None);
                let plan = preview.resume_plan_fingerprint;
                let error = runs
                    .confirm_scripts(ConfirmWorkflowRunScriptsRequest {
                        intent: None,
                        preview_id: None,
                        run_id: run_id.clone(),
                        snapshot_id: None,
                        rollback: Some(mode),
                        resume_plan_fingerprint: plan.clone(),
                        confirmations: vec![WorkflowScriptNodeConfirmation {
                            node_id: "s1".into(),
                            fingerprint: initial.scripts[0].fingerprint.clone().unwrap(),
                        }],
                    })
                    .unwrap_err();
                assert_eq!(
                    error.public_error().code(),
                    "workflow_script_origin_blocked"
                );
                let error = runs
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        rollback_confirmation: runs.confirm_resume_for_test(&run_id, mode),
                        script_confirmation_fingerprint: plan,
                        run_id: run_id.clone(),
                        rollback: Some(mode),
                        snapshot_id: None,
                    })
                    .unwrap_err();
                assert_eq!(
                    error.public_error().code(),
                    "workflow_script_origin_blocked"
                );
                assert_eq!(std::fs::read_to_string(&entry).unwrap(), current);
                assert_eq!(
                    runs.get(GetWorkflowRunRequest {
                        run_id: run_id.clone()
                    })
                    .unwrap(),
                    before
                );
            }
        }
    });
}

/// A successful upstream entry can remove itself; only the unfinished downstream script needs
/// confirmation for a keep-files resume.
#[test]
fn keep_resume_ignores_missing_retained_upstream_entry() {
    run_test(async {
        let temp = tempfile::TempDir::new().unwrap();
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let mut graph: Value =
            serde_json::from_str(&workspace_file_script_graph("down.js", &[])).unwrap();
        let mut upstream = graph["nodes"][1].clone();
        upstream["id"] = json!("up");
        upstream["data"]["scriptConfig"]["source"]["path"] = json!("up.js");
        graph["nodes"].as_array_mut().unwrap().push(upstream);
        graph["edges"][0]["target"] = json!("up");
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"up","target":"s1"}));
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph.to_string());
        set_workflow_origin(&temp, &seeded.workflow_id, WorkflowOrigin::FileImport);
        let root = temp.path().join("fixture-project");
        let upper = root.join("up.js");
        let lower = root.join("down.js");
        std::fs::write(&upper, "const fs = require('fs'); fs.unlinkSync(process.env.ORA_SCRIPT_PATH); fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:'done'}));").unwrap();
        std::fs::write(&lower, "process.exit(1);").unwrap();
        let run_id = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: seeded.workspace_id,
                workflow_id: seeded.workflow_id,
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
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                intent: None,
                preview_id: None,

                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: None,
            })
            .unwrap();
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            intent: None,
            preview_id: None,

            run_id: run_id.clone(),
            snapshot_id: None,
            rollback: None,
            resume_plan_fingerprint: None,
            confirmations: preview
                .scripts
                .into_iter()
                .map(|item| WorkflowScriptNodeConfirmation {
                    node_id: item.node_id,
                    fingerprint: item.fingerprint.unwrap(),
                })
                .collect(),
        })
        .unwrap();
        runs.start(StartWorkflowRunRequest {
            run_id: run_id.clone(),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        assert!(!upper.exists());
        std::fs::remove_file(&lower).unwrap();
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                intent: None,
                preview_id: None,

                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: Some(ResumeRollbackMode::Keep),
            })
            .unwrap();
        assert_eq!(preview.scripts.len(), 1);
        assert_eq!(preview.scripts[0].node_id, "s1");
        assert!(preview.scripts[0].fingerprint.is_none());
        let error = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                run_id: run_id.clone(),
                rollback: Some(ResumeRollbackMode::Keep),
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert_eq!(
            error.public_error().code(),
            "workflow_script_origin_blocked"
        );
        let fixed = "require('fs').writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({val:'fixed'}));";
        std::fs::write(&lower, fixed).unwrap();
        let preview = runs
            .preview_script_confirmation(PreviewWorkflowRunScriptConfirmationRequest {
                intent: None,
                preview_id: None,

                run_id: run_id.clone(),
                snapshot_id: None,
                rollback: Some(ResumeRollbackMode::Keep),
            })
            .unwrap();
        let receipt = preview.resume_plan_fingerprint.clone().unwrap();
        runs.confirm_scripts(ConfirmWorkflowRunScriptsRequest {
            intent: None,
            preview_id: None,

            run_id: run_id.clone(),
            snapshot_id: None,
            rollback: Some(ResumeRollbackMode::Keep),
            resume_plan_fingerprint: Some(receipt.clone()),
            confirmations: vec![WorkflowScriptNodeConfirmation {
                node_id: "s1".into(),
                fingerprint: preview.scripts[0].fingerprint.clone().unwrap(),
            }],
        })
        .unwrap();
        std::fs::write(&lower, "process.exit(2);").unwrap();
        let error = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                rollback_confirmation: None,

                run_id: run_id.clone(),
                rollback: Some(ResumeRollbackMode::Keep),
                snapshot_id: None,
                script_confirmation_fingerprint: Some(receipt.clone()),
            })
            .unwrap_err();
        assert_eq!(
            error.public_error().code(),
            "workflow_script_origin_blocked"
        );
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Failed
        );
        std::fs::write(&lower, fixed).unwrap();
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            rollback_confirmation: None,

            run_id: run_id.clone(),
            rollback: Some(ResumeRollbackMode::Keep),
            snapshot_id: None,
            script_confirmation_fingerprint: Some(receipt),
        })
        .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &run_id).await,
            WorkflowRunStatus::Succeeded
        );
        assert!(!upper.exists());
    });
}
