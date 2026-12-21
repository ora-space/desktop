use super::{Fixture, inline_script_graph, rollback, run_test};
use ora_contracts::{
    PreviewRollbackRecoveryRequest, PublicError, RestoreRollbackRecoveryRequest,
    ResumeRollbackMode, RollbackBackupFailureReason, RollbackRecoveryOperation,
};
use pretty_assertions::assert_eq;

/// Records actual script invocation outside the checkout so rollback cannot reset the witness.
async fn fixture_with_dispatch_witness() -> Fixture {
    let graph = inline_script_graph(
        "javascript",
        "require('fs').appendFileSync(require('path').join(process.cwd(), '..', 'candidate-dispatches'), 'started\\n'); process.exit(1);",
        /*working_dir*/ None,
        serde_json::json!({}),
        /*timeout_ms*/ 60000,
        /*retry_enabled*/ false,
    );
    let f = Fixture::with_graph(&graph).await;
    assert_single_dispatch(&f);
    f
}

/// Every refused resume must leave the initial failed invocation as the only dispatched script.
fn assert_single_dispatch(f: &Fixture) {
    assert_eq!(
        std::fs::read(f.temp.path().join("candidate-dispatches")).unwrap(),
        b"started\n"
    );
}
/// Forces a real resume transaction conflict after file rollback, leaving a recoverable source.
fn reject_after_rollback(f: &Fixture, mode: ResumeRollbackMode) -> String {
    let db = f.temp.path().join("ora.sqlite3");
    let id = f.id.clone();
    let error = rollback::with_after_rollback_for_test(
        move || {
            rusqlite::Connection::open(db).unwrap().execute(
                "UPDATE workflow_runs SET payload=json_set(COALESCE(payload,'{}'),'$.candidateRace',COALESCE(json_extract(payload,'$.candidateRace'),0)+1) WHERE id=?1", [&id],
            ).unwrap();
        },
        || f.resume(mode),
    ).unwrap_err();
    let PublicError::WorkflowSnapshotIncompatibleWithResume(params) = error.public_error() else {
        panic!("{error:?}");
    };
    params.pre_rollback_checkpoint.clone().unwrap()
}

/// Reads the actual published recovery source by its public entry point.
fn preview(
    f: &Fixture,
    oid: &str,
) -> Result<ora_contracts::PreviewRollbackRecoveryResponse, crate::error::BackendError> {
    f.backend
        .workflow_runs()
        .preview_rollback_recovery(PreviewRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: oid.into(),
        })
}

/// Submits an explicit recovery request, including for sources that must be refused.
fn restore(
    f: &Fixture,
    oid: &str,
    confirmation: String,
) -> Result<ora_contracts::RestoreRollbackRecoveryResponse, crate::error::BackendError> {
    f.backend
        .workflow_runs()
        .restore_rollback_recovery(RestoreRollbackRecoveryRequest {
            run_id: f.id.clone(),
            checkpoint: oid.into(),
            confirmation,
        })
}

/// Supplying the candidate's own valid confirmation must still fail its source eligibility check.
///
/// Encode the known fixture's exact restore operations before the candidate has ever been the
/// latest source. Only after the refusal, temporarily point the real Git alias at the candidate
/// to compare the attempted token with one produced by the public preview, then restore the alias.
fn assert_unpublished_candidate_rejected(
    f: &Fixture,
    name: &str,
    candidate: &str,
    old: &str,
    changed_paths: &[&str],
) {
    let fingerprints = changed_paths
        .iter()
        .map(|path| {
            let file = f.root.join(path);
            (
                *path,
                RollbackRecoveryOperation::Restore,
                (
                    Some(ora_utils::hash::sha256_hex(&std::fs::read(&file).unwrap())),
                    Some(std::fs::metadata(&file).unwrap().permissions().readonly()),
                ),
            )
        })
        .collect::<Vec<_>>();
    let identity = ora_utils::path::PhysicalDirectory::open(&f.root)
        .unwrap()
        .confirmation_identity();
    let data = serde_json::to_vec(&(
        ora_domain::WorkflowRunId::new(&f.id),
        candidate,
        identity,
        fingerprints,
    ))
    .unwrap();
    let confirmation = ora_utils::hash::sha256_hex(&data);
    let refs = f.git(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/ora/checkpoints/rollback-recovery-latest-*",
    ]);
    let alias = refs
        .lines()
        .find_map(|line| line.strip_suffix(&format!(" {old}")))
        .unwrap();
    // A raw loose ref is the independent observation even on Git without --no-recurse.
    let alias_path = f.root.join(".git").join(alias);
    let previous_ref = std::fs::read_to_string(&alias_path).unwrap();
    let previous_target = previous_ref.strip_prefix("ref: ").unwrap().trim_end();
    let before = f.detail();
    let index = std::fs::read(f.root.join(".git/index")).unwrap();
    // Neither an exact candidate token nor the current old-source token can authorize a
    // candidate restore. A later byte-verification or confirmation error would not prove
    // that the source qualification gate actually rejected the request.
    let old_confirmation = preview(f, old).unwrap().confirmation;
    for attempted in [confirmation.clone(), old_confirmation] {
        let error = restore(f, candidate, attempted).unwrap_err();
        assert!(
            matches!(
                error.public_error(),
                PublicError::WorkflowRunNotResumable(params) if params.pre_rollback_checkpoint.is_none()
            ),
            "{error:?}"
        );
    }
    assert!(preview(f, candidate).is_err());
    assert_eq!(f.detail(), before);
    assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
    assert_eq!(std::fs::read_to_string(&alias_path).unwrap(), previous_ref);

    // The temporary alias is only a positive control after the actual unpublished-source
    // refusal. A valid token must not be confused with permission to restore from that source.
    let candidate_ref = format!("refs/ora/checkpoints/{name}");
    f.git(&["symbolic-ref", alias, &candidate_ref]);
    let accepted = preview(f, candidate);
    f.git(&["symbolic-ref", alias, previous_target]);
    let accepted = accepted.unwrap();
    assert_eq!(accepted.confirmation, confirmation);
    assert_eq!(
        accepted
            .changes
            .iter()
            .map(|change| change.path.as_str())
            .collect::<Vec<_>>(),
        changed_paths
    );
    assert!(preview(f, old).is_ok());
}

/// Real candidate creation is followed by an external save, before any rollback write.
#[test]
fn candidate_content_change_refuses_before_first_write_and_retains_old_source() {
    run_test(async {
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            let f = fixture_with_dispatch_witness().await;
            let file = f.root.join("README.md");
            let earlier = f.root.join("AAA.bin");
            std::fs::write(&file, b"old source\n").unwrap();
            let old = reject_after_rollback(&f, mode);
            std::fs::write(&earlier, [1, 0, 255]).unwrap();
            std::fs::write(&file, b"candidate bytes\n").unwrap();
            let before = f.detail();
            let index = std::fs::read(f.root.join(".git/index")).unwrap();
            let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
            let slot = captured.clone();
            let changed = file.clone();
            let error = rollback::recovery::with_snapshot_hook(
                move |name, after| {
                    if after {
                        slot.replace(Some(name.to_owned()));
                        std::fs::write(&changed, b"external save\n").unwrap();
                    }
                },
                || f.resume(mode),
            )
            .unwrap_err();
            assert!(
                matches!(error.public_error(), PublicError::WorkflowRunNotResumable(params) if params.pre_rollback_checkpoint.is_none()),
                "{error:?}"
            );
            let name = captured.borrow_mut().take().unwrap();
            let candidate = f.git(&["rev-parse", &format!("refs/ora/checkpoints/{name}")]);
            let candidate = candidate.trim();
            assert_ne!(candidate, old);
            assert_eq!(std::fs::read(&file).unwrap(), b"external save\n");
            assert_eq!(std::fs::read(&earlier).unwrap(), [1, 0, 255]);
            assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            assert_eq!(f.detail(), before);
            assert_single_dispatch(&f);
            let accepted = preview(&f, &old).unwrap();
            assert_unpublished_candidate_rejected(&f, &name, candidate, &old, &["README.md"]);
            assert_eq!(f.detail(), before);
            assert_single_dispatch(&f);
            assert_eq!(std::fs::read(&file).unwrap(), b"external save\n");
            assert_eq!(std::fs::read(&earlier).unwrap(), [1, 0, 255]);
            restore(&f, &old, accepted.confirmation).unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"old source\n");
        }
    });
}

/// The second verified source is published before actual partial rollback, replacing the first.
#[test]
fn partial_rollback_replaces_previous_recovery_source() {
    run_test(async {
        let f = fixture_with_dispatch_witness().await;
        let file = f.root.join("README.md");
        let earlier = f.root.join("AAA.bin");
        std::fs::write(&file, b"first source\n").unwrap();
        let old = reject_after_rollback(&f, ResumeRollbackMode::Checkpoint);
        // Match the state left by partial rollback so the old confirmation remains current.
        std::fs::write(&file, b"external save\n").unwrap();
        let old_confirmation = preview(&f, &old).unwrap().confirmation;
        std::fs::write(&file, b"second source\n").unwrap();
        std::fs::write(&earlier, [1, 0, 255]).unwrap();
        let before = f.detail();
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let changed = file.clone();
        let deleted = earlier.clone();
        let error = rollback::with_after_rollback_path_for_test(
            move || {
                assert!(!deleted.exists());
                std::fs::write(&changed, b"external save\n").unwrap();
            },
            || f.resume(ResumeRollbackMode::Checkpoint),
        )
        .unwrap_err();
        let PublicError::WorkflowRunNotResumable(params) = error.public_error() else {
            panic!("{error:?}");
        };
        let latest = params.pre_rollback_checkpoint.clone().unwrap();
        assert_ne!(old, latest);
        assert!(!earlier.exists());
        assert_eq!(std::fs::read(&file).unwrap(), b"external save\n");
        assert_eq!(f.detail(), before);
        assert_single_dispatch(&f);
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        assert!(preview(&f, &old).is_err());
        assert!(restore(&f, &old, old_confirmation).is_err());
        let current = preview(&f, &latest).unwrap();
        restore(&f, &latest, current.confirmation).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"second source\n");
        assert_eq!(std::fs::read(&earlier).unwrap(), [1, 0, 255]);
    });
}

/// A real absent tracked path, reversible encoded file, and 80 MiB binary round-trip exactly.
#[test]
fn recovery_restores_original_absence_encoding_and_large_bytes() {
    run_test(async {
        let f = Fixture::new().await;
        let file = f.root.join("README.md");
        let encoded = f.root.join("encoded.txt");
        let large = f.root.join("AAA.bin");
        std::fs::write(
            f.root.join(".git/info/attributes"),
            "encoded.txt working-tree-encoding=UTF-16LE\n",
        )
        .unwrap();
        let encoded_bytes = "原始 bytes\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let large_bytes = [0u8, 255, 73, 16].repeat(20 * 1024 * 1024);
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&encoded, &encoded_bytes).unwrap();
        std::fs::write(&large, &large_bytes).unwrap();
        f.record_changes(&["AAA.bin", "README.md", "encoded.txt"]);
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let saved = reject_after_rollback(&f, ResumeRollbackMode::NodeFiles);
        assert_eq!(std::fs::read(&file).unwrap(), b"seed\n");
        assert!(!encoded.exists());
        assert!(!large.exists());
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        let confirmed = preview(&f, &saved).unwrap();
        restore(&f, &saved, confirmed.confirmation).unwrap();
        assert!(!file.exists());
        assert_eq!(std::fs::read(&encoded).unwrap(), encoded_bytes);
        assert!(std::fs::read(&large).unwrap() == large_bytes);
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
    });
}

/// A changed physical checkout identity cannot authorize writes even when every byte is unchanged.
#[test]
fn candidate_checkout_replacement_preserves_previous_source() {
    run_test(async {
        let f = fixture_with_dispatch_witness().await;
        let file = f.root.join("README.md");
        let earlier = f.root.join("AAA.bin");
        std::fs::write(&file, b"old source\n").unwrap();
        let old = reject_after_rollback(&f, ResumeRollbackMode::Checkpoint);
        std::fs::write(&file, b"same bytes\n").unwrap();
        std::fs::write(&earlier, [1, 0, 255]).unwrap();
        let before = f.detail();
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let root = f.root.clone();
        let retired = f.temp.path().join("retired-checkout");
        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = captured.clone();
        let error = rollback::recovery::with_snapshot_hook(
            move |name, after| {
                if after {
                    slot.replace(Some(name.to_owned()));
                    let original = ora_utils::path::PhysicalDirectory::open(&root).unwrap();
                    std::fs::rename(&root, &retired).unwrap();
                    std::fs::create_dir(&root).unwrap();
                    for entry in std::fs::read_dir(&retired).unwrap() {
                        let entry = entry.unwrap();
                        std::fs::rename(entry.path(), root.join(entry.file_name())).unwrap();
                    }
                    assert_ne!(
                        original,
                        ora_utils::path::PhysicalDirectory::open(&root).unwrap()
                    );
                }
            },
            || f.resume(ResumeRollbackMode::Checkpoint),
        )
        .unwrap_err();
        assert!(
            matches!(error.public_error(), PublicError::WorkflowRunNotResumable(params) if params.pre_rollback_checkpoint.is_none()),
            "{error:?}"
        );
        let name = captured.borrow_mut().take().unwrap();
        let candidate = f.git(&["rev-parse", &format!("refs/ora/checkpoints/{name}")]);
        let candidate = candidate.trim();
        assert_eq!(std::fs::read(&file).unwrap(), b"same bytes\n");
        assert_eq!(std::fs::read(&earlier).unwrap(), [1, 0, 255]);
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        assert_eq!(f.detail(), before);
        assert_single_dispatch(&f);
        let accepted = preview(&f, &old).unwrap();
        assert_unpublished_candidate_rejected(&f, &name, candidate, &old, &[]);
        assert_eq!(f.detail(), before);
        assert_single_dispatch(&f);
        restore(&f, &old, accepted.confirmation).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"old source\n");
    });
}

/// A large lossy file must still be checked before deleting an earlier path, and Keep preserves it.
#[test]
fn large_lossy_file_refuses_rollback_and_keep_preserves_original_bytes() {
    run_test(async {
        let f = Fixture::new().await;
        let large = f.root.join("large.txt");
        let safe = f.root.join("AAA.bin");
        let bytes = b"original bytes!\n".repeat(5 * 1024 * 1024);
        std::fs::write(&large, &bytes).unwrap();
        std::fs::write(&safe, [1, 0, 255]).unwrap();
        f.record_changes(&["AAA.bin", "large.txt"]);
        f.git(&["config", "core.autocrlf", "true"]);
        for mode in [
            ResumeRollbackMode::Checkpoint,
            ResumeRollbackMode::NodeFiles,
        ] {
            f.assert_refused(
                mode,
                "large.txt",
                RollbackBackupFailureReason::TransformedBytes,
            );
        }
        assert!(f.resume(ResumeRollbackMode::Keep).is_ok());
        assert!(std::fs::read(&large).unwrap() == bytes);
        assert_eq!(std::fs::read(&safe).unwrap(), [1, 0, 255]);
    });
}
