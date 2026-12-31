use std::ffi::OsStr;
use std::path::Path;

use gitlancer::git::base_branch::{
    ListWorktreeBasesRequest, ResolveWorktreeBaseCommitRequest, WorktreeBase,
};
use gitlancer::git::branch::{
    BranchDeletionMode, CreateBranchRequest, DeleteBranchRequest, ListBranchesRequest,
    ResolveCurrentBranchRequest,
};
use gitlancer::git::commit::{AddRequest, CommitRequest, UnstageRequest};
use gitlancer::git::diff::{DiffFile, DiffRequest, DiffScope};
use gitlancer::git::repository::ListWorktreesRequest;
use gitlancer::git::status::StatusRequest;
use gitlancer::git::worktree::{
    CreateWorktreeRequest, DeleteWorktreeRequest, FindWorktreeRequest,
    ResolveWorktreeByBranchRequest, ResolveWorktreeRequest, WorktreeDeletionMode,
};
use gitlancer::{
    BranchName, CliGitRunner, CommitId, Git, GitCommand, GitExecError, GitOutput, GitRunner,
    GitlancerError, RepoRoot, WorktreeKind, WorktreeRoot,
};
use ora_test_support::GitTestScaffold as TestScaffold;
use ora_utils::path::canonicalize_longest_existing_prefix;
use pretty_assertions::assert_eq;

/// Creates an initial commit so linked worktrees can be created from a valid repository history.
fn seed_repository(scaffold: &TestScaffold) {
    scaffold
        .write_file(scaffold.repo_path(), "README.md", "seed repository\n")
        .expect("write seed file");
    scaffold
        .stage_all_and_commit("chore: seed repository")
        .expect("create initial commit");
}

/// Returns a typed runtime and repository handle for one scaffold so lifecycle tests can focus on behavior.
fn runtime_repository(scaffold: &TestScaffold) -> (Git<CliGitRunner>, gitlancer::Repository) {
    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(scaffold.repo_path()))
        .expect("discover repository");

    (git, repository)
}

#[test]
fn unstage_protects_gitlinks_hidden_from_review_by_git_config() {
    let scaffold = TestScaffold::new("unstage-hidden-gitlink").unwrap();
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: scaffold.repo_path(),
        })
        .unwrap();
    let head = scaffold.run_git(["rev-parse", "HEAD"]).unwrap();
    scaffold.run_git(["mv", "README.md", "moved"]).unwrap();
    scaffold
        .run_git([
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},README.md/submodule", head.trim()),
        ])
        .unwrap();
    scaffold
        .run_git(["config", "diff.ignoreSubmodules", "all"])
        .unwrap();
    let before = scaffold.run_git(["write-tree"]).unwrap();
    assert!(matches!(
        git.unstage(UnstageRequest {
            worktree: &worktree,
            paths: vec![worktree.resolve_repo_relative_path("moved").unwrap()],
        }),
        Err(GitlancerError::Domain(
            gitlancer::DomainError::UnstageConflict(_)
        ))
    ));
    assert_eq!(scaffold.run_git(["write-tree"]).unwrap(), before);
}

#[test]
fn unstaging_a_new_child_preserves_the_staged_parent_deletion() {
    let scaffold = TestScaffold::new("unstage-child").unwrap();
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let root = scaffold.repo_path();
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    scaffold.run_git(["rm", "README.md"]).unwrap();
    scaffold
        .write_file(root, "README.md/new", "different\n")
        .unwrap();
    scaffold.run_git(["add", "README.md/new"]).unwrap();
    git.unstage(UnstageRequest {
        worktree: &worktree,
        paths: vec![
            worktree
                .resolve_repo_relative_path("README.md/new")
                .unwrap(),
        ],
    })
    .unwrap();
    assert_eq!(
        scaffold
            .run_git(["diff", "--cached", "--name-status"])
            .unwrap()
            .trim(),
        "D\tREADME.md"
    );
}

/// A rename may cover its own destination, but never another staged blob.
#[test]
fn unstaging_rename_protects_partial_descendants_and_handles_nested_destinations() {
    for nested in [true, false] {
        let scaffold = TestScaffold::new("unstage-nested").unwrap();
        seed_repository(&scaffold);
        let (git, repository) = runtime_repository(&scaffold);
        let root = scaffold.repo_path();
        let worktree = git
            .find_worktree(FindWorktreeRequest {
                repository: &repository,
                candidate_path: root,
            })
            .unwrap();
        let dest = if nested { "README.md/a" } else { "moved" };
        std::fs::remove_file(root.join("README.md")).unwrap();
        std::fs::create_dir(root.join("README.md")).unwrap();
        scaffold
            .write_file(root, dest, "seed repository\n")
            .unwrap();
        if !nested {
            scaffold
                .write_file(root, "README.md/other", "index\n")
                .unwrap();
        }
        scaffold.run_git(["add", "-A"]).unwrap();
        if !nested {
            scaffold
                .write_file(root, "README.md/other", "working\n")
                .unwrap();
        }
        let before = scaffold.run_git(["ls-files", "-s"]).unwrap();
        let result = git.unstage(UnstageRequest {
            worktree: &worktree,
            paths: vec![worktree.resolve_repo_relative_path(dest).unwrap()],
        });
        if nested {
            result.unwrap();
            assert!(scaffold.run_git(["diff", "--cached"]).unwrap().is_empty());
        } else {
            assert!(matches!(
                result,
                Err(GitlancerError::Domain(
                    gitlancer::DomainError::UnstageConflict(_)
                ))
            ));
            assert_eq!(scaffold.run_git(["ls-files", "-s"]).unwrap(), before);
        }
    }
}

#[cfg(unix)]
#[test]
fn unstaging_rejects_lossy_rename_sources() {
    use std::os::unix::ffi::OsStrExt;
    let scaffold = TestScaffold::new("unstage-invalid").unwrap();
    seed_repository(&scaffold);
    let root = scaffold.repo_path();
    let source = root.join(OsStr::from_bytes(b"bad\xff"));
    std::fs::write(&source, "source\n").unwrap();
    scaffold.run_git(["add", "-A"]).unwrap();
    scaffold.run_git(["commit", "-m", "source"]).unwrap();
    std::fs::rename(source, root.join("moved")).unwrap();
    scaffold.write_file(root, "bad�", "unrelated\n").unwrap();
    scaffold.run_git(["add", "-A"]).unwrap();
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let before = scaffold.run_git(["write-tree"]).unwrap();
    assert!(
        git.unstage(UnstageRequest {
            worktree: &worktree,
            paths: vec![worktree.resolve_repo_relative_path("moved").unwrap()],
        })
        .is_err()
    );
    assert_eq!(scaffold.run_git(["write-tree"]).unwrap(), before);
}

/// One rename row owns both index paths, even when the name looks like a Git glob.
#[test]
fn unstaging_rename_keeps_unrelated_index_entries_and_worktree_content() {
    let scaffold = TestScaffold::new("unstage-rename").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: scaffold.repo_path(),
        })
        .expect("open worktree");
    scaffold
        .run_git(["mv", "README.md", "new [a].md"])
        .expect("rename");
    scaffold
        .write_file(scaffold.repo_path(), "new a.md", "unrelated\n")
        .expect("write unrelated file");
    scaffold
        .run_git(["add", "new a.md"])
        .expect("stage unrelated file");
    git.unstage(UnstageRequest {
        worktree: &worktree,
        paths: vec![
            worktree
                .resolve_repo_relative_path("new [a].md")
                .expect("path"),
        ],
    })
    .expect("unstage rename");
    assert_eq!(
        scaffold
            .run_git(["diff", "--cached", "--name-status"])
            .expect("read index")
            .trim(),
        "A\tnew a.md"
    );
    assert_eq!(
        std::fs::read_to_string(scaffold.repo_path().join("new [a].md"))
            .expect("read renamed file")
            .trim(),
        "seed repository"
    );
}

/// Verifies the production Git runner returns the attached branch name from the real ref database.
#[test]
fn runtime_resolves_attached_head_branch() {
    let scaffold = TestScaffold::new("runtime-resolves-attached-head").expect("create scaffold");
    seed_repository(&scaffold);
    let expected = scaffold
        .run_git(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .expect("read attached branch")
        .trim()
        .to_string();
    let (git, repository) = runtime_repository(&scaffold);

    let response = git
        .resolve_current_branch(ResolveCurrentBranchRequest {
            repository: &repository,
        })
        .expect("resolve attached branch");

    assert_eq!(response.branch, Some(BranchName::new(expected)));
}

/// Verifies the real Git detached-HEAD status is represented as no current branch.
#[test]
fn runtime_returns_none_for_detached_head() {
    let scaffold = TestScaffold::new("runtime-resolves-detached-head").expect("create scaffold");
    seed_repository(&scaffold);
    scaffold
        .run_git(["checkout", "--detach"])
        .expect("detach HEAD");
    let (git, repository) = runtime_repository(&scaffold);

    let response = git
        .resolve_current_branch(ResolveCurrentBranchRequest {
            repository: &repository,
        })
        .expect("resolve detached HEAD");

    assert_eq!(response.branch, None);
}

/// Verifies a real repository configuration failure is never disguised as a detached HEAD.
#[test]
fn runtime_propagates_malformed_repository_config() {
    let scaffold = TestScaffold::new("runtime-resolves-malformed-config").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    std::fs::write(scaffold.repo_path().join(".git/config"), "[core\n")
        .expect("corrupt test repository config");

    let error = git
        .resolve_current_branch(ResolveCurrentBranchRequest {
            repository: &repository,
        })
        .expect_err("malformed repository config must propagate");

    assert!(matches!(
        error,
        gitlancer::GitlancerError::Exec(gitlancer::GitExecError::NonZeroExit {
            code: Some(128),
            ..
        })
    ));
}

/// Compares filesystem identity so Windows short names and Git's long paths remain equivalent.
fn same_path(left: &Path, right: &Path) -> bool {
    canonicalize_longest_existing_prefix(left) == canonicalize_longest_existing_prefix(right)
}

/// Verifies fixed-baseline diffs combine committed, staged, unstaged, and untracked changes.
#[test]
fn runtime_builds_complete_task_diff() {
    let scaffold = TestScaffold::new("runtime-builds-task-diff").expect("create scaffold");
    seed_repository(&scaffold);
    let base_commit_id = CommitId::new(
        scaffold
            .run_git(["rev-parse", "HEAD"])
            .expect("read base commit")
            .trim(),
    );
    scaffold
        .write_file(scaffold.repo_path(), "README.md", "committed change\n")
        .expect("write committed change");
    scaffold
        .stage_all_and_commit("feat: committed task change")
        .expect("commit task change");
    scaffold
        .write_file(scaffold.repo_path(), "staged.txt", "staged change\n")
        .expect("write staged change");
    scaffold
        .run_git(["add", "--", "staged.txt"])
        .expect("stage task change");
    let real_index_before = scaffold
        .run_git(["diff", "--cached", "--binary"])
        .expect("read real index before diff");
    scaffold
        .write_file(
            scaffold.repo_path(),
            "README.md",
            "committed change\nunstaged change\n",
        )
        .expect("write unstaged change");
    scaffold
        .write_file(scaffold.repo_path(), "untracked.txt", "untracked change\n")
        .expect("write untracked change");
    scaffold
        .write_file(scaffold.repo_path(), "empty.txt", "")
        .expect("write empty untracked file");
    scaffold
        .run_git(["config", "filter.guard.clean", "false"])
        .expect("configure failing clean filter");
    scaffold
        .run_git(["config", "filter.guard.required", "true"])
        .expect("require clean filter");
    scaffold
        .write_file(
            scaffold.repo_path(),
            ".gitattributes",
            "*.guard filter=guard\n",
        )
        .expect("write filter attributes");
    scaffold
        .write_file(
            scaffold.repo_path(),
            "untracked.guard",
            "filter must not run\n",
        )
        .expect("write filtered untracked file");
    std::fs::write(scaffold.repo_path().join("binary.bin"), b"\0binary\n")
        .expect("write untracked binary file");
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: scaffold.repo_path(),
        })
        .expect("find main worktree");

    let response = git
        .diff(DiffRequest {
            worktree: &worktree,
            base_commit_id: Some(&base_commit_id),
            scope: gitlancer::git::diff::DiffScope::Branch,
        })
        .expect("build task diff");

    assert_ne!(response.head_commit_id, base_commit_id);
    for expected_path in [
        "README.md",
        "empty.txt",
        "staged.txt",
        "untracked.txt",
        "untracked.guard",
        "binary.bin",
    ] {
        assert!(
            response
                .patch
                .contains(&format!("diff --git a/{expected_path} b/{expected_path}")),
            "patch should include {expected_path}"
        );
    }
    assert!(response.patch.contains("+unstaged change"));
    assert!(response.patch.contains("+untracked change"));
    let empty_file_patch = response
        .patch
        .split("diff --git ")
        .find(|section| section.starts_with("a/empty.txt b/empty.txt\n"))
        .expect("empty file should have its own patch section");
    assert!(empty_file_patch.contains("new file mode 100644"));
    assert!(empty_file_patch.contains("index 0000000..e69de29"));
    assert!(
        response
            .patch
            .contains("Binary files /dev/null and b/binary.bin differ")
    );
    assert!(!response.patch.contains("GIT binary patch"));
    let real_index_after = scaffold
        .run_git(["diff", "--cached", "--binary"])
        .expect("read real index after diff");
    assert_eq!(real_index_after, real_index_before);
}

/// Verifies that a large workspace patch can be reviewed by path across the four Git scopes.
#[test]
fn runtime_reviews_a_large_patch_one_file_at_a_time() {
    let scaffold = TestScaffold::new("runtime-diff-preview").expect("create scaffold");
    let root = scaffold.repo_path();
    let padding = "unchanged content\n".repeat(650_000);
    for name in ["first.txt", "second.txt"] {
        scaffold
            .write_file(root, name, &format!("original\n{padding}"))
            .expect("write a large tracked file");
    }
    scaffold
        .write_file(root, "rename.txt", "same content\n")
        .expect("write rename source");
    scaffold
        .stage_all_and_commit("chore: seed large files")
        .expect("commit seed files");
    let base = CommitId::new(scaffold.run_git(["rev-parse", "HEAD"]).unwrap().trim());
    scaffold
        .write_file(root, "first.txt", &format!("first changed\n{padding}"))
        .expect("change first file");
    scaffold.stage_all_and_commit("first change").unwrap();
    scaffold
        .write_file(root, "second.txt", &format!("second changed\n{padding}"))
        .expect("change second file");
    scaffold
        .run_git(["mv", "rename.txt", "renamed [1].txt"])
        .unwrap();

    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let request = |scope| DiffRequest {
        worktree: &worktree,
        base_commit_id: Some(&base),
        scope,
    };

    assert!(matches!(
        git.diff(request(DiffScope::Branch)),
        Err(GitlancerError::DiffTooLarge { .. })
    ));
    let compact = git.diff_compact(request(DiffScope::Branch)).unwrap();
    assert!(compact.patch.len() < 1_024);
    assert!(compact.patch.contains("+first changed"));
    assert!(compact.patch.contains("+second changed"));
    let branch = git.diff_files(request(DiffScope::Branch)).unwrap();
    assert_eq!(
        branch.files,
        [
            DiffFile {
                path: "first.txt".into(),
                old_path: None,
                status: "M".into()
            },
            DiffFile {
                path: "renamed [1].txt".into(),
                old_path: Some("rename.txt".into()),
                status: "R".into()
            },
            DiffFile {
                path: "second.txt".into(),
                old_path: None,
                status: "M".into()
            },
        ]
    );
    for (scope, path) in [
        (DiffScope::Committed, "first.txt"),
        (DiffScope::Staged, "renamed [1].txt"),
        (DiffScope::Unstaged, "second.txt"),
    ] {
        let entries = git.diff_files(request(scope)).unwrap().files;
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.path, path);
        let preview = git
            .diff_file(request(scope), path, entry.old_path.as_deref())
            .unwrap();
        assert_eq!(preview.head_commit_id, branch.head_commit_id);
        assert!(preview.patch.len() < 1_024);
        assert!(preview.patch.contains(path));
        if scope == DiffScope::Staged {
            assert!(preview.patch.contains("rename from rename.txt"));
        }
    }

    scaffold
        .write_file(root, "huge.txt", &"x".repeat(11 * 1024 * 1024))
        .expect("write an oversized changed line");
    scaffold
        .write_file(root, "empty [1].txt", "")
        .expect("write an empty untracked file");
    let unstaged = request(DiffScope::Unstaged);
    // A patch with more than 10 MiB of actual changes fits the review budget.
    let compact = git.diff_compact(unstaged.clone()).unwrap();
    assert!(compact.patch.len() > 10 * 1024 * 1024);
    let large_preview = git
        .diff_file(unstaged.clone(), "huge.txt", /*old_path*/ None)
        .unwrap();
    assert!(large_preview.patch.len() > 10 * 1024 * 1024);
    scaffold
        .write_file(root, "huge.txt", &"x".repeat(21 * 1024 * 1024))
        .expect("write beyond the compact preview budget");
    assert!(matches!(
        git.diff_compact(unstaged.clone()),
        Err(GitlancerError::DiffTooLarge { .. })
    ));
    let entries = git.diff_files(unstaged.clone()).unwrap().files;
    assert!(entries.iter().any(|entry| entry.path == "huge.txt"));
    assert!(matches!(
        git.diff_file(unstaged.clone(), "huge.txt", /*old_path*/ None),
        Err(GitlancerError::DiffTooLarge { .. })
    ));
    let empty = git
        .diff_file(unstaged.clone(), "empty [1].txt", /*old_path*/ None)
        .unwrap();
    assert!(empty.patch.contains("new file mode 100644"));
    scaffold
        .write_file(root, "untracked-dir/child.txt", "child\n")
        .unwrap();
    let directory = git
        .diff_file(unstaged.clone(), "untracked-dir", /*old_path*/ None)
        .unwrap();
    assert!(directory.patch.is_empty());
    assert!(
        git.diff_file(unstaged, "../outside.txt", /*old_path*/ None)
            .is_err()
    );
}

/// Verifies tracked and untracked parts of one preview share the same size budget.
#[test]
fn file_preview_charges_untracked_output_to_the_remaining_budget() {
    let scaffold = TestScaffold::new("preview-shared-budget").unwrap();
    let root = scaffold.repo_path();
    let part = "x".repeat(11 * 1024 * 1024);
    scaffold.write_file(root, "large.txt", &part).unwrap();
    scaffold.stage_all_and_commit("base").unwrap();
    let base = CommitId::new(scaffold.run_git(["rev-parse", "HEAD"]).unwrap().trim());
    scaffold.run_git(["rm", "--cached", "large.txt"]).unwrap();
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let request = DiffRequest {
        worktree: &worktree,
        base_commit_id: Some(&base),
        scope: DiffScope::Branch,
    };
    assert!(matches!(
        git.diff_file(request, "large.txt", /*old_path*/ None),
        Err(GitlancerError::DiffTooLarge { max_byte_count, .. })
            if max_byte_count == 20 * 1024 * 1024
    ));
}

/// Moves HEAD immediately before running a real diff command without changing the index.
struct SwitchHeadBeforeDiff<'a> {
    scaffold: &'a TestScaffold,
    target: &'a str,
}

impl GitRunner for SwitchHeadBeforeDiff<'_> {
    /// Simulates an external revision change after the reader has already resolved HEAD.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        if command.args.iter().any(|arg| arg == "diff") {
            self.scaffold
                .run_git(["update-ref", "--no-deref", "HEAD", self.target])
                .unwrap();
        }
        CliGitRunner.run(command)
    }
}

/// Verifies committed and staged review reads pin the revision for lists and nested renames.
#[test]
fn review_pins_the_head_used_in_the_response() {
    let scaffold = TestScaffold::new("review-head-race").unwrap();
    let root = scaffold.repo_path();
    scaffold.write_file(root, "file.txt", "baseline\n").unwrap();
    scaffold.write_file(root, "moved", "rename me\n").unwrap();
    scaffold.stage_all_and_commit("base").unwrap();
    let base = CommitId::new(scaffold.run_git(["rev-parse", "HEAD"]).unwrap().trim());
    scaffold
        .write_file(root, "file.txt", "old revision\n")
        .unwrap();
    scaffold.stage_all_and_commit("old").unwrap();
    let old = scaffold.run_git(["rev-parse", "HEAD"]).unwrap();
    scaffold
        .write_file(root, "file.txt", "new revision\n")
        .unwrap();
    scaffold
        .write_file(root, "new-file.txt", "added only in the new revision\n")
        .unwrap();
    scaffold.run_git(["rm", "moved"]).unwrap();
    scaffold
        .write_file(root, "moved/child.txt", "rename me\n")
        .unwrap();
    scaffold.stage_all_and_commit("new").unwrap();
    let new = scaffold.run_git(["rev-parse", "HEAD"]).unwrap();
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let switching_git = Git::new(SwitchHeadBeforeDiff {
        scaffold: &scaffold,
        target: new.trim(),
    });
    scaffold
        .run_git(["checkout", "--detach", new.trim()])
        .unwrap();
    for (scope, preview_path, old_path) in [
        (DiffScope::Committed, "file.txt", None),
        (DiffScope::Staged, "moved/child.txt", Some("moved")),
    ] {
        let request = DiffRequest {
            worktree: &worktree,
            base_commit_id: Some(&base),
            scope,
        };
        let reset_head = || {
            scaffold
                .run_git(["update-ref", "--no-deref", "HEAD", old.trim()])
                .unwrap();
        };
        reset_head();
        let expected_overview = git.diff_files(request.clone()).unwrap();
        let expected_preview = git
            .diff_file(request.clone(), preview_path, old_path)
            .unwrap();
        assert!(!expected_preview.patch.is_empty());
        assert_eq!(
            switching_git.diff_files(request.clone()).unwrap(),
            expected_overview
        );
        assert_eq!(scaffold.run_git(["rev-parse", "HEAD"]).unwrap(), new);

        reset_head();
        assert_eq!(
            switching_git
                .diff_file(request, preview_path, old_path)
                .unwrap(),
            expected_preview
        );
        assert_eq!(scaffold.run_git(["rev-parse", "HEAD"]).unwrap(), new);
    }
}

/// Verifies compact reads keep distant hunks separate despite the repository configuration.
#[test]
fn compact_reviews_override_inter_hunk_context() {
    let scaffold = TestScaffold::new("runtime-compact-context").unwrap();
    let root = scaffold.repo_path();
    let padding = "unchanged context\n".repeat(1000);
    scaffold
        .write_file(root, "two-hunks.txt", &format!("start\n{padding}end\n"))
        .unwrap();
    scaffold.stage_all_and_commit("base").unwrap();
    scaffold
        .run_git(["config", "diff.interHunkContext", "1000000"])
        .unwrap();
    scaffold
        .write_file(
            root,
            "two-hunks.txt",
            &format!("first change\n{padding}last change\n"),
        )
        .unwrap();
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let request = DiffRequest {
        worktree: &worktree,
        base_commit_id: None,
        scope: DiffScope::Unstaged,
    };
    let compact = git.diff_compact(request.clone()).unwrap();
    let preview = git
        .diff_file(request, "two-hunks.txt", /*old_path*/ None)
        .unwrap();
    assert_eq!(compact, preview);
    assert!(compact.patch.contains("+first change"));
    assert!(compact.patch.contains("+last change"));
    assert!(compact.patch.len() < 1024);
}

/// Verifies exact path selection preserves a changed gitlink at the selected path.
#[test]
fn staged_submodule_has_a_file_preview() {
    let scaffold = TestScaffold::new("runtime-submodule-preview").unwrap();
    let root = scaffold.repo_path();
    scaffold.write_file(root, "seed.txt", "seed\n").unwrap();
    scaffold.stage_all_and_commit("base").unwrap();
    let old = scaffold.run_git(["rev-parse", "HEAD"]).unwrap();
    scaffold
        .run_git([
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},module [1]", old.trim()),
        ])
        .unwrap();
    scaffold.run_git(["commit", "-m", "add gitlink"]).unwrap();
    let new = scaffold.run_git(["rev-parse", "HEAD"]).unwrap();
    scaffold
        .run_git([
            "update-index",
            "--cacheinfo",
            &format!("160000,{},module [1]", new.trim()),
        ])
        .unwrap();
    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let request = DiffRequest {
        worktree: &worktree,
        base_commit_id: None,
        scope: DiffScope::Staged,
    };
    let preview = git
        .diff_file(request, "module [1]", /*old_path*/ None)
        .unwrap();
    assert!(
        preview
            .patch
            .contains(&format!("-Subproject commit {}", old.trim()))
    );
    assert!(
        preview
            .patch
            .contains(&format!("+Subproject commit {}", new.trim()))
    );
}

/// Runs real Git with the selected pathspec default, without changing the test process.
struct PathspecEnvRunner(&'static str);

impl GitRunner for PathspecEnvRunner {
    /// Supplies the same Git environment override as a caller launching Desktop with it set.
    fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
        let mut command = command.clone();
        command.env = command.env.with_variable(self.0, "1");
        CliGitRunner.run(&command)
    }
}

/// Verifies that selecting a replaced file cannot pull in its new directory's patches.
#[test]
fn preview_keeps_replaced_files_and_nested_renames_exact() {
    let scaffold = TestScaffold::new("runtime-exact-diff-preview").unwrap();
    let root = scaffold.repo_path();
    scaffold
        .write_file(root, "replaced [1]", "deleted content\n")
        .unwrap();
    let rename_content = "x".repeat(21 * 1024 * 1024);
    scaffold.write_file(root, "moved", &rename_content).unwrap();
    scaffold
        .write_file(root, "mode.txt", "same content\n")
        .unwrap();
    std::fs::write(root.join("binary.dat"), b"\x00old").unwrap();
    scaffold.stage_all_and_commit("initial").unwrap();

    for path in ["replaced [1]", "moved"] {
        std::fs::remove_file(root.join(path)).unwrap();
        std::fs::create_dir(root.join(path)).unwrap();
    }
    scaffold
        .write_file(root, "replaced [1]/child.txt", "replacement child\n")
        .unwrap();
    scaffold
        .write_file(
            root,
            "replaced [1]/nested/grandchild.txt",
            "replacement grandchild\n",
        )
        .unwrap();
    scaffold
        .write_file(root, "moved/renamed.txt", &rename_content)
        .unwrap();
    scaffold
        .write_file(root, "moved/unrelated.txt", "unrelated child\n")
        .unwrap();
    scaffold.run_git(["add", "-A"]).unwrap();
    scaffold
        .run_git(["update-index", "--chmod=+x", "mode.txt"])
        .unwrap();
    std::fs::write(root.join("binary.dat"), b"\x00new").unwrap();
    scaffold.write_file(root, "变更.txt", "new file\n").unwrap();
    scaffold
        .run_git(["add", "--", "binary.dat", "变更.txt"])
        .unwrap();

    let (git, repository) = runtime_repository(&scaffold);
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: root,
        })
        .unwrap();
    let request = DiffRequest {
        worktree: &worktree,
        base_commit_id: None,
        scope: DiffScope::Staged,
    };

    let deleted = git
        .diff_file(request.clone(), "replaced [1]", /*old_path*/ None)
        .unwrap();
    assert!(deleted.patch.contains("-deleted content"));
    assert!(!deleted.patch.contains("replacement child"));
    assert!(!deleted.patch.contains("replacement grandchild"));
    for (path, old_path) in [
        ("replaced [1]/", None),
        ("moved/renamed.txt", Some("moved/")),
    ] {
        assert!(matches!(
            git.diff_file(request.clone(), path, old_path),
            Err(GitlancerError::Domain(
                gitlancer::DomainError::PathOutsideWorktree { .. }
            ))
        ));
    }
    for variable in ["GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS"] {
        let preview = Git::new(PathspecEnvRunner(variable))
            .diff_file(request.clone(), "replaced [1]", /*old_path*/ None)
            .unwrap();
        assert_eq!(preview, deleted, "with {variable}=1");
    }

    let listing = git.diff_files(request.clone()).unwrap();
    assert_eq!(
        listing
            .files
            .iter()
            .map(|file| (
                file.path.as_str(),
                file.old_path.as_deref(),
                file.status.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("binary.dat", None, "M"),
            ("mode.txt", None, "M"),
            ("moved/renamed.txt", Some("moved"), "R"),
            ("moved/unrelated.txt", None, "A"),
            ("replaced [1]", None, "D"),
            ("replaced [1]/child.txt", None, "A"),
            ("replaced [1]/nested/grandchild.txt", None, "A"),
            ("变更.txt", None, "A"),
        ]
    );
    assert!(
        git.diff_file(request.clone(), "变更.txt", /*old_path*/ None)
            .unwrap()
            .patch
            .contains("+new file")
    );
    let moved = listing
        .files
        .iter()
        .find(|file| file.path == "moved/renamed.txt")
        .unwrap();
    assert_eq!(moved.old_path.as_deref(), Some("moved"));
    let renamed = git
        .diff_file(request, &moved.path, moved.old_path.as_deref())
        .unwrap();
    assert_eq!(
        renamed.patch,
        "diff --git a/moved b/moved/renamed.txt\nsimilarity index 100%\nrename from moved\nrename to moved/renamed.txt\n"
    );
}

/// Verifies the runtime can discover repositories, list worktrees, resolve linked worktrees, and enumerate branches.
#[test]
fn runtime_discovers_worktrees_and_branches() {
    let scaffold = TestScaffold::new("runtime-discovers-worktrees").expect("create scaffold");
    seed_repository(&scaffold);
    let linked_path = scaffold
        .create_linked_worktree("feature-tree", "feature/runtime")
        .expect("create linked worktree");

    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(&linked_path))
        .expect("discover repository");
    let worktrees = git
        .list_worktrees(ListWorktreesRequest {
            repository: &repository,
        })
        .expect("list worktrees");
    let resolved = git
        .resolve_worktree(ResolveWorktreeRequest {
            repository: &repository,
            worktree_name: "feature-tree",
        })
        .expect("resolve linked worktree");
    let resolved_by_branch = git
        .resolve_worktree_by_branch(ResolveWorktreeByBranchRequest {
            repository: &repository,
            branch_name: "feature/runtime",
        })
        .expect("resolve linked worktree by branch");
    let nested_path = linked_path.join("src").join("nested.txt");
    let found = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: &nested_path,
        })
        .expect("find worktree");
    let branches = git
        .list_branches(ListBranchesRequest {
            repository: &repository,
        })
        .expect("list branches");

    assert_eq!(
        worktrees.worktrees.len(),
        2,
        "main and linked worktrees should be visible"
    );
    assert!(
        worktrees
            .worktrees
            .iter()
            .any(|worktree| matches!(worktree.kind(), WorktreeKind::Main)),
        "one worktree should be classified as the main checkout"
    );
    assert!(
        matches!(resolved.kind(), WorktreeKind::Linked { name } if name == "feature-tree"),
        "the resolved worktree should match the linked worktree name"
    );
    assert!(
        same_path(
            resolved_by_branch.worktree_root().as_path(),
            linked_path.as_path(),
        ),
        "branch metadata should resolve the authoritative linked worktree path"
    );
    assert!(
        same_path(found.worktree_root().as_path(), linked_path.as_path()),
        "nested paths should resolve back to the owning linked worktree"
    );
    assert!(
        branches
            .branches
            .iter()
            .any(|branch| branch.as_str() == "main"),
        "the seeded repository should keep its main branch"
    );
    assert!(
        branches
            .branches
            .iter()
            .any(|branch| branch.as_str() == "feature/runtime"),
        "the linked worktree branch should be listed as a local branch"
    );
}

/// Verifies status, add, and commit flows return typed results when operating inside a linked worktree.
#[test]
fn runtime_reports_status_and_commit_metadata() {
    let scaffold = TestScaffold::new("runtime-status-and-commit").expect("create scaffold");
    seed_repository(&scaffold);
    let linked_path = scaffold
        .create_linked_worktree("feature-tree", "feature/runtime")
        .expect("create linked worktree");
    scaffold
        .write_file(&linked_path, "linked.txt", "linked worktree change\n")
        .expect("write linked file");

    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(scaffold.repo_path()))
        .expect("discover repository");
    let worktree = git
        .resolve_worktree(ResolveWorktreeRequest {
            repository: &repository,
            worktree_name: "feature-tree",
        })
        .expect("resolve linked worktree");
    let status_before_add = git
        .status(StatusRequest {
            worktree: &worktree,
        })
        .expect("read worktree status before add");
    let add_result = git
        .add(AddRequest {
            worktree: &worktree,
            paths: vec![
                worktree
                    .resolve_repo_relative_path(Path::new("linked.txt"))
                    .expect("resolve linked file path"),
            ],
        })
        .expect("stage linked file");
    let commit_result = git
        .commit(CommitRequest {
            worktree: &worktree,
            message: "feat: commit linked worktree change",
            allow_empty: false,
        })
        .expect("commit linked worktree change");

    assert!(
        status_before_add
            .entries
            .iter()
            .any(|entry| entry.raw.contains("linked.txt")),
        "status should include the untracked linked file before staging"
    );
    assert_eq!(
        add_result.staged_paths[0].as_path(),
        Path::new("linked.txt"),
        "the staged path should remain repo-relative"
    );
    assert_eq!(
        commit_result.summary, "feat: commit linked worktree change",
        "commit should return the latest summary"
    );
    assert_eq!(
        commit_result.commit_id.as_str().len(),
        40,
        "commit should return a full object ID"
    );
}

/// Verifies repo-relative path resolution rejects traversal attempts that escape the worktree root.
#[test]
fn worktree_rejects_paths_outside_the_checkout() {
    let scaffold = TestScaffold::new("runtime-rejects-outside-paths").expect("create scaffold");
    seed_repository(&scaffold);
    let linked_path = scaffold
        .create_linked_worktree("feature-tree", "feature/runtime")
        .expect("create linked worktree");

    let git = Git::new(CliGitRunner);
    let repository = git
        .discover_repository(RepoRoot::new(&linked_path))
        .expect("discover repository");
    let worktree = git
        .resolve_worktree(ResolveWorktreeRequest {
            repository: &repository,
            worktree_name: "feature-tree",
        })
        .expect("resolve linked worktree");
    let outside = scaffold.sandbox_root().join("outside.txt");

    let error = worktree
        .resolve_repo_relative_path(&outside)
        .expect_err("outside paths must be rejected");

    assert!(
        matches!(error, gitlancer::DomainError::PathOutsideWorktree { .. }),
        "paths outside the worktree should fail with PathOutsideWorktree"
    );
}

/// Verifies branch lifecycle APIs create and delete local branches through typed repository requests.
#[test]
fn runtime_creates_and_deletes_local_branches() {
    let scaffold = TestScaffold::new("runtime-branch-lifecycle").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let base_commit = scaffold
        .run_git(["rev-parse", "HEAD"])
        .expect("resolve base commit");
    scaffold
        .write_file(scaffold.repo_path(), "later.txt", "later commit\n")
        .expect("write later commit");
    scaffold
        .stage_all_and_commit("later commit")
        .expect("create later commit");

    let created = git
        .create_branch(CreateBranchRequest {
            repository: &repository,
            branch_name: BranchName::new("feature/runtime"),
            commit_id: CommitId::new(base_commit.trim()),
        })
        .expect("create branch");
    let created_commit = scaffold
        .run_git(["rev-parse", "feature/runtime"])
        .expect("resolve created branch");
    let branches_after_create = git
        .list_branches(ListBranchesRequest {
            repository: &repository,
        })
        .expect("list branches after create");
    let deleted = git
        .delete_branch(DeleteBranchRequest {
            repository: &repository,
            branch_name: BranchName::new("feature/runtime"),
            mode: BranchDeletionMode::Checked,
        })
        .expect("delete branch");
    let branches_after_delete = git
        .list_branches(ListBranchesRequest {
            repository: &repository,
        })
        .expect("list branches after delete");

    assert_eq!(created.branch, BranchName::new("feature/runtime"));
    assert_eq!(created_commit.trim(), base_commit.trim());
    assert!(
        branches_after_create
            .branches
            .iter()
            .any(|branch| branch.as_str() == "feature/runtime"),
        "created branches should be visible through list_branches"
    );
    assert_eq!(deleted.branch, BranchName::new("feature/runtime"));
    assert!(
        !branches_after_delete
            .branches
            .iter()
            .any(|branch| branch.as_str() == "feature/runtime"),
        "deleted branches should no longer be visible through list_branches"
    );
}

/// Verifies local worktree bases remain usable without contacting a configured remote.
#[test]
fn runtime_lists_and_resolves_local_worktree_bases_without_fetching() {
    let scaffold = TestScaffold::new("runtime-local-worktree-bases").expect("create scaffold");
    seed_repository(&scaffold);
    let remote_path = scaffold.sandbox_root().join("missing-remote.git");
    scaffold
        .run_git([
            OsStr::new("remote"),
            OsStr::new("add"),
            OsStr::new("origin"),
            remote_path.as_os_str(),
        ])
        .expect("configure origin");
    let local_main_commit = scaffold
        .run_git(["rev-parse", "main"])
        .expect("resolve local main");

    let (git, repository) = runtime_repository(&scaffold);
    let bases = git
        .list_worktree_bases(ListWorktreeBasesRequest {
            repository: &repository,
        })
        .expect("list local worktree bases");
    let resolved = git
        .resolve_worktree_base_commit(ResolveWorktreeBaseCommitRequest {
            repository: &repository,
            reference_name: &BranchName::new("main"),
        })
        .expect("resolve local main");

    assert_eq!(
        bases.bases,
        vec![WorktreeBase::Local {
            branch_name: BranchName::new("main"),
        }]
    );
    assert_eq!(resolved.commit_id.as_str(), local_main_commit.trim());
}

/// Verifies linked worktree lifecycle APIs create and delete linked worktrees through typed runtime requests.
#[test]
fn runtime_creates_and_deletes_linked_worktrees() {
    let scaffold = TestScaffold::new("runtime-worktree-lifecycle").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let worktree_path = scaffold.linked_worktree_path("feature-tree");
    let base_commit = scaffold
        .run_git(["rev-parse", "HEAD"])
        .expect("resolve base commit");
    scaffold
        .write_file(scaffold.repo_path(), "later.txt", "later commit\n")
        .expect("write later commit");
    scaffold
        .stage_all_and_commit("later commit")
        .expect("create later commit");

    let created = git
        .create_worktree(CreateWorktreeRequest {
            repository: &repository,
            worktree_root: WorktreeRoot::new(&worktree_path),
            branch_name: BranchName::new("feature/runtime"),
            base_commit_id: CommitId::new(base_commit.trim()),
        })
        .expect("create worktree");
    let worktree_commit = scaffold
        .run_git_in(&worktree_path, ["rev-parse", "HEAD"])
        .expect("resolve worktree commit");
    let worktrees_after_create = git
        .list_worktrees(ListWorktreesRequest {
            repository: &repository,
        })
        .expect("list worktrees after create");
    let deleted = git
        .delete_worktree(DeleteWorktreeRequest {
            repository: &repository,
            worktree: &created.worktree,
            mode: WorktreeDeletionMode::Checked,
        })
        .expect("delete linked worktree");
    let worktrees_after_delete = git
        .list_worktrees(ListWorktreesRequest {
            repository: &repository,
        })
        .expect("list worktrees after delete");

    assert_eq!(worktree_commit.trim(), base_commit.trim());
    assert!(
        matches!(created.worktree.kind(), WorktreeKind::Linked { name } if name == "feature-tree"),
        "created worktrees should come back as linked worktrees"
    );
    assert!(
        worktrees_after_create
            .worktrees
            .iter()
            .any(|worktree| same_path(worktree.worktree_root().as_path(), &worktree_path)),
        "created worktrees should be visible through list_worktrees"
    );
    assert!(same_path(deleted.worktree_root.as_path(), &worktree_path));
    assert!(
        !worktrees_after_delete
            .worktrees
            .iter()
            .any(|worktree| same_path(worktree.worktree_root().as_path(), &worktree_path)),
        "deleted worktrees should no longer be visible through list_worktrees"
    );
}

/// Verifies main-worktree deletion is rejected before Git attempts a destructive worktree removal.
#[test]
fn runtime_rejects_main_worktree_deletion() {
    let scaffold =
        TestScaffold::new("runtime-rejects-main-worktree-delete").expect("create scaffold");
    seed_repository(&scaffold);
    let (git, repository) = runtime_repository(&scaffold);
    let worktrees = git
        .list_worktrees(ListWorktreesRequest {
            repository: &repository,
        })
        .expect("list worktrees");
    let main_worktree = worktrees
        .worktrees
        .into_iter()
        .find(|worktree| matches!(worktree.kind(), WorktreeKind::Main))
        .expect("main worktree");

    let error = git
        .delete_worktree(DeleteWorktreeRequest {
            repository: &repository,
            worktree: &main_worktree,
            mode: WorktreeDeletionMode::Checked,
        })
        .expect_err("main worktree deletion should be rejected");

    assert!(
        matches!(
            error,
            gitlancer::GitlancerError::Domain(
                gitlancer::DomainError::MainWorktreeDeletionUnsupported(repo)
            ) if repo == repository.root().as_path()
        ),
        "main worktree deletion should fail with MainWorktreeDeletionUnsupported"
    );
}

/// Verifies worktree deletion rejects linked worktrees that do not belong to the supplied repository.
#[test]
fn runtime_rejects_cross_repository_worktree_deletion() {
    let left = TestScaffold::new("runtime-worktree-mismatch-left").expect("create left scaffold");
    let right =
        TestScaffold::new("runtime-worktree-mismatch-right").expect("create right scaffold");
    seed_repository(&left);
    seed_repository(&right);

    let (left_git, left_repository) = runtime_repository(&left);
    let (_, right_repository) = runtime_repository(&right);
    let linked_path = left
        .create_linked_worktree("feature-tree", "feature/runtime")
        .expect("create linked worktree");
    let linked_worktree = left_git
        .resolve_worktree(ResolveWorktreeRequest {
            repository: &left_repository,
            worktree_name: "feature-tree",
        })
        .expect("resolve linked worktree");

    let error = left_git
        .delete_worktree(DeleteWorktreeRequest {
            repository: &right_repository,
            worktree: &linked_worktree,
            mode: WorktreeDeletionMode::Checked,
        })
        .expect_err("cross-repository worktree deletion should be rejected");

    assert!(
        matches!(
            error,
            gitlancer::GitlancerError::Domain(gitlancer::DomainError::WorktreeMismatch {
                worktree,
                repo,
            }) if same_path(&worktree, &linked_path) && same_path(&repo, right_repository.root().as_path())
        ),
        "cross-repository deletions should fail with WorktreeMismatch"
    );
}
