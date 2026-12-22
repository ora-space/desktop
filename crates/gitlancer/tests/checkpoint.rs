use std::path::{Path, PathBuf};

use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{
    ChangedSinceRequest, CliGitRunner, Git, RepoRoot, RestoreAllRequest, RestorePathsRequest,
    SnapshotWorktreeRequest,
};
use ora_test_support::GitTestScaffold as TestScaffold;
use pretty_assertions::assert_eq;

/// Creates an initial commit so checkpoint tests can start from a non-empty history.
fn seed_repository(scaffold: &TestScaffold) {
    scaffold
        .write_file(scaffold.repo_path(), "README.md", "seed repository\n")
        .expect("write seed file");
    scaffold
        .stage_all_and_commit("chore: seed repository")
        .expect("create initial commit");
}

/// Returns a typed runtime and the main worktree handle for one scaffold.
fn runtime_worktree(scaffold: &TestScaffold) -> (Git<CliGitRunner>, gitlancer::WorktreeHandle) {
    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(scaffold.repo_path()))
        .expect("discover repository");
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: scaffold.repo_path(),
        })
        .expect("find main worktree");
    (git, worktree)
}

/// Recovery refs live in the common repository, even when the plan owns a linked worktree.
/// An intermediate symbolic ref must never be accepted on either native or older Git.
#[test]
fn checkpoint_alias_proof_uses_the_common_direct_ref_and_rejects_chains() {
    let scaffold = TestScaffold::new("recovery-direct-alias").unwrap();
    seed_repository(&scaffold);
    let (git, main) = runtime_worktree(&scaffold);
    let linked_root = scaffold
        .create_linked_worktree("recovery-linked", "recovery-linked")
        .unwrap();
    let repo = git
        .discover_repository(RepoRoot::new(&linked_root))
        .unwrap();
    let linked = git
        .find_worktree(FindWorktreeRequest {
            repository: &repo,
            candidate_path: &linked_root,
        })
        .unwrap();
    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &linked,
            name: "recovery-target",
            message: "direct recovery",
        })
        .unwrap();
    git.verify_checkpoint_alias(&linked, "recovery-target")
        .unwrap();
    assert_eq!(
        scaffold
            .run_git([
                "for-each-ref",
                "--format=%(refname)",
                "refs/ora/checkpoints/recovery-probe-*"
            ])
            .unwrap(),
        ""
    );
    git.set_checkpoint_alias(&linked, "latest", "recovery-target")
        .unwrap();
    for worktree in [&main, &linked] {
        assert_eq!(
            git.checkpoint_alias_target(worktree, "latest").unwrap(),
            "recovery-target"
        );
        assert_eq!(
            git.read_checkpoint_ref(worktree, "recovery-target")
                .unwrap(),
            snapshot.commit_oid
        );
    }
    scaffold
        .run_git([
            "symbolic-ref",
            "refs/ora/checkpoints/intermediate",
            "refs/ora/checkpoints/recovery-target",
        ])
        .unwrap();
    git.set_checkpoint_alias(&linked, "latest", "intermediate")
        .unwrap();
    assert!(git.checkpoint_alias_target(&linked, "latest").is_err());
    assert!(git.checkpoint_alias_target(&main, "latest").is_err());
}

/// Only the native backend can interpret filesystem symlinks as Git refs; the legacy
/// compatibility reader must fail closed and explain the missing direct-ref capability.
#[cfg(unix)]
#[test]
fn checkpoint_alias_proof_refuses_legacy_symlink_and_malformed_refs() {
    let scaffold = TestScaffold::new("legacy-recovery-alias").unwrap();
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    git.snapshot_worktree(SnapshotWorktreeRequest {
        worktree: &worktree,
        name: "target",
        message: "direct target",
    })
    .unwrap();
    let directory = scaffold.repo_path().join(".git/refs/ora/checkpoints");
    let alias = directory.join("legacy-alias");
    assert!(
        git.checkpoint_alias_target(&worktree, "legacy-alias")
            .is_err()
    );
    if scaffold
        .run_git(["symbolic-ref", "--no-recurse", "HEAD"])
        .is_ok()
    {
        return;
    }
    std::fs::write(
        &alias,
        b"ref: refs/ora/checkpoints/target\nref: refs/ora/checkpoints/other\n",
    )
    .unwrap();
    assert!(
        git.checkpoint_alias_target(&worktree, "legacy-alias")
            .is_err()
    );
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(directory.join("target"), &alias).unwrap();
    assert!(matches!(
        git.checkpoint_alias_target(&worktree, "legacy-alias"),
        Err(gitlancer::GitlancerError::RecoveryCapabilityUnavailable {
            minimum_version: "2.39",
            ..
        })
    ));
    assert!(
        std::fs::symlink_metadata(&alias)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// Reads the current HEAD commit, or `None` when the branch is still unborn.
fn head_commit(scaffold: &TestScaffold) -> Option<String> {
    scaffold
        .run_git(["rev-parse", "--verify", "--quiet", "HEAD"])
        .ok()
        .map(|oid| oid.trim().to_string())
        .filter(|oid| !oid.is_empty())
}

/// Asserts that the real index still matches HEAD (`git diff --cached --quiet`).
fn assert_real_index_untouched(scaffold: &TestScaffold) {
    scaffold
        .run_git(["diff", "--cached", "--quiet"])
        .expect("real index should remain unchanged");
}

/// Reads a worktree file as UTF-8 with newline normalization so Windows autocrlf does not fail tests.
fn read_normalized(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// Lists blob paths in a tree so tests can assert a checkpoint captured the expected files.
fn tree_paths(scaffold: &TestScaffold, tree_oid: &str) -> Vec<String> {
    let output = scaffold
        .run_git(["ls-tree", "-r", "--name-only", tree_oid])
        .expect("list tree paths");
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Verifies a snapshot of a committed repo with an untracked file and a modified tracked file.
#[test]
fn snapshot_worktree_captures_untracked_and_modified_files_without_touching_head_or_index() {
    let scaffold = TestScaffold::new("checkpoint-snapshot-dirty").expect("create scaffold");
    seed_repository(&scaffold);
    let head_before = head_commit(&scaffold).expect("seeded repository has HEAD");
    scaffold
        .write_file(
            scaffold.repo_path(),
            "README.md",
            "seed repository\nchanged\n",
        )
        .expect("modify tracked file");
    scaffold
        .write_file(scaffold.repo_path(), "untracked.txt", "new file\n")
        .expect("write untracked file");
    assert_real_index_untouched(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);

    let response = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "node-1",
            message: "ora checkpoint: dirty worktree",
        })
        .expect("snapshot dirty worktree");

    let resolved = scaffold
        .run_git(["rev-parse", "refs/ora/checkpoints/node-1"])
        .expect("resolve checkpoint ref");
    assert_eq!(resolved.trim(), response.commit_oid);
    let mut paths = tree_paths(&scaffold, &response.tree_oid);
    paths.sort();
    assert_eq!(
        paths,
        vec!["README.md".to_string(), "untracked.txt".to_string()]
    );
    assert_eq!(
        head_commit(&scaffold).as_deref(),
        Some(head_before.as_str())
    );
    assert_real_index_untouched(&scaffold);
}

/// Verifies a snapshot of an empty repository succeeds and writes a parentless commit.
#[test]
fn snapshot_worktree_succeeds_on_an_empty_repository() {
    let scaffold = TestScaffold::new("checkpoint-snapshot-empty").expect("create scaffold");
    scaffold
        .write_file(scaffold.repo_path(), "first.txt", "hello\n")
        .expect("write untracked file");
    let (git, worktree) = runtime_worktree(&scaffold);

    let response = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "empty-node",
            message: "ora checkpoint: empty repo",
        })
        .expect("snapshot empty repository");

    let resolved = scaffold
        .run_git(["rev-parse", "refs/ora/checkpoints/empty-node"])
        .expect("resolve checkpoint ref");
    assert_eq!(resolved.trim(), response.commit_oid);
    assert!(
        scaffold
            .run_git([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{}^", response.commit_oid)
            ])
            .is_err(),
        "empty-repo checkpoint must have no parent"
    );
    assert_eq!(head_commit(&scaffold), None);
    assert_real_index_untouched(&scaffold);
}

/// Verifies add/modify/delete after a checkpoint produce the matching statuses and counts.
#[test]
fn changed_since_reports_added_modified_and_deleted_paths() {
    let scaffold = TestScaffold::new("checkpoint-changed-since").expect("create scaffold");
    scaffold
        .write_file(scaffold.repo_path(), "keep.txt", "keep\n")
        .expect("write keep");
    scaffold
        .write_file(scaffold.repo_path(), "tracked.txt", "orig\n")
        .expect("write tracked");
    scaffold
        .write_file(scaffold.repo_path(), "gone.txt", "gone\n")
        .expect("write gone");
    scaffold
        .stage_all_and_commit("chore: seed tracked files")
        .expect("commit seed");
    let (git, worktree) = runtime_worktree(&scaffold);
    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "before-edits",
            message: "ora checkpoint: before edits",
        })
        .expect("snapshot before edits");

    scaffold
        .write_file(scaffold.repo_path(), "added.txt", "add\n")
        .expect("add file");
    scaffold
        .write_file(scaffold.repo_path(), "tracked.txt", "orig\nmod\n")
        .expect("modify file");
    std::fs::remove_file(scaffold.repo_path().join("gone.txt")).expect("delete file");

    let mut entries = git
        .changed_since(ChangedSinceRequest {
            worktree: &worktree,
            commit_oid: &snapshot.commit_oid,
        })
        .expect("diff since checkpoint")
        .entries;
    entries.sort_by(|left, right| left.path.cmp(&right.path));

    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].path, "added.txt");
    assert_eq!(entries[0].status, gitlancer::ChangeStatus::Added);
    assert_eq!(entries[0].additions, Some(1));
    assert_eq!(entries[0].deletions, Some(0));
    assert_eq!(entries[1].path, "gone.txt");
    assert_eq!(entries[1].status, gitlancer::ChangeStatus::Deleted);
    assert_eq!(entries[1].additions, Some(0));
    assert_eq!(entries[1].deletions, Some(1));
    assert_eq!(entries[2].path, "tracked.txt");
    assert_eq!(entries[2].status, gitlancer::ChangeStatus::Modified);
    assert_eq!(entries[2].additions, Some(1));
    assert_eq!(entries[2].deletions, Some(0));
}

/// Restoring the modified and added paths leaves the deleted file deleted and the index untouched.
#[test]
fn restore_paths_restores_modified_and_deletes_added_without_touching_index() {
    let (scaffold, git, worktree, commit_oid) = dirty_after_checkpoint("checkpoint-restore-paths");

    git.restore_paths(RestorePathsRequest {
        worktree: &worktree,
        commit_oid: &commit_oid,
        paths: &["tracked.txt".to_string(), "added.txt".to_string()],
    })
    .expect("restore selected paths");

    assert_eq!(
        read_normalized(&scaffold.repo_path().join("tracked.txt")),
        "orig\n"
    );
    assert!(!scaffold.repo_path().join("added.txt").exists());
    assert!(!scaffold.repo_path().join("gone.txt").exists());
    assert_real_index_untouched(&scaffold);
}

/// Restore treats recorded filenames literally, so previewing one path cannot authorize another.
#[test]
fn restore_paths_does_not_expand_file_name_as_pathspec() {
    let scaffold = TestScaffold::new("checkpoint-restore-literal").unwrap();
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    let literal = scaffold.repo_path().join("note[1].txt");
    let sibling = scaffold.repo_path().join("note1.txt");
    std::fs::write(&literal, "literal").unwrap();
    std::fs::write(&sibling, "sibling").unwrap();
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "literal",
            message: "literal restore test",
        })
        .unwrap();
    std::fs::write(&literal, "changed literal").unwrap();
    std::fs::write(&sibling, "changed sibling").unwrap();
    git.restore_paths(RestorePathsRequest {
        worktree: &worktree,
        commit_oid: &checkpoint.commit_oid,
        paths: &["note[1].txt".to_string()],
    })
    .unwrap();
    assert_eq!(std::fs::read_to_string(literal).unwrap(), "literal");
    assert_eq!(std::fs::read_to_string(sibling).unwrap(), "changed sibling");
}

/// Restoring every changed path returns the worktree to the checkpoint tree.
#[test]
fn restore_all_matches_the_checkpoint_tree_without_touching_index() {
    let (scaffold, git, worktree, commit_oid) = dirty_after_checkpoint("checkpoint-restore-all");

    let mut paths = git
        .restore_all_paths(ChangedSinceRequest {
            worktree: &worktree,
            commit_oid: &commit_oid,
        })
        .expect("plan restore paths");
    paths.sort();
    assert_eq!(paths, ["added.txt", "gone.txt", "tracked.txt"]);
    assert!(scaffold.repo_path().join("added.txt").exists());
    assert!(!scaffold.repo_path().join("gone.txt").exists());
    assert_real_index_untouched(&scaffold);

    let preview = git
        .read_restored_file(&worktree, &commit_oid, "tracked.txt", 64)
        .unwrap()
        .unwrap();
    assert_eq!(
        git.read_restored_file(&worktree, &commit_oid, "added.txt", 64)
            .unwrap(),
        None
    );
    assert!(
        git.read_restored_file(&worktree, &commit_oid, "tracked.txt", 1)
            .is_err()
    );
    git.restore_all(RestoreAllRequest {
        worktree: &worktree,
        commit_oid: &commit_oid,
    })
    .expect("restore all paths");
    assert_eq!(
        preview,
        std::fs::read_to_string(scaffold.repo_path().join("tracked.txt")).unwrap()
    );

    let remaining = git
        .changed_since(ChangedSinceRequest {
            worktree: &worktree,
            commit_oid: &commit_oid,
        })
        .expect("diff after restore_all")
        .entries;
    assert_eq!(remaining, Vec::new());
    assert_eq!(
        read_normalized(&scaffold.repo_path().join("tracked.txt")),
        "orig\n"
    );
    assert_eq!(
        read_normalized(&scaffold.repo_path().join("gone.txt")),
        "gone\n"
    );
    assert!(!scaffold.repo_path().join("added.txt").exists());
    assert_real_index_untouched(&scaffold);
}

/// Invalid UTF-8 in a checkpoint must remain unreviewable rather than silently normalized.
#[test]
fn restored_file_preview_refuses_invalid_utf8() {
    let scaffold = TestScaffold::new("checkpoint-preview-invalid-utf8").unwrap();
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    std::fs::write(scaffold.repo_path().join("entry.txt"), [0xff, 0xfe]).unwrap();
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "preview-invalid-utf8",
            message: "invalid UTF-8 fixture",
        })
        .unwrap();
    assert!(
        matches!(git.read_restored_file(&worktree, &checkpoint.commit_oid, "entry.txt", 64), Err(gitlancer::GitlancerError::Exec(gitlancer::GitExecError::OutputReadFailed { source, .. })) if source.kind() == std::io::ErrorKind::InvalidData)
    );
}

/// Real Git smudge filters run during preview. A noisy or stalled filter must fail within the
/// same bounded read contract and leave both the worktree entry and the index untouched.
#[test]
fn restored_file_preview_bounds_filter_diagnostics_and_time() {
    let scaffold = TestScaffold::new("checkpoint-filter-bounds").unwrap();
    seed_repository(&scaffold);
    std::fs::write(
        scaffold.repo_path().join(".gitattributes"),
        "entry.txt filter=preview\n",
    )
    .unwrap();
    std::fs::write(scaffold.repo_path().join("entry.txt"), "original\n").unwrap();
    scaffold.stage_all_and_commit("seed entry").unwrap();
    let (git, worktree) = runtime_worktree(&scaffold);
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "filter-bounds",
            message: "filter bounds",
        })
        .unwrap();
    let entry = scaffold.repo_path().join("entry.txt");
    std::fs::write(&entry, "current\n").unwrap();
    let index = std::fs::read(scaffold.repo_path().join(".git/index")).unwrap();
    scaffold
        .run_git([
            "config",
            "filter.preview.smudge",
            "i=0; while test $i -lt 500; do printf 1234567890 >&2; i=$((i+1)); done; cat",
        ])
        .unwrap();
    assert!(matches!(
        git.read_restored_file(&worktree, &checkpoint.commit_oid, "entry.txt", 64),
        Err(gitlancer::GitlancerError::Exec(
            gitlancer::GitExecError::OutputTooLarge {
                stream: "stderr",
                limit: 4096
            }
        ))
    ));
    scaffold
        .run_git(["config", "filter.preview.smudge", "sleep 12; cat"])
        .unwrap();
    let started = std::time::Instant::now();
    assert!(
        matches!(git.read_restored_file(&worktree, &checkpoint.commit_oid, "entry.txt", 64), Err(gitlancer::GitlancerError::Exec(gitlancer::GitExecError::OutputReadFailed { source, .. })) if source.kind() == std::io::ErrorKind::TimedOut)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(12));
    scaffold
        .run_git([
            "config",
            "filter.preview.smudge",
            "i=0; while test $i -lt 500; do printf 1234567890 >&2; i=$((i+1)); done; sleep 20; cat",
        ])
        .unwrap();
    let started = std::time::Instant::now();
    let error = git
        .read_restored_file(&worktree, &checkpoint.commit_oid, "entry.txt", 64)
        .unwrap_err();
    assert!(
        matches!(&error, gitlancer::GitlancerError::Exec(gitlancer::GitExecError::OutputReadFailed { source, .. }) if source.kind() == std::io::ErrorKind::TimedOut)
            || matches!(
                &error,
                gitlancer::GitlancerError::Exec(gitlancer::GitExecError::OutputTooLarge {
                    stream: "stderr",
                    limit: 4096
                })
            ),
        "unexpected filter failure: {error:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    assert_eq!(std::fs::read_to_string(entry).unwrap(), "current\n");
    assert_eq!(
        std::fs::read(scaffold.repo_path().join(".git/index")).unwrap(),
        index
    );
}

/// Restore rejects traversal and absolute paths before touching the worktree.
#[test]
fn restore_paths_rejects_parent_and_absolute_paths() {
    let scaffold = TestScaffold::new("checkpoint-restore-reject").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "reject",
            message: "ora checkpoint: reject paths",
        })
        .expect("snapshot");
    let absolute = PathBuf::from(if cfg!(windows) {
        r"C:\Windows\ora-checkpoint-reject.txt"
    } else {
        "/tmp/ora-checkpoint-reject.txt"
    });

    let parent = git.restore_paths(RestorePathsRequest {
        worktree: &worktree,
        commit_oid: &snapshot.commit_oid,
        paths: &["../x".to_string()],
    });
    assert!(parent.is_err(), "parent-dir path must be rejected");

    let absolute_result = git.restore_paths(RestorePathsRequest {
        worktree: &worktree,
        commit_oid: &snapshot.commit_oid,
        paths: &[absolute.to_string_lossy().into_owned()],
    });
    assert!(absolute_result.is_err(), "absolute path must be rejected");
    assert!(scaffold.repo_path().join("README.md").exists());
}

/// Snapshots a seeded repo, then adds/modifies/deletes files so restore tests share one fixture.
fn dirty_after_checkpoint(
    name: &str,
) -> (
    TestScaffold,
    Git<CliGitRunner>,
    gitlancer::WorktreeHandle,
    String,
) {
    let scaffold = TestScaffold::new(name).expect("create scaffold");
    scaffold
        .write_file(scaffold.repo_path(), "tracked.txt", "orig\n")
        .expect("write tracked");
    scaffold
        .write_file(scaffold.repo_path(), "gone.txt", "gone\n")
        .expect("write gone");
    scaffold
        .stage_all_and_commit("chore: seed restore fixture")
        .expect("commit seed");
    let (git, worktree) = runtime_worktree(&scaffold);
    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "restore",
            message: "ora checkpoint: restore fixture",
        })
        .expect("snapshot before dirtying");
    scaffold
        .write_file(scaffold.repo_path(), "added.txt", "add\n")
        .expect("add file");
    scaffold
        .write_file(scaffold.repo_path(), "tracked.txt", "orig\nmod\n")
        .expect("modify file");
    std::fs::remove_file(scaffold.repo_path().join("gone.txt")).expect("delete file");
    (scaffold, git, worktree, snapshot.commit_oid)
}

/// Recovery scopes can exceed the Windows process command-line limit, even for small files.
#[test]
fn checkpoint_round_trips_large_utf8_metadata_without_touching_index() {
    let scaffold = TestScaffold::new("checkpoint-large-metadata").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    let message = format!("ora recovery scope\n\n{}", "目录/文件路径-".repeat(12000));
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "large-metadata",
            message: &message,
        })
        .expect("write checkpoint");
    assert_eq!(
        git.checkpoint_message(&worktree, &checkpoint.commit_oid)
            .unwrap()
            .trim_end(),
        message
    );
    assert_real_index_untouched(&scaffold);
}

/// Tree identity is read from the immutable checkpoint, never from a moving ref.
#[test]
fn checkpoint_tree_oid_resolves_only_existing_objects() {
    let scaffold = TestScaffold::new("checkpoint-tree-identity").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, worktree) = runtime_worktree(&scaffold);
    let checkpoint = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "tree-identity",
            message: "checkpoint tree identity",
        })
        .unwrap();
    assert_eq!(
        git.checkpoint_tree_oid(&worktree, &checkpoint.commit_oid)
            .unwrap(),
        checkpoint.tree_oid
    );
    assert!(git.checkpoint_tree_oid(&worktree, "HEAD").is_err());
    assert!(git.checkpoint_tree_oid(&worktree, &"0".repeat(40)).is_err());
    assert_real_index_untouched(&scaffold);
}
