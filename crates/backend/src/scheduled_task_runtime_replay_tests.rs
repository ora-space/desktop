//! Runtime integration tests for scheduled-task occurrence replay and offline recovery across
//! full `Backend` close/reopen boundaries.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::Backend;
use crate::clock::SystemClock;
use crate::test_backend::backend_paths;
use ora_application::{Clock, ScheduledTaskRepository};
use ora_contracts::{
    AppEvent, CreateProjectRequest, ListScheduledTaskHistoryRequest, ListTasksRequest,
    ScheduledMissReason, ScheduledRunFailureReason, ScheduledRunStatus, ScheduledTaskEvent,
    ScheduledTaskHistoryEntry,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, SqliteScheduledTaskRepository,
    default_migration_catalog,
};
use ora_domain::{
    AgentRef, AuditFields, ProjectId, ScheduledTask, ScheduledTaskApproval,
    ScheduledTaskExecutionLocation, ScheduledTaskId, ScheduledTaskSchedule,
};
use ora_test_support::GitTestScaffold;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;

const MINUTE_MILLIS: i64 = 60_000;
const HOUR_MILLIS: i64 = 60 * MINUTE_MILLIS;

/// Captures tracing event messages emitted on the current test runtime so replay assertions can
/// prove the executor never re-entered worktree provisioning or session start.
#[derive(Clone, Default)]
struct ExecutionLogRecorder {
    messages: Arc<Mutex<Vec<String>>>,
}

impl ExecutionLogRecorder {
    /// Returns every recorded message whose text mentions scheduled-run execution attempts.
    fn execution_attempt_messages(&self) -> Vec<String> {
        self.messages
            .lock()
            .expect("lock recorded messages")
            .iter()
            .filter(|message| {
                message.contains("scheduled run worktree creation failed")
                    || message.contains("scheduled run session start failed")
            })
            .cloned()
            .collect()
    }
}

struct MessageVisitor {
    message: Option<String>,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for ExecutionLogRecorder {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = MessageVisitor { message: None };
        event.record(&mut visitor);
        if let Some(message) = visitor.message {
            self.messages
                .lock()
                .expect("lock recorded messages")
                .push(message);
        }
    }
}

/// Runs one async runtime integration test on a current-thread runtime with scoped TRACE logging.
fn run_integration<F, Fut>(test: F)
where
    F: FnOnce(ExecutionLogRecorder) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let recorder = ExecutionLogRecorder::default();
    ora_logging::with_recorded_trace_logging(recorder.clone(), || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread test runtime")
            .block_on(test(recorder));
    });
}

/// Creates a Git repository with one initial commit and returns the scaffold plus its HEAD branch.
fn create_seeded_git_repo(name: &str) -> (GitTestScaffold, String) {
    let scaffold = GitTestScaffold::new(name).expect("create Git test scaffold");
    scaffold
        .write_file(scaffold.repo_path(), "README.md", "seed\n")
        .expect("write seed file");
    scaffold
        .stage_all_and_commit("initial")
        .expect("create seed commit");
    let output = Command::new("git")
        .current_dir(scaffold.repo_path())
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .expect("read HEAD branch");
    assert!(output.status.success(), "git rev-parse HEAD should succeed");
    let branch = String::from_utf8(output.stdout)
        .expect("utf8 branch name")
        .trim()
        .to_string();
    (scaffold, branch)
}

/// Inserts an enabled, approved local hourly task directly into the backend's disk SQLite so
/// runtime scheduling and recovery can be exercised without an installed agent plugin.
fn insert_approved_hourly_task(
    app_data_directory: &Path,
    task_id: &str,
    project_id: &str,
    base_branch: &str,
    interval_hours: u16,
    anchor_at: i64,
    prompt: &str,
) -> ScheduledTask {
    let pool = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(app_data_directory.join("ora.sqlite3")),
            &default_migration_catalog().expect("migration catalog"),
        )
        .expect("open backend sqlite pool");
    let mut task = ScheduledTask::new(
        ScheduledTaskId::new(task_id),
        "Runtime replay test",
        /*enabled*/ true,
        ScheduledTaskSchedule::every_hours(interval_hours).expect("hourly schedule"),
        ScheduledTaskExecutionLocation::Local,
        ProjectId::new(project_id),
        AgentRef::parse("ora/missing-test-agent").expect("agent ref"),
        Some("default".to_string()),
        prompt,
        Some(ScheduledTaskApproval::full_auto_in_worktree(anchor_at)),
        AuditFields::new(anchor_at, anchor_at, /*is_deleted*/ false),
    )
    .expect("construct approved task");
    task.reanchor_on_enable(anchor_at);
    task.freeze_worktree_base_branch(base_branch);
    SqliteScheduledTaskRepository::new(pool)
        .create_scheduled_task(task.clone())
        .expect("persist scheduled task");
    task
}

/// Updates the persisted task prompt and revision in the backend's disk SQLite.
fn update_task_prompt(app_data_directory: &Path, task: &mut ScheduledTask, prompt: &str, now: i64) {
    let pool = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(app_data_directory.join("ora.sqlite3")),
            &default_migration_catalog().expect("migration catalog"),
        )
        .expect("open backend sqlite pool");
    let expected_updated_at = task.audit_fields.updated_at;
    task.prompt = prompt.to_string();
    task.revision += 1;
    task.audit_fields.updated_at = now;
    SqliteScheduledTaskRepository::new(pool)
        .update_scheduled_task(task.clone(), expected_updated_at)
        .expect("update scheduled task");
}

/// Drains every `AppEvent::ScheduledTask` currently buffered on `stream`.
async fn drain_scheduled_events(
    stream: &mut crate::agent_runtime::SessionEventStream<AppEvent>,
) -> Vec<ScheduledTaskEvent> {
    let mut collected = Vec::new();
    while let Ok(Some(Ok(event))) =
        tokio::time::timeout(Duration::from_millis(20), stream.recv()).await
    {
        if let AppEvent::ScheduledTask(scheduled) = event {
            collected.push(scheduled);
        }
    }
    collected
}

#[test]
fn replay_in_same_runtime_and_after_backend_reopen_does_not_reexecute_occurrence() {
    run_integration(|recorder| async move {
        let temporary = TempDir::new().expect("create backend temp root");
        let app_data = temporary.path().join("app-data");
        let home = temporary.path().join("home");
        let (scaffold, branch) = create_seeded_git_repo("scheduled-replay-reopen");

        let backend = Backend::open(backend_paths(&app_data, &home)).expect("open first backend");
        let project_id = backend
            .projects()
            .create(CreateProjectRequest {
                name: "Scheduled replay repo".to_string(),
                main_workspace_path: scaffold.repo_path().to_string_lossy().into_owned(),
            })
            .expect("create project")
            .project
            .id;

        let now = SystemClock.now_timestamp_millis();
        // Anchor 62 minutes ago so the due hourly occurrence sits 2 minutes ago, inside the
        // 10-minute lateness window both during initial execution and when the backend reopens.
        let anchor_at = now - HOUR_MILLIS - 2 * MINUTE_MILLIS;
        let scheduled_at = anchor_at + HOUR_MILLIS;
        let mut task = insert_approved_hourly_task(
            &app_data,
            "scheduled-task-replay",
            &project_id,
            &branch,
            /*interval_hours*/ 1,
            anchor_at,
            "Revision 1 prompt",
        );

        let mut events = backend.app_events().subscribe();
        Arc::clone(&backend.scheduled_tasks().runtime)
            .trigger(task.id.clone(), scheduled_at)
            .await;

        let initial_history = backend
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: task.id.to_string(),
            })
            .expect("list history after first trigger")
            .entries;
        assert_eq!(initial_history.len(), 1);
        let first_run_id = match &initial_history[0] {
            ScheduledTaskHistoryEntry::Run {
                id,
                scheduled_at: recorded_at,
                revision,
                status,
                failure_reason,
                ..
            } => {
                assert_eq!(*recorded_at, scheduled_at);
                assert_eq!(*revision, 1);
                assert_eq!(*status, ScheduledRunStatus::Failed);
                assert_eq!(
                    *failure_reason,
                    Some(ScheduledRunFailureReason::TargetUnavailable)
                );
                id.clone()
            }
            other => panic!("expected first trigger to admit a run, got {other:?}"),
        };
        assert_eq!(
            drain_scheduled_events(&mut events).await,
            vec![ScheduledTaskEvent::RunFinished {
                task_id: task.id.to_string(),
                run_id: first_run_id,
                status: ScheduledRunStatus::Failed,
                failure_reason: Some(ScheduledRunFailureReason::TargetUnavailable),
            }]
        );
        // Janitor discarded the clean worktree after the first run reached a terminal state.
        assert_eq!(
            backend
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after first run")
                .tasks,
            Vec::new()
        );
        assert_eq!(
            recorder.execution_attempt_messages(),
            vec!["scheduled run session start failed".to_string()]
        );

        // Mutate the task definition to revision 2, then replay the exact same occurrence inside
        // the same runtime. Replay must keep the original run and skip target execution.
        update_task_prompt(&app_data, &mut task, "Revision 2 prompt", now + 1);
        Arc::clone(&backend.scheduled_tasks().runtime)
            .trigger(task.id.clone(), scheduled_at)
            .await;

        assert_eq!(
            backend
                .scheduled_tasks()
                .list_history(ListScheduledTaskHistoryRequest {
                    task_id: task.id.to_string(),
                })
                .expect("list history after in-process replay")
                .entries,
            initial_history
        );
        assert_eq!(
            backend
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after in-process replay")
                .tasks,
            Vec::new()
        );
        assert_eq!(drain_scheduled_events(&mut events).await, Vec::new());
        assert_eq!(
            recorder.execution_attempt_messages(),
            vec!["scheduled run session start failed".to_string()]
        );

        // Drop the entire backend (closing the SQLite pool, scheduler, and runtime) and reopen
        // against the same disk database to simulate a Desktop restart.
        drop(events);
        drop(backend);

        let reopened = Backend::open(backend_paths(&app_data, &home)).expect("reopen backend");
        let mut reopened_events = reopened.app_events().subscribe();
        // Let startup recovery's queued live trigger (for the still-in-window occurrence) run.
        tokio::time::sleep(Duration::from_millis(50)).await;
        Arc::clone(&reopened.scheduled_tasks().runtime)
            .trigger(task.id.clone(), scheduled_at)
            .await;

        assert_eq!(
            reopened
                .scheduled_tasks()
                .list_history(ListScheduledTaskHistoryRequest {
                    task_id: task.id.to_string(),
                })
                .expect("list history after backend reopen")
                .entries,
            initial_history
        );
        assert_eq!(
            reopened
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after backend reopen")
                .tasks,
            Vec::new()
        );
        assert_eq!(
            drain_scheduled_events(&mut reopened_events).await,
            Vec::new()
        );
        assert_eq!(
            recorder.execution_attempt_messages(),
            vec!["scheduled run session start failed".to_string()]
        );
    });
}

#[test]
fn offline_recovery_on_backend_reopen_records_only_latest_expired_missed_without_executing() {
    run_integration(|recorder| async move {
        let temporary = TempDir::new().expect("create backend temp root");
        let app_data = temporary.path().join("app-data");
        let home = temporary.path().join("home");
        let (scaffold, branch) = create_seeded_git_repo("scheduled-offline-recovery");

        let backend = Backend::open(backend_paths(&app_data, &home)).expect("open seed backend");
        let project_id = backend
            .projects()
            .create(CreateProjectRequest {
                name: "Offline recovery repo".to_string(),
                main_workspace_path: scaffold.repo_path().to_string_lossy().into_owned(),
            })
            .expect("create project")
            .project
            .id;

        let now = SystemClock.now_timestamp_millis();
        // Anchor 5 hours ago on a 2-hour schedule: both `now - 3h` and `now - 1h` expired outside
        // the 10-minute lateness window, and no live occurrence is due.
        let anchor_at = now - 5 * HOUR_MILLIS;
        let expected_latest_expired = anchor_at + 4 * HOUR_MILLIS;
        let task = insert_approved_hourly_task(
            &app_data,
            "scheduled-task-offline",
            &project_id,
            &branch,
            /*interval_hours*/ 2,
            anchor_at,
            "Run while offline",
        );
        drop(backend);

        let recovered = Backend::open(backend_paths(&app_data, &home)).expect("reopen backend");
        // Allow any erroneously queued recovery work to surface if recovery were broken.
        tokio::time::sleep(Duration::from_millis(50)).await;

        let history = recovered
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: task.id.to_string(),
            })
            .expect("list history after offline recovery")
            .entries;
        assert_eq!(history.len(), 1);
        match &history[0] {
            ScheduledTaskHistoryEntry::Missed {
                scheduled_at,
                reason,
                ..
            } => {
                assert_eq!(*scheduled_at, expected_latest_expired);
                assert_eq!(*reason, ScheduledMissReason::AppNotRunning);
            }
            other => panic!("expected a single bounded offline miss, got {other:?}"),
        }
        assert_eq!(
            recovered
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after offline recovery")
                .tasks,
            Vec::new()
        );

        // Reopening a second time must keep the exact same bounded miss without executing or
        // adding duplicate history entries.
        drop(recovered);
        let reopened_again =
            Backend::open(backend_paths(&app_data, &home)).expect("reopen backend again");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            reopened_again
                .scheduled_tasks()
                .list_history(ListScheduledTaskHistoryRequest {
                    task_id: task.id.to_string(),
                })
                .expect("list history after second reopen")
                .entries,
            history
        );
        assert_eq!(
            reopened_again
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after second reopen")
                .tasks,
            Vec::new()
        );
        assert_eq!(recorder.execution_attempt_messages(), Vec::<String>::new());
    });
}
