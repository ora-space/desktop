use super::*;
use std::process::Command;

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
    let temp = tempfile::tempdir().unwrap();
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
    assert!(
        admission
            .try_exclusive(WorktreeRegion::directory(&root).unwrap(), holder("remove"))
            .is_ok()
    );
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
