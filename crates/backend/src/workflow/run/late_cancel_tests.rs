//! Public cancellation admission against a controlled, real process tree.

mod combinations;

use super::operations::WorkflowRuns;
use super::script::{
    RawProcessOutput, ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend,
};
use super::test_fixture::{init_git_workspace, run_test, seeded_workflow};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_contracts::{
    CancelWorkflowRunRequest, CreateWorkflowRunRequest, DeleteWorkflowRunRequest,
    GetWorkflowRunRequest, GetWorkflowRunResponse, PreviewRollbackRecoveryRequest, PublicError,
    RestartWorkflowRunRequest, RestoreRollbackRecoveryRequest, ResumeRollbackMode,
    ResumeWorkflowRunRequest, StartWorkflowRunRequest, WorkflowRunCancelTeardown,
    WorkflowRunLocale,
};
use ora_process::{ManagedProcess, ProcessSpawner, ProcessSpec, ProcessStdio, TokioProcessSpawner};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct ControlledAttempt {
    report: oneshot::Sender<()>,
    terminate: oneshot::Sender<()>,
    exited: watch::Receiver<bool>,
}

#[derive(Clone, Copy)]
pub(crate) enum EvidenceDelivery {
    Available,
    Closed,
}

struct LateTreeBackend {
    entered: mpsc::UnboundedSender<ControlledAttempt>,
    delivery: EvidenceDelivery,
}

impl ScriptExecutionBackend for LateTreeBackend {
    /// The only injected behavior is the first stop timeout. Evidence is published after the
    /// same managed process's actual, tree-wide wait succeeds.
    fn execute<'a>(
        &'a self,
        request: ScriptBackendRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<RawProcessOutput, ScriptBackendError>> + Send + 'a>>
    {
        Box::pin(async move {
            let code = r#"
const child = require('child_process').spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)'], {stdio:'ignore'});
child.on('spawn', () => process.stdout.write('ready\n'));
setInterval(()=>{},1000);
"#;
            let spec = ProcessSpec::new(&request.invocation.program)
                .args(["-e", code])
                .cwd(&request.cwd)
                .stdin(ProcessStdio::Null)
                .stdout(ProcessStdio::Piped)
                .stderr(ProcessStdio::Null)
                .kill_tree_on_exit();
            let mut process = TokioProcessSpawner::new().spawn(spec).unwrap();
            let mut ready = BufReader::new(process.take_stdout().unwrap()).lines();
            assert_eq!(
                tokio::time::timeout(TIMEOUT, ready.next_line())
                    .await
                    .unwrap()
                    .unwrap()
                    .as_deref(),
                Some("ready")
            );
            assert!(process.try_wait().unwrap().is_none());
            let (report, report_rx) = oneshot::channel();
            let (terminate, terminate_rx) = oneshot::channel();
            let (confirmed, exited) = watch::channel(false);
            let confirmation = match self.delivery {
                EvidenceDelivery::Available => exited.clone(),
                EvidenceDelivery::Closed => {
                    let (sender, receiver) = watch::channel(false);
                    drop(sender);
                    receiver
                }
            };
            let _ = self.entered.send(ControlledAttempt {
                report,
                terminate,
                exited,
            });
            tokio::spawn(async move {
                // Closing the fixture control also requests cleanup.
                let _ = terminate_rx.await;
                process.kill().await.unwrap();
                tokio::time::timeout(TIMEOUT, process.wait())
                    .await
                    .unwrap()
                    .unwrap();
                confirmed.send_replace(true);
            });
            cancel.cancelled().await;
            let _ = report_rx.await;
            Err(ScriptBackendError::TreeTerminationPending {
                message: "injected first stop timeout".into(),
                confirmation,
            })
        })
    }
}

/// Builds a real local script graph usable by both workflow and Agent admission fixtures.
pub(crate) fn script_graph(count: usize) -> String {
    let mut nodes = vec![serde_json::json!({"id":"start","data":{"kind":"start"}})];
    let mut edges = Vec::new();
    for index in 0..count {
        let id = format!("s{index}");
        nodes.push(serde_json::json!({"id":id,"data":{"kind":"script","scriptConfig":{
            "runtime":"javascript", "source":{"kind":"inline","code":"function main(){return {}; }"},
            "outputs":[], "timeoutMs":15000,
            "retry":{"enabled":false,"maxRetries":0,"initialDelaySeconds":1}
        }}}));
        edges.push(serde_json::json!({"source":"start","target":id}));
        edges.push(serde_json::json!({"source":id,"target":"out"}));
    }
    nodes.push(serde_json::json!({"id":"out","data":{"kind":"output","outputs":[]}}));
    serde_json::json!({"nodes":nodes,"edges":edges}).to_string()
}

/// Installs the controlled stop deadline while retaining the real managed process tree.
pub(crate) fn install_late_tree_backend(
    runs: &WorkflowRuns,
    delivery: EvidenceDelivery,
) -> mpsc::UnboundedReceiver<ControlledAttempt> {
    let (sender, entered) = mpsc::unbounded_channel();
    runs.script_attempts_for_test()
        .set_backend_override(Some(Arc::new(LateTreeBackend {
            entered: sender,
            delivery,
        })));
    entered
}

struct Fixture {
    temp: tempfile::TempDir,
    backend: Backend,
    root: std::path::PathBuf,
    workspace: String,
    workflow: String,
    entered: mpsc::UnboundedReceiver<ControlledAttempt>,
}

impl Fixture {
    /// Seed the normal SQLite/real Git workflow and inject the managed-process stop deadline.
    fn new(count: usize) -> Self {
        Self::with_evidence(count, EvidenceDelivery::Available)
    }

    /// Choose whether the real exit fact is delivered to the script owner.
    fn with_evidence(count: usize, delivery: EvidenceDelivery) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let graph = script_graph(count);
        let runs = backend.workflow_runs();
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), &graph);
        let entered = install_late_tree_backend(&runs, delivery);
        Self {
            temp,
            backend,
            root,
            workspace: seeded.workspace_id,
            workflow: seeded.workflow_id,
            entered,
        }
    }

    /// Start a real workflow and return the process controls registered by its script drivers.
    async fn start(&mut self, count: usize) -> (String, Vec<ControlledAttempt>) {
        let runs = self.backend.workflow_runs();
        let run = runs
            .create(CreateWorkflowRunRequest {
                workspace_id: self.workspace.clone(),
                workflow_id: self.workflow.clone(),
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
            run_id: run.clone(),
        })
        .unwrap();
        let mut controls = Vec::new();
        for _ in 0..count {
            controls.push(
                tokio::time::timeout(TIMEOUT, self.entered.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        (run, controls)
    }
}

/// Read the public run projection, including the ordinary cancellation fence.
fn detail(runs: &WorkflowRuns, run: &str) -> GetWorkflowRunResponse {
    runs.get(GetWorkflowRunRequest { run_id: run.into() })
        .unwrap()
}

/// Wait on the actual detail projection rather than inferring settlement from the process exit.
pub(crate) async fn wait_open(runs: &WorkflowRuns, run: &str) {
    tokio::time::timeout(TIMEOUT, async {
        while detail(runs, run).cancel_teardown.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("late confirmed tree must open its own fence");
}

impl ControlledAttempt {
    /// Let the script driver report the failed initial stop while the tree stays alive.
    pub(crate) fn report(self) -> (oneshot::Sender<()>, watch::Receiver<bool>) {
        self.report.send(()).unwrap();
        (self.terminate, self.exited)
    }
}

/// Request cleanup and wait until the actual managed process reports a tree exit.
pub(crate) async fn terminate((release, mut exited): (oneshot::Sender<()>, watch::Receiver<bool>)) {
    release.send(()).unwrap();
    tokio::time::timeout(TIMEOUT, exited.wait_for(|stopped| *stopped))
        .await
        .unwrap()
        .unwrap();
}

/// Record checkpoint refs to detect unintended recovery or dispatch work during settlement.
pub(crate) fn git_refs(root: &std::path::Path) -> Vec<u8> {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(["for-each-ref", "--format=%(refname) %(objectname)"])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

/// Two real trees must stop before the fence opens; the unrelated run must stay fenced.
#[test]
fn late_real_script_trees_release_only_their_run_and_do_not_dispatch() {
    run_test(async {
        let mut fixture = Fixture::new(2);
        let (run, controls) = fixture.start(2).await;
        let (other, other_controls) = fixture.start(2).await;
        let runs = fixture.backend.workflow_runs();
        // Return injected initial stop failures while the real process trees remain alive.
        let controls = controls
            .into_iter()
            .map(ControlledAttempt::report)
            .collect::<Vec<_>>();
        let other_controls = other_controls
            .into_iter()
            .map(ControlledAttempt::report)
            .collect::<Vec<_>>();
        for id in [&run, &other] {
            runs.cancel(CancelWorkflowRunRequest { run_id: id.clone() })
                .await
                .unwrap();
            assert_eq!(
                detail(&runs, id).cancel_teardown,
                Some(WorkflowRunCancelTeardown::StopUnconfirmed)
            );
        }
        let before = detail(&runs, &run);
        let refs = git_refs(&fixture.root);
        let bytes = std::fs::read(fixture.root.join("README.md")).unwrap();
        let blocked = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id: run.clone(),
                rollback: None,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
                rollback_confirmation: None,
            })
            .unwrap_err();
        assert_eq!(
            blocked.public_error().code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        assert_eq!(
            runs.restart(RestartWorkflowRunRequest {
                run_id: run.clone()
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        assert_eq!(
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run.clone(),
                checkpoint: "invalid".into()
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        assert_eq!(
            runs.delete(DeleteWorkflowRunRequest {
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
        assert_eq!(detail(&runs, &run), before);
        let mut controls = controls.into_iter();
        terminate(controls.next().unwrap()).await;
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        terminate(controls.next().unwrap()).await;
        wait_open(&runs, &run).await;
        assert_eq!(
            detail(&runs, &other).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        // A different live tree still owns the physical workspace even though this run is open.
        let recovery = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: run.clone(),
                checkpoint: "invalid".into(),
                confirmation: "invalid".into(),
            })
            .unwrap_err();
        assert!(
            matches!(recovery.public_error(), PublicError::WorkspaceBusy(params) if params.holders.iter().any(|holder| holder.id == other))
        );
        let mut expected = before;
        expected.cancel_teardown = None;
        assert_eq!(
            detail(&runs, &run),
            expected,
            "fence settlement has no business-state or dispatch side effect"
        );
        assert_eq!(git_refs(&fixture.root), refs);
        assert_eq!(
            std::fs::read(fixture.root.join("README.md")).unwrap(),
            bytes
        );
        assert_ne!(
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: run.clone(),
                checkpoint: "invalid".into()
            })
            .unwrap_err()
            .public_error()
            .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
        for control in other_controls {
            terminate(control).await;
        }
        wait_open(&runs, &other).await;
        runs.script_attempts_for_test().set_backend_override(None);
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            run_id: run.clone(),
            rollback: None,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
            rollback_confirmation: None,
        })
        .unwrap();
        runs.delete(DeleteWorkflowRunRequest { run_id: other })
            .unwrap();
    });
}

/// Real exit before the stop-failed fence is published must be observed after initial cleanup.
#[test]
fn tree_exit_before_first_cancel_cleanup_finishes_is_not_lost() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (run, mut controls) = fixture.start(1).await;
        let runs = fixture.backend.workflow_runs();
        let ControlledAttempt {
            report,
            terminate: release,
            exited,
        } = controls.pop().unwrap();
        let cancel_runs = runs.clone();
        let id = run.clone();
        let cancel = tokio::spawn(async move {
            cancel_runs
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
        terminate((release, exited)).await;
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::Stopping)
        );
        report.send(()).unwrap();
        cancel.await.unwrap();
        wait_open(&runs, &run).await;
        recover_cancelled_files(&fixture, &runs, &run).await;
        runs.script_attempts_for_test().set_backend_override(None);
        runs.restart(RestartWorkflowRunRequest { run_id: run })
            .unwrap();
    });
}

/// Exercise actual checkpoint rollback followed by public recovery while retaining the cancelled run.
async fn recover_cancelled_files(fixture: &Fixture, runs: &WorkflowRuns, run: &str) {
    // Wait for the independent physical lease to settle and exercise an actual recovery.
    let gate = runs.worktree_admission_for_test();
    let region = crate::worktree_admission::WorktreeRegion::resolve(&fixture.root).unwrap();
    let probe = crate::worktree_admission::Holder {
        kind: "run",
        id: "probe".into(),
        name: "probe".into(),
        status: "recovering",
    };
    tokio::time::timeout(TIMEOUT, async {
        while gate.try_exclusive(region.clone(), probe.clone()).is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let db = fixture.temp.path().join("ora.sqlite3");
    let request = prepare_cancelled_recovery(&fixture.root, &db, runs, run);
    rollback_and_restore(&fixture.root, &db, runs, request);
}

/// Prepare a real Git checkpoint and the public confirmation without taking exclusive admission.
pub(crate) fn prepare_cancelled_recovery(
    root: &std::path::Path,
    db: &std::path::Path,
    runs: &WorkflowRuns,
    run: &str,
) -> ResumeWorkflowRunRequest {
    let origin = super::checkpoint::take_checkpoint(
        root,
        &ora_domain::WorkflowRunId::new(run),
        "s0",
        &ora_domain::WorkflowNodeRunId::new("late-cancel-recovery-origin"),
    )
    .commit_oid
    .unwrap();
    assert_eq!(rusqlite::Connection::open(db).unwrap().execute(
        "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2) WHERE run_id=?1 AND node_id='s0' AND is_deleted=0",
        rusqlite::params![run, origin],
    ).unwrap(),1);
    let file = root.join("README.md");
    std::fs::write(&file, b"manual original\n").unwrap();
    let preview = runs
        .preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
            run_id: run.to_owned(),
        })
        .unwrap();
    let confirmation = preview
        .checkpoint_confirmation
        .clone()
        .unwrap_or_else(|| panic!("{preview:?}"))
        .confirmation;
    ResumeWorkflowRunRequest {
        run_id: run.to_owned(),
        rollback: Some(ResumeRollbackMode::Checkpoint),
        snapshot_id: None,
        script_confirmation_fingerprint: None,
        rollback_confirmation: Some(confirmation),
    }
}

/// Cause the real public rollback to fail before commit, then explicitly restore its source.
pub(crate) fn rollback_and_restore(
    root: &std::path::Path,
    db: &std::path::Path,
    runs: &WorkflowRuns,
    request: ResumeWorkflowRunRequest,
) {
    let run = request.run_id.clone();
    let id = run.clone();
    let db = db.to_owned();
    let file = root.join("README.md");
    let result = super::rollback::with_after_rollback_for_test(move || {
        rusqlite::Connection::open(db).unwrap().execute(
            "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.lateCancelRace',1) WHERE id=?1",
            [&id],
        ).unwrap();
    }, || runs.resume_from_failure(request)).unwrap_err();
    let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = result.public_error() else {
        panic!("{result:?}");
    };
    let checkpoint = params.pre_rollback_checkpoint.clone().unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"seed\n");
    let preview = runs
        .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
            run_id: run.to_owned(),
            checkpoint: checkpoint.clone(),
        })
        .unwrap();
    runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
        run_id: run.to_owned(),
        checkpoint,
        confirmation: preview.confirmation,
    })
    .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"manual original\n");
}

/// The common one-script case releases promptly on late evidence and permits an explicit delete.
#[test]
fn single_late_tree_releases_stop_failed_fence() {
    run_test(async {
        let mut fixture = Fixture::new(1);
        let (run, mut controls) = fixture.start(1).await;
        let control = controls.pop().unwrap().report();
        let runs = fixture.backend.workflow_runs();
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        terminate(control).await;
        wait_open(&runs, &run).await;
        runs.delete(DeleteWorkflowRunRequest { run_id: run })
            .unwrap();
    });
}

/// False channel closure cannot replace proof, even after the driver retires and the real tree
/// eventually dies. The test observes that exit through its separate fixture-only receiver.
#[test]
fn real_tree_exit_with_lost_evidence_keeps_stop_failed_fence() {
    run_test(async {
        let mut fixture = Fixture::with_evidence(1, EvidenceDelivery::Closed);
        let (run, mut controls) = fixture.start(1).await;
        let control = controls.pop().unwrap().report();
        let runs = fixture.backend.workflow_runs();
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone(),
        })
        .await
        .unwrap();
        assert!(!*control.1.borrow(), "the real process tree is still alive");
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        runs.cancel(CancelWorkflowRunRequest {
            run_id: run.clone(),
        })
        .await
        .unwrap();
        terminate(control).await;
        assert_eq!(
            detail(&runs, &run).cancel_teardown,
            Some(WorkflowRunCancelTeardown::StopUnconfirmed)
        );
        assert_eq!(
            runs.restart(RestartWorkflowRunRequest { run_id: run })
                .unwrap_err()
                .public_error()
                .code(),
            "workflow_run_cancel_teardown_unconfirmed"
        );
    });
}
