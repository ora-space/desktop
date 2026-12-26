use crate::cleanup::{HistoryCleanupReport, remove_uncommitted_history_files};
use crate::path::history_path;
use pretty_assertions::assert_eq;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const COMMITTED: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const COMMITTED_WITH_MARKER: &str = "dddddddd-4444-4444-8444-444444444444";
const ORPHAN_PENDING: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const PENDING_ONLY: &str = "cccccccc-3333-4333-8333-333333333333";
const UNMARKED_ORPHAN: &str = "eeeeeeee-5555-4555-8555-555555555555";
const ORPHAN_TEMP: &str = "ffffffff-6666-4666-8666-666666666666";

fn write_file(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, b"{\"type\":\"meta\"}\n").expect("write fixture history");
}

fn pending_path(root: &Path, session_id: &str) -> std::path::PathBuf {
    history_path(root, session_id)
        .expect("derived history path")
        .with_extension("jsonl.pending")
}

#[test]
fn removes_only_pending_snapshots_staging_files_and_markers() {
    let temporary = TempDir::new().expect("create history root");
    let root = temporary.path();
    let committed = history_path(root, COMMITTED).expect("committed path");
    let committed_with_marker =
        history_path(root, COMMITTED_WITH_MARKER).expect("committed marker path");
    let committed_marker = pending_path(root, COMMITTED_WITH_MARKER);
    let orphan = history_path(root, ORPHAN_PENDING).expect("orphan path");
    let orphan_marker = pending_path(root, ORPHAN_PENDING);
    let orphan_temp = orphan.with_extension("jsonl.tmp");
    let pending_only = pending_path(root, PENDING_ONLY);
    let unmarked_orphan = history_path(root, UNMARKED_ORPHAN).expect("unmarked orphan path");
    let lone_temp = history_path(root, ORPHAN_TEMP)
        .expect("lone temp path")
        .with_extension("jsonl.tmp");
    let mismatched = root.join("aa").join("aa").join("not-a-session.jsonl");
    let mismatched_marker = root
        .join("aa")
        .join("aa")
        .join("not-a-session.jsonl.pending");
    let non_history = root.join("aa").join("aa").join("notes.txt");
    let baseline = root
        .join("node-baselines")
        .join("aa")
        .join("bb")
        .join("keep.jsonl");
    let handoff = root
        .join("node-handoffs")
        .join("run-1")
        .join("node-1")
        .join("keep.jsonl");
    for path in [
        &committed,
        &committed_with_marker,
        &committed_marker,
        &orphan,
        &orphan_marker,
        &orphan_temp,
        &pending_only,
        &unmarked_orphan,
        &lone_temp,
        &mismatched,
        &mismatched_marker,
        &non_history,
        &baseline,
        &handoff,
    ] {
        write_file(path);
    }
    let committed_ids = BTreeSet::from([COMMITTED.to_string(), COMMITTED_WITH_MARKER.to_string()]);

    let report =
        remove_uncommitted_history_files(root, &committed_ids).expect("cleanup history root");

    assert_eq!(
        report,
        HistoryCleanupReport {
            removed_snapshots: 1,
            removed_temp_files: 2,
            removed_pending_markers: 3,
        }
    );
    assert!(committed.is_file(), "committed snapshot must survive");
    assert!(
        committed_with_marker.is_file(),
        "committed snapshot with leftover marker must survive"
    );
    assert!(
        !committed_marker.exists(),
        "stale marker after commit must go"
    );
    assert!(!orphan.exists(), "uncommitted pending snapshot must go");
    assert!(!orphan_marker.exists(), "uncommitted marker must go");
    assert!(!orphan_temp.exists(), "orphan staging file must go");
    assert!(
        !pending_only.exists(),
        "marker without a renamed snapshot must go"
    );
    assert!(
        unmarked_orphan.is_file(),
        "history without a pending marker must never be deleted (database restore safety)"
    );
    assert!(!lone_temp.exists(), "lone staging file must go");
    assert!(mismatched.is_file(), "non-derived path must survive");
    assert!(
        mismatched_marker.is_file(),
        "non-derived marker name must survive"
    );
    assert!(non_history.is_file(), "unrelated file must survive");
    assert!(baseline.is_file(), "workflow baseline must survive");
    assert!(handoff.is_file(), "workflow handoff must survive");
}

#[test]
fn clean_is_a_no_op_when_root_or_history_is_missing() {
    let temporary = TempDir::new().expect("create parent");
    let root = temporary.path().join("sessions");
    let committed_ids = BTreeSet::from([COMMITTED.to_string()]);

    let report =
        remove_uncommitted_history_files(&root, &committed_ids).expect("missing root is clean");
    assert_eq!(report, HistoryCleanupReport::default());

    fs::create_dir_all(&root).expect("create sessions root");
    let report =
        remove_uncommitted_history_files(&root, &committed_ids).expect("empty root is clean");
    assert_eq!(report, HistoryCleanupReport::default());
}

#[cfg(windows)]
#[test]
fn removal_failure_keeps_marker_and_continues_with_other_files() {
    use std::os::windows::fs::OpenOptionsExt;

    let temporary = TempDir::new().expect("create history root");
    let root = temporary.path();
    let orphan = history_path(root, ORPHAN_PENDING).expect("orphan path");
    let marker = pending_path(root, ORPHAN_PENDING);
    let temp = history_path(root, ORPHAN_TEMP)
        .expect("temp path")
        .with_extension("jsonl.tmp");
    for path in [&orphan, &marker, &temp] {
        write_file(path);
    }
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&orphan)
        .expect("hold snapshot handle without sharing");

    let result = remove_uncommitted_history_files(root, &BTreeSet::new());

    drop(held);
    assert!(result.is_err(), "failed snapshot removal must be reported");
    assert!(orphan.exists(), "undeletable snapshot must stay");
    assert!(
        marker.exists(),
        "marker must stay so a later startup retries the snapshot"
    );
    assert!(
        !temp.exists(),
        "other removable staging files must still be cleaned"
    );
}

#[cfg(unix)]
#[test]
fn removal_failure_keeps_marker_and_continues_with_other_files() {
    use std::os::unix::fs::PermissionsExt;

    let temporary = TempDir::new().expect("create history root");
    let root = temporary.path();
    let orphan = history_path(root, ORPHAN_PENDING).expect("orphan path");
    let marker = pending_path(root, ORPHAN_PENDING);
    let temp = history_path(root, ORPHAN_TEMP)
        .expect("temp path")
        .with_extension("jsonl.tmp");
    for path in [&orphan, &marker, &temp] {
        write_file(path);
    }
    let shard = orphan.parent().expect("orphan shard").to_path_buf();
    fs::set_permissions(&shard, fs::Permissions::from_mode(0o555)).expect("make shard read-only");

    let result = remove_uncommitted_history_files(root, &BTreeSet::new());

    fs::set_permissions(&shard, fs::Permissions::from_mode(0o755))
        .expect("restore shard permissions");
    assert!(result.is_err(), "failed snapshot removal must be reported");
    assert!(orphan.exists(), "undeletable snapshot must stay");
    assert!(
        marker.exists(),
        "marker must stay so a later startup retries the snapshot"
    );
    assert!(
        !temp.exists(),
        "other removable staging files must still be cleaned"
    );
}

#[cfg(unix)]
#[test]
fn symlinked_snapshot_is_neither_followed_nor_removed() {
    use std::os::unix::fs::symlink;

    let temporary = TempDir::new().expect("create history root");
    let root = temporary.path();
    let outside = temporary.path().join("outside.jsonl");
    write_file(&outside);
    let snapshot = history_path(root, ORPHAN_PENDING).expect("derived snapshot path");
    fs::create_dir_all(snapshot.parent().expect("snapshot parent")).expect("create shard");
    symlink(&outside, &snapshot).expect("create snapshot symlink");
    let marker = pending_path(root, ORPHAN_PENDING);
    write_file(&marker);
    let committed_ids = BTreeSet::new();

    let report =
        remove_uncommitted_history_files(root, &committed_ids).expect("cleanup history root");

    assert_eq!(
        report,
        HistoryCleanupReport {
            removed_snapshots: 0,
            removed_temp_files: 0,
            removed_pending_markers: 1,
        }
    );
    assert!(outside.is_file(), "symlink target must survive");
    assert!(
        fs::symlink_metadata(&snapshot).is_ok(),
        "symlink itself must be left untouched"
    );
}
