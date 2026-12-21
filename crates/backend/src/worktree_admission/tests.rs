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
    drop((shared, independent));
    let exclusive = admission.try_exclusive(other, holder("restore")).unwrap();
    assert!(admission.try_shared(uncertain, holder("damaged")).is_err());
    drop(exclusive);
}
