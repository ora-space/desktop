//! Public resume and explicit recovery against real Git snapshots and SQLite run state.

mod admission_evidence;
mod candidate_evidence;

use super::super::test_fixture::{init_git_workspace, run_test, seeded_workflow};
use super::super::{checkpoint, rollback};
use super::{inline_script_graph, wait_for_run_terminal};
use crate::Backend;
use crate::test_backend::backend_paths;
use ora_contracts::{
    CreateWorkflowRunRequest, GetWorkflowRunRequest, PreviewRollbackRecoveryRequest, PublicError,
    RestoreRollbackRecoveryRequest, ResumeRollbackMode, ResumeWorkflowRunRequest,
    RollbackBackupFailureReason, StartWorkflowRunRequest, WorkflowRunLocale, WorkflowRunStatus,
};
use ora_domain::{WorkflowNodeRunId, WorkflowRunId};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::PathBuf;

mod old_git;
mod ordered_attributes;

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    backend: Backend,
    id: String,
    origin: String,
}

impl Fixture {
    /// Creates a real failed run and attaches the real checkpoint for its script node.
    async fn new() -> Self {
        let graph = inline_script_graph(
            "javascript",
            "process.exit(1);",
            None,
            json!({}),
            60000,
            false,
        );
        Self::with_graph(&graph).await
    }

    /// Creates the failed public workflow for the selected graph.
    async fn with_graph(graph: &str) -> Self {
        let temp = tempfile::TempDir::new().unwrap();
        let root = init_git_workspace(&temp);
        let backend = Backend::open(backend_paths(temp.path(), temp.path())).unwrap();
        let runs = backend.workflow_runs();
        let seeded = seeded_workflow(&temp, runs.pool_for_test(), graph);
        let id = runs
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
        runs.start(StartWorkflowRunRequest { run_id: id.clone() })
            .unwrap();
        assert_eq!(
            wait_for_run_terminal(&backend, &id).await,
            WorkflowRunStatus::Failed
        );
        let origin = checkpoint::take_checkpoint(
            &root,
            &WorkflowRunId::new(&id),
            "s1",
            &WorkflowNodeRunId::new("fidelity-origin"),
        )
        .commit_oid
        .unwrap();
        let fixture = Self {
            temp,
            root,
            backend,
            id,
            origin,
        };
        fixture.git(&["config", "core.autocrlf", "false"]);
        fixture.record_changes(&["AAA.bin", "README.md"]);
        fixture
    }

    /// Seeds the recorded node-file scope for a script, which does not yet save pre-node checkpoints.
    fn record_changes(&self, paths: &[&str]) {
        let changes = paths
            .iter()
            .map(|path| json!({"path":path,"additions":1,"deletions":1}))
            .collect::<Vec<_>>();
        assert_eq!(rusqlite::Connection::open(self.temp.path().join("ora.sqlite3")).unwrap().execute(
            "UPDATE workflow_node_runs SET payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",
            rusqlite::params![self.id,self.origin,serde_json::to_string(&changes).unwrap()],
        ).unwrap(), 1);
    }

    /// Runs Git against the actual checkout with fixture diagnostics.
    fn git(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Determines which real Git behavior the fixture must expect, independently of Ora's gate.
    fn supports_attribute_source(&self) -> bool {
        std::process::Command::new("git")
            .args(["--attr-source=HEAD", "--version"])
            .current_dir(&self.root)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Tests the exact capability error and preservation of files, real index, run and latest ref.
    fn assert_unsupported_attributes(
        &self,
        mode: ResumeRollbackMode,
        attribute: &str,
        paths: &[&str],
    ) {
        let capture = || {
            paths
                .iter()
                .map(|path| match std::fs::read(self.root.join(path)) {
                    Ok(bytes) => Some(bytes),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => panic!("{path}: {error}"),
                })
                .collect::<Vec<_>>()
        };
        let files = capture();
        let index = std::fs::read(self.root.join(".git/index")).unwrap();
        let before = self.detail();
        let refs = || {
            self.git(&[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/ora/checkpoints/",
            ])
        };
        let previous = refs();
        let version = self.git(&["--version"]);
        let error = self.resume(mode).unwrap_err();
        assert_eq!(
            error.public_error(),
            &PublicError::WorkflowRecoveryGitUnsupported(Box::new(
                ora_contracts::RecoveryGitUnsupportedParams {
                    git_version: version.trim().strip_prefix("git version ").unwrap().into(),
                    minimum_version: "2.41".into(),
                    path: Some(attribute.to_owned()),
                }
            ))
        );
        assert_eq!(capture(), files);
        assert_eq!(std::fs::read(self.root.join(".git/index")).unwrap(), index);
        assert_eq!(self.detail(), before);
        assert_eq!(refs(), previous);
    }

    /// Submits the public confirmation for the chosen rollback mode.
    fn resume(
        &self,
        mode: ResumeRollbackMode,
    ) -> Result<ora_contracts::ResumeWorkflowRunResponse, crate::error::BackendError> {
        let runs = self.backend.workflow_runs();
        let confirmation = runs.confirm_resume_for_test(&self.id, mode);
        runs.resume_from_failure(ResumeWorkflowRunRequest {
            run_id: self.id.clone(),
            rollback: Some(mode),
            rollback_confirmation: confirmation,
            snapshot_id: None,
            script_confirmation_fingerprint: None,
        })
    }

    /// Reads the public persisted run and all node attempts.
    fn detail(&self) -> ora_contracts::GetWorkflowRunResponse {
        self.backend
            .workflow_runs()
            .get(GetWorkflowRunRequest {
                run_id: self.id.clone(),
            })
            .unwrap()
    }

    /// Refuses the entire rollback when one path cannot be backed up.
    fn assert_refused(
        &self,
        mode: ResumeRollbackMode,
        path: &str,
        reason: RollbackBackupFailureReason,
    ) {
        let before = self.detail();
        let index = std::fs::read(self.root.join(".git/index")).unwrap();
        let safe = std::fs::read(self.root.join("AAA.bin")).unwrap();
        let raw = std::fs::read(self.root.join(path)).unwrap();
        let error = self.resume(mode).unwrap_err();
        assert!(
            matches!(error.public_error(), PublicError::InternalError(params)
            if params.unbacked_path.as_deref() == Some(path)
            && params.unbacked_reason == Some(reason)
            && params.pre_rollback_checkpoint.is_none()),
            "{error:?}"
        );
        assert_eq!(std::fs::read(self.root.join("AAA.bin")).unwrap(), safe);
        assert_eq!(std::fs::read(self.root.join(path)).unwrap(), raw);
        assert_eq!(std::fs::read(self.root.join(".git/index")).unwrap(), index);
        assert_eq!(self.detail(), before);
    }
}

/// Mixed and LF text normalized by Git must refuse before the earlier binary path is deleted.
#[test]
fn initial_rollback_rejects_lossy_newline_conversion_before_any_write() {
    run_test(async {
        let f = Fixture::new().await;
        f.git(&["config", "core.autocrlf", "true"]);
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        for bytes in [
            b"changed LF\n".as_slice(),
            b"changed CRLF\r\nand LF\n".as_slice(),
        ] {
            std::fs::write(f.root.join("README.md"), bytes).unwrap();
            for mode in [
                ResumeRollbackMode::Checkpoint,
                ResumeRollbackMode::NodeFiles,
            ] {
                f.assert_refused(
                    mode,
                    "README.md",
                    RollbackBackupFailureReason::TransformedBytes,
                );
            }
        }
        assert!(f.resume(ResumeRollbackMode::Keep).is_ok());
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"changed CRLF\r\nand LF\n"
        );
    });
}

/// A clean filter or ignored file must not silently drop the original bytes from the snapshot.
#[test]
fn initial_rollback_rejects_lossy_filter_and_ignored_file() {
    run_test(async {
        let f = Fixture::new().await;
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        std::fs::write(
            f.root.join(".git/info/attributes"),
            "README.md filter=lossy\n",
        )
        .unwrap();
        f.git(&["config", "filter.lossy.clean", "sed '/^private=/d'"]);
        f.git(&["config", "filter.lossy.smudge", "cat"]);
        f.git(&["config", "filter.lossy.required", "true"]);
        std::fs::write(f.root.join("README.md"), b"changed\nprivate=secret\n").unwrap();
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            f.assert_refused(
                mode,
                "README.md",
                RollbackBackupFailureReason::TransformedBytes,
            );
        }
        std::fs::remove_file(f.root.join(".git/info/attributes")).unwrap();
        std::fs::write(f.root.join(".git/info/exclude"), "ignored.txt\n").unwrap();
        std::fs::write(f.root.join("ignored.txt"), b"not captured").unwrap();
        f.record_changes(&["AAA.bin", "ignored.txt"]);
        f.assert_refused(
            ResumeRollbackMode::NodeFiles,
            "ignored.txt",
            RollbackBackupFailureReason::MissingFromCheckpoint,
        );
    });
}

/// Verified source replacement preserves an older recovery after an unpublished candidate fails.
/// The original scope also excludes a file that became unignored after the first rollback.
#[test]
fn verified_source_preserves_prior_recovery_and_fixed_scope() {
    run_test(async {
        let mut f = Fixture::new().await;
        std::fs::write(
            f.root.join("README.md"),
            b"original before first rollback\n",
        )
        .unwrap();
        std::fs::write(f.root.join(".gitignore"), b"secret.env\n").unwrap();
        std::fs::write(f.root.join("secret.env"), b"private bytes").unwrap();
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        let db = f.temp.path().join("ora.sqlite3");
        let id = f.id.clone();
        let result = rollback::with_after_rollback_for_test(move || {
            rusqlite::Connection::open(db).unwrap().execute(
                "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.fidelityRace',1) WHERE id=?1", [&id],
            ).unwrap();
        }, || f.resume(ResumeRollbackMode::Checkpoint)).unwrap_err();
        let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = result.public_error()
        else {
            panic!("{result:?}");
        };
        let first = params.pre_rollback_checkpoint.clone().unwrap();
        assert!(!f.root.join(".gitignore").exists());
        assert!(!f.root.join("AAA.bin").exists());
        let runs = f.backend.workflow_runs();
        let preview = || {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: first.clone(),
            })
        };
        let original = preview().unwrap();
        assert!(
            original
                .changes
                .iter()
                .all(|change| change.path != "secret.env")
        );
        let refs_before = f.git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/ora/checkpoints",
        ]);
        std::fs::write(f.root.join("README.md"), b"later LF\n").unwrap();
        f.git(&["config", "core.autocrlf", "true"]);
        std::fs::write(f.root.join("AAA.bin"), [2, 0, 1]).unwrap();
        // Verify on the same failed run, with a new candidate that fails before any write.
        f.assert_refused(
            ResumeRollbackMode::Checkpoint,
            "README.md",
            RollbackBackupFailureReason::TransformedBytes,
        );
        f.git(&["config", "core.autocrlf", "false"]);
        let refs_after = f.git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/ora/checkpoints",
        ]);
        let unpublished = refs_after
            .lines()
            .find(|entry| !refs_before.lines().any(|old| old == *entry) && entry.contains("-v2-"))
            .unwrap();
        let candidate = unpublished.split_whitespace().last().unwrap();
        assert_ne!(candidate, first);
        assert!(
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: candidate.into()
            })
            .is_err()
        );
        // Reopening the product must read the fixed path scope from Git, rather than memory.
        drop(runs);
        drop(f.backend);
        f.backend = Backend::open(backend_paths(f.temp.path(), f.temp.path())).unwrap();
        let runs = f.backend.workflow_runs();
        let restored = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: first.clone(),
            })
            .unwrap();
        assert!(
            restored
                .changes
                .iter()
                .all(|change| change.path != "secret.env")
        );
        runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: first,
            confirmation: restored.confirmation,
        })
        .unwrap();
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"original before first rollback\n"
        );
        assert_eq!(
            std::fs::read(f.root.join(".gitignore")).unwrap(),
            b"secret.env\n"
        );
        assert_eq!(
            std::fs::read(f.root.join("secret.env")).unwrap(),
            b"private bytes"
        );
        assert_eq!(std::fs::read(f.root.join("AAA.bin")).unwrap(), [0, 255, 1]);
    });
}

/// Reversible CRLF and binary files remain eligible for real rollback on Windows Git settings.
#[test]
fn initial_rollback_accepts_reversible_crlf_and_binary() {
    run_test(async {
        let f = Fixture::new().await;
        f.git(&["config", "core.autocrlf", "true"]);
        std::fs::write(f.root.join("README.md"), b"changed\r\n").unwrap();
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        let result = f.resume(ResumeRollbackMode::Checkpoint).unwrap();
        assert!(result.pre_rollback_checkpoint.is_some());
        assert!(!f.root.join("AAA.bin").exists());
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"seed\r\n"
        );
    });
}

/// Two concurrently failed nodes both changed the same path. The second rollback write must
/// compare against the state observed immediately after the first, including an external edit.
#[test]
fn repeated_path_rollback_uses_last_observed_bytes_and_retains_recovery_on_interference() {
    run_test(async {
        for external_edit in [false, true] {
            let mut graph: serde_json::Value = serde_json::from_str(&inline_script_graph(
                "javascript", "async function main() { await new Promise(resolve => setTimeout(resolve, 100)); throw new Error('failed'); }", None, json!({}), 60000, false,
            )).unwrap();
            let mut second = graph["nodes"][1].clone();
            second["id"] = json!("s2");
            graph["nodes"].as_array_mut().unwrap().push(second);
            graph["edges"].as_array_mut().unwrap().extend([
                json!({"source":"start","target":"s2"}),
                json!({"source":"s2","target":"out"}),
            ]);
            let f = Fixture::with_graph(&graph.to_string()).await;
            let runs = f.backend.workflow_runs();
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                loop {
                    let detail = f.detail();
                    if detail
                        .nodes
                        .iter()
                        .filter(|node| {
                            matches!(node.node_id.as_str(), "s1" | "s2")
                                && matches!(
                                    node.status,
                                    ora_contracts::WorkflowNodeStatus::Failed
                                        | ora_contracts::WorkflowNodeStatus::Cancelled
                                )
                        })
                        .count()
                        == 2
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
            f.record_changes(&["README.md"]);
            let file = f.root.join("README.md");
            std::fs::write(&file, b"first attempt bytes\n").unwrap();
            let later = checkpoint::take_checkpoint(
                &f.root,
                &WorkflowRunId::new(&f.id),
                "s2",
                &WorkflowNodeRunId::new("later-snapshot"),
            )
            .commit_oid
            .unwrap();
            let conn = rusqlite::Connection::open(f.temp.path().join("ora.sqlite3")).unwrap();
            assert_eq!(conn.execute("UPDATE workflow_node_runs SET started_at=10 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",[&f.id]).unwrap(),1);
            assert_eq!(conn.execute("UPDATE workflow_node_runs SET started_at=20,payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s2' AND is_deleted=0",rusqlite::params![f.id,later,r#"[{"path":"README.md","additions":1,"deletions":1}]"#]).unwrap(),1);
            std::fs::write(&file, b"both attempt bytes\n").unwrap();
            let before = f.detail();
            let changed = file.clone();
            let answer = rollback::with_after_rollback_path_for_test(
                move || {
                    assert_eq!(std::fs::read(&changed).unwrap(), b"first attempt bytes\n");
                    if external_edit {
                        std::fs::write(&changed, b"external save\n").unwrap();
                    }
                },
                || f.resume(ResumeRollbackMode::NodeFiles),
            );
            if external_edit {
                let error = answer.unwrap_err();
                let PublicError::WorkflowRunNotResumable(params) = error.public_error() else {
                    panic!("{error:?}")
                };
                let saved = params.pre_rollback_checkpoint.clone().unwrap();
                assert_eq!(f.detail(), before);
                assert_eq!(std::fs::read(&file).unwrap(), b"external save\n");
                let preview = runs
                    .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                        run_id: f.id.clone(),
                        checkpoint: saved.clone(),
                    })
                    .unwrap();
                runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                    run_id: f.id.clone(),
                    checkpoint: saved,
                    confirmation: preview.confirmation,
                })
                .unwrap();
                assert_eq!(std::fs::read(&file).unwrap(), b"both attempt bytes\n");
            } else {
                assert!(answer.unwrap().pre_rollback_checkpoint.is_some());
                assert_eq!(std::fs::read(&file).unwrap(), b"seed\n");
            }
        }
    });
}

/// A new published snapshot cannot bypass fidelity validation in either rollback mode.
#[test]
fn changed_snapshot_resume_rejects_unbacked_files_without_switching_or_dispatching() {
    run_test(async {
        let f = Fixture::new().await;
        let workflow_id = f.detail().run.workflow_id;
        let graph = inline_script_graph(
            "javascript",
            "process.exit(2);",
            None,
            json!({}),
            60000,
            false,
        );
        f.backend
            .workflows()
            .update_draft(ora_contracts::UpdateDraftRequest {
                workflow_id: workflow_id.clone(),
                graph,
            })
            .unwrap();
        let published = f
            .backend
            .workflows()
            .publish(ora_contracts::PublishWorkflowRequest {
                workflow_id,
                version: None,
            })
            .unwrap();
        f.git(&["config", "core.autocrlf", "true"]);
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        std::fs::write(f.root.join("README.md"), b"new LF\n").unwrap();
        let before = f.detail();
        let runs = f.backend.workflow_runs();
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            let error = runs
                .resume_from_failure(ResumeWorkflowRunRequest {
                    run_id: f.id.clone(),
                    rollback: Some(mode),
                    rollback_confirmation: runs.confirm_resume_for_test(&f.id, mode),
                    snapshot_id: Some(published.snapshot.id.clone()),
                    script_confirmation_fingerprint: None,
                })
                .unwrap_err();
            assert!(
                matches!(error.public_error(),PublicError::InternalError(params)
                if params.unbacked_path.as_deref()==Some("README.md")
                && params.unbacked_reason==Some(RollbackBackupFailureReason::TransformedBytes)
                && params.pre_rollback_checkpoint.is_none()),
                "{error:?}"
            );
            assert_eq!(f.detail(), before);
            assert_eq!(
                std::fs::read(f.root.join("README.md")).unwrap(),
                b"new LF\n"
            );
            assert_eq!(std::fs::read(f.root.join("AAA.bin")).unwrap(), [0, 255, 1]);
        }
    });
}

/// A hard-linked file cannot be backed up as an ordinary path; preview identifies it and a stale
/// confirmation is refused without affecting either name.
#[test]
fn linked_path_is_reported_and_keep_remains_available() {
    run_test(async {
        let f = Fixture::new().await;
        std::fs::write(f.root.join("README.md"), b"changed\n").unwrap();
        let runs = f.backend.workflow_runs();
        let confirmation = runs.confirm_resume_for_test(&f.id, ResumeRollbackMode::NodeFiles);
        let outside = f.temp.path().join("outside-link");
        std::fs::hard_link(f.root.join("README.md"), &outside).unwrap();
        let preview = runs
            .preview_resume(ora_contracts::PreviewWorkflowRunResumeRequest {
                run_id: f.id.clone(),
            })
            .unwrap();
        assert_eq!(
            preview.node_files_unbacked_path.as_deref(),
            Some("README.md")
        );
        assert!(!preview.node_files_available);
        let before = f.detail();
        let error = runs
            .resume_from_failure(ResumeWorkflowRunRequest {
                run_id: f.id.clone(),
                rollback: Some(ResumeRollbackMode::NodeFiles),
                rollback_confirmation: confirmation,
                snapshot_id: None,
                script_confirmation_fingerprint: None,
            })
            .unwrap_err();
        assert!(
            matches!(error.public_error(),PublicError::InternalError(params)
            if params.unbacked_path.as_deref()==Some("README.md")
            && params.unbacked_reason==Some(RollbackBackupFailureReason::UnsupportedPath)),
            "{error:?}"
        );
        assert_eq!(std::fs::read(&outside).unwrap(), b"changed\n");
        assert_eq!(f.detail(), before);
        assert!(f.resume(ResumeRollbackMode::Keep).is_ok());
    });
}

/// Snapshot and alias-publication failures must leave the prior verified source available and
/// the current worktree and database untouched.
#[test]
fn candidate_creation_and_publication_failures_preserve_latest_source() {
    run_test(async {
        let f = Fixture::new().await;
        std::fs::write(f.root.join("README.md"), b"recover this\n").unwrap();
        let db = f.temp.path().join("ora.sqlite3");
        let id = f.id.clone();
        let failure=rollback::with_after_rollback_for_test(move || {
            rusqlite::Connection::open(db).unwrap().execute("UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.fidelityRace',1) WHERE id=?1",[&id]).unwrap();
        },||f.resume(ResumeRollbackMode::Checkpoint)).unwrap_err();
        let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = failure.public_error()
        else {
            panic!("{failure:?}")
        };
        let saved = params.pre_rollback_checkpoint.clone().unwrap();
        let runs = f.backend.workflow_runs();
        let preview = || {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved.clone(),
            })
        };
        let alias = f.git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/ora/checkpoints/rollback-recovery-latest-*",
        ]);
        let name = alias
            .lines()
            .find_map(|line| line.strip_suffix(&format!(" {saved}")))
            .unwrap();
        std::fs::write(f.root.join("README.md"), b"new reversible bytes\n").unwrap();
        let before = f.detail();
        let location = std::rc::Rc::new(std::cell::RefCell::new(None));
        let lock_slot = location.clone();
        let root = f.root.clone();
        let failure = rollback::recovery::with_snapshot_hook(
            move |name, after| {
                assert!(!after);
                let lock = root
                    .join(".git/refs/ora/checkpoints")
                    .join(format!("{name}.lock"));
                std::fs::write(&lock, b"locked").unwrap();
                lock_slot.replace(Some(lock));
            },
            || f.resume(ResumeRollbackMode::Checkpoint),
        )
        .unwrap_err();
        assert!(
            matches!(failure.public_error(),PublicError::InternalError(params) if params.pre_rollback_checkpoint.is_none())
        );
        std::fs::remove_file(location.borrow_mut().take().unwrap()).unwrap();
        assert!(preview().is_ok());
        assert_eq!(f.detail(), before);
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"new reversible bytes\n"
        );
        // A candidate is backed up but its direct recovery-source proof cannot be published.
        // Failure to establish the probe must precede overwriting files or replacing the old alias.
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let root = f.root.clone();
        let lock_slot = location.clone();
        let failure = rollback::recovery::with_snapshot_hook(
            move |name, after| {
                if after {
                    let lock = root
                        .join(".git/refs/ora/checkpoints")
                        .join(format!("recovery-probe-{name}.lock"));
                    std::fs::write(&lock, b"locked").unwrap();
                    lock_slot.replace(Some(lock));
                }
            },
            || f.resume(ResumeRollbackMode::Checkpoint),
        )
        .unwrap_err();
        assert!(
            matches!(failure.public_error(),PublicError::InternalError(params) if params.pre_rollback_checkpoint.is_none())
        );
        std::fs::remove_file(location.borrow_mut().take().unwrap()).unwrap();
        assert!(preview().is_ok());
        assert_eq!(f.detail(), before);
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"new reversible bytes\n"
        );
        // The candidate commit may still exist as a Git object even if another process changes
        // or deletes its ref. A readable symbolic alias alone is insufficient in either case.
        for replacement in [None, Some(f.origin.clone())] {
            let root = f.root.clone();
            let failure = rollback::recovery::with_snapshot_hook(
                move |name, after| {
                    if after {
                        let reference = format!("refs/ora/checkpoints/{name}");
                        let mut command = std::process::Command::new("git");
                        command.current_dir(&root).arg("update-ref");
                        if let Some(oid) = &replacement {
                            command.args([&reference, oid]);
                        } else {
                            command.args(["-d", &reference]);
                        }
                        assert!(command.status().unwrap().success());
                    }
                },
                || f.resume(ResumeRollbackMode::Checkpoint),
            )
            .unwrap_err();
            assert!(
                matches!(failure.public_error(),PublicError::InternalError(params) if params.pre_rollback_checkpoint.is_none())
            );
            assert!(preview().is_ok());
            assert_eq!(f.detail(), before);
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            assert_eq!(
                std::fs::read(f.root.join("README.md")).unwrap(),
                b"new reversible bytes\n"
            );
        }
        let alias_lock = f.root.join(".git").join(format!("{name}.lock"));
        std::fs::write(&alias_lock, b"locked").unwrap();
        let failure = f.resume(ResumeRollbackMode::Checkpoint).unwrap_err();
        assert!(
            matches!(failure.public_error(),PublicError::InternalError(params) if params.pre_rollback_checkpoint.is_none())
        );
        std::fs::remove_file(alias_lock).unwrap();
        assert!(preview().is_ok());
        assert_eq!(f.detail(), before);
        assert_eq!(
            std::fs::read(f.root.join("README.md")).unwrap(),
            b"new reversible bytes\n"
        );
    });
}

/// A reversible filter in the current tree still cannot guarantee recovery after rollback removes
/// the attribute rule that would reconstitute the original bytes.
#[test]
fn initial_rollback_rejects_unverified_future_attribute_context() {
    run_test(async {
        let f = Fixture::new().await;
        f.git(&["config", "filter.context.clean", "sed 's/^local=//'"]);
        f.git(&["config", "filter.context.smudge", "sed 's/^/local=/'"]);
        f.git(&["config", "filter.context.required", "true"]);
        std::fs::write(f.root.join(".gitattributes"), b"README.md filter=context\n").unwrap();
        std::fs::write(f.root.join("README.md"), b"local=modified\n").unwrap();
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        if !f.supports_attribute_source() {
            f.assert_unsupported_attributes(
                ResumeRollbackMode::Checkpoint,
                ".gitattributes",
                &[".gitattributes", "README.md", "AAA.bin"],
            );
            return;
        }
        f.assert_refused(
            ResumeRollbackMode::Checkpoint,
            "README.md",
            RollbackBackupFailureReason::TransformedBytes,
        );
        assert_eq!(
            std::fs::read(f.root.join(".gitattributes")).unwrap(),
            b"README.md filter=context\n"
        );
    });
}

/// Recovery may create an originally present file after restoring its governing attributes.
/// Check that future context even when the current file is absent and needs no backup bytes.
#[test]
fn recovery_checks_future_attributes_before_recreating_a_missing_file() {
    run_test(async {
        let f = Fixture::new().await;
        let attrs = f.root.join(".gitattributes");
        let file = f.root.join("sample.txt");
        f.git(&["config", "filter.scope.clean", "cat"]);
        f.git(&["config", "filter.scope.smudge", "cat"]);
        f.git(&["config", "filter.scope.required", "true"]);
        std::fs::write(&attrs, b"sample.txt filter=scope\n").unwrap();
        std::fs::write(&file, b"original\n").unwrap();
        if !f.supports_attribute_source() {
            f.assert_unsupported_attributes(
                ResumeRollbackMode::Checkpoint,
                ".gitattributes",
                &[".gitattributes", "sample.txt"],
            );
            return;
        }
        let db = f.temp.path().join("ora.sqlite3");
        let id = f.id.clone();
        let error=rollback::with_after_rollback_for_test(move || {
            rusqlite::Connection::open(db).unwrap().execute(
                "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.fidelityRace',1) WHERE id=?1",[&id],
            ).unwrap();
        },||f.resume(ResumeRollbackMode::Checkpoint)).unwrap_err();
        let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = error.public_error()
        else {
            panic!("{error:?}")
        };
        let saved = params.pre_rollback_checkpoint.clone().unwrap();
        assert!(!attrs.exists());
        assert!(!file.exists());
        f.git(&["config", "filter.scope.smudge", "sed 's/original/changed/'"]);
        let runs = f.backend.workflow_runs();
        let preview = || {
            runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved.clone(),
            })
            .unwrap()
        };
        let confirmed = preview();
        let error = runs
            .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved.clone(),
                confirmation: confirmed.confirmation,
            })
            .unwrap_err();
        assert!(
            matches!(error.public_error(),PublicError::InternalError(params)
            if params.unbacked_path.as_deref()==Some("sample.txt")
            && params.unbacked_reason==Some(RollbackBackupFailureReason::TransformedBytes)
            && params.pre_restore_checkpoint.is_none()),
            "{error:?}"
        );
        assert!(!attrs.exists());
        assert!(!file.exists());
        f.git(&["config", "filter.scope.smudge", "cat"]);
        let confirmed = preview();
        runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: saved,
            confirmation: confirmed.confirmation,
        })
        .unwrap();
        assert_eq!(std::fs::read(&attrs).unwrap(), b"sample.txt filter=scope\n");
        assert_eq!(std::fs::read(&file).unwrap(), b"original\n");
    });
}
