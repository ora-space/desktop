//! Tests for the host-managed plugin log tree across uninstall: it follows the data disposition,
//! shares the staging transaction, an unreleased writer refuses a delete-data uninstall, and an
//! open log handle fails the uninstall instead of leaving a half-deleted plugin behind.

use crate::tests::{open_without_runtime, trace_logging_guard, write_plugin_package};
use crate::{PluginLifecycleError, PluginLogDirectories};
use ora_contracts::{PluginDataDisposition, UninstallPluginRequest};
use ora_domain::PluginId;
use ora_utils::fs::ExclusiveFileLock;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Writes a log for the example plugin the way a previous generation would have left it.
fn seed_log(data_directory: &Path) -> PathBuf {
    let plugin_id = PluginId::new("official", "ora.example").expect("plugin id");
    let directory = PluginLogDirectories::new(data_directory).path_for(&plugin_id);
    fs::create_dir_all(&directory).expect("create log directory");
    fs::write(directory.join("plugin.log"), "{\"a\":1}\n").expect("write log");
    directory
}

/// Deleting data removes the log tree and its emptied namespace directory; retaining data keeps
/// the log exactly as it was.
#[tokio::test]
async fn uninstall_disposition_decides_whether_the_log_tree_survives() {
    let _logging = trace_logging_guard();
    for (disposition, expect_log) in [
        (PluginDataDisposition::Delete, false),
        (PluginDataDisposition::Retain, true),
    ] {
        let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
        write_plugin_package(temp_dir.path(), "ora.example");
        let log_directory = seed_log(temp_dir.path());
        let lifecycle = open_without_runtime(temp_dir.path());

        lifecycle
            .uninstall_plugin(UninstallPluginRequest {
                hook_execution_acknowledged: false,
                plugin_id: "official/ora.example".to_string(),
                data_disposition: disposition,
            })
            .await
            .expect("uninstall");

        assert_eq!(
            (
                log_directory.join("plugin.log").is_file(),
                log_directory
                    .parent()
                    .expect("namespace directory")
                    .exists(),
            ),
            (expect_log, expect_log),
            "{disposition:?}"
        );
    }
}

/// Explicit uninstall reconciles the same identity with either a stale or a refreshed snapshot.
#[tokio::test]
async fn uninstall_reconciles_an_externally_removed_package() {
    let _logging = trace_logging_guard();
    for (delete_before_open, disposition, expect_data) in [
        (true, PluginDataDisposition::Retain, true),
        (true, PluginDataDisposition::Delete, false),
        (false, PluginDataDisposition::Retain, true),
        (false, PluginDataDisposition::Delete, false),
    ] {
        let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
        write_plugin_package(temp_dir.path(), "ora.example");
        let plugin_id = PluginId::new("official", "ora.example").expect("plugin id");
        let package = crate::tests::example_package_root(temp_dir.path());
        let package_root = package.parent().expect("package name root");
        let log_directory = seed_log(temp_dir.path());
        let data_directory =
            crate::PluginDataDirectories::new(temp_dir.path()).path_for(&plugin_id);
        fs::create_dir_all(&data_directory).expect("create data directory");
        fs::write(data_directory.join("store.json"), "{}").expect("write data");

        if delete_before_open {
            fs::remove_dir_all(package_root).expect("simulate external removal");
        }
        let lifecycle = open_without_runtime(temp_dir.path());
        if !delete_before_open {
            fs::remove_dir_all(package_root).expect("simulate external removal");
        }

        let (_, projection) = lifecycle
            .uninstall_plugin_with(
                UninstallPluginRequest {
                    hook_execution_acknowledged: false,
                    plugin_id: plugin_id.canonical(),
                    data_disposition: disposition,
                },
                |removed| (removed.clone(), lifecycle.list_installed_plugins().plugins),
            )
            .await
            .expect("uninstall missing package");
        assert_eq!(projection, (plugin_id, Vec::new()));
        assert_eq!(
            (
                data_directory.exists(),
                log_directory.exists(),
                package_root.exists()
            ),
            (expect_data, expect_data, false),
            "{disposition:?}, delete before open: {delete_before_open}"
        );
    }
}

/// On Windows an open handle on the active log keeps its directory from being renamed. The
/// uninstall must then report failure and roll the package and data back rather than report
/// success with the log directory still in place and possibly still being written.
#[cfg(windows)]
#[tokio::test]
async fn delete_uninstall_fails_and_rolls_back_while_the_log_is_open() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let log_directory = seed_log(temp_dir.path());
    let data_directory = temp_dir
        .path()
        .join("plugins")
        .join("data")
        .join("official")
        .join("ora.example");
    fs::create_dir_all(&data_directory).expect("create data directory");
    fs::write(data_directory.join("store.json"), "{}").expect("write data");
    let package_root = crate::tests::example_package_root(temp_dir.path());
    let lifecycle = open_without_runtime(temp_dir.path());
    let held_open = fs::File::open(log_directory.join("plugin.log")).expect("hold log open");

    let started = std::time::Instant::now();
    let error = lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await
        .err()
        .expect("uninstall reports the blocked log directory");
    drop(held_open);
    assert!(started.elapsed() >= std::time::Duration::from_millis(900));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));

    assert_eq!(
        (
            matches!(
                error,
                PluginLifecycleError::UninstallDirectoryOccupied { .. }
            ),
            package_root.join("main.js").is_file(),
            data_directory.join("store.json").is_file(),
            log_directory.join("plugin.log").is_file(),
            lifecycle.list_installed_plugins().plugins.len(),
        ),
        (true, true, true, true, 1),
        "{error}"
    );
}

/// A transient Windows log handle is released within the staging retry window.
#[cfg(windows)]
#[tokio::test]
async fn delete_uninstall_retries_a_transient_log_handle() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let log_directory = seed_log(temp_dir.path());
    let lifecycle = open_without_runtime(temp_dir.path());
    let held_open = fs::File::open(log_directory.join("plugin.log")).expect("hold log open");
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(held_open);
    });

    let result = lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await;
    release.join().expect("release log handle");
    result.expect("uninstall succeeds after the log handle is released");
    assert!(!log_directory.exists());
    assert!(lifecycle.list_installed_plugins().plugins.is_empty());
}

/// While a writer — a generation that missed its teardown deadline, or another host sharing the
/// Ora home — still holds the plugin's log, a delete-data uninstall is refused before anything
/// moves, a retain-data uninstall (which never touches the log tree) still succeeds, and the
/// delete succeeds once the writer has released the file.
#[tokio::test]
async fn delete_uninstall_is_refused_while_a_writer_holds_the_log() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let log_directory = seed_log(temp_dir.path());
    let package_root = crate::tests::example_package_root(temp_dir.path());
    let lifecycle = open_without_runtime(temp_dir.path());
    let writer = ExclusiveFileLock::try_acquire(
        &log_directory.join(ora_plugin_runtime::WRITER_LOCK_FILE_NAME),
    )
    .expect("stand in for an unreleased writer");

    let refused = lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await
        .err()
        .expect("delete is refused while the writer is active");
    let still_installed = lifecycle.list_installed_plugins().plugins.len();
    drop(writer);
    lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Delete,
        })
        .await
        .expect("delete succeeds once the writer is released");

    assert_eq!(
        (
            matches!(refused, PluginLifecycleError::LogWriterActive { .. }),
            still_installed,
            log_directory.exists(),
            package_root.exists(),
        ),
        (true, 1, false, false),
        "{refused}"
    );

    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let log_directory = seed_log(temp_dir.path());
    let lifecycle = open_without_runtime(temp_dir.path());
    let _writer = ExclusiveFileLock::try_acquire(
        &log_directory.join(ora_plugin_runtime::WRITER_LOCK_FILE_NAME),
    )
    .expect("stand in for an unreleased writer");

    lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Retain,
        })
        .await
        .expect("retain leaves the log tree alone and needs no writer proof");

    assert!(log_directory.join("plugin.log").is_file());
}
