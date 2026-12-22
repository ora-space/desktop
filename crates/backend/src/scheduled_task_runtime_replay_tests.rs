//! Runtime integration tests for scheduled-task occurrence replay and offline recovery across
//! process-isolated `Backend::open` restarts.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::Backend;
use crate::clock::SystemClock;
use crate::test_backend::backend_paths;
use ora_application::{Clock, ScheduledTaskHistoryRepository, ScheduledTaskRepository};
use ora_contracts::{
    AppEvent, CreateProjectRequest, ListScheduledTaskHistoryRequest, ListTasksRequest,
    ScheduledMissReason, ScheduledRunFailureReason, ScheduledRunStatus, ScheduledTaskEvent,
    ScheduledTaskHistoryEntry,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, SqliteScheduledRunRepository,
    SqliteScheduledTaskRepository, default_migration_catalog,
};
use ora_domain::{
    AgentRef, AuditFields, ProjectId, ScheduledRun, ScheduledTask, ScheduledTaskApproval,
    ScheduledTaskExecutionLocation, ScheduledTaskHistoryEntry as DomainScheduledTaskHistoryEntry,
    ScheduledTaskId, ScheduledTaskSchedule,
};
use ora_test_support::GitTestScaffold;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;

const MINUTE_MILLIS: i64 = 60_000;
const HOUR_MILLIS: i64 = 60 * MINUTE_MILLIS;

const CHILD_PHASE_ENV: &str = "ORA_TEST_SCHEDULED_REPLAY_PHASE";
const PARENT_PID_ENV: &str = "ORA_TEST_SCHEDULED_PARENT_PID";
const PHASE_COMPLETE_PREFIX: &str = "PHASE-COMPLETE ";
const APP_DATA_ENV: &str = "ORA_TEST_SCHEDULED_APP_DATA";
const HOME_DIR_ENV: &str = "ORA_TEST_SCHEDULED_HOME_DIR";
const REPO_PATH_ENV: &str = "ORA_TEST_SCHEDULED_REPO_PATH";
const BASE_BRANCH_ENV: &str = "ORA_TEST_SCHEDULED_BASE_BRANCH";
const ANCHOR_AT_ENV: &str = "ORA_TEST_SCHEDULED_ANCHOR_AT";
const SCHEDULED_AT_ENV: &str = "ORA_TEST_SCHEDULED_AT";
const NOW_ENV: &str = "ORA_TEST_SCHEDULED_NOW";

const REPLAY_TASK_ID: &str = "scheduled-task-replay";
const OFFLINE_TASK_ID: &str = "scheduled-task-offline";
const REVISION_1_PROMPT: &str = "Revision 1 prompt";
const REVISION_2_PROMPT: &str = "Revision 2 prompt";

/// One structured tracing event captured on the current child test runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedLogEvent {
    message: String,
    task_id: Option<String>,
    scheduled_at: Option<i64>,
}

/// Captures tracing events emitted on the current test runtime so assertions can prove both that
/// startup recovery's live trigger ran and that the executor never re-entered worktree
/// provisioning or session start.
#[derive(Clone, Default)]
struct ExecutionLogRecorder {
    events: Arc<Mutex<Vec<RecordedLogEvent>>>,
}

impl ExecutionLogRecorder {
    /// Returns every recorded message whose text mentions scheduled-run execution attempts.
    fn execution_attempt_messages(&self) -> Vec<String> {
        self.events
            .lock()
            .expect("lock recorded events")
            .iter()
            .filter(|event| {
                event
                    .message
                    .contains("scheduled run worktree creation failed")
                    || event.message.contains("scheduled run session start failed")
            })
            .map(|event| event.message.clone())
            .collect()
    }

    /// Counts how many times `trigger` resolved an existing run for `(task_id, scheduled_at)`.
    fn replay_skipped_run_count(&self, task_id: &str, scheduled_at: i64) -> usize {
        self.events
            .lock()
            .expect("lock recorded events")
            .iter()
            .filter(|event| {
                event.message == "scheduled task occurrence replay skipped existing run"
                    && event.task_id.as_deref() == Some(task_id)
                    && event.scheduled_at == Some(scheduled_at)
            })
            .count()
    }

    /// Waits up to `timeout` for `replay_skipped_run_count` to reach at least `expected_count`.
    async fn wait_for_replay_skipped_run(
        &self,
        task_id: &str,
        scheduled_at: i64,
        expected_count: usize,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.replay_skipped_run_count(task_id, scheduled_at) >= expected_count {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

struct EventVisitor {
    message: Option<String>,
    task_id: Option<String>,
    scheduled_at: Option<i64>,
}

impl Visit for EventVisitor {
    fn record_i64(&mut self, field: &Field, value: i64) {
        if field.name() == "scheduled_at" {
            self.scheduled_at = Some(value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message = Some(format!("{value:?}")),
            "task_id" => self.task_id = Some(format!("{value:?}")),
            _ => {}
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = Some(value.to_string()),
            "task_id" => self.task_id = Some(value.to_string()),
            _ => {}
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for ExecutionLogRecorder {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut visitor = EventVisitor {
            message: None,
            task_id: None,
            scheduled_at: None,
        };
        event.record(&mut visitor);
        if let Some(message) = visitor.message {
            self.events
                .lock()
                .expect("lock recorded events")
                .push(RecordedLogEvent {
                    message,
                    task_id: visitor.task_id,
                    scheduled_at: visitor.scheduled_at,
                });
        }
    }
}

/// Runs one async runtime integration phase on a current-thread runtime with scoped TRACE logging.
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

/// Runs one isolated phase of `test_fn` in a fresh child OS process so the previous process
/// completely exits (closing SQLite connections, scheduler jobs, runtime references, and
/// background workers) before the next `Backend::open`.
fn run_child_phase(test_fn: &str, phase: &str, envs: &[(&str, &str)]) {
    let full_name = format!("{}::{test_fn}", module_path!());
    let filter = full_name
        .split_once("::")
        .expect("crate-qualified test name")
        .1;
    let mut command = Command::new(std::env::current_exe().expect("locate current test binary"));
    command
        .args(["--exact", filter, "--nocapture"])
        .env(CHILD_PHASE_ENV, phase)
        .env(PARENT_PID_ENV, std::process::id().to_string());
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("spawn child test phase");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let completion_marker = format!("{PHASE_COMPLETE_PREFIX}{phase}");
    assert!(
        output.status.success()
            && stdout.contains("1 passed")
            && stdout.contains(&completion_marker),
        "child phase `{phase}` failed (status: {:?})\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        output.status
    );
}

fn assert_child_process_isolated(phase: &str) {
    let parent_pid: u32 = required_env_string(PARENT_PID_ENV)
        .parse()
        .expect("parse parent pid");
    assert_ne!(
        std::process::id(),
        parent_pid,
        "child phase `{phase}` must run in a separate OS process from parent pid {parent_pid}"
    );
}

fn required_env_path(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("missing env {key}")))
}

fn required_env_string(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("missing env {key}"))
}

fn required_env_i64(key: &str) -> i64 {
    required_env_string(key)
        .parse::<i64>()
        .unwrap_or_else(|error| panic!("invalid i64 env {key}: {error}"))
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

/// Reads the persisted `ScheduledRun` for `(task_id, scheduled_at)` directly from disk SQLite so
/// assertions can inspect frozen snapshot fields such as `prompt` that are not projected onto the
/// summary history contract.
fn load_persisted_run(app_data_directory: &Path, task_id: &str, scheduled_at: i64) -> ScheduledRun {
    let pool = DatabaseBootstrapper::system()
        .bootstrap_repository_pool(
            &DatabaseLocation::path(app_data_directory.join("ora.sqlite3")),
            &default_migration_catalog().expect("migration catalog"),
        )
        .expect("open backend sqlite pool");
    let entries = SqliteScheduledRunRepository::new(pool)
        .list_scheduled_task_history(&ScheduledTaskId::new(task_id))
        .expect("load persisted scheduled task history");
    entries
        .into_iter()
        .find_map(|entry| match entry {
            DomainScheduledTaskHistoryEntry::Run(run)
                if run.occurrence.scheduled_at == scheduled_at =>
            {
                Some(*run)
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("expected persisted run for task `{task_id}` at `{scheduled_at}`")
        })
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

/// Asserts the single persisted history entry matches the original failed revision-1 run.
fn assert_single_original_run_history(
    entries: &[ScheduledTaskHistoryEntry],
    expected_run_id: &str,
    scheduled_at: i64,
) {
    assert_eq!(entries.len(), 1);
    match &entries[0] {
        ScheduledTaskHistoryEntry::Run {
            id,
            scheduled_at: recorded_at,
            revision,
            status,
            failure_reason,
            ..
        } => {
            assert_eq!(id, expected_run_id);
            assert_eq!(*recorded_at, scheduled_at);
            assert_eq!(*revision, 1);
            assert_eq!(*status, ScheduledRunStatus::Failed);
            assert_eq!(
                *failure_reason,
                Some(ScheduledRunFailureReason::TargetUnavailable)
            );
        }
        other => panic!("expected the single original run entry, got {other:?}"),
    }
}

/// Phase 1 of the replay test: open the first `Backend`, run the initial due occurrence at
/// revision 1, mutate the task to revision 2, and replay the exact same occurrence in-process.
fn replay_phase_initial_and_in_process() {
    run_integration(|recorder| async move {
        let app_data = required_env_path(APP_DATA_ENV);
        let home = required_env_path(HOME_DIR_ENV);
        let repo_path = required_env_string(REPO_PATH_ENV);
        let branch = required_env_string(BASE_BRANCH_ENV);
        let anchor_at = required_env_i64(ANCHOR_AT_ENV);
        let scheduled_at = required_env_i64(SCHEDULED_AT_ENV);
        let now = required_env_i64(NOW_ENV);

        let backend = Backend::open(backend_paths(&app_data, &home)).expect("open first backend");
        let project_id = backend
            .projects()
            .create(CreateProjectRequest {
                name: "Scheduled replay repo".to_string(),
                main_workspace_path: repo_path,
            })
            .expect("create project")
            .project
            .id;

        let mut task = insert_approved_hourly_task(
            &app_data,
            REPLAY_TASK_ID,
            &project_id,
            &branch,
            /*interval_hours*/ 1,
            anchor_at,
            REVISION_1_PROMPT,
        );

        let mut events = backend.app_events().subscribe();
        let installation = backend
            .try_install_update(&backend.update_impact())
            .expect("acquire installation admission before occurrence");
        let mut trigger = Box::pin(
            Arc::clone(&backend.scheduled_tasks().runtime).trigger(task.id.clone(), scheduled_at),
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut trigger)
                .await
                .is_err(),
            "the due occurrence must wait for installation admission to be released"
        );
        assert!(
            backend
                .scheduled_tasks()
                .list_history(ListScheduledTaskHistoryRequest {
                    task_id: task.id.to_string(),
                })
                .expect("history while installation owns admission")
                .entries
                .is_empty(),
            "installation admission must prevent persisted occurrence acceptance"
        );
        drop(installation);
        trigger.await;

        let initial_history = backend
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: task.id.to_string(),
            })
            .expect("list history after first trigger")
            .entries;
        assert_eq!(initial_history.len(), 1);
        let first_run_id = match &initial_history[0] {
            ScheduledTaskHistoryEntry::Run { id, .. } => id.clone(),
            other => panic!("expected first trigger to admit a run, got {other:?}"),
        };
        assert_single_original_run_history(&initial_history, &first_run_id, scheduled_at);

        let persisted_after_first = load_persisted_run(&app_data, REPLAY_TASK_ID, scheduled_at);
        assert_eq!(persisted_after_first.id.as_ref(), first_run_id);
        assert_eq!(persisted_after_first.snapshot.revision, 1);
        assert_eq!(persisted_after_first.snapshot.prompt, REVISION_1_PROMPT);

        assert_eq!(
            drain_scheduled_events(&mut events).await,
            vec![ScheduledTaskEvent::RunFinished {
                task_id: task.id.to_string(),
                run_id: first_run_id.clone(),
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
        // the same runtime. Replay must keep the original run and frozen snapshot, and skip target
        // execution.
        update_task_prompt(&app_data, &mut task, REVISION_2_PROMPT, now + 1);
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
        let persisted_after_in_process_replay =
            load_persisted_run(&app_data, REPLAY_TASK_ID, scheduled_at);
        assert_eq!(persisted_after_in_process_replay.id.as_ref(), first_run_id);
        assert_eq!(persisted_after_in_process_replay.snapshot.revision, 1);
        assert_eq!(
            persisted_after_in_process_replay.snapshot.prompt,
            REVISION_1_PROMPT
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
        assert_eq!(
            recorder.replay_skipped_run_count(REPLAY_TASK_ID, scheduled_at),
            1
        );
    });
}

/// Phase 2 of the replay test: run in a fresh OS process after the first process exited, open
/// `Backend` against the same disk database, prove startup recovery's queued live trigger actually
/// executes and skips re-execution, then run an explicit manual replay as a separate step.
fn replay_phase_reopen_and_replay() {
    run_integration(|recorder| async move {
        let app_data = required_env_path(APP_DATA_ENV);
        let home = required_env_path(HOME_DIR_ENV);
        let scheduled_at = required_env_i64(SCHEDULED_AT_ENV);

        let before_reopen = load_persisted_run(&app_data, REPLAY_TASK_ID, scheduled_at);
        let first_run_id = before_reopen.id.to_string();
        assert_eq!(before_reopen.snapshot.revision, 1);
        assert_eq!(before_reopen.snapshot.prompt, REVISION_1_PROMPT);

        let reopened = Backend::open(backend_paths(&app_data, &home)).expect("reopen backend");
        let mut reopened_events = reopened.app_events().subscribe();

        // Step 1: wait for startup recovery's queued live trigger (for the still-in-window
        // occurrence) to actually execute and resolve the existing run without re-executing it.
        assert!(
            recorder
                .wait_for_replay_skipped_run(
                    REPLAY_TASK_ID,
                    scheduled_at,
                    1,
                    Duration::from_secs(5),
                )
                .await,
            "expected startup recovery to execute the queued live trigger for the in-window occurrence"
        );
        assert_eq!(
            recorder.replay_skipped_run_count(REPLAY_TASK_ID, scheduled_at),
            1
        );
        let history_after_recovery = reopened
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: REPLAY_TASK_ID.to_string(),
            })
            .expect("list history after startup recovery live trigger")
            .entries;
        assert_single_original_run_history(&history_after_recovery, &first_run_id, scheduled_at);
        let persisted_after_recovery = load_persisted_run(&app_data, REPLAY_TASK_ID, scheduled_at);
        assert_eq!(persisted_after_recovery.id.as_ref(), first_run_id);
        assert_eq!(persisted_after_recovery.snapshot.revision, 1);
        assert_eq!(persisted_after_recovery.snapshot.prompt, REVISION_1_PROMPT);
        assert_eq!(
            reopened
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after startup recovery live trigger")
                .tasks,
            Vec::new()
        );
        assert_eq!(
            drain_scheduled_events(&mut reopened_events).await,
            Vec::new()
        );
        assert_eq!(recorder.execution_attempt_messages(), Vec::<String>::new());

        // Step 2: explicitly replay the same occurrence in the reopened process and confirm it
        // again resolves the existing run without re-executing or mutating the frozen snapshot.
        Arc::clone(&reopened.scheduled_tasks().runtime)
            .trigger(ScheduledTaskId::new(REPLAY_TASK_ID), scheduled_at)
            .await;

        assert_eq!(
            recorder.replay_skipped_run_count(REPLAY_TASK_ID, scheduled_at),
            2
        );
        let history_after_manual_replay = reopened
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: REPLAY_TASK_ID.to_string(),
            })
            .expect("list history after post-reopen manual replay")
            .entries;
        assert_single_original_run_history(
            &history_after_manual_replay,
            &first_run_id,
            scheduled_at,
        );
        let persisted_after_manual_replay =
            load_persisted_run(&app_data, REPLAY_TASK_ID, scheduled_at);
        assert_eq!(persisted_after_manual_replay.id.as_ref(), first_run_id);
        assert_eq!(persisted_after_manual_replay.snapshot.revision, 1);
        assert_eq!(
            persisted_after_manual_replay.snapshot.prompt,
            REVISION_1_PROMPT
        );
        assert_eq!(
            reopened
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after post-reopen manual replay")
                .tasks,
            Vec::new()
        );
        assert_eq!(
            drain_scheduled_events(&mut reopened_events).await,
            Vec::new()
        );
        assert_eq!(recorder.execution_attempt_messages(), Vec::<String>::new());
    });
}

#[test]
fn replay_in_same_runtime_and_after_backend_reopen_does_not_reexecute_occurrence() {
    if let Ok(phase) = std::env::var(CHILD_PHASE_ENV) {
        assert_child_process_isolated(&phase);
        match phase.as_str() {
            "initial_and_in_process_replay" => replay_phase_initial_and_in_process(),
            "reopen_and_replay" => replay_phase_reopen_and_replay(),
            other => panic!("unknown replay test phase `{other}`"),
        }
        println!("{PHASE_COMPLETE_PREFIX}{phase}");
        return;
    }

    let temporary = TempDir::new().expect("create backend temp root");
    let app_data = temporary.path().join("app-data");
    let home = temporary.path().join("home");
    let (scaffold, branch) = create_seeded_git_repo("scheduled-replay-reopen");

    let now = SystemClock.now_timestamp_millis();
    // Anchor 62 minutes ago so the due hourly occurrence sits 2 minutes ago, inside the
    // 10-minute lateness window both during initial execution and when the next process reopens
    // the backend.
    let anchor_at = now - HOUR_MILLIS - 2 * MINUTE_MILLIS;
    let scheduled_at = anchor_at + HOUR_MILLIS;

    let app_data_str = app_data.to_string_lossy().into_owned();
    let home_str = home.to_string_lossy().into_owned();
    let repo_path_str = scaffold.repo_path().to_string_lossy().into_owned();
    let anchor_at_str = anchor_at.to_string();
    let scheduled_at_str = scheduled_at.to_string();
    let now_str = now.to_string();

    run_child_phase(
        "replay_in_same_runtime_and_after_backend_reopen_does_not_reexecute_occurrence",
        "initial_and_in_process_replay",
        &[
            (APP_DATA_ENV, &app_data_str),
            (HOME_DIR_ENV, &home_str),
            (REPO_PATH_ENV, &repo_path_str),
            (BASE_BRANCH_ENV, &branch),
            (ANCHOR_AT_ENV, &anchor_at_str),
            (SCHEDULED_AT_ENV, &scheduled_at_str),
            (NOW_ENV, &now_str),
        ],
    );

    // The first process has exited completely, releasing all SQLite connections, scheduler jobs,
    // runtime references, and background workers before the reopened process starts.
    run_child_phase(
        "replay_in_same_runtime_and_after_backend_reopen_does_not_reexecute_occurrence",
        "reopen_and_replay",
        &[
            (APP_DATA_ENV, &app_data_str),
            (HOME_DIR_ENV, &home_str),
            (SCHEDULED_AT_ENV, &scheduled_at_str),
        ],
    );
}

/// Phase 1 of the offline-recovery test: seed the project and a 2-hour task anchored 5 hours ago
/// in an isolated process so the process exits before startup recovery runs.
fn offline_phase_seed() {
    run_integration(|_recorder| async move {
        let app_data = required_env_path(APP_DATA_ENV);
        let home = required_env_path(HOME_DIR_ENV);
        let repo_path = required_env_string(REPO_PATH_ENV);
        let branch = required_env_string(BASE_BRANCH_ENV);
        let anchor_at = required_env_i64(ANCHOR_AT_ENV);

        let backend = Backend::open(backend_paths(&app_data, &home)).expect("open seed backend");
        let project_id = backend
            .projects()
            .create(CreateProjectRequest {
                name: "Offline recovery repo".to_string(),
                main_workspace_path: repo_path,
            })
            .expect("create project")
            .project
            .id;

        insert_approved_hourly_task(
            &app_data,
            OFFLINE_TASK_ID,
            &project_id,
            &branch,
            /*interval_hours*/ 2,
            anchor_at,
            "Run while offline",
        );
    });
}

/// Phase 2 / 3 of the offline-recovery test: open `Backend` in a fresh OS process and assert
/// startup recovery records only the single latest expired `app_not_running` miss without
/// executing any expired occurrence or creating worktrees. Persists the full history from
/// `first_reopen` next to `app_data` and asserts `second_reopen` returns the exact same history
/// (including `observed_at` and entry identity).
fn offline_phase_reopen_and_verify(phase: &str) {
    let phase = phase.to_string();
    run_integration(|recorder| async move {
        let app_data = required_env_path(APP_DATA_ENV);
        let home = required_env_path(HOME_DIR_ENV);
        let expected_latest_expired = required_env_i64(SCHEDULED_AT_ENV);

        let recovered = Backend::open(backend_paths(&app_data, &home)).expect("reopen backend");
        // Allow any erroneously queued recovery work to surface if recovery were broken.
        tokio::time::sleep(Duration::from_millis(50)).await;

        let history = recovered
            .scheduled_tasks()
            .list_history(ListScheduledTaskHistoryRequest {
                task_id: OFFLINE_TASK_ID.to_string(),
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
        let first_history_path = app_data.with_file_name("first-offline-recovery-history.json");
        match phase.as_str() {
            "first_reopen" => {
                std::fs::write(
                    &first_history_path,
                    serde_json::to_vec(&history).expect("serialize first recovery history"),
                )
                .expect("save first recovery history");
            }
            "second_reopen" => {
                let first_history: Vec<ScheduledTaskHistoryEntry> = serde_json::from_slice(
                    &std::fs::read(&first_history_path).expect("read first recovery history"),
                )
                .expect("deserialize first recovery history");
                assert_eq!(history, first_history);
            }
            other => panic!("unknown offline-recovery reopen phase `{other}`"),
        }
        assert_eq!(
            recovered
                .tasks()
                .list(ListTasksRequest {})
                .expect("list tasks after offline recovery")
                .tasks,
            Vec::new()
        );
        assert_eq!(recorder.execution_attempt_messages(), Vec::<String>::new());
    });
}

#[test]
fn offline_recovery_on_backend_reopen_records_only_latest_expired_missed_without_executing() {
    if let Ok(phase) = std::env::var(CHILD_PHASE_ENV) {
        assert_child_process_isolated(&phase);
        match phase.as_str() {
            "seed" => offline_phase_seed(),
            "first_reopen" | "second_reopen" => offline_phase_reopen_and_verify(&phase),
            other => panic!("unknown offline-recovery test phase `{other}`"),
        }
        println!("{PHASE_COMPLETE_PREFIX}{phase}");
        return;
    }

    let temporary = TempDir::new().expect("create backend temp root");
    let app_data = temporary.path().join("app-data");
    let home = temporary.path().join("home");
    let (scaffold, branch) = create_seeded_git_repo("scheduled-offline-recovery");

    let now = SystemClock.now_timestamp_millis();
    // Anchor 5 hours ago on a 2-hour schedule: both `now - 3h` and `now - 1h` expired outside
    // the 10-minute lateness window, and no live occurrence is due.
    let anchor_at = now - 5 * HOUR_MILLIS;
    let expected_latest_expired = anchor_at + 4 * HOUR_MILLIS;

    let app_data_str = app_data.to_string_lossy().into_owned();
    let home_str = home.to_string_lossy().into_owned();
    let repo_path_str = scaffold.repo_path().to_string_lossy().into_owned();
    let anchor_at_str = anchor_at.to_string();
    let expected_latest_expired_str = expected_latest_expired.to_string();

    run_child_phase(
        "offline_recovery_on_backend_reopen_records_only_latest_expired_missed_without_executing",
        "seed",
        &[
            (APP_DATA_ENV, &app_data_str),
            (HOME_DIR_ENV, &home_str),
            (REPO_PATH_ENV, &repo_path_str),
            (BASE_BRANCH_ENV, &branch),
            (ANCHOR_AT_ENV, &anchor_at_str),
        ],
    );

    // First process-isolated restart: records only the single latest expired miss.
    run_child_phase(
        "offline_recovery_on_backend_reopen_records_only_latest_expired_missed_without_executing",
        "first_reopen",
        &[
            (APP_DATA_ENV, &app_data_str),
            (HOME_DIR_ENV, &home_str),
            (SCHEDULED_AT_ENV, &expected_latest_expired_str),
        ],
    );

    // Second process-isolated restart: keeps the exact same bounded miss idempotently.
    run_child_phase(
        "offline_recovery_on_backend_reopen_records_only_latest_expired_missed_without_executing",
        "second_reopen",
        &[
            (APP_DATA_ENV, &app_data_str),
            (HOME_DIR_ENV, &home_str),
            (SCHEDULED_AT_ENV, &expected_latest_expired_str),
        ],
    );
}
