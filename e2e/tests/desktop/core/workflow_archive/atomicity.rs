//! Fault-injection coverage for the persisted archive/snapshot transaction boundary.

use super::{TestResult, create_project, create_run, snapshot_flags, wait_for_status};
use crate::setup::DesktopTestSetup;
use ora_backend::{Backend, BackendError};
use ora_contracts::*;
use pretty_assertions::assert_eq;
use rusqlite::Connection;
use serde_json::json;

/// A genuine stopped run owns a published snapshot and leaves an unreferenced draft.
async fn completed_run(
    backend: &Backend,
    workspace_id: &str,
) -> Result<(GetWorkflowResponse, GetWorkflowRunResponse), Box<dyn std::error::Error>> {
    let workflows = backend.workflows();
    let created = workflows.create(CreateWorkflowRequest {
        name: "Atomic archive".into(),
        graph: Some(
            json!({"nodes":[{"id":"start","data":{"kind":"start"}}],"edges":[]}).to_string(),
        ),
        source_workflow_id: None,
    })?;
    let snapshot = workflows
        .publish(PublishWorkflowRequest {
            workflow_id: created.workflow.id.clone(),
            version: Some("v1".into()),
        })?
        .snapshot;
    let run = create_run(
        backend,
        &created.workflow.id,
        workspace_id,
        &snapshot.id,
        "Historical run",
    )?;
    backend.workflow_runs().start(StartWorkflowRunRequest {
        run_id: run.id.clone(),
    })?;
    let detail = wait_for_status(backend, &run.id, WorkflowRunStatus::Succeeded).await?;
    let workflow = workflows.get(GetWorkflowRequest {
        workflow_id: created.workflow.id,
    })?;
    Ok((workflow, detail))
}

/// Proves that the intended SQLite trigger fired, rather than an earlier admission or lock error.
fn assert_trigger_failure<T>(result: Result<T, BackendError>, fault: &str) -> TestResult {
    let error = result.err().ok_or("deletion unexpectedly succeeded")?;
    assert!(
        format!("{error:?}").contains(fault),
        "expected {fault}, observed {error:?}"
    );
    Ok(())
}

/// Both workflow deletion and final-reference deletion roll back earlier snapshot writes
/// if a subsequent SQLite statement aborts. Removing the fault permits the same operation.
#[tokio::test(flavor = "current_thread")]
async fn workflow_and_final_run_deletion_roll_back_snapshot_writes_on_late_failure() -> TestResult {
    let setup = DesktopTestSetup::new()?;
    let backend = Backend::open(setup.backend_paths().clone())?;
    let (_, workspace_id) = create_project(&backend, setup.root(), "project")?;
    let (workflow, detail) = completed_run(&backend, &workspace_id).await?;
    let workflow_id = workflow.workflow.id.clone();
    let run_id = detail.run.id.clone();
    let db = Connection::open(setup.backend_paths().app_data_directory.join("ora.sqlite3"))?;
    let flags_before = snapshot_flags(&db, &workflow_id)?;
    let runs = backend.workflow_runs();
    let workflows = backend.workflows();

    // Abort only when the earlier draft reclamation has actually happened.
    db.execute_batch(
        "CREATE TRIGGER fail_archive_definition BEFORE UPDATE OF is_deleted ON workflows
         WHEN NEW.is_deleted = 1 AND EXISTS (
             SELECT 1 FROM workflow_snapshots WHERE workflow_id = OLD.id
               AND version = 'draft' AND is_deleted = 1
         )
         BEGIN SELECT RAISE(ABORT, 'archive definition fault'); END;",
    )?;
    assert_trigger_failure(
        workflows.delete(DeleteWorkflowRequest {
            workflow_id: workflow_id.clone(),
        }),
        "archive definition fault",
    )?;
    assert_eq!(snapshot_flags(&db, &workflow_id)?, flags_before);
    assert_eq!(
        workflows.get(GetWorkflowRequest {
            workflow_id: workflow_id.clone()
        })?,
        workflow
    );
    assert_eq!(
        runs.get(GetWorkflowRunRequest {
            run_id: run_id.clone()
        })?,
        detail
    );
    db.execute_batch("DROP TRIGGER fail_archive_definition;")?;
    workflows.delete(DeleteWorkflowRequest {
        workflow_id: workflow_id.clone(),
    })?;

    let archived = runs.get(GetWorkflowRunRequest {
        run_id: run_id.clone(),
    })?;
    assert!(archived.workflow_deleted);
    let archive_flags = snapshot_flags(&db, &workflow_id)?;
    assert_eq!(archive_flags.get(&workflow.draft.id), Some(&true));
    assert_eq!(archive_flags.get(&archived.run.snapshot_id), Some(&false));

    // The final-reference snapshot is reclaimed before the run row is updated.
    db.execute_batch(
        "CREATE TRIGGER fail_archive_run BEFORE UPDATE OF is_deleted ON workflow_runs
         WHEN NEW.is_deleted = 1 AND EXISTS (
             SELECT 1 FROM workflow_snapshots WHERE id = OLD.snapshot_id AND is_deleted = 1
         )
         BEGIN SELECT RAISE(ABORT, 'archive run fault'); END;",
    )?;
    assert_trigger_failure(
        runs.delete(DeleteWorkflowRunRequest {
            run_id: run_id.clone(),
        }),
        "archive run fault",
    )?;
    assert_eq!(snapshot_flags(&db, &workflow_id)?, archive_flags);
    assert_eq!(
        runs.get(GetWorkflowRunRequest {
            run_id: run_id.clone()
        })?,
        archived
    );
    db.execute_batch("DROP TRIGGER fail_archive_run;")?;
    runs.delete(DeleteWorkflowRunRequest {
        run_id: run_id.clone(),
    })?;
    assert!(
        snapshot_flags(&db, &workflow_id)?
            .values()
            .all(|deleted| *deleted)
    );
    assert_eq!(
        runs.get(GetWorkflowRunRequest { run_id })
            .err()
            .ok_or("deleted run unexpectedly remained readable")?
            .public_error()
            .code(),
        "workflow_run_not_found"
    );
    Ok(())
}

/// Project and task deletion roll back descendants and the final archived snapshot when
/// a late owner-row update fails, so the same task and historical run stay usable.
#[tokio::test(flavor = "current_thread")]
async fn project_and_task_cascade_roll_back_snapshot_writes_on_late_failure() -> TestResult {
    let setup = DesktopTestSetup::new()?;
    let backend = Backend::open(setup.backend_paths().clone())?;
    let (project_id, _) = create_project(&backend, setup.root(), "project")?;
    let task = backend
        .tasks()
        .create(CreateTaskRequest {
            project_id: project_id.clone(),
            title: "Atomic archive task".into(),
            base_branch: Some("main".into()),
        })?
        .task;
    let (workflow, detail) = completed_run(&backend, &task.workspace_id).await?;
    let workflow_id = workflow.workflow.id;
    let run_id = detail.run.id;
    backend.workflows().delete(DeleteWorkflowRequest {
        workflow_id: workflow_id.clone(),
    })?;
    let runs = backend.workflow_runs();
    let archived = runs.get(GetWorkflowRunRequest {
        run_id: run_id.clone(),
    })?;
    assert!(archived.workflow_deleted);
    let db = Connection::open(setup.backend_paths().app_data_directory.join("ora.sqlite3"))?;
    let flags = snapshot_flags(&db, &workflow_id)?;
    assert_eq!(flags.get(&archived.run.snapshot_id), Some(&false));
    let project_before = backend.projects().get(GetProjectRequest {
        project_id: project_id.clone(),
    })?;
    let task_before = backend.tasks().get(GetTaskRequest {
        task_id: task.id.clone(),
    })?;
    let workspace_before = backend
        .workspaces()
        .list(ListWorkspacesRequest {})?
        .workspaces;

    // The predicates prove that the shared cascade already reclaimed the frozen version.
    // The fixture has just one published snapshot and one task-owned archived run.
    db.execute_batch(
        "CREATE TRIGGER fail_archive_project BEFORE UPDATE OF is_deleted ON projects
         WHEN NEW.is_deleted = 1 AND EXISTS (
             SELECT 1 FROM workflow_snapshots WHERE version = 'v1' AND is_deleted = 1
         )
         BEGIN SELECT RAISE(ABORT, 'archive project fault'); END;",
    )?;
    assert_trigger_failure(
        backend
            .projects()
            .delete(DeleteProjectRequest {
                project_id: project_id.clone(),
            })
            .await,
        "archive project fault",
    )?;
    assert_eq!(snapshot_flags(&db, &workflow_id)?, flags);
    assert_eq!(
        runs.get(GetWorkflowRunRequest {
            run_id: run_id.clone()
        })?,
        archived
    );
    assert_eq!(
        backend.projects().get(GetProjectRequest {
            project_id: project_id.clone()
        })?,
        project_before
    );
    assert_eq!(
        backend.tasks().get(GetTaskRequest {
            task_id: task.id.clone()
        })?,
        task_before
    );
    assert_eq!(
        backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces,
        workspace_before
    );
    db.execute_batch("DROP TRIGGER fail_archive_project;")?;

    db.execute_batch(
        "CREATE TRIGGER fail_archive_task BEFORE UPDATE OF is_deleted ON tasks
         WHEN NEW.is_deleted = 1 AND EXISTS (
             SELECT 1 FROM workflow_snapshots WHERE version = 'v1' AND is_deleted = 1
         )
         BEGIN SELECT RAISE(ABORT, 'archive task fault'); END;",
    )?;
    assert_trigger_failure(
        backend
            .tasks()
            .delete(DeleteTaskRequest {
                task_id: task.id.clone(),
            })
            .await,
        "archive task fault",
    )?;
    assert_eq!(snapshot_flags(&db, &workflow_id)?, flags);
    assert_eq!(
        runs.get(GetWorkflowRunRequest {
            run_id: run_id.clone()
        })?,
        archived
    );
    assert_eq!(
        backend.tasks().get(GetTaskRequest {
            task_id: task.id.clone()
        })?,
        task_before
    );
    assert_eq!(
        backend
            .workspaces()
            .list(ListWorkspacesRequest {})?
            .workspaces,
        workspace_before
    );
    db.execute_batch("DROP TRIGGER fail_archive_task;")?;
    backend
        .tasks()
        .delete(DeleteTaskRequest { task_id: task.id })
        .await?;
    assert!(
        snapshot_flags(&db, &workflow_id)?
            .values()
            .all(|deleted| *deleted)
    );
    assert_eq!(
        runs.get(GetWorkflowRunRequest { run_id })
            .err()
            .ok_or("deleted run unexpectedly remained readable")?
            .public_error()
            .code(),
        "workflow_run_not_found"
    );
    assert_eq!(
        backend.projects().get(GetProjectRequest { project_id })?,
        project_before
    );
    Ok(())
}
