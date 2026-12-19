use gitlancer::git::checkpoint_confirmation::{ConfirmedRestorePath, RestorePathState};
use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{
    CliGitRunner, Git, GitCommand, GitExecError, GitOutput, GitRunner, RepoRoot,
    SnapshotWorktreeRequest, WorktreeHandle,
};
use ora_test_support::GitTestScaffold;
use pretty_assertions::assert_eq;
use std::fs;

/// Creates a real repository with a recovery checkpoint containing two files.
fn fixture() -> (GitTestScaffold, Git<CliGitRunner>, WorktreeHandle, String) {
    let scaffold = GitTestScaffold::new("confirmed-restore").unwrap();
    fs::write(scaffold.repo_path().join("a.txt"), b"old-a").unwrap();
    fs::write(scaffold.repo_path().join("b.txt"), b"old-b").unwrap();
    scaffold.stage_all_and_commit("seed").unwrap();
    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(scaffold.repo_path()))
        .unwrap();
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: scaffold.repo_path(),
        })
        .unwrap();
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "recovery",
            message: "recovery",
        })
        .unwrap();
    (scaffold, git, worktree, checkpoint.commit_oid)
}

/// Builds a confirmation from the actual current contents of the named paths.
fn confirm(worktree: &WorktreeHandle, paths: &[&str]) -> Vec<ConfirmedRestorePath> {
    paths
        .iter()
        .map(|path| ConfirmedRestorePath {
            path: (*path).to_owned(),
            state: RestorePathState::capture(worktree, path).unwrap(),
        })
        .collect()
}

/// An unrelated newly created file must remain outside the confirmed restore.
#[test]
fn restores_only_confirmed_paths_even_if_another_file_appears() {
    let (scaffold, git, worktree, checkpoint) = fixture();
    let root = scaffold.repo_path();
    fs::write(root.join("a.txt"), b"changed").unwrap();
    fs::write(root.join("remove.txt"), b"remove").unwrap();
    let confirmed = confirm(&worktree, &["a.txt", "remove.txt"]);
    fs::write(root.join("new.txt"), b"keep").unwrap();
    let response = git
        .restore_confirmed_paths(&worktree, &checkpoint, &confirmed)
        .unwrap();
    assert_eq!(response.restored, vec!["a.txt"]);
    assert_eq!(response.deleted, vec!["remove.txt"]);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old-a");
    assert_eq!(fs::read(root.join("new.txt")).unwrap(), b"keep");
    assert!(!root.join("remove.txt").exists());
}

/// Changing the same number of bytes after confirmation invalidates the entire initial check.
#[test]
fn refuses_same_length_edit_after_confirmation_without_writing_other_paths() {
    let (scaffold, git, worktree, checkpoint) = fixture();
    let root = scaffold.repo_path();
    fs::write(root.join("a.txt"), b"change-a").unwrap();
    fs::write(root.join("b.txt"), b"change-b").unwrap();
    let confirmed = confirm(&worktree, &["a.txt", "b.txt"]);
    fs::write(root.join("b.txt"), b"newest-b").unwrap();
    assert!(
        git.restore_confirmed_paths(&worktree, &checkpoint, &confirmed)
            .is_err()
    );
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"change-a");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"newest-b");
}

/// A formerly missing path that now holds content cannot be overwritten by an old confirmation.
#[test]
fn refuses_a_new_file_at_a_previously_missing_confirmed_path() {
    let (scaffold, git, worktree, checkpoint) = fixture();
    let root = scaffold.repo_path();
    fs::remove_file(root.join("a.txt")).unwrap();
    let confirmed = confirm(&worktree, &["a.txt"]);
    fs::write(root.join("a.txt"), b"new").unwrap();
    assert!(
        git.restore_confirmed_paths(&worktree, &checkpoint, &confirmed)
            .is_err()
    );
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new");
}

/// Saves another confirmed file after Git restores the first one.
struct SaveDuringRestore;

impl GitRunner for SaveDuringRestore {
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        let result = CliGitRunner.run(command)?;
        if command.args.first().is_some_and(|arg| arg == "restore") {
            fs::write(command.cwd.join("b.txt"), b"external save").unwrap();
        }
        Ok(result)
    }
}

/// A save between individual restores leaves the new bytes intact and preserves the snapshot
/// from which the first restored path can be recovered.
#[test]
fn refuses_external_save_after_an_earlier_path_was_restored() {
    let (scaffold, git, worktree, checkpoint) = fixture();
    let root = scaffold.repo_path();
    fs::write(root.join("a.txt"), b"changed-a").unwrap();
    fs::write(root.join("b.txt"), b"changed-b").unwrap();
    let confirmed = confirm(&worktree, &["a.txt", "b.txt"]);
    let recovery = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "pre-restore",
            message: "pre-restore",
        })
        .unwrap();

    let interleaved = Git::new(SaveDuringRestore);
    assert!(
        interleaved
            .restore_confirmed_paths(&worktree, &checkpoint, &confirmed)
            .is_err()
    );
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old-a");
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), b"external save");
    assert_eq!(
        scaffold
            .run_git(["rev-parse", "refs/ora/checkpoints/pre-restore"])
            .unwrap()
            .trim(),
        recovery.commit_oid
    );
    assert_eq!(
        scaffold
            .run_git(["show", "refs/ora/checkpoints/pre-restore:a.txt"])
            .unwrap()
            .trim(),
        "changed-a"
    );
}

/// The digest must reflect binary bytes and the checkout representation of text files.
#[test]
fn checkpoint_digest_matches_binary_and_checkout_bytes() {
    let (scaffold, git, worktree, _) = fixture();
    let root = scaffold.repo_path();
    fs::write(
        root.join(".gitattributes"),
        b"*.txt text eol=crlf\n*.bin -text\n",
    )
    .unwrap();
    let binary = [0xff, 0x00, 0x80, 0x0a];
    fs::write(root.join("binary.bin"), binary).unwrap();
    fs::write(root.join("a.txt"), b"one\r\ntwo\r\n").unwrap();
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "binary-backup",
            message: "binary backup",
        })
        .unwrap()
        .commit_oid;
    for path in ["a.txt", "binary.bin"] {
        let RestorePathState::File { sha256, .. } =
            RestorePathState::capture(&worktree, path).unwrap()
        else {
            panic!("expected a file");
        };
        assert_eq!(
            git.checkpoint_restored_sha256(&worktree, &checkpoint, path, /*attr_source*/ None)
                .unwrap(),
            Some(sha256)
        );
    }
    assert_eq!(
        git.checkpoint_restored_sha256(
            &worktree,
            &checkpoint,
            "missing.bin",
            /*attr_source*/ None
        )
        .unwrap(),
        None
    );
}

/// Demonstrates the actual two-file checkout hazard when recovery changes attributes.
#[test]
fn checkpoint_digest_detects_bytes_lost_after_attribute_recovery() {
    let (scaffold, git, worktree, _) = fixture();
    let root = scaffold.repo_path();
    let path = ".env";
    fs::write(root.join(path), b"old setting").unwrap();
    fs::write(root.join(".gitattributes"), b".env -text\n").unwrap();
    let target = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "attribute-target",
            message: "attribute target",
        })
        .unwrap()
        .commit_oid;
    fs::write(
        root.join(".gitattributes"),
        b".env working-tree-encoding=UTF-16LE\n",
    )
    .unwrap();
    let encoded: Vec<u8> = "manual edit"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(root.join(path), &encoded).unwrap();
    let backup = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "attribute-backup",
            message: "attribute backup",
        })
        .unwrap()
        .commit_oid;
    let expected = ora_utils::hash::sha256_hex(&encoded);
    assert_eq!(
        git.checkpoint_restored_sha256(&worktree, &backup, path, /*attr_source*/ None)
            .unwrap(),
        Some(expected.clone())
    );
    let future = git
        .checkpoint_restored_sha256(&worktree, &backup, path, Some(&target))
        .unwrap()
        .unwrap();
    assert_ne!(future, expected);
    // A normal Git restore of both paths in one invocation uses the current attributes.
    let checkout = |oid: &str| {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args([
                "restore",
                &format!("--source={oid}"),
                "--worktree",
                "--",
                ".gitattributes",
                path,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    checkout(&target);
    checkout(&backup);
    let restored = fs::read(root.join(path)).unwrap();
    assert_ne!(restored, encoded);
    assert_eq!(ora_utils::hash::sha256_hex(&restored), future);
}

/// An ignored nested attribute file is absent in both trees but still controls checkout.
#[test]
fn rejects_ignored_attribute_macro_in_mixed_recovery_context() {
    let (scaffold, git, worktree, _) = fixture();
    let root = scaffold.repo_path();
    let folder = root.join(".env-dir");
    fs::create_dir(&folder).unwrap();
    let path = ".env-dir/settings.env";
    let attributes = folder.join(".gitattributes");
    let config = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    config(&["config", "core.autocrlf", "false"]);
    config(&["config", "filter.local-profile.clean", "cat"]);
    config(&["config", "filter.local-profile.smudge", "sed '/^local=/d'"]);
    config(&["config", "filter.local-profile.required", "true"]);
    fs::write(
        root.join(".git").join("info").join("exclude"),
        b".env-dir/.gitattributes\n",
    )
    .unwrap();
    fs::write(
        root.join(".gitattributes"),
        b"[attr]local-profile filter=local-profile\n",
    )
    .unwrap();
    fs::write(&attributes, b"settings.env local-profile\n").unwrap();
    fs::write(root.join(path), b"old setting\n").unwrap();
    let target = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "macro-target",
            message: "macro target",
        })
        .unwrap()
        .commit_oid;
    fs::write(root.join(".gitattributes"), b"# no macro\n").unwrap();
    let original = b"manual setting\nlocal=private\n";
    fs::write(root.join(path), original).unwrap();
    let backup = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "macro-backup",
            message: "macro backup",
        })
        .unwrap()
        .commit_oid;
    for oid in [&target, &backup] {
        assert!(
            !git.checkpoint_regular_file(&worktree, oid, ".env-dir/.gitattributes")
                .unwrap()
        );
    }
    let expected = ora_utils::hash::sha256_hex(original);
    for source in [None, Some(target.as_str()), Some(backup.as_str())] {
        assert_eq!(
            git.checkpoint_restored_sha256(&worktree, &backup, path, source)
                .unwrap(),
            Some(expected.clone())
        );
    }
    let error = git
        .verify_recovery_attributes(&worktree, &target, &backup, path, &[".gitattributes"])
        .unwrap_err();
    assert!(error.to_string().contains(".env-dir/.gitattributes"));
    assert_eq!(fs::read(root.join(path)).unwrap(), original);
    // The real checkout still sees the ignored attributes; the old three tree-only
    // checks above missed the macro activated by the first restore.
    for oid in [&target, &backup] {
        config(&[
            "restore",
            &format!("--source={oid}"),
            "--worktree",
            "--",
            ".gitattributes",
            path,
        ]);
    }
    assert_eq!(fs::read(root.join(path)).unwrap(), b"manual setting\n");
    assert_eq!(
        fs::read(&attributes).unwrap(),
        b"settings.env local-profile\n"
    );
}

/// Only complete attribute contexts with at most one changing ancestor can be proven.
#[test]
fn verifies_complete_attributes_and_rejects_index_fallback_or_partial_contexts() {
    let (scaffold, git, worktree, _) = fixture();
    scaffold
        .run_git(["config", "core.autocrlf", "false"])
        .unwrap();
    let root = scaffold.repo_path();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    let attr = root.join(".gitattributes");
    let nested_attr = nested.join(".gitattributes");
    fs::write(&attr, b"# old root\n").unwrap();
    fs::write(&nested_attr, b"# old nested\n").unwrap();
    fs::write(nested.join("settings.env"), b"old data\n").unwrap();
    scaffold.stage_all_and_commit("attribute seed").unwrap();
    let snapshot = |name: &str| {
        git.snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name,
            message: name,
        })
        .unwrap()
        .commit_oid
    };
    let target = snapshot("attribute-base");
    fs::write(&attr, b"# new root\n").unwrap();
    let path = "nested/settings.env";
    let backup = snapshot("single-attribute");
    assert!(
        git.verify_recovery_attributes(&worktree, &target, &backup, path, &[".gitattributes"])
            .unwrap()
    );
    fs::write(&nested_attr, b"# new nested\n").unwrap();
    let mixed = snapshot("mixed-attributes");
    let error = git
        .verify_recovery_attributes(
            &worktree,
            &target,
            &mixed,
            path,
            &[".gitattributes", "nested/.gitattributes"],
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("multiple changing attribute files")
    );
    fs::write(&nested_attr, b"# old nested\n").unwrap();
    fs::remove_file(&attr).unwrap();
    let absent = snapshot("index-fallback");
    let error = git
        .verify_recovery_attributes(&worktree, &target, &absent, path, &[".gitattributes"])
        .unwrap_err();
    assert!(error.to_string().contains("real Git index"));
}
