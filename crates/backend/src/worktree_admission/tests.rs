use super::*;
use std::process::Command;

// The Unix test runner may set TMPDIR inside its checkout; these cases require an actual
// non-Git ancestor to exercise the plain directory branch independently.
fn plain_tempdir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        tempfile::tempdir_in("/tmp").unwrap()
    }
    #[cfg(not(unix))]
    {
        tempfile::tempdir().unwrap()
    }
}

fn holder(id: &str) -> Holder {
    Holder {
        kind: "run",
        id: id.into(),
        name: id.into(),
        status: "running",
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Verifies the same real Git root is discovered from a child path and independently from a
/// second checkout of the repository; a directory removal conflicts with both nested roots.
#[test]
fn real_worktree_identity_and_ancestor_removal_conflict() {
    let temp = plain_tempdir();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "--quiet"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "initial",
        ],
    );
    let child = root.join("folder");
    std::fs::create_dir(&child).unwrap();
    git(&root, &["worktree", "add", "--quiet", "--detach", "nested"]);
    let nested = root.join("nested");
    let parent_region = WorktreeRegion::resolve(&root).unwrap();
    let alias_region = WorktreeRegion::resolve(&child).unwrap();
    let nested_region = WorktreeRegion::resolve(&nested).unwrap();
    assert!(parent_region.overlaps(&alias_region));
    assert!(!parent_region.overlaps(&nested_region));

    let admission = WorktreeAdmission::default();
    let a = admission.try_shared(parent_region, holder("a")).unwrap();
    let b = admission.try_exclusive(nested_region, holder("b")).unwrap();
    let shared_parent = WorktreeRegion::resolve(&root).unwrap();
    let unrelated_subtree = WorktreeRegion::subtree(&child).unwrap();
    assert!(
        admission
            .try_file_mutation(
                vec![shared_parent.clone()],
                Some(unrelated_subtree),
                holder("move-ordinary-directory")
            )
            .is_ok()
    );
    let nested_subtree = WorktreeRegion::subtree(&nested).unwrap();
    let denied = admission
        .try_file_mutation(
            vec![shared_parent.clone()],
            Some(nested_subtree),
            holder("move-nested-checkout"),
        )
        .unwrap_err();
    assert_eq!(denied.holders, vec![holder("b")]);
    assert!(nested.is_dir());
    assert!(
        admission
            .try_shared(shared_parent, holder("another-shared-run"))
            .is_ok()
    );
    assert_eq!(
        admission
            .try_exclusive(alias_region, holder("c"))
            .unwrap_err()
            .holders,
        vec![holder("a")]
    );
    let ancestor = WorktreeRegion::directory(temp.path()).unwrap();
    assert_eq!(
        admission
            .try_exclusive(ancestor, holder("remove"))
            .unwrap_err()
            .holders,
        vec![holder("a"), holder("b")]
    );
    drop((a, b));
    let plain_parent = admission
        .try_shared(
            WorktreeRegion::resolve(temp.path()).unwrap(),
            holder("plain-parent"),
        )
        .unwrap();
    assert_eq!(
        admission
            .try_exclusive(WorktreeRegion::resolve(&root).unwrap(), holder("recovery"))
            .unwrap_err()
            .holders,
        vec![holder("plain-parent")]
    );
    assert_eq!(
        admission
            .try_exclusive(WorktreeRegion::subtree(&nested).unwrap(), holder("remove"))
            .unwrap_err()
            .holders,
        vec![holder("plain-parent")]
    );
    drop(plain_parent);
    assert!(
        admission
            .try_exclusive(WorktreeRegion::directory(&root).unwrap(), holder("remove"))
            .is_ok()
    );
}

/// Old reaper generations block exclusive operations without blocking an ordinary shared run.
#[test]
fn worktree_admission_waits_for_all_old_reaper_generations() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("reaper-generations");
    std::fs::create_dir(&directory).unwrap();
    let first =
        ora_utils::fs::ExclusiveFileLock::try_acquire(&directory.join("generation-first.lock"))
            .unwrap();
    let second =
        ora_utils::fs::ExclusiveFileLock::try_acquire(&directory.join("generation-second.lock"))
            .unwrap();
    let admission =
        WorktreeAdmission::default().with_previous_generations(temp.path().to_path_buf());
    let root = WorktreeRegion::directory(temp.path()).unwrap();
    assert!(admission.try_shared(root.clone(), holder("run")).is_ok());
    assert_eq!(
        admission
            .try_exclusive(root.clone(), holder("restore"))
            .unwrap_err()
            .holders
            .len(),
        2
    );
    drop(second);
    assert_eq!(
        admission
            .try_exclusive(root.clone(), holder("restore"))
            .unwrap_err()
            .holders[0]
            .id,
        "generation-first.lock"
    );
    drop(first);
    assert!(admission.try_exclusive(root, holder("restore")).is_ok());
}

/// Acquiring another shared reservation must remain possible after a failed exclusive attempt.
/// Downgrade preserves the reservation, and a late release cannot affect a newer ticket.
#[test]
fn worktree_admission_shared_exclusive_and_generation_lifetimes() {
    let temp = tempfile::tempdir().unwrap();
    let region = WorktreeRegion::directory(temp.path()).unwrap();
    let admission = WorktreeAdmission::default();
    let a = admission.try_shared(region.clone(), holder("a")).unwrap();
    assert_eq!(
        admission
            .try_exclusive(region.clone(), holder("restore"))
            .unwrap_err()
            .holders,
        vec![holder("a")]
    );
    let b = admission.try_shared(region.clone(), holder("b")).unwrap();
    a.set_status("stop_unconfirmed");
    let mut stopping = holder("a");
    stopping.status = "stop_unconfirmed";
    assert_eq!(
        admission
            .try_exclusive(region.clone(), holder("restore"))
            .unwrap_err()
            .holders,
        vec![stopping, holder("b")]
    );
    drop((a, b));
    let exclusive = admission
        .try_exclusive(region.clone(), holder("restore"))
        .unwrap();
    assert_eq!(
        admission
            .try_shared(region.clone(), holder("a"))
            .unwrap_err()
            .holders,
        vec![holder("restore")]
    );
    let shared = exclusive.downgrade(holder("a"));
    let newer = admission.try_shared(region.clone(), holder("a")).unwrap();
    drop(shared);
    assert_eq!(
        admission
            .try_exclusive(region.clone(), holder("restore"))
            .unwrap_err()
            .holders,
        vec![holder("a")]
    );
    drop(newer);
    assert!(admission.try_exclusive(region, holder("restore")).is_ok());
}

#[test]
fn plain_folder_admission_does_not_invoke_git_but_git_metadata_requires_verification() {
    let root = plain_tempdir();
    let plain = root.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let region =
        WorktreeRegion::resolve_with_git(&plain, |_| panic!("plain directory must not launch Git"))
            .unwrap();
    assert!(
        WorktreeAdmission::default()
            .try_shared(region, holder("plain"))
            .is_ok()
    );
    std::fs::create_dir(plain.join(".git")).unwrap();
    assert!(
        WorktreeRegion::resolve_with_git(&plain, |_| Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Git unavailable"
        )
        .into()))
        .is_err()
    );
}

#[test]
fn damaged_git_metadata_allows_shared_but_blocks_destructive_admission() {
    let temp = plain_tempdir();
    let checkout = temp.path().join("damaged");
    let other = temp.path().join("other");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(checkout.join(".git"), "gitdir: missing\n").unwrap();

    assert!(WorktreeRegion::resolve(&checkout).is_err());
    let uncertain = WorktreeRegion::resolve_shared(&checkout).unwrap();
    let other = WorktreeRegion::resolve(&other).unwrap();
    let admission = WorktreeAdmission::default();
    let shared = admission
        .try_shared(uncertain.clone(), holder("damaged"))
        .unwrap();
    let independent = admission
        .try_shared(other.clone(), holder("other"))
        .unwrap();
    assert!(
        admission
            .try_exclusive(other.clone(), holder("restore"))
            .is_err()
    );
    // Remove the unrelated checkout's own shared holder, leaving the damaged checkout as the
    // sole cause of the cross-worktree exclusive rejection.
    drop(independent);
    assert_eq!(
        admission
            .try_exclusive(other.clone(), holder("restore"))
            .unwrap_err()
            .holders,
        vec![holder("damaged")]
    );
    drop(shared);
    let exclusive = admission.try_exclusive(other, holder("restore")).unwrap();
    assert!(admission.try_shared(uncertain, holder("damaged")).is_err());
    drop(exclusive);
}

/// A real core.worktree override can reach a sibling of the cwd's nearest .git marker. A
/// subsequent identity failure cannot safely use that marker as the maximum conflict scope.
#[test]
fn unknown_git_identity_cannot_assume_nearest_metadata_marker_bounds_access() {
    let temp = plain_tempdir();
    let root = temp.path().join("root");
    let cwd = root.join("nested");
    let sibling = root.join("sibling");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir(&sibling).unwrap();
    git(&cwd, &["init"]);
    git(&cwd, &["config", "core.worktree", "../.."]);
    let actual = WorktreeRegion::resolve(&cwd).unwrap();
    assert_eq!(actual.root, PhysicalDirectory::open(&root).unwrap());
    let sibling = WorktreeRegion::directory(&sibling).unwrap();
    assert!(actual.overlaps(&sibling));

    std::fs::write(cwd.join(".git/config"), b"invalid git configuration\n").unwrap();
    assert!(WorktreeRegion::resolve(&cwd).is_err());
    let uncertain = WorktreeRegion::resolve_shared(&cwd).unwrap();
    let admission = WorktreeAdmission::default();
    let shared = admission
        .try_shared(uncertain.clone(), holder("unknown"))
        .unwrap();
    assert_eq!(
        admission
            .try_exclusive(sibling.clone(), holder("restore"))
            .unwrap_err()
            .holders,
        vec![holder("unknown")]
    );
    drop(shared);
    let exclusive = admission.try_exclusive(sibling, holder("restore")).unwrap();
    assert_eq!(
        admission
            .try_shared(uncertain, holder("unknown"))
            .unwrap_err()
            .holders,
        vec![holder("restore")]
    );
    drop(exclusive);
}

/// Every identity query, including discovery and checkout root, inherits the same deadline.
#[test]
fn real_git_identity_queries_are_all_bounded() {
    #[derive(Default)]
    struct ObservedGit {
        commands: std::cell::RefCell<Vec<GitCommand>>,
    }

    impl GitRunner for ObservedGit {
        fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
            self.commands.borrow_mut().push(command.clone());
            CliGitRunner.run_within(command, command.time_limit.unwrap())
        }
    }

    let temp = plain_tempdir();
    git(temp.path(), &["init"]);
    let git = Git::new(IdentityGitRunner {
        runner: ObservedGit::default(),
        deadline: Instant::now() + GIT_IDENTITY_BUDGET,
    });
    assert!(WorktreeRegion::resolve_git_identity(temp.path(), &git).is_ok());
    let commands = git.runner().runner.commands.borrow();
    assert_eq!(
        commands
            .iter()
            .map(|command| command.args.join(" "))
            .collect::<Vec<_>>(),
        [
            "rev-parse --is-inside-work-tree",
            "worktree list --porcelain",
            "rev-parse --show-toplevel"
        ]
    );
    let limits = commands
        .iter()
        .map(|command| command.time_limit.unwrap())
        .collect::<Vec<_>>();
    assert!(limits[0] <= GIT_IDENTITY_BUDGET);
    assert!(limits.windows(2).all(|pair| pair[1] <= pair[0]));
}

/// An exhausted identity budget cannot start another Git query or be accepted as a plain root.
#[test]
fn expired_git_identity_budget_rejects_resolution() {
    let git = Git::new(IdentityGitRunner {
        runner: gitlancer::RecordingGitRunner,
        deadline: Instant::now(),
    });
    let temp = plain_tempdir();
    assert!(matches!(
        WorktreeRegion::resolve_git_identity(temp.path(), &git),
        Err(gitlancer::GitlancerError::Exec(GitExecError::OutputReadFailed { source, .. }))
            if source.kind() == io::ErrorKind::TimedOut
    ));
}

/// A real Git process stalled in a later identity query also returns a timeout.
#[test]
fn stalled_repository_discovery_obeys_identity_deadline() {
    struct StallDiscovery;

    impl GitRunner for StallDiscovery {
        fn run(&self, command: &GitCommand) -> Result<GitOutput, GitExecError> {
            let mut command = command.clone();
            if command.args.first().is_some_and(|arg| arg == "worktree") {
                // Git's shell alias starts a real child and inherits the output pipes.
                command.args = vec!["-c".into(), "alias.stall=!sleep 10".into(), "stall".into()];
            }
            CliGitRunner.run_within(&command, command.time_limit.unwrap())
        }
    }

    let temp = plain_tempdir();
    git(temp.path(), &["init"]);
    let started = Instant::now();
    let git = Git::new(IdentityGitRunner {
        runner: StallDiscovery,
        deadline: started + Duration::from_secs(1),
    });
    assert!(matches!(
        WorktreeRegion::resolve_git_identity(temp.path(), &git),
        Err(gitlancer::GitlancerError::Exec(GitExecError::OutputReadFailed { source, .. }))
            if source.kind() == io::ErrorKind::TimedOut
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
}
