//! Observes actual repository, provider and (on Linux) workspace/history accesses around GetWorkflowRun.

use super::direct_evidence::start_blocked;
use super::*;
use ora_db::RepositoryPool;
use pretty_assertions::assert_eq;
use std::fs;

/// A genuine SQLite authorizer allows run storage reads and detects attempted catalog access.
fn unexpected_reads(reads: &[(String, String)]) -> Vec<&(String, String)> {
    reads
        .iter()
        .filter(|(table, column)| match table.as_str() {
            "workspaces" => !matches!(column.as_str(), "id" | "project_id"),
            "workflow_runs"
            | "workflows"
            | "workflow_node_runs"
            | "workflow_execution_scopes"
            | "workflow_run_root_scopes" => false,
            _ => true,
        })
        .collect()
}

/// Delimits the synchronous entry point with file markers visible to the external syscall tracer.
fn mark(root: &Path, name: &str) -> io::Result<()> {
    fs::write(root.join(name), [])
}

/// Reads each provider journal without masking unexpected I/O failures.
fn journal(package: &Path, name: &str) -> io::Result<Vec<u8>> {
    match fs::read(package.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        result => result,
    }
}

/// Exercises the actual parked and completed run through the same public entry point.
fn exercise_get_io() -> TestResult {
    current_thread_runtime()?.block_on(async {
        let setup = DesktopTestSetup::new()?;
        let package = install_fake_opencode_plugin(&setup.backend_paths().home_directory)?;
        let backend = open_ready_backend(&setup)?;
        let workspace = seeded_workspace(&setup, &backend)?;
        let run_id = start_blocked(&backend, &workspace)?;
        let parked = wait_for_node(&backend, &run_id, "agent", |node| {
            node.status == WorkflowNodeStatus::Pending
        })
        .await?;
        assert_eq!(payload(&parked)["taskVerdict"]["status"], "failed");
        let get = || {
            backend.workflow_runs().get(GetWorkflowRunRequest {
                run_id: run_id.clone(),
            })
        };
        let journals = || -> io::Result<_> {
            Ok((
                journal(&package, "list_models_calls.txt")?,
                journal(&package, "acp_calls.txt")?,
            ))
        };
        let before = get()?;
        let before_calls = journals()?;
        let runtime = backend.agent_runtime();
        let before_discoveries = runtime.discovery_attempt_count();
        // An already-open descriptor can bypass the path-based open syscalls in the window.
        #[cfg(target_os = "linux")]
        let preopened = fs::File::open(setup.root().join("workspace").join(".git").join("HEAD"))?;
        mark(setup.root(), "ora-probe-blocked-begin")?;
        let (observed, reads) = RepositoryPool::observe_reads(get);
        // Let immediately queued work enter the shared model discovery boundary before sampling.
        tokio::spawn(async { tokio::task::yield_now().await }).await?;
        mark(setup.root(), "ora-probe-blocked-end")?;
        assert_eq!(observed?, before);
        assert!(
            !reads.is_empty(),
            "the genuine repository read must be observable"
        );
        assert_eq!(unexpected_reads(&reads), Vec::<&(String, String)>::new());
        assert_eq!(runtime.discovery_attempt_count(), before_discoveries);
        assert_eq!(journals()?, before_calls);

        // Positive control: insert ignored catalog and filesystem lookups beside the same get.
        // Its result is identical, while both observers must detect those attempted accesses.
        let sessions = setup.backend_paths().app_data_directory.join("sessions");
        let history = ora_history::history_path(
            &sessions,
            parked
                .session_id
                .as_deref()
                .ok_or("missing parked session")?,
        )?;
        mark(setup.root(), "ora-probe-injected-begin")?;
        assert!(!fs::read(&history)?.is_empty());
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::FileExt;
            assert_eq!(preopened.read_at(&mut [0_u8; 1], 0)?, 1);
        }
        let (injected, injected_reads) = RepositoryPool::observe_reads(|| {
            let _ = backend.agents().get(GetAgentRequest {
                agent_id: "absent-probe-agent".into(),
            });
            let _ = fs::read(setup.root().join("workspace").join("absent-probe-file"));
            let _ = fs::read_dir(setup.root().join("workspace"));
            let _ = fs::read(sessions.join("absent-probe-history"));
            get()
        });
        mark(setup.root(), "ora-probe-injected-end")?;
        assert_eq!(injected?, before);
        assert!(
            unexpected_reads(&injected_reads)
                .iter()
                .any(|(table, _)| table == "agents")
        );

        // Queue an ignored discovery that fails before provider contact. The shared counter must
        // still observe the attempt after the scheduler gets a turn; the journal alone cannot.
        let queued_runtime = runtime.clone();
        let queued = tokio::spawn(async move {
            let _ = queued_runtime
                .discover(DiscoverAgentRequest {
                    agent_ref: AGENT_CLI.into(),
                    workspace_id: "absent-probe-workspace".into(),
                    include_commands: false,
                })
                .await;
        });
        assert_eq!(runtime.discovery_attempt_count(), before_discoveries);
        tokio::spawn(async { tokio::task::yield_now().await }).await?;
        assert_eq!(runtime.discovery_attempt_count(), before_discoveries + 1);
        queued.await?;
        assert_eq!(journals()?, before_calls);

        // A successful discovery also reaches the actual provider RPC and writes its journal.
        let discovered = runtime
            .discover(DiscoverAgentRequest {
                agent_ref: AGENT_CLI.into(),
                workspace_id: workspace,
                include_commands: false,
            })
            .await?;
        assert!(!discovered.models.is_empty());
        assert_eq!(runtime.discovery_attempt_count(), before_discoveries + 2);
        let discovery_calls = journal(&package, "list_models_calls.txt")?;
        assert!(discovery_calls.starts_with(&before_calls.0));
        assert_eq!(
            discovery_calls[before_calls.0.len()..]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count(),
            1
        );
        backend
            .workflow_runs()
            .complete_node(CompleteWorkflowNodeRequest {
                run_id: run_id.clone(),
                node_id: "agent".into(),
                node_run_id: Some(parked.id),
                force: true,
                confirm_initial_turn: None,
                confirm_agent_completion: None,
                requester: None,
            })
            .await?;
        let completed = wait_for_run_end(&backend, &run_id).await?;
        assert_eq!(completed.run.status, WorkflowRunStatus::Succeeded);
        let completed_calls = journals()?;
        let completed_discoveries = runtime.discovery_attempt_count();
        mark(setup.root(), "ora-probe-completed-begin")?;
        let (observed, reads) = RepositoryPool::observe_reads(get);
        tokio::spawn(async { tokio::task::yield_now().await }).await?;
        mark(setup.root(), "ora-probe-completed-end")?;
        assert_eq!(observed?, completed);
        assert!(!reads.is_empty());
        assert_eq!(unexpected_reads(&reads), Vec::<&(String, String)>::new());
        assert_eq!(runtime.discovery_attempt_count(), completed_discoveries);
        assert_eq!(journals()?, completed_calls);
        Ok(())
    })
}

/// Runs the public API inside a fresh process traced at the OS boundary on Linux.
#[test]
fn blocked_task_get_reads_only_run_storage() -> TestResult {
    #[cfg(target_os = "linux")]
    if std::env::var_os("ORA_GET_RUN_IO_TRACE").is_some()
        && std::env::var_os("ORA_GET_RUN_IO_TRACE_CHILD").is_none()
    {
        let trace = tempfile::NamedTempFile::new()?;
        let status = std::process::Command::new("strace")
            .args([
                "-f",
                "-yy",
                "-s",
                "4096",
                "-e",
                "trace=%file,read,readv,pread64,preadv,preadv2,getdents64,mmap",
                "-o",
            ])
            .arg(trace.path())
            .arg(std::env::current_exe()?)
            .args(["blocked_task_get_reads_only_run_storage", "--nocapture"])
            .env("ORA_GET_RUN_IO_TRACE_CHILD", "1")
            // Match the resolved paths strace reports for already-open descriptors.
            .env("TMPDIR", std::env::temp_dir().canonicalize()?)
            .status()?;
        assert!(status.success(), "traced GetWorkflowRun fixture failed");
        let log = fs::read_to_string(trace.path())?;
        assert_eq!(
            projection_file_accesses(&log, "blocked")?,
            Vec::<&str>::new()
        );
        assert_eq!(
            projection_file_accesses(&log, "completed")?,
            Vec::<&str>::new()
        );
        let injected = projection_file_accesses(&log, "injected")?;
        assert!(
            injected
                .iter()
                .any(|line| line.contains("absent-probe-file") && line.contains("ENOENT")),
            "ignored failed read was not observed: {injected:?}"
        );
        assert!(
            injected
                .iter()
                .any(|line| line.contains("openat") && line.contains("O_DIRECTORY")),
            "directory read was not observed: {injected:?}"
        );
        assert!(
            injected
                .iter()
                .any(|line| line.contains("pread64") && line.contains("/.git/HEAD")),
            "read through an already-open descriptor was not observed: {injected:?}"
        );
        assert!(
            injected.iter().any(
                |line| line.contains("/app_data/sessions/absent-probe-history")
                    && line.contains("ENOENT")
            ),
            "ignored failed history read was not observed: {injected:?}"
        );
        assert!(
            injected
                .iter()
                .any(|line| line.contains("/app_data/sessions/")
                    && line.contains("openat")
                    && !line.contains("ENOENT")),
            "real parked session history read was not observed: {injected:?}"
        );
        return Ok(());
    }
    exercise_get_io()
}

/// Selects all recorded accesses to this fixture's repository or session history in the window.
#[cfg(target_os = "linux")]
fn projection_file_accesses<'a>(
    log: &'a str,
    window: &str,
) -> Result<Vec<&'a str>, Box<dyn std::error::Error>> {
    let begin = format!("/ora-probe-{window}-begin\"");
    let end = format!("/ora-probe-{window}-end\"");
    let mut lines = log.lines();
    let marker = lines
        .find(|line| line.contains(&begin))
        .ok_or("missing syscall begin marker")?;
    let root = marker
        .split('"')
        .nth(1)
        .and_then(|path| path.split_once(&format!("/ora-probe-{window}-begin")))
        .ok_or("missing fixture root in syscall marker")?
        .0;
    let workspace = format!("{root}/workspace");
    let history = format!("{root}/app_data/sessions");
    let mut accesses = Vec::new();
    for line in lines {
        if line.contains(&end) {
            return Ok(accesses);
        }
        if line.contains(&workspace) || line.contains(&history) {
            accesses.push(line);
        }
    }
    Err("missing syscall end marker".into())
}
