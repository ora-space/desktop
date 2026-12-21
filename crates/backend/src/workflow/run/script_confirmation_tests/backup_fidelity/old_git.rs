use super::{Fixture, checkpoint, rollback, run_test};
use ora_contracts::{
    PreviewRollbackRecoveryRequest, PublicError, RecoveryGitUnsupportedParams,
    RestoreRollbackRecoveryRequest, ResumeRollbackMode,
};
use ora_domain::{WorkflowNodeRunId, WorkflowRunId};
use pretty_assertions::assert_eq;

/// Forces the real post-file-write transaction refusal, leaving an eligible recovery source.
fn interrupt_rollback(f: &Fixture, mode: ResumeRollbackMode) -> String {
    let db = f.temp.path().join("ora.sqlite3");
    let id = f.id.clone();
    let error = rollback::with_after_rollback_for_test(move || {
        rusqlite::Connection::open(db).unwrap().execute("UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.fidelityRace',1) WHERE id=?1",[&id]).unwrap();
    }, || f.resume(mode)).unwrap_err();
    let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = error.public_error() else {
        panic!("{error:?}");
    };
    params.pre_rollback_checkpoint.clone().unwrap()
}

/// Reads the exact latest alias name using the fixture's public recovery checkpoint id.
fn latest_alias(f: &Fixture, oid: &str) -> String {
    f.git(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/ora/checkpoints/rollback-recovery-latest-*",
    ])
    .lines()
    .find_map(|line| line.strip_suffix(&format!(" {oid}")))
    .unwrap()
    .to_owned()
}

/// Both system Git versions must allow a normal rollback and recovery while refusing a symbolic
/// chain even if it ultimately resolves to the exact valid and previously confirmed checkpoint.
#[test]
fn ordinary_rollbacks_publish_direct_recoverable_sources_and_refuse_alias_chains() {
    run_test(async {
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            let f = Fixture::new().await;
            let file = f.root.join("README.md");
            std::fs::write(&file, b"original user bytes\n").unwrap();
            std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
            let saved = interrupt_rollback(&f, mode);
            let alias = latest_alias(&f, &saved);
            let alias_path = f.root.join(".git").join(&alias);
            let direct = std::fs::read_to_string(&alias_path).unwrap();
            let target = direct.strip_prefix("ref: ").unwrap().trim_end();
            let runs = f.backend.workflow_runs();
            let preview = || {
                runs.preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                    run_id: f.id.clone(),
                    checkpoint: saved.clone(),
                })
            };
            let confirmed = preview().unwrap();
            let intermediate = format!(
                "refs/ora/checkpoints/pre-rollback-{}-legacy-intermediate",
                f.id
            );
            f.git(&["symbolic-ref", &intermediate, target]);
            f.git(&["symbolic-ref", &alias, &intermediate]);
            let before = f.detail();
            let index = std::fs::read(f.root.join(".git/index")).unwrap();
            let rolled_back = std::fs::read(&file).unwrap();
            assert!(matches!(
                preview().unwrap_err().public_error(),
                PublicError::WorkflowRunNotResumable(_)
            ));
            let request = RestoreRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved.clone(),
                confirmation: confirmed.confirmation,
            };
            assert!(matches!(
                runs.restore_rollback_recovery(request.clone())
                    .unwrap_err()
                    .public_error(),
                PublicError::WorkflowRunNotResumable(_)
            ));
            assert_eq!(std::fs::read(&file).unwrap(), rolled_back);
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            assert_eq!(f.detail(), before);
            f.git(&["symbolic-ref", &alias, target]);
            runs.restore_rollback_recovery(request).unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"original user bytes\n");
            assert_eq!(std::fs::read(f.root.join("AAA.bin")).unwrap(), [0, 255, 1]);
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        }
    });
}

/// A recorded attribute creation that the user already removed is a no-op when it is also
/// absent from the target. Existing index fallback rules must remain effective and unchanged.
#[test]
fn absent_recorded_attribute_allows_node_files_rollback_and_recovery() {
    run_test(async {
        for staged in [false, true] {
            let mut f = Fixture::new().await;
            let nested = f.root.join("nested");
            std::fs::create_dir(&nested).unwrap();
            let attrs = nested.join(".gitattributes");
            let file = nested.join("file.txt");
            std::fs::write(&file, b"checkpoint bytes\n").unwrap();
            f.origin = checkpoint::take_checkpoint(
                &f.root,
                &WorkflowRunId::new(&f.id),
                "s1",
                &WorkflowNodeRunId::new("absent-attribute"),
            )
            .commit_oid
            .unwrap();
            f.record_changes(&["nested/.gitattributes", "nested/file.txt", "README.md"]);
            std::fs::write(&attrs, b"file.txt text eol=crlf\n").unwrap();
            if staged {
                f.git(&["add", "nested/.gitattributes"]);
            }
            std::fs::remove_file(&attrs).unwrap();
            let original = if staged {
                b"original user bytes\r\n".as_slice()
            } else {
                b"original user bytes\n".as_slice()
            };
            std::fs::write(&file, original).unwrap();
            std::fs::write(f.root.join("README.md"), b"other user bytes\n").unwrap();
            let index = std::fs::read(f.root.join(".git/index")).unwrap();

            let saved = interrupt_rollback(&f, ResumeRollbackMode::NodeFiles);
            assert!(!attrs.exists());
            let expected = if staged {
                b"checkpoint bytes\r\n".as_slice()
            } else {
                b"checkpoint bytes\n".as_slice()
            };
            assert_eq!(std::fs::read(&file).unwrap(), expected);
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            let runs = f.backend.workflow_runs();
            let preview = runs
                .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                    run_id: f.id.clone(),
                    checkpoint: saved.clone(),
                })
                .unwrap();
            assert_eq!(preview.changes.len(), 2);
            runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved,
                confirmation: preview.confirmation,
            })
            .unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), original);
            assert_eq!(
                std::fs::read(f.root.join("README.md")).unwrap(),
                b"other user bytes\n"
            );
            assert!(!attrs.exists());
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        }
    });
}

/// A rollback that only creates a previously absent attribute file still requires the ability
/// to prove the future recovery (which will delete that rule), even without existing backup bytes.
#[test]
fn created_attribute_file_requires_future_recovery_capability() {
    run_test(async {
        let mut f = Fixture::new().await;
        let attrs = f.root.join(".gitattributes");
        std::fs::write(&attrs, b"# checkpoint attributes\n").unwrap();
        f.origin = checkpoint::take_checkpoint(
            &f.root,
            &WorkflowRunId::new(&f.id),
            "s1",
            &WorkflowNodeRunId::new("creates-attribute"),
        )
        .commit_oid
        .unwrap();
        f.record_changes(&[".gitattributes"]);
        std::fs::remove_file(&attrs).unwrap();
        if !f.supports_attribute_source() {
            f.assert_unsupported_attributes(
                ResumeRollbackMode::NodeFiles,
                ".gitattributes",
                &[".gitattributes", "README.md"],
            );
            assert!(f.resume(ResumeRollbackMode::Keep).is_ok());
            assert!(!attrs.exists());
            return;
        }
        let saved = interrupt_rollback(&f, ResumeRollbackMode::NodeFiles);
        assert!(attrs.exists());
        let runs = f.backend.workflow_runs();
        let confirmed = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: saved.clone(),
            })
            .unwrap();
        runs.restore_rollback_recovery(RestoreRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: saved,
            confirmation: confirmed.confirmation,
        })
        .unwrap();
        assert!(!attrs.exists());
    });
}

/// A persisted legacy source with a real attribute change remains previewable, but old Git must
/// refuse any destructive restore from it until the tree-attribute capability is available.
#[test]
fn historical_attribute_recovery_gates_writes_without_losing_its_source() {
    run_test(async {
        let f = Fixture::new().await;
        let file = f.root.join("README.md");
        let attrs = f.root.join(".gitattributes");
        std::fs::write(&file, b"ordinary backup\n").unwrap();
        let saved = interrupt_rollback(&f, ResumeRollbackMode::Checkpoint);
        let alias = latest_alias(&f, &saved);
        std::fs::write(&attrs, b"# saved attribute\n").unwrap();
        std::fs::write(&file, b"historical user bytes\n").unwrap();
        let historical = checkpoint::take_checkpoint(
            &f.root,
            &WorkflowRunId::new(&f.id),
            "s1",
            &WorkflowNodeRunId::new("historical-attribute-source"),
        )
        .commit_oid
        .unwrap();
        let source = format!("refs/ora/checkpoints/pre-rollback-{}-historical-git", f.id);
        f.git(&["update-ref", &source, &historical]);
        f.git(&["symbolic-ref", &alias, &source]);
        std::fs::remove_file(&attrs).unwrap();
        std::fs::write(&file, b"current user bytes\n").unwrap();
        let runs = f.backend.workflow_runs();
        let preview = runs
            .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
                run_id: f.id.clone(),
                checkpoint: historical.clone(),
            })
            .unwrap();
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let before = f.detail();
        let request = RestoreRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: historical,
            confirmation: preview.confirmation,
        };
        if !f.supports_attribute_source() {
            let error = runs.restore_rollback_recovery(request).unwrap_err();
            assert_eq!(
                error.public_error(),
                &PublicError::WorkflowRecoveryGitUnsupported(Box::new(
                    RecoveryGitUnsupportedParams {
                        git_version: f
                            .git(&["--version"])
                            .trim()
                            .strip_prefix("git version ")
                            .unwrap()
                            .into(),
                        minimum_version: "2.41".into(),
                        path: Some(".gitattributes".into()),
                    }
                ))
            );
            assert!(!attrs.exists());
            assert_eq!(std::fs::read(&file).unwrap(), b"current user bytes\n");
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            assert_eq!(f.detail(), before);
            assert_eq!(
                std::fs::read_to_string(f.root.join(".git").join(alias))
                    .unwrap()
                    .trim_end(),
                format!("ref: {source}")
            );
        } else {
            runs.restore_rollback_recovery(request).unwrap();
            assert_eq!(std::fs::read(&attrs).unwrap(), b"# saved attribute\n");
            assert_eq!(std::fs::read(&file).unwrap(), b"historical user bytes\n");
        }
    });
}
