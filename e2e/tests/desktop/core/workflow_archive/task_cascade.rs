//! Task-owned workspace cascade coverage for archived workflow snapshots.

use super::{TestResult, create_project, create_run, snapshot_flags, wait_for_status};
use crate::setup::DesktopTestSetup;
use ora_backend::Backend;
use ora_contracts::*;
use pretty_assertions::assert_eq;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveReferenceOrder {
    MainFirst,
    TaskFirst,
}

/// Deleting an actual task Workspace reclaims the final archived reference without retiring
/// either another live workflow's snapshot or its run in the main Workspace of the same project.
#[tokio::test(flavor = "current_thread")]
async fn task_workspace_cascade_reclaims_archived_snapshot_without_affecting_sibling_workspace()
-> TestResult {
    exercise_task_cascade(ArchiveReferenceOrder::MainFirst).await
}

/// A task cascade must retain a shared archived snapshot until the sibling main workspace's
/// own run is deleted.
#[tokio::test(flavor = "current_thread")]
async fn task_workspace_cascade_preserves_shared_archived_snapshot_until_main_run_is_deleted()
-> TestResult {
    exercise_task_cascade(ArchiveReferenceOrder::TaskFirst).await
}

/// Exercises both deletion orders with the same real project, worktree, and snapshot fixture.
async fn exercise_task_cascade(order: ArchiveReferenceOrder) -> TestResult {
    let setup = DesktopTestSetup::new()?;
    let backend = Backend::open(setup.backend_paths().clone())?;
    let (project_id, main_workspace) = create_project(&backend, setup.root(), "project")?;
    let task = backend
        .tasks()
        .create(CreateTaskRequest {
            project_id: project_id.clone(),
            title: "Archive task".into(),
            base_branch: Some("main".into()),
        })?
        .task;
    assert_ne!(task.workspace_id, main_workspace);
    let workflows = backend.workflows();
    let runs = backend.workflow_runs();
    let graph = json!({"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}).to_string();
    let archived = workflows.create(CreateWorkflowRequest {
        name: "To archive".into(),
        graph: Some(graph.clone()),
        source_workflow_id: None,
    })?;
    let archive_snapshot = workflows
        .publish(PublishWorkflowRequest {
            workflow_id: archived.workflow.id.clone(),
            version: Some("v1".into()),
        })?
        .snapshot;
    let live = workflows.create(CreateWorkflowRequest {
        name: "Keep live".into(),
        graph: Some(graph),
        source_workflow_id: None,
    })?;
    let live_snapshot = workflows
        .publish(PublishWorkflowRequest {
            workflow_id: live.workflow.id.clone(),
            version: Some("v1".into()),
        })?
        .snapshot;
    let archive_main = create_run(
        &backend,
        &archived.workflow.id,
        &main_workspace,
        &archive_snapshot.id,
        "Archived main",
    )?;
    let archive_task = create_run(
        &backend,
        &archived.workflow.id,
        &task.workspace_id,
        &archive_snapshot.id,
        "Archived task",
    )?;
    let live_main = create_run(
        &backend,
        &live.workflow.id,
        &main_workspace,
        &live_snapshot.id,
        "Live main",
    )?;
    let live_task = create_run(
        &backend,
        &live.workflow.id,
        &task.workspace_id,
        &live_snapshot.id,
        "Live task",
    )?;
    for run in [&archive_main, &archive_task, &live_main, &live_task] {
        runs.start(StartWorkflowRunRequest {
            run_id: run.id.clone(),
        })?;
        wait_for_status(&backend, &run.id, WorkflowRunStatus::Succeeded).await?;
    }
    let db = Connection::open_with_flags(
        setup.backend_paths().app_data_directory.join("ora.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let live_flags = snapshot_flags(&db, &live.workflow.id)?;
    let live_main_before = runs.get(GetWorkflowRunRequest {
        run_id: live_main.id.clone(),
    })?;
    workflows.delete(DeleteWorkflowRequest {
        workflow_id: archived.workflow.id.clone(),
    })?;
    let archive_main_before = runs.get(GetWorkflowRunRequest {
        run_id: archive_main.id.clone(),
    })?;
    assert!(archive_main_before.workflow_deleted);
    if order == ArchiveReferenceOrder::MainFirst {
        runs.delete(DeleteWorkflowRunRequest {
            run_id: archive_main.id.clone(),
        })?;
    }
    assert_eq!(
        snapshot_flags(&db, &archived.workflow.id)?,
        BTreeMap::from([
            (archived.draft.id.clone(), true),
            (archive_snapshot.id.clone(), false)
        ])
    );
    assert!(
        runs.get(GetWorkflowRunRequest {
            run_id: archive_task.id.clone()
        })?
        .workflow_deleted
    );
    backend
        .tasks()
        .delete(DeleteTaskRequest {
            task_id: task.id.clone(),
        })
        .await?;
    if order == ArchiveReferenceOrder::TaskFirst {
        assert_eq!(
            snapshot_flags(&db, &archived.workflow.id)?,
            BTreeMap::from([
                (archived.draft.id.clone(), true),
                (archive_snapshot.id.clone(), false)
            ])
        );
        assert_eq!(
            runs.get(GetWorkflowRunRequest {
                run_id: archive_main.id.clone(),
            })?,
            archive_main_before
        );
        assert_eq!(
            workflows
                .get_snapshot(GetWorkflowSnapshotRequest {
                    snapshot_id: archive_snapshot.id.clone(),
                })?
                .snapshot,
            archive_snapshot
        );
        let project_runs = runs
            .list(ListWorkflowRunsRequest {
                project_id: project_id.clone(),
            })?
            .runs;
        assert!(
            project_runs
                .iter()
                .any(|run| run.id == archive_main.id && run.workflow_deleted)
        );
        assert!(!project_runs.iter().any(|run| run.id == archive_task.id));
        assert_eq!(snapshot_flags(&db, &live.workflow.id)?, live_flags);
        runs.delete(DeleteWorkflowRunRequest {
            run_id: archive_main.id.clone(),
        })?;
    }
    assert_eq!(
        snapshot_flags(&db, &archived.workflow.id)?,
        BTreeMap::from([
            (archived.draft.id, true),
            (archive_snapshot.id.clone(), true)
        ])
    );
    assert_eq!(snapshot_flags(&db, &live.workflow.id)?, live_flags);
    assert_eq!(
        runs.get(GetWorkflowRunRequest {
            run_id: live_main.id
        })?,
        live_main_before
    );
    for deleted in [archive_main.id, archive_task.id, live_task.id] {
        assert_eq!(
            runs.get(GetWorkflowRunRequest { run_id: deleted })
                .err()
                .ok_or("operation unexpectedly succeeded")?
                .public_error()
                .code(),
            "workflow_run_not_found"
        );
    }
    assert_eq!(
        workflows
            .get_snapshot(GetWorkflowSnapshotRequest {
                snapshot_id: archive_snapshot.id
            })
            .err()
            .ok_or("operation unexpectedly succeeded")?
            .public_error()
            .code(),
        "workflow_snapshot_not_found"
    );
    assert_eq!(
        workflows
            .get_snapshot(GetWorkflowSnapshotRequest {
                snapshot_id: live_snapshot.id.clone()
            })?
            .snapshot,
        live_snapshot
    );
    assert_eq!(
        backend
            .tasks()
            .get(GetTaskRequest { task_id: task.id })
            .err()
            .ok_or("operation unexpectedly succeeded")?
            .public_error()
            .code(),
        "task_not_found"
    );
    let workspaces = backend
        .workspaces()
        .list(ListWorkspacesRequest {})?
        .workspaces;
    assert!(
        workspaces
            .iter()
            .any(|workspace| workspace.id == main_workspace)
    );
    assert!(
        !workspaces
            .iter()
            .any(|workspace| workspace.id == task.workspace_id)
    );
    assert_eq!(
        backend
            .projects()
            .get(GetProjectRequest {
                project_id: project_id.clone()
            })?
            .project
            .id,
        project_id
    );
    Ok(())
}
