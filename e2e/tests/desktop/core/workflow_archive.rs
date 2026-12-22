//! Public Desktop API regression for archived workflow history and frozen-snapshot ownership.

use crate::git_fixture::fixture_git;
use crate::setup::DesktopTestSetup;
use ora_backend::Backend;
use ora_contracts::*;
use ora_db::{DatabaseBootstrapper, DatabaseLocation, MigrationCatalog, default_migration_catalog};
use pretty_assertions::assert_eq;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Opens a production Backend with an isolated local fake ACP provider.
async fn open_backend(
    setup: &DesktopTestSetup,
) -> Result<(Backend, PathBuf), Box<dyn std::error::Error>> {
    let mut paths = setup.backend_paths().clone();
    let package = paths
        .home_directory
        .join("plugins")
        .join("installed")
        .join("official")
        .join("ora-space.opencode")
        .join("1.0.0");
    fs::create_dir_all(&package)?;
    fs::write(package.join("main.js"), "export {};\n")?;
    fs::write(
        package.join("orax.toml"),
        "resolver = 1\nidentifier = \"ora-space.opencode\"\nkind = \"agent\"\nversion = \"1.0.0\"\ndescription = \"Archive fixture agent\"\n",
    )?;
    paths.deno_path = PathBuf::from(env!("CARGO_BIN_EXE_fake-agent"));
    let backend = Backend::open(paths)?;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if backend
                .agent_runtime()
                .status(GetAgentRuntimeStatusRequest {})?
                .statuses
                .iter()
                .any(|runtime| runtime.status == AgentStatus::Ready)
            {
                return Ok::<_, ora_backend::BackendError>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    Ok((backend, package))
}

/// A separate checkout and project distinguish workflow ownership from workspace/project ownership.
fn create_project(
    backend: &Backend,
    root: &Path,
    name: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let path = root.join(name);
    fs::create_dir_all(&path)?;
    fixture_git(&path, &["init"])?;
    fixture_git(
        &path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )?;
    let project = backend
        .projects()
        .create(CreateProjectRequest {
            name: name.into(),
            main_workspace_path: path.to_string_lossy().into_owned(),
        })?
        .project;
    let workspace = backend
        .workspaces()
        .list(ListWorkspacesRequest {})?
        .workspaces
        .into_iter()
        .find(|workspace| {
            workspace.project_id == project.id && workspace.kind == WorkspaceKind::Main
        })
        .ok_or("project must have a main workspace")?;
    Ok((project.id, workspace.id))
}

/// V3 workflow uses an actual interactive ACP session so cancellation preserves node history.
fn interactive_graph(prompt: &str) -> String {
    json!({"schemaVersion":3,"graph":{"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"review","data":{"kind":"agent","agentConfig":{
            "executor":{"agentCli":"official/ora-space.opencode","modelId":"anthropic/claude-sonnet-4"},
            "prompt":prompt,"interactive":true,"schemaVersion":4,"completionSignal":"agent"}}},
        {"id":"end","data":{"kind":"output"}}
    ],"edges":[{"source":"start","target":"review"},{"source":"review","target":"end"}]}}).to_string()
}

/// Publishes a distinct immutable version while retaining its editable draft identity.
fn publish(
    backend: &Backend,
    workflow_id: &str,
    graph: String,
    version: &str,
) -> Result<WorkflowSnapshot, ora_backend::BackendError> {
    backend.workflows().update_draft(UpdateDraftRequest {
        workflow_id: workflow_id.into(),
        graph,
    })?;
    Ok(backend
        .workflows()
        .publish(PublishWorkflowRequest {
            workflow_id: workflow_id.into(),
            version: Some(version.into()),
        })?
        .snapshot)
}

/// Creates a run using an explicit frozen snapshot, rather than the currently published version.
fn create_run(
    backend: &Backend,
    workflow_id: &str,
    workspace_id: &str,
    snapshot_id: &str,
    name: &str,
) -> Result<WorkflowRun, ora_backend::BackendError> {
    Ok(backend
        .workflow_runs()
        .create(CreateWorkflowRunRequest {
            workspace_id: workspace_id.into(),
            workflow_id: workflow_id.into(),
            locale: WorkflowRunLocale::EnUs,
            snapshot_id: Some(snapshot_id.into()),
            kickoff_input: None,
            name: Some(name.into()),
            inject_last_failure: None,
        })?
        .run)
}

/// Waits on the public state projection and includes the last observed detail on timeout.
async fn wait_for_status(
    backend: &Backend,
    run_id: &str,
    status: WorkflowRunStatus,
) -> Result<GetWorkflowRunResponse, Box<dyn std::error::Error>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let detail = backend.workflow_runs().get(GetWorkflowRunRequest {
            run_id: run_id.into(),
        })?;
        if detail.run.status == status {
            return Ok(detail);
        }
        if tokio::time::Instant::now() >= deadline
            || matches!(
                detail.run.status,
                WorkflowRunStatus::Failed
                    | WorkflowRunStatus::Cancelled
                    | WorkflowRunStatus::Succeeded
            )
        {
            return Err(format!("expected {status:?}: {detail:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Cancels only after actual provider-backed work parks, then checks the stop fence was released.
async fn cancel_parked_run(
    backend: &Backend,
    run: &WorkflowRun,
) -> Result<GetWorkflowRunResponse, Box<dyn std::error::Error>> {
    backend.workflow_runs().start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    let parked = wait_for_status(backend, &run.id, WorkflowRunStatus::AwaitingInput).await?;
    let session_id = parked
        .nodes
        .iter()
        .find(|node| node.node_id == "review")
        .and_then(|node| node.session_id.clone())
        .ok_or("parked review must own an ACP session")?;
    assert_eq!(
        backend
            .sessions()
            .get(GetSessionRequest {
                session_id: session_id.clone()
            })?
            .session
            .status,
        SessionStatus::Running
    );
    backend
        .workflow_runs()
        .cancel(CancelWorkflowRunRequest {
            run_id: run.id.clone(),
        })
        .await?;
    let cancelled = backend.workflow_runs().get(GetWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    assert_eq!(cancelled.run.status, WorkflowRunStatus::Cancelled);
    assert_eq!(cancelled.cancel_teardown, None);
    assert_eq!(
        backend
            .sessions()
            .get(GetSessionRequest { session_id })?
            .session
            .status,
        SessionStatus::Stopped
    );
    Ok(cancelled)
}

/// Reads actual persisted snapshot flags, including soft-deleted rows hidden by public reads.
fn snapshot_flags(db: &Connection, workflow_id: &str) -> rusqlite::Result<BTreeMap<String, bool>> {
    let mut statement =
        db.prepare("SELECT id,is_deleted FROM workflow_snapshots WHERE workflow_id=?1")?;
    statement
        .query_map([workflow_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Checks the persisted downgrade gate on a SQLite-consistent copy of the real Desktop database.
fn check_v3_downgrade(db: &Connection, copy: &Path, blocked: bool) -> TestResult {
    db.execute("VACUUM INTO ?1", [copy.to_string_lossy().as_ref()])?;
    let current = default_migration_catalog()?;
    let prior = MigrationCatalog::new(
        current
            .target_versions()
            .iter()
            .filter(|version| **version < "0034")
            .filter_map(|version| current.migration(version).cloned())
            .collect(),
    )?;
    let result = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(&DatabaseLocation::path(copy), &prior);
    if blocked {
        let error = result.err().ok_or("v3 history must refuse downgrade")?;
        assert!(
            format!("{error:?}")
                .contains("Cannot downgrade while v3 workflow snapshots are in use"),
            "{error:?}"
        );
    } else {
        result?;
    }
    Ok(())
}

/// Live ownership in another workflow must not block archiving; its snapshot must survive a project
/// cascade that deletes the final reference to the archived workflow's frozen v3 history.
#[test]
fn archived_cancelled_runs_remain_readable_and_reclaim_only_their_final_snapshot_reference()
-> TestResult {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let setup = DesktopTestSetup::new()?;
            let (backend, package) = open_backend(&setup).await?;
            let (project_a, workspace_a) = create_project(&backend, setup.root(), "project-a")?;
            let (project_b, workspace_b) = create_project(&backend, setup.root(), "project-b")?;
            let imported = backend.workflows().create(CreateWorkflowRequest {
                name: "Historical workflow".into(),
                graph: Some(interactive_graph("unused older version")),
                source_workflow_id: None,
            })?;
            let workflow_id = imported.workflow.id;
            let draft = imported.draft;
            let unused_old = backend
                .workflows()
                .publish(PublishWorkflowRequest {
                    workflow_id: workflow_id.clone(),
                    version: Some("v1".into()),
                })?
                .snapshot;
            let frozen = publish(
                &backend,
                &workflow_id,
                interactive_graph("review this frozen version"),
                "v2",
            )?;
            let first = create_run(
                &backend,
                &workflow_id,
                &workspace_a,
                &frozen.id,
                "First historical run",
            )?;
            let second = create_run(
                &backend,
                &workflow_id,
                &workspace_b,
                &frozen.id,
                "Second historical run",
            )?;
            let unused_current = publish(
                &backend,
                &workflow_id,
                interactive_graph("unused current version"),
                "v3",
            )?;
            let first_cancelled = cancel_parked_run(&backend, &first).await?;
            let second_cancelled = cancel_parked_run(&backend, &second).await?;
            let agent_node = first_cancelled
                .nodes
                .iter()
                .find(|node| node.node_id == "review")
                .ok_or("cancelled run must retain its review node")?;
            assert_eq!(agent_node.status, WorkflowNodeStatus::Cancelled);

            // The other workflow has a genuinely Pending run and an independent legacy snapshot.
            let other = backend.workflows().create(CreateWorkflowRequest {
                name: "Independent workflow".into(),
                graph: Some(
                    json!({"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]})
                        .to_string(),
                ),
                source_workflow_id: None,
            })?;
            let other_snapshot = backend
                .workflows()
                .publish(PublishWorkflowRequest {
                    workflow_id: other.workflow.id.clone(),
                    version: Some("v1".into()),
                })?
                .snapshot;
            let other_run = create_run(
                &backend,
                &other.workflow.id,
                &workspace_b,
                &other_snapshot.id,
                "Independent run",
            )?;
            let other_before = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: other_run.id.clone(),
            })?;
            assert_eq!(other_before.run.status, WorkflowRunStatus::Pending);
            assert_eq!(
                backend
                    .workflows()
                    .delete(DeleteWorkflowRequest {
                        workflow_id: other.workflow.id.clone()
                    })
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_active_runs"
            );
            let database = setup.backend_paths().app_data_directory.join("ora.sqlite3");
            let db = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let mut archive_flags = BTreeMap::from([
                (draft.id.clone(), false),
                (unused_old.id.clone(), false),
                (frozen.id.clone(), false),
                (unused_current.id.clone(), false),
            ]);
            let other_flags = snapshot_flags(&db, &other.workflow.id)?;
            assert_eq!(snapshot_flags(&db, &workflow_id)?, archive_flags);
            backend.workflows().delete(DeleteWorkflowRequest {
                workflow_id: workflow_id.clone(),
            })?;
            archive_flags.insert(draft.id.clone(), true);
            archive_flags.insert(unused_old.id.clone(), true);
            archive_flags.insert(unused_current.id.clone(), true);
            assert_eq!(snapshot_flags(&db, &workflow_id)?, archive_flags);
            assert_eq!(snapshot_flags(&db, &other.workflow.id)?, other_flags);
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: other_run.id.clone()
                })?,
                other_before
            );
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: frozen.id.clone()
                    })?
                    .snapshot,
                frozen
            );
            for removed in [&draft.id, &unused_old.id, &unused_current.id] {
                assert_eq!(
                    backend
                        .workflows()
                        .get_snapshot(GetWorkflowSnapshotRequest {
                            snapshot_id: removed.clone()
                        })
                        .unwrap_err()
                        .public_error()
                        .code(),
                    "workflow_snapshot_not_found"
                );
            }
            check_v3_downgrade(&db, &setup.root().join("with-archive.sqlite3"), true)?;

            let mut expected_first = first_cancelled;
            expected_first.workflow_deleted = true;
            let mut expected_second = second_cancelled;
            expected_second.workflow_deleted = true;
            let before = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: first.id.clone(),
            })?;
            assert_eq!(before, expected_first);
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: second.id.clone()
                })?,
                expected_second
            );
            let original_summary = backend
                .workflow_runs()
                .list(ListWorkflowRunsRequest {
                    project_id: project_a.clone(),
                })?
                .runs
                .into_iter()
                .find(|item| item.id == first.id)
                .ok_or("archived run must appear in project summary")?;
            assert!(original_summary.workflow_deleted);
            let renamed = backend
                .workflow_runs()
                .rename(RenameWorkflowRunRequest {
                    run_id: first.id.clone(),
                    name: "Renamed historical run".into(),
                })?
                .run;
            assert!(renamed.updated_at >= expected_first.run.updated_at);
            expected_first.run.name = "Renamed historical run".into();
            expected_first.run.updated_at = renamed.updated_at;
            expected_first.name = expected_first.run.name.clone();
            assert_eq!(renamed, expected_first.run);
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: first.id.clone()
                })?,
                expected_first
            );
            let mut expected_summary = original_summary;
            expected_summary.name = expected_first.name.clone();
            let summary = backend
                .workflow_runs()
                .list(ListWorkflowRunsRequest {
                    project_id: project_a,
                })?
                .runs
                .into_iter()
                .find(|item| item.id == first.id)
                .ok_or("rename must retain the archived summary")?;
            assert_eq!(summary, expected_summary);
            let journal = fs::read_to_string(package.join("acp_calls.txt"))?;
            let workspace = setup.root().join("project-a");
            let refs = fixture_git(&workspace, &["for-each-ref", "refs/ora/checkpoints/"])?;
            let marker = workspace.join("history.txt");
            fs::write(&marker, "preserve this user edit")?;
            let review_node_id = expected_first
                .nodes
                .iter()
                .find(|node| node.node_id == "review")
                .ok_or("archived node absent")?
                .id
                .clone();
            let refusals = [
                backend
                    .workflow_runs()
                    .start(StartWorkflowRunRequest {
                        run_id: first.id.clone(),
                    })
                    .unwrap_err(),
                backend
                    .workflow_runs()
                    .restart(RestartWorkflowRunRequest {
                        run_id: first.id.clone(),
                    })
                    .unwrap_err(),
                backend
                    .workflow_runs()
                    .preview_resume(PreviewWorkflowRunResumeRequest {
                        run_id: first.id.clone(),
                    })
                    .unwrap_err(),
                backend
                    .workflow_runs()
                    .debug_preview(PreviewWorkflowDebugRequest {
                        run_id: first.id.clone(),
                        selection: WorkflowDebugSelection::NodeRunId(review_node_id),
                        base_revision: 0,
                        patch: vec![],
                    })
                    .unwrap_err(),
            ];
            let expected_error =
                PublicError::WorkflowRunWorkflowDeleted(WorkflowRunWorkflowDeletedParams {
                    pre_rollback_checkpoint: None,
                });
            for error in refusals {
                assert_eq!(error.public_error(), &expected_error);
            }
            for mode in [
                ResumeRollbackMode::Keep,
                ResumeRollbackMode::NodeFiles,
                ResumeRollbackMode::Checkpoint,
            ] {
                let error = backend
                    .workflow_runs()
                    .resume_from_failure(ResumeWorkflowRunRequest {
                        run_id: first.id.clone(),
                        rollback: Some(mode),
                        snapshot_id: None,
                        script_confirmation_fingerprint: None,
                        rollback_confirmation: None,
                    })
                    .unwrap_err();
                assert_eq!(error.public_error(), &expected_error);
            }
            assert_eq!(
                create_run(
                    &backend,
                    &workflow_id,
                    &workspace_a,
                    &frozen.id,
                    "Forbidden"
                )
                .unwrap_err()
                .public_error()
                .code(),
                "workflow_not_found"
            );
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: first.id.clone()
                })?,
                expected_first
            );
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: second.id.clone()
                })?,
                expected_second
            );
            assert_eq!(fs::read_to_string(package.join("acp_calls.txt"))?, journal);
            assert_eq!(
                fixture_git(&workspace, &["for-each-ref", "refs/ora/checkpoints/"])?,
                refs
            );
            assert_eq!(fs::read_to_string(&marker)?, "preserve this user edit");
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: frozen.id.clone()
                    })?
                    .snapshot,
                frozen
            );

            backend.workflow_runs().delete(DeleteWorkflowRunRequest {
                run_id: first.id.clone(),
            })?;
            assert_eq!(snapshot_flags(&db, &workflow_id)?, archive_flags);
            assert_eq!(
                backend.workflow_runs().get(GetWorkflowRunRequest {
                    run_id: second.id.clone()
                })?,
                expected_second
            );
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: frozen.id.clone()
                    })?
                    .snapshot,
                frozen
            );
            check_v3_downgrade(&db, &setup.root().join("one-reference.sqlite3"), true)?;

            // The independent Pending run can still execute after archiving the first definition.
            backend.workflow_runs().start(StartWorkflowRunRequest {
                run_id: other_run.id.clone(),
            })?;
            wait_for_status(&backend, &other_run.id, WorkflowRunStatus::Succeeded).await?;
            backend
                .projects()
                .delete(DeleteProjectRequest {
                    project_id: project_b,
                })
                .await?;
            archive_flags.insert(frozen.id.clone(), true);
            assert_eq!(snapshot_flags(&db, &workflow_id)?, archive_flags);
            assert_eq!(snapshot_flags(&db, &other.workflow.id)?, other_flags);
            assert_eq!(
                backend
                    .workflow_runs()
                    .get(GetWorkflowRunRequest { run_id: second.id })
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_run_not_found"
            );
            assert_eq!(
                backend
                    .workflow_runs()
                    .get(GetWorkflowRunRequest {
                        run_id: other_run.id
                    })
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_run_not_found"
            );
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: frozen.id
                    })
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_snapshot_not_found"
            );
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: other_snapshot.id.clone()
                    })?
                    .snapshot,
                other_snapshot
            );
            check_v3_downgrade(&db, &setup.root().join("no-archive.sqlite3"), false)?;
            Ok(())
        })
}

/// The direct deletion path must retain even the very last reference's snapshot while its owner
/// is live, and reclaim the same snapshot after the owner and its final historical run are deleted.
#[test]
fn direct_run_delete_keeps_living_workflow_snapshot_and_reclaims_it_after_archive() -> TestResult {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let setup = DesktopTestSetup::new()?;
            let backend = Backend::open(setup.backend_paths().clone())?;
            let (_, workspace_id) = create_project(&backend, setup.root(), "project")?;
            let workflow = backend.workflows().create(CreateWorkflowRequest {
                name: "Direct deletion".into(),
                graph: Some(
                    json!({"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]})
                        .to_string(),
                ),
                source_workflow_id: None,
            })?;
            let snapshot = backend
                .workflows()
                .publish(PublishWorkflowRequest {
                    workflow_id: workflow.workflow.id.clone(),
                    version: Some("v1".into()),
                })?
                .snapshot;
            let db = Connection::open_with_flags(
                setup.backend_paths().app_data_directory.join("ora.sqlite3"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let before = BTreeMap::from([
                (workflow.draft.id.clone(), false),
                (snapshot.id.clone(), false),
            ]);
            let first = create_run(
                &backend,
                &workflow.workflow.id,
                &workspace_id,
                &snapshot.id,
                "First run",
            )?;
            backend.workflow_runs().start(StartWorkflowRunRequest {
                run_id: first.id.clone(),
            })?;
            wait_for_status(&backend, &first.id, WorkflowRunStatus::Succeeded).await?;
            backend
                .workflow_runs()
                .delete(DeleteWorkflowRunRequest { run_id: first.id })?;
            assert_eq!(snapshot_flags(&db, &workflow.workflow.id)?, before);
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: snapshot.id.clone()
                    })?
                    .snapshot,
                snapshot
            );

            let last = create_run(
                &backend,
                &workflow.workflow.id,
                &workspace_id,
                &snapshot.id,
                "Final run",
            )?;
            backend.workflow_runs().start(StartWorkflowRunRequest {
                run_id: last.id.clone(),
            })?;
            wait_for_status(&backend, &last.id, WorkflowRunStatus::Succeeded).await?;
            backend.workflows().delete(DeleteWorkflowRequest {
                workflow_id: workflow.workflow.id.clone(),
            })?;
            let archived = backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: last.id.clone(),
            })?;
            assert!(archived.workflow_deleted);
            assert_eq!(archived.run.snapshot_id, snapshot.id);
            assert_eq!(
                snapshot_flags(&db, &workflow.workflow.id)?,
                BTreeMap::from([
                    (workflow.draft.id.clone(), true),
                    (snapshot.id.clone(), false)
                ])
            );
            backend
                .workflow_runs()
                .delete(DeleteWorkflowRunRequest { run_id: last.id })?;
            assert_eq!(
                snapshot_flags(&db, &workflow.workflow.id)?,
                BTreeMap::from([(workflow.draft.id, true), (snapshot.id.clone(), true)])
            );
            assert_eq!(
                backend
                    .workflows()
                    .get_snapshot(GetWorkflowSnapshotRequest {
                        snapshot_id: snapshot.id
                    })
                    .unwrap_err()
                    .public_error()
                    .code(),
                "workflow_snapshot_not_found"
            );
            Ok(())
        })
}
