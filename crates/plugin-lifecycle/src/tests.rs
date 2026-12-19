use super::{
    AgentDataDirAccess, DenoPermission, InboundNotification, LaunchedRuntime, PluginCallError,
    PluginLaunchRequest, PluginLifecycle, PluginLifecycleConfig, PluginLifecycleError,
    PluginLogSetup, PluginNotificationSink, PluginRegistration, PluginRuntime, PluginRuntimeExit,
    PluginRuntimeFailure, PluginRuntimeLauncher, PluginStatusPublisher, ReadScope,
};
use ora_contracts::{
    ActivatePluginRequest, ActivatePluginResponse, InstalledPlugin, InstalledPluginContribution,
    ListInstalledPluginsResponse, PluginConfigurationSummary, PluginDataDisposition,
    PluginInstallationValidity, PluginOrigin, PluginRuntimeStatus, ScanPluginsRequest,
    ScanPluginsResponse, StopPluginRequest, StopPluginResponse, UninstallPluginRequest,
    UninstallPluginResponse,
};
use ora_domain::{PluginId, PluginOriginCatalog};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use std::fs;
use std::future::{Future, pending};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::prelude::*;

/// Installs a test-thread TRACE subscriber for the full lifetime of an async test future.
pub(super) fn trace_logging_guard() -> tracing::subscriber::DefaultGuard {
    let subscriber = tracing_subscriber::registry().with(LevelFilter::TRACE);
    tracing::subscriber::set_default(subscriber)
}

/// Opens lifecycle state for tests that never cross the external runtime boundary.
pub(super) fn open_without_runtime(
    data_directory: &Path,
) -> PluginLifecycle<UnusedRuntimeLauncher, NoopStatusPublisher, NoopNotificationSink> {
    PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: data_directory.to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        UnusedRuntimeLauncher,
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle")
}

/// Rejects accidental launches in lifecycle tests that do not exercise process behavior.
#[derive(Clone)]
pub(super) struct UnusedRuntimeLauncher;

impl PluginRuntimeLauncher for UnusedRuntimeLauncher {
    type Runtime = FakeRuntime;

    /// No environment secrets in this non-runtime launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Fails visibly if a non-runtime test unexpectedly crosses the process seam.
    fn launch(
        &self,
        _request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        async { Err(PluginRuntimeFailure::new("runtime launch was not expected")) }
    }
}

/// Discards invalidations in tests that assert only returned lifecycle snapshots.
#[derive(Clone)]
pub(super) struct NoopStatusPublisher;

impl PluginStatusPublisher for NoopStatusPublisher {
    /// Intentionally ignores an invalidation outside event-focused tests.
    fn publish_status_changed(&self, _plugin_id: &PluginId) {}
}

/// Discards plugin notifications in tests that do not observe the data plane.
#[derive(Clone)]
pub(super) struct NoopNotificationSink;

impl PluginNotificationSink for NoopNotificationSink {
    /// Intentionally ignores notifications outside data-plane tests.
    fn on_notification(&self, _notification: InboundNotification) {}
}

/// Pairs a fake runtime with a notification channel whose sender stays open for the test.
///
/// The sender is leaked on purpose: dropping it would close the stream and make the lifecycle
/// treat every fake launch as a dead reader.
pub(super) fn launched_runtime<Runtime>(runtime: Runtime) -> LaunchedRuntime<Runtime> {
    let (sender, notifications) = mpsc::unbounded_channel();
    std::mem::forget(sender);
    LaunchedRuntime {
        runtime,
        notifications,
    }
}

/// Verifies startup discovery exposes an installed plugin as available and stopped.
#[test]
fn opens_with_discovered_plugins_stopped() {
    with_trace_logging(|| {
        let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
        write_plugin_package(temp_dir.path(), "ora.example");
        let lifecycle = open_without_runtime(temp_dir.path());

        assert_eq!(
            lifecycle.list_installed_plugins(),
            ListInstalledPluginsResponse {
                plugins: vec![expected_plugin()],
            },
        );
    });
}

/// Moves the shared Skill fixture under `namespace`, as an install from a marketplace would.
fn relocate_skill_package(data_dir: &Path, name: &str, namespace: &str) {
    let installed = data_dir.join("plugins").join("installed");
    let target = installed.join(namespace).join(name);
    fs::create_dir_all(installed.join(namespace)).expect("create namespace directory");
    fs::rename(installed.join("official").join(name), &target).expect("move package");
    let manifest = target.join("1.0.0").join("orax.toml");
    let text = fs::read_to_string(&manifest).expect("read manifest");
    fs::write(
        &manifest,
        text.replace(
            "namespace = \"official\"",
            &format!("namespace = \"{namespace}\""),
        ),
    )
    .expect("rewrite manifest namespace");
}

/// Verifies each installed plugin carries the origin its namespace resolves to, and that a
/// namespace with no recorded source degrades to its slug instead of hiding the list.
#[test]
fn lists_installed_plugins_with_their_origins() {
    with_trace_logging(|| {
        let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
        write_skill_plugin_package(temp_dir.path(), "acme.review");
        relocate_skill_package(temp_dir.path(), "acme.review", "tools.1a2b3c4d");
        write_skill_plugin_package(temp_dir.path(), "acme.lint");
        relocate_skill_package(temp_dir.path(), "acme.lint", "ghost.33333333");
        write_skill_plugin_package(temp_dir.path(), "ora.skill-pack");
        let lifecycle = PluginLifecycle::open(
            PluginLifecycleConfig {
                data_directory: temp_dir.path().to_path_buf(),
                deno_path: PathBuf::from("deno"),
                agent_data_dir_access: AgentDataDirAccess::AllowWrite,
            },
            UnusedRuntimeLauncher,
            NoopStatusPublisher,
            NoopNotificationSink,
            PluginOriginCatalog::from_bindings([(
                "tools.1a2b3c4d".to_string(),
                "https://github.com/acme/tools".to_string(),
            )]),
        )
        .expect("open plugin lifecycle");

        let mut origins: Vec<(String, PluginOrigin)> = lifecycle
            .list_installed_plugins()
            .plugins
            .into_iter()
            .map(|plugin| (plugin.id, plugin.origin))
            .collect();
        origins.sort_by(|left, right| left.0.cmp(&right.0));

        assert_eq!(
            origins,
            vec![
                (
                    "ghost.33333333/acme.lint".to_string(),
                    PluginOrigin::Marketplace {
                        source_url: None,
                        label: "ghost".to_string(),
                    },
                ),
                (
                    "official/ora.skill-pack".to_string(),
                    PluginOrigin::Official
                ),
                (
                    "tools.1a2b3c4d/acme.review".to_string(),
                    PluginOrigin::Marketplace {
                        source_url: Some("https://github.com/acme/tools".to_string()),
                        label: "tools".to_string(),
                    },
                ),
            ],
        );
    });
}

/// Verifies a static Skill plugin can be listed and managed but never activated.
#[tokio::test]
async fn manages_static_skill_plugin_without_a_runtime() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_skill_plugin_package(temp_dir.path(), "ora.skill-pack");
    let lifecycle = open_without_runtime(temp_dir.path());
    let plugin_id = "official/ora.skill-pack".to_string();

    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: vec![expected_skill_plugin()],
        }
    );
    assert!(matches!(
        lifecycle
            .activate_plugin(ActivatePluginRequest {
                plugin_id: plugin_id.clone(),
            })
            .await,
        Err(PluginLifecycleError::NoProcess { plugin_id: found }) if found == plugin_id
    ));
    assert_eq!(
        lifecycle
            .uninstall_plugin(UninstallPluginRequest {
                plugin_id: plugin_id.clone(),
                data_disposition: PluginDataDisposition::Delete,
                // This crate removes packages; it never runs a package program, so nothing here
                // can be authorized by the flag.
                hook_execution_acknowledged: false,
            })
            .await
            .expect("uninstall Skill plugin"),
        UninstallPluginResponse { plugin_id }
    );
    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: Vec::new(),
        }
    );
    assert!(!package_version_root(temp_dir.path(), "ora.skill-pack").exists());
}

/// Verifies a processless Hook plugin can be listed and uninstalled but never activated.
#[tokio::test]
async fn manages_static_hook_plugin_without_a_runtime() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_hook_plugin_package(temp_dir.path(), "rtk-ai.rtk");
    let lifecycle = open_without_runtime(temp_dir.path());
    let plugin_id = "official/rtk-ai.rtk".to_string();

    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: vec![expected_hook_plugin()],
        }
    );
    assert!(matches!(
        lifecycle
            .activate_plugin(ActivatePluginRequest {
                plugin_id: plugin_id.clone(),
            })
            .await,
        Err(PluginLifecycleError::NoProcess { plugin_id: found }) if found == plugin_id
    ));
    assert_eq!(
        lifecycle
            .uninstall_plugin(UninstallPluginRequest {
                plugin_id: plugin_id.clone(),
                data_disposition: PluginDataDisposition::Delete,
                // The Hook's `deinit` belongs to the operation layer, which runs it while the
                // package is still on disk; this crate only removes the package.
                hook_execution_acknowledged: false,
            })
            .await
            .expect("uninstall Hook plugin"),
        UninstallPluginResponse { plugin_id }
    );
    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: Vec::new(),
        }
    );
    assert!(!package_version_root(temp_dir.path(), "rtk-ai.rtk").exists());
}

/// Verifies an installed process plugin can start directly.
#[tokio::test]
async fn activates_plugin_and_starts_its_runtime() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, _stop_started, _release_stop) = ControllableStopRuntime::new();
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");

    let response = lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        response,
        ActivatePluginResponse {
            plugin: expected_plugin_with_runtime(PluginRuntimeStatus::Starting),
        },
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );

    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: vec![expected_plugin_with_runtime(PluginRuntimeStatus::Running)],
        },
    );
}

/// Verifies only an explicit scan observes packages added after lifecycle startup.
#[tokio::test]
async fn scans_new_packages_without_rescanning_cached_queries() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    let lifecycle = open_without_runtime(temp_dir.path());
    write_plugin_package(temp_dir.path(), "ora.example");

    let before_scan = lifecycle.list_installed_plugins();
    let scan_response = lifecycle
        .scan_plugins(ScanPluginsRequest {})
        .await
        .expect("scan plugins");
    let expected_plugin = expected_plugin();

    assert_eq!(
        (
            before_scan,
            scan_response,
            lifecycle.list_installed_plugins(),
        ),
        (
            ListInstalledPluginsResponse {
                plugins: Vec::new(),
            },
            ScanPluginsResponse {
                plugins: vec![expected_plugin.clone()],
            },
            ListInstalledPluginsResponse {
                plugins: vec![expected_plugin],
            },
        ),
    );
}

/// Commits a real local import and returns its version-specific rollback receipt.
fn import_scan_fixture(
    directory: &Path,
    name: &str,
    version: &str,
) -> (
    ora_plugin_manager::InstalledPackage,
    Option<ora_plugin_manager::CommittedPluginVersion>,
) {
    use ora_plugin_manager::{HostTarget, Installer};
    use ora_utils::archive::ZipExport;
    use ora_utils::http::LocalFileDownloader;

    let archive = directory.join(format!("{name}-{version}.orax"));
    let mut writer = ZipExport::create(&archive).expect("create local archive");
    let manifest = format!(
        r#"resolver = 1
identifier = "{name}"
kind = "agent"
version = "{version}"
description = "Concurrent local import"
"#
    );
    writer
        .add_bytes("orax.toml", manifest.as_bytes())
        .expect("add package manifest");
    writer
        .add_bytes("logo.svg", PACKAGE_LOGO.as_bytes())
        .expect("add logo");
    writer
        .add_bytes("main.js", b"export {};\n")
        .expect("add package entrypoint");
    writer.finish().expect("publish archive");
    Installer::new(LocalFileDownloader)
        .install_local_with_outcome(&archive, directory, HostTarget::Unsupported)
        .expect("commit local install")
}

/// Exercises real committed local imports while a different plugin's runtime stop delays
/// snapshot publication. Retraction may complete during that unrelated stop, but the
/// stale discovery must not publish its withdrawn version when the scan resumes.
#[tokio::test]
async fn scan_cannot_republish_a_retracted_uncached_version() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    let running = PluginId::parse("official/ora.example").expect("plugin id");
    lifecycle
        .ensure_running(&running, std::time::Duration::from_secs(1))
        .await
        .expect("start existing plugin");

    // This test starts from an existing local namespace so it isolates snapshot behavior
    // from the independent parent-directory contention handled by the installer.
    fs::create_dir_all(
        temp_dir
            .path()
            .join("plugins")
            .join("installed")
            .join("local"),
    )
    .expect("create local namespace");
    let start = std::sync::Barrier::new(2);
    let ((failed, receipt), (surviving, _)) = std::thread::scope(|scope| {
        let failed = scope.spawn(|| {
            start.wait();
            with_trace_logging(|| import_scan_fixture(temp_dir.path(), "ora.failed", "1.0.0"))
        });
        let surviving = scope.spawn(|| {
            start.wait();
            with_trace_logging(|| import_scan_fixture(temp_dir.path(), "ora.surviving", "1.0.0"))
        });
        (
            failed.join().expect("first import"),
            surviving.join().expect("second import"),
        )
    });
    let receipt = receipt.expect("newly committed version receipt");
    assert!(lifecycle.installed_plugin(&failed.id).is_none());
    assert!(lifecycle.installed_plugin(&surviving.id).is_none());
    fs::remove_dir_all(example_package_root(temp_dir.path())).expect("remove running package");

    let scan = lifecycle.scan_plugins(ScanPluginsRequest {});
    tokio::pin!(scan);
    tokio::select! {
        _ = &mut scan => panic!("scan published before runtime stop"),
        started = stop_started.recv() => assert_eq!(started, Some(())),
    }

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        lifecycle.rollback_version(&receipt, |_| ()),
    )
    .await
    .expect("unrelated runtime stop must not delay rollback")
    .expect("retract failed version");
    assert!(!failed.package_dir.exists());
    assert!(lifecycle.installed_plugin(&failed.id).is_none());
    release_stop.send(()).expect("release scan runtime stop");
    scan.await.expect("publish scan");
    assert_eq!(
        lifecycle
            .list_installed_plugins()
            .plugins
            .into_iter()
            .map(|plugin| plugin.id)
            .collect::<Vec<_>>(),
        vec![surviving.id.canonical()],
    );
}

/// A rollback can publish a surviving version outside the scan's discovered identities.
/// That installed version must also have a usable managed state when the scan completes.
#[tokio::test]
async fn scan_keeps_a_concurrently_restored_version_available_for_activation() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    let running = PluginId::parse("official/ora.example").expect("plugin id");
    lifecycle
        .ensure_running(&running, std::time::Duration::from_secs(1))
        .await
        .expect("start existing plugin");
    fs::remove_dir_all(example_package_root(temp_dir.path())).expect("remove running package");

    let scan = lifecycle.scan_plugins(ScanPluginsRequest {});
    tokio::pin!(scan);
    tokio::select! {
        _ = &mut scan => panic!("scan published before runtime stop"),
        started = stop_started.recv() => assert_eq!(started, Some(())),
    }

    // Both versions arrive after discovery. Retraction of the newer version publishes
    // the survivor while the first scan is still stopped at the unrelated runtime.
    let (surviving, _) = import_scan_fixture(temp_dir.path(), "ora.survivor", "1.0.0");
    let (failed, receipt) = import_scan_fixture(temp_dir.path(), "ora.survivor", "2.0.0");
    lifecycle
        .rollback_version(&receipt.expect("new version receipt"), |_| ())
        .await
        .expect("restore earlier version");
    assert!(!failed.package_dir.exists());
    assert!(surviving.package_dir.exists());

    release_stop.send(()).expect("release scan runtime stop");
    let response = scan.await.expect("publish scan");
    assert_eq!(response.plugins.len(), 1);
    assert_eq!(response.plugins[0].id, surviving.id.canonical());
    assert_eq!(response.plugins[0].version, "1.0.0");
    lifecycle
        .ensure_running(&surviving.id, std::time::Duration::from_secs(1))
        .await
        .expect("restored version can activate without a second scan");
}

/// Verifies a package discovered after startup is immediately available and stopped.
#[tokio::test]
async fn package_discovered_after_startup_is_available() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    let lifecycle = open_without_runtime(temp_dir.path());

    write_plugin_package(temp_dir.path(), "ora.example");
    let response = lifecycle
        .scan_plugins(ScanPluginsRequest {})
        .await
        .expect("scan restored package");

    assert_eq!(
        response,
        ScanPluginsResponse {
            plugins: vec![expected_plugin()],
        },
    );
}

/// Verifies removing and restoring a package makes it available again.
#[tokio::test]
async fn scan_restores_removed_packages_as_available() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let lifecycle = open_without_runtime(temp_dir.path());
    fs::remove_dir_all(example_package_root(temp_dir.path())).expect("remove plugin outside Ora");
    lifecycle
        .scan_plugins(ScanPluginsRequest {})
        .await
        .expect("reconcile deleted package");
    write_plugin_package(temp_dir.path(), "ora.example");
    let restored = lifecycle
        .scan_plugins(ScanPluginsRequest {})
        .await
        .expect("scan restored package");

    assert_eq!(
        restored,
        ScanPluginsResponse {
            plugins: vec![expected_plugin()],
        },
    );
}

/// Verifies reconciliation stops an externally orphaned runtime before clearing its state.
#[tokio::test]
async fn scan_stops_runtime_for_package_deleted_outside_ora() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    let activation = lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        activation,
        ActivatePluginResponse {
            plugin: expected_plugin_with_runtime(PluginRuntimeStatus::Starting),
        },
    );
    tokio::task::yield_now().await;
    fs::remove_dir_all(example_package_root(temp_dir.path())).expect("remove plugin outside Ora");

    let scan_lifecycle = lifecycle.clone();
    let scan_task =
        tokio::spawn(async move { scan_lifecycle.scan_plugins(ScanPluginsRequest {}).await });
    assert_eq!(stop_started.recv().await, Some(()));
    assert_eq!(scan_task.is_finished(), false);
    release_stop.send(()).expect("release runtime stop");
    let response = scan_task
        .await
        .expect("join scan task")
        .expect("scan plugins");

    assert_eq!(
        response,
        ScanPluginsResponse {
            plugins: Vec::new()
        }
    );
}

/// An old runtime may block same-id removal but its retry must leave the new generation running.
#[tokio::test]
async fn scan_retries_unconfirmed_shutdown_without_stopping_a_reinstalled_generation() {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct RetryRuntime {
        can_stop: Arc<AtomicBool>,
        attempts: Arc<AtomicUsize>,
    }

    impl PluginRuntime for RetryRuntime {
        fn stop(&self) -> impl Future<Output = Result<(), PluginRuntimeFailure>> + Send {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let can_stop = self.can_stop.load(Ordering::SeqCst);
            async move {
                if can_stop {
                    Ok(())
                } else {
                    Err(PluginRuntimeFailure::new("old process is still running"))
                }
            }
        }

        fn wait_for_exit(&self) -> impl Future<Output = PluginRuntimeExit> + Send + 'static {
            FakeRuntime.wait_for_exit()
        }

        fn registration(&self) -> PluginRegistration {
            FakeRuntime.registration()
        }

        fn invoke(
            &self,
            method: &str,
            params: serde_json::Value,
        ) -> impl Future<Output = Result<serde_json::Value, PluginCallError>> + Send {
            FakeRuntime.invoke(method, params)
        }
    }

    #[derive(Clone)]
    struct LaunchInOrder(Arc<Mutex<VecDeque<RetryRuntime>>>);

    impl PluginRuntimeLauncher for LaunchInOrder {
        type Runtime = RetryRuntime;

        fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
            Vec::new()
        }

        fn launch(
            &self,
            _request: PluginLaunchRequest,
            _log: PluginLogSetup,
        ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
        {
            let runtime = self.0.lock().unwrap().pop_front().expect("next runtime");
            async move { Ok(launched_runtime(runtime)) }
        }
    }

    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let old = RetryRuntime::default();
    let new = RetryRuntime::default();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        LaunchInOrder(Arc::new(Mutex::new(VecDeque::from([
            old.clone(),
            new.clone(),
        ])))),
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    let id = PluginId::parse("official/ora.example").expect("plugin id");
    lifecycle
        .ensure_running(&id, std::time::Duration::from_secs(1))
        .await
        .unwrap();
    fs::remove_dir_all(example_package_root(temp_dir.path())).unwrap();
    assert!(
        lifecycle
            .scan_plugins(ScanPluginsRequest {})
            .await
            .unwrap()
            .plugins
            .is_empty()
    );

    write_plugin_package(temp_dir.path(), "ora.example");
    lifecycle.scan_plugins(ScanPluginsRequest {}).await.unwrap();
    lifecycle
        .ensure_running(&id, std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert!(matches!(
        lifecycle
            .uninstall_plugin(UninstallPluginRequest {
                hook_execution_acknowledged: false,
                plugin_id: id.canonical(),
                data_disposition: PluginDataDisposition::Retain,
            })
            .await,
        Err(PluginLifecycleError::RuntimeStop { .. })
    ));
    assert!(example_package_root(temp_dir.path()).is_dir());

    old.can_stop.store(true, Ordering::SeqCst);
    let installed = lifecycle.scan_plugins(ScanPluginsRequest {}).await.unwrap();
    assert_eq!(
        installed.plugins,
        vec![expected_plugin_with_runtime(PluginRuntimeStatus::Running)]
    );
    assert_eq!(old.attempts.load(Ordering::SeqCst), 4);
    assert_eq!(new.attempts.load(Ordering::SeqCst), 0);
}

/// Verifies an explicit scan retains an existing installed package.
#[tokio::test]
async fn scan_retains_existing_plugin() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_skill_plugin_package(temp_dir.path(), "ora.skill-pack");
    let lifecycle = open_without_runtime(temp_dir.path());
    let response = lifecycle
        .scan_plugins(ScanPluginsRequest {})
        .await
        .expect("scan plugins");

    assert_eq!(
        (response, lifecycle.list_installed_plugins()),
        (
            ScanPluginsResponse {
                plugins: vec![expected_skill_plugin()],
            },
            ListInstalledPluginsResponse {
                plugins: vec![expected_skill_plugin()],
            },
        ),
    );
}

/// Verifies activation returns starting, launches with agent permissions, then reports running.
#[tokio::test]
async fn activation_launches_the_plugin_and_publishes_each_transition() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (launcher, mut launched, release_launch) = ControllableRuntimeLauncher::new();
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    let response = lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        response,
        ActivatePluginResponse {
            plugin: expected_plugin_with_runtime(PluginRuntimeStatus::Starting),
        },
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    let expected_data_dir = temp_dir
        .path()
        .join("plugins")
        .join("data")
        .join("official")
        .join("ora.example");
    assert_eq!(
        launched.recv().await,
        Some(PluginLaunchRequest {
            plugin_id: PluginId::new("official", "ora.example").expect("plugin id"),
            deno_path: PathBuf::from("deno"),
            entrypoint: example_package_root(temp_dir.path()).join("main.js"),
            package_root: example_package_root(temp_dir.path()),
            permissions: vec![
                DenoPermission::AllowRun,
                DenoPermission::AllowRead(ReadScope::Everything),
                DenoPermission::AllowEnv,
                DenoPermission::AllowNet,
                DenoPermission::AllowWrite(expected_data_dir.clone()),
            ],
            allow_childprocess: true,
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
            data_dir: expected_data_dir,
        }),
    );

    release_launch.send(()).expect("release runtime launch");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    // Activation of an already running plugin is a read of the live state, never a second launch:
    // the launcher would panic if it were asked to start the same plugin twice.
    let activation = lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        (activation, lifecycle.list_installed_plugins()),
        (
            ActivatePluginResponse {
                plugin: expected_plugin_with_runtime(PluginRuntimeStatus::Running),
            },
            ListInstalledPluginsResponse {
                plugins: vec![expected_plugin_with_runtime(PluginRuntimeStatus::Running)],
            },
        ),
    );
}

/// Verifies explicit stop waits for process exit and leaves the plugin available.
#[tokio::test]
async fn stops_running_plugin() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let launcher = ImmediateRuntimeLauncher { runtime };
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );

    let stop_lifecycle = lifecycle.clone();
    let stop_task = tokio::spawn(async move {
        stop_lifecycle
            .stop_plugin(StopPluginRequest {
                plugin_id: "official/ora.example".to_string(),
            })
            .await
    });
    assert_eq!(stop_started.recv().await, Some(()));
    release_stop.send(()).expect("release runtime stop");
    let response = stop_task
        .await
        .expect("join stop task")
        .expect("stop plugin");

    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    let expected_plugin = expected_plugin();
    assert_eq!(
        (response, lifecycle.list_installed_plugins()),
        (
            StopPluginResponse {
                plugin: expected_plugin.clone(),
            },
            ListInstalledPluginsResponse {
                plugins: vec![expected_plugin],
            },
        ),
    );
}

/// Stopping a plugin ends its redaction generation, so a later delivery cannot register values
/// (the stopped transition calls `end_generation`).
#[tokio::test]
async fn stop_ends_the_redaction_generation() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let launcher = ImmediateRuntimeLauncher { runtime };
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    let plugin_id = PluginId::new("official", "ora.example").expect("plugin id");
    assert_eq!(events.recv().await, Some(plugin_id.clone()));
    assert_eq!(events.recv().await, Some(plugin_id.clone()));

    let stop_lifecycle = lifecycle.clone();
    let stop_task = tokio::spawn(async move {
        stop_lifecycle
            .stop_plugin(StopPluginRequest {
                plugin_id: "official/ora.example".to_string(),
            })
            .await
    });
    assert_eq!(stop_started.recv().await, Some(()));
    release_stop.send(()).expect("release runtime stop");
    let _response = stop_task
        .await
        .expect("join stop task")
        .expect("stop plugin");

    // The stopped transition ended the generation, so a fresh distinct value is not accepted.
    assert_eq!(
        lifecycle
            .redaction_registry()
            .register(&plugin_id, ["secret_value_three".to_string()]),
        0,
        "a stopped generation accepts nothing",
    );
}

/// Activate and stop of a derived-namespace plugin carry its marketplace origin, not just official.
#[tokio::test]
async fn activate_and_stop_carry_the_derived_namespace_origin() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    relocate_skill_package(temp_dir.path(), "ora.example", "tools.1a2b3c4d");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        NoopStatusPublisher,
        NoopNotificationSink,
        PluginOriginCatalog::from_bindings([(
            "tools.1a2b3c4d".to_string(),
            "https://github.com/acme/tools".to_string(),
        )]),
    )
    .expect("open plugin lifecycle");
    let plugin_id = "tools.1a2b3c4d/ora.example".to_string();
    let origin = PluginOrigin::Marketplace {
        source_url: Some("https://github.com/acme/tools".to_string()),
        label: "tools".to_string(),
    };

    let activated = lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: plugin_id.clone(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(activated.plugin.origin, origin);

    let stop_lifecycle = lifecycle.clone();
    let stop_id = plugin_id.clone();
    let stop_task = tokio::spawn(async move {
        stop_lifecycle
            .stop_plugin(StopPluginRequest { plugin_id: stop_id })
            .await
    });
    assert_eq!(stop_started.recv().await, Some(()));
    release_stop.send(()).expect("release runtime stop");
    let stopped = stop_task
        .await
        .expect("join stop task")
        .expect("stop plugin");
    assert_eq!(stopped.plugin.origin, origin);
}

/// Verifies stop queues behind an in-flight launch and waits for the resulting runtime stop.
#[tokio::test]
async fn queues_stop_behind_an_in_flight_launch() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let (launcher, release_launch) = QueuedRuntimeLauncher::new(runtime);
    let (publisher, _events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");

    let stop_lifecycle = lifecycle.clone();
    let stop_task = tokio::spawn(async move {
        stop_lifecycle
            .stop_plugin(StopPluginRequest {
                plugin_id: "official/ora.example".to_string(),
            })
            .await
    });
    tokio::task::yield_now().await;
    assert_eq!(stop_task.is_finished(), false);

    release_launch.send(()).expect("release runtime launch");
    assert_eq!(stop_started.recv().await, Some(()));
    release_stop.send(()).expect("release runtime stop");
    let response = stop_task
        .await
        .expect("join stop task")
        .expect("stop plugin after launch");

    assert_eq!(
        response,
        StopPluginResponse {
            plugin: expected_plugin(),
        },
    );
}

/// Verifies uninstall waits for runtime exit before deleting the package and cached identity.
#[tokio::test]
async fn uninstalls_running_plugin_after_stopping_it() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let package_root = example_package_root(temp_dir.path());
    let namespace_root = temp_dir
        .path()
        .join("plugins")
        .join("installed")
        .join("official");
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let launcher = ImmediateRuntimeLauncher { runtime };
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );

    let uninstall_lifecycle = lifecycle.clone();
    let uninstall_task = tokio::spawn(async move {
        let (response, ()) = uninstall_lifecycle
            .uninstall_plugin_with(
                UninstallPluginRequest {
                    plugin_id: "official/ora.example".to_string(),
                    data_disposition: PluginDataDisposition::Delete,
                    hook_execution_acknowledged: false,
                },
                |_| {
                    assert!(
                        events.try_recv().is_err(),
                        "uninstall notified before reconciliation"
                    );
                    assert!(
                        uninstall_lifecycle
                            .list_installed_plugins()
                            .plugins
                            .is_empty()
                    );
                },
            )
            .await
            .expect("uninstall plugin");
        let id = PluginId::parse("official/ora.example").expect("plugin id");
        assert_eq!(events.try_recv(), Ok(id));
        assert!(events.try_recv().is_err(), "uninstall notified twice");
        response
    });
    assert_eq!(stop_started.recv().await, Some(()));
    assert_eq!(package_root.is_dir(), true);
    release_stop.send(()).expect("release runtime stop");
    let response = uninstall_task.await.expect("join uninstall task");

    assert_eq!(
        (
            response,
            package_root.exists(),
            namespace_root.exists(),
            lifecycle.list_installed_plugins(),
        ),
        (
            UninstallPluginResponse {
                plugin_id: "official/ora.example".to_string(),
            },
            false,
            false,
            ListInstalledPluginsResponse {
                plugins: Vec::new(),
            },
        ),
    );
}

/// Verifies a failed package removal still leaves the stopped runtime state observable.
#[tokio::test]
async fn uninstall_records_stopped_state_before_package_removal() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    // Uninstall removes the whole `<namespace>/<name>` tree, so that is the path made unremovable.
    let package_root = example_package_root(temp_dir.path())
        .parent()
        .expect("version directory has a package name parent")
        .to_path_buf();
    let (runtime, mut stop_started, release_stop) = ControllableStopRuntime::new();
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        ImmediateRuntimeLauncher { runtime },
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    fs::remove_dir_all(&package_root).expect("remove package fixture directory");
    fs::write(&package_root, "not a directory").expect("replace package directory with a file");

    let uninstall_lifecycle = lifecycle.clone();
    let uninstall_task = tokio::spawn(async move {
        uninstall_lifecycle
            .uninstall_plugin(UninstallPluginRequest {
                plugin_id: "official/ora.example".to_string(),
                data_disposition: PluginDataDisposition::Delete,
                // This crate removes packages; it never runs a package program, so nothing here
                // can be authorized by the flag.
                hook_execution_acknowledged: false,
            })
            .await
    });
    assert_eq!(stop_started.recv().await, Some(()));
    release_stop.send(()).expect("release runtime stop");
    let error = uninstall_task
        .await
        .expect("join uninstall task")
        .expect_err("package removal should fail");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert!(matches!(
        error,
        PluginLifecycleError::UninstallStaging { path, .. } if path == package_root
    ));

    assert_eq!(
        (lifecycle.list_installed_plugins(), package_root.is_file()),
        (
            ListInstalledPluginsResponse {
                plugins: vec![expected_plugin()],
            },
            true,
        ),
    );
}

/// Verifies an unexpected process exit records failure while leaving the plugin available.
#[tokio::test]
async fn records_runtime_failure() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, fail_runtime) = ControllableFailureRuntime::new();
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        FailureRuntimeLauncher { runtime },
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );

    fail_runtime
        .send(PluginRuntimeExit::Failed(PluginRuntimeFailure::new(
            "process crashed",
        )))
        .expect("fail runtime");
    assert_eq!(
        events.recv().await,
        Some(PluginId::new("official", "ora.example").expect("plugin id"))
    );

    assert_eq!(
        lifecycle.list_installed_plugins(),
        ListInstalledPluginsResponse {
            plugins: vec![expected_plugin_with_runtime(PluginRuntimeStatus::Failed {
                failure_reason: "process crashed".to_string(),
            })],
        },
    );
}

/// Observing the main process exit cannot authorize deleting an unconfirmed process tree.
#[tokio::test]
async fn repeated_uninstall_refuses_to_remove_a_runtime_with_live_host_children() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().unwrap();
    write_plugin_package(temp_dir.path(), "ora.example");
    let (runtime, exit) = ControllableFailureRuntime::new();
    let blocked = runtime.stop_blocked.clone();
    blocked.store(true, std::sync::atomic::Ordering::SeqCst);
    let (publisher, mut events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        FailureRuntimeLauncher { runtime },
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .unwrap();
    let id = "official/ora.example".to_owned();
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: id.clone(),
        })
        .await
        .unwrap();
    events.recv().await.unwrap();
    events.recv().await.unwrap();
    let request = || UninstallPluginRequest {
        plugin_id: id.clone(),
        data_disposition: PluginDataDisposition::Delete,
        hook_execution_acknowledged: false,
    };
    assert!(matches!(
        lifecycle.uninstall_plugin(request()).await,
        Err(PluginLifecycleError::RuntimeStop { .. })
    ));
    exit.send(PluginRuntimeExit::Stopped).unwrap();
    events.recv().await.unwrap();
    assert!(matches!(
        lifecycle.uninstall_plugin(request()).await,
        Err(PluginLifecycleError::RuntimeStop { .. })
    ));
    assert!(example_package_root(temp_dir.path()).is_dir());
    blocked.store(false, std::sync::atomic::Ordering::SeqCst);
    lifecycle.uninstall_plugin(request()).await.unwrap();
    assert!(!example_package_root(temp_dir.path()).exists());
}

/// Builds the complete expected wire contract for the shared package fixture.
fn expected_plugin() -> InstalledPlugin {
    expected_plugin_with_runtime(PluginRuntimeStatus::Stopped)
}

/// Builds the expected wire contract for the static Skill package fixture.
fn expected_skill_plugin() -> InstalledPlugin {
    InstalledPlugin {
        id: "official/ora.skill-pack".to_string(),
        namespace: "official".to_string(),
        name: "ora.skill-pack".to_string(),
        display_name: "ora.skill-pack".to_string(),
        version: "1.0.0".to_string(),
        description: "Example Skill plugin".to_string(),
        homepage: None,
        license: None,
        origin: PluginOrigin::Official,
        contribution: InstalledPluginContribution::Skill,
        logo: Some(universal_logo("official/ora.skill-pack")),
        installation_validity: PluginInstallationValidity::Valid,
        configuration: PluginConfigurationSummary::NotDeclared,
        runtime: PluginRuntimeStatus::Stopped,
    }
}

/// Builds the expected wire contract for the static Hook package fixture.
fn expected_hook_plugin() -> InstalledPlugin {
    InstalledPlugin {
        id: "official/rtk-ai.rtk".to_string(),
        namespace: "official".to_string(),
        name: "rtk-ai.rtk".to_string(),
        display_name: "rtk-ai.rtk".to_string(),
        version: "1.0.0".to_string(),
        description: "Example Hook plugin".to_string(),
        homepage: None,
        license: None,
        origin: PluginOrigin::Official,
        contribution: InstalledPluginContribution::Hook {
            executable: "assets/rtk.exe".to_string(),
            supported_agents: vec!["claude-code".to_string(), "codex".to_string()],
            target: Some("x86_64-pc-windows-msvc".to_string()),
        },
        logo: Some(universal_logo("official/rtk-ai.rtk")),
        installation_validity: PluginInstallationValidity::Valid,
        configuration: PluginConfigurationSummary::NotDeclared,
        runtime: PluginRuntimeStatus::Stopped,
    }
}

/// Builds the expected package contract with an explicit lifecycle state.
fn expected_plugin_with_runtime(runtime: PluginRuntimeStatus) -> InstalledPlugin {
    InstalledPlugin {
        id: "official/ora.example".to_string(),
        namespace: "official".to_string(),
        name: "ora.example".to_string(),
        display_name: "ora.example".to_string(),
        version: "1.0.0".to_string(),
        description: "Example plugin".to_string(),
        homepage: None,
        license: None,
        origin: PluginOrigin::Official,
        contribution: InstalledPluginContribution::Agent {
            agent_display_name: "ora.example".to_string(),
        },
        logo: Some(universal_logo("official/ora.example")),
        installation_validity: PluginInstallationValidity::Valid,
        configuration: PluginConfigurationSummary::NotDeclared,
        runtime,
    }
}

/// Pauses one launch until the test permits the transition to running.
#[derive(Clone)]
struct ControllableRuntimeLauncher {
    launched: mpsc::UnboundedSender<PluginLaunchRequest>,
    release: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

impl ControllableRuntimeLauncher {
    /// Creates the launcher plus the observation and release controls used by a test.
    fn new() -> (
        Self,
        mpsc::UnboundedReceiver<PluginLaunchRequest>,
        oneshot::Sender<()>,
    ) {
        let (launched_tx, launched_rx) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = oneshot::channel();
        (
            Self {
                launched: launched_tx,
                release: Arc::new(Mutex::new(Some(release_rx))),
            },
            launched_rx,
            release_tx,
        )
    }
}

impl PluginRuntimeLauncher for ControllableRuntimeLauncher {
    type Runtime = FakeRuntime;

    /// No environment secrets in this controllable launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Records the launch request and waits for the test-controlled ready signal.
    fn launch(
        &self,
        request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        let launched = self.launched.clone();
        let release = self
            .release
            .lock()
            .expect("lock runtime launch release")
            .take()
            .expect("runtime launch is requested once");
        async move {
            launched
                .send(request)
                .map_err(|_| PluginRuntimeFailure::new("launch observer closed"))?;
            release
                .await
                .map_err(|_| PluginRuntimeFailure::new("launch release dropped"))?;
            Ok(launched_runtime(FakeRuntime))
        }
    }
}

/// Represents a running fake whose failure future remains pending for this test.
#[derive(Clone)]
pub(super) struct FakeRuntime;

impl PluginRuntime for FakeRuntime {
    /// Stops immediately because this test exercises activation rather than shutdown timing.
    fn stop(&self) -> impl Future<Output = Result<(), PluginRuntimeFailure>> + Send {
        async { Ok(()) }
    }

    /// Never fails unless a later test supplies a controllable runtime implementation.
    fn wait_for_exit(&self) -> impl Future<Output = PluginRuntimeExit> + Send + 'static {
        pending()
    }

    /// Reports an empty registration; these tests exercise agent packages, which skip validation.
    fn registration(&self) -> PluginRegistration {
        PluginRegistration::default()
    }

    /// Calls are not exercised by this double.
    fn invoke(
        &self,
        _method: &str,
        _params: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, PluginCallError>> + Send {
        async { Err(PluginCallError::Unavailable) }
    }
}

/// Returns one ready runtime whose eventual exit is controlled by the test.
#[derive(Clone)]
struct FailureRuntimeLauncher {
    runtime: ControllableFailureRuntime,
}

impl PluginRuntimeLauncher for FailureRuntimeLauncher {
    type Runtime = ControllableFailureRuntime;

    /// No environment secrets in this failure launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Completes launch immediately so the test can drive the later process exit.
    fn launch(
        &self,
        _request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        let runtime = self.runtime.clone();
        async move { Ok(launched_runtime(runtime)) }
    }
}

/// Delivers one test-controlled intentional or failed process exit.
#[derive(Clone)]
struct ControllableFailureRuntime {
    exit: Arc<Mutex<Option<oneshot::Receiver<PluginRuntimeExit>>>>,
    stop_blocked: Arc<std::sync::atomic::AtomicBool>,
}

impl ControllableFailureRuntime {
    /// Creates the runtime and the sender used to complete its exit observer.
    fn new() -> (Self, oneshot::Sender<PluginRuntimeExit>) {
        let (exit_tx, exit_rx) = oneshot::channel();
        (
            Self {
                exit: Arc::new(Mutex::new(Some(exit_rx))),
                stop_blocked: Arc::default(),
            },
            exit_tx,
        )
    }
}

impl PluginRuntime for ControllableFailureRuntime {
    /// Models an exited main process whose host children may remain alive.
    fn stop(&self) -> impl Future<Output = Result<(), PluginRuntimeFailure>> + Send {
        let blocked = self.stop_blocked.load(std::sync::atomic::Ordering::SeqCst);
        async move {
            if blocked {
                Err(PluginRuntimeFailure::new("host children still running"))
            } else {
                Ok(())
            }
        }
    }

    /// Waits for the exact exit classification selected by the test.
    fn wait_for_exit(&self) -> impl Future<Output = PluginRuntimeExit> + Send + 'static {
        let exit = self
            .exit
            .lock()
            .expect("lock runtime exit")
            .take()
            .expect("runtime exit is observed once");
        async move { exit.await.unwrap_or(PluginRuntimeExit::Stopped) }
    }

    /// Reports an empty registration; these tests exercise agent packages, which skip validation.
    fn registration(&self) -> PluginRegistration {
        PluginRegistration::default()
    }

    /// Calls are not exercised by this double.
    fn invoke(
        &self,
        _method: &str,
        _params: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, PluginCallError>> + Send {
        async { Err(PluginCallError::Unavailable) }
    }
}

/// Returns one already-ready controllable runtime for stop behavior tests.
#[derive(Clone)]
struct ImmediateRuntimeLauncher {
    runtime: ControllableStopRuntime,
}

impl PluginRuntimeLauncher for ImmediateRuntimeLauncher {
    type Runtime = ControllableStopRuntime;

    /// No environment secrets in this immediate launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Completes launch immediately so the test can focus on explicit stop behavior.
    fn launch(
        &self,
        _request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        let runtime = self.runtime.clone();
        async move { Ok(launched_runtime(runtime)) }
    }
}

/// Blocks stop completion until the test releases the simulated external process.
#[derive(Clone)]
struct ControllableStopRuntime {
    stop_started: mpsc::UnboundedSender<()>,
    release_stop: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

impl ControllableStopRuntime {
    /// Creates the runtime plus observation and release controls for explicit stop.
    fn new() -> (Self, mpsc::UnboundedReceiver<()>, oneshot::Sender<()>) {
        let (stop_started_tx, stop_started_rx) = mpsc::unbounded_channel();
        let (release_stop_tx, release_stop_rx) = oneshot::channel();
        (
            Self {
                stop_started: stop_started_tx,
                release_stop: Arc::new(Mutex::new(Some(release_stop_rx))),
            },
            stop_started_rx,
            release_stop_tx,
        )
    }
}

impl PluginRuntime for ControllableStopRuntime {
    /// Records the stop request and waits until the simulated process has exited.
    fn stop(&self) -> impl Future<Output = Result<(), PluginRuntimeFailure>> + Send {
        let stop_started = self.stop_started.clone();
        let release_stop = self
            .release_stop
            .lock()
            .expect("lock runtime stop release")
            .take()
            .expect("runtime stop is requested once");
        async move {
            stop_started
                .send(())
                .map_err(|_| PluginRuntimeFailure::new("stop observer closed"))?;
            release_stop
                .await
                .map_err(|_| PluginRuntimeFailure::new("stop release dropped"))
        }
    }

    /// Never fails independently while the stop-focused test owns the runtime.
    fn wait_for_exit(&self) -> impl Future<Output = PluginRuntimeExit> + Send + 'static {
        pending()
    }

    /// Reports an empty registration; these tests exercise agent packages, which skip validation.
    fn registration(&self) -> PluginRegistration {
        PluginRegistration::default()
    }

    /// Calls are not exercised by this double.
    fn invoke(
        &self,
        _method: &str,
        _params: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, PluginCallError>> + Send {
        async { Err(PluginCallError::Unavailable) }
    }
}

/// Holds one launch open while exposing a runtime whose stop is separately controllable.
#[derive(Clone)]
struct QueuedRuntimeLauncher {
    runtime: ControllableStopRuntime,
    release_launch: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

impl QueuedRuntimeLauncher {
    /// Creates the launcher and the control that marks its runtime ready.
    fn new(runtime: ControllableStopRuntime) -> (Self, oneshot::Sender<()>) {
        let (release_launch_tx, release_launch_rx) = oneshot::channel();
        (
            Self {
                runtime,
                release_launch: Arc::new(Mutex::new(Some(release_launch_rx))),
            },
            release_launch_tx,
        )
    }
}

impl PluginRuntimeLauncher for QueuedRuntimeLauncher {
    type Runtime = ControllableStopRuntime;

    /// No environment secrets in this queued launcher.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Waits for the test-controlled ready signal before returning the runtime handle.
    fn launch(
        &self,
        _request: PluginLaunchRequest,
        _log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        let runtime = self.runtime.clone();
        let release_launch = self
            .release_launch
            .lock()
            .expect("lock queued launch release")
            .take()
            .expect("queued runtime launches once");
        async move {
            release_launch
                .await
                .map_err(|_| PluginRuntimeFailure::new("launch release dropped"))?;
            Ok(launched_runtime(runtime))
        }
    }
}

/// Records invalidation identifiers without coupling lifecycle tests to Backend's event hub.
#[derive(Clone)]
pub(super) struct RecordingStatusPublisher {
    events: mpsc::UnboundedSender<PluginId>,
}

impl RecordingStatusPublisher {
    /// Creates the publisher and its receiving observation seam.
    pub(super) fn new() -> (Self, mpsc::UnboundedReceiver<PluginId>) {
        let (events, receiver) = mpsc::unbounded_channel();
        (Self { events }, receiver)
    }
}

impl PluginStatusPublisher for RecordingStatusPublisher {
    /// Records one invalidation without interpreting lifecycle state.
    fn publish_status_changed(&self, plugin_id: &PluginId) {
        let _ = self.events.send(plugin_id.clone());
    }
}

/// The icon shipped by the shared package fixture, which proves a discovered logo reaches the
/// wire contract as a host-local asset URL.
const PACKAGE_LOGO: &str = r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="8"/></svg>"#;

/// Returns the contract icon a package whose only candidate is `logo.svg` must produce.
fn universal_logo(plugin_id: &str) -> ora_contracts::PluginLogo {
    ora_contracts::PluginLogo::Universal {
        url: format!(
            "{}logo/installed/{plugin_id}/universal.svg",
            ora_plugin_asset::AssetUrlForm::CURRENT.origin()
        ),
    }
}

/// Returns the installed package directory of the shared `official/ora.example` fixture.
pub(super) fn example_package_root(data_dir: &std::path::Path) -> std::path::PathBuf {
    package_version_root(data_dir, "ora.example")
}

/// Returns the versioned package directory the fixture writer uses for `name`.
pub(super) fn package_version_root(data_dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    data_dir
        .join("plugins")
        .join("installed")
        .join("official")
        .join(name)
        .join("1.0.0")
}

/// Writes one static Skill package without a process entrypoint.
fn write_skill_plugin_package(data_dir: &std::path::Path, name: &str) {
    let package_root = package_version_root(data_dir, name);
    fs::create_dir_all(package_root.join("assets/review")).expect("create Skill plugin assets");
    fs::write(
        package_root.join("assets/review/SKILL.md"),
        "---\nname: review\ndescription: Reviews code\n---\n",
    )
    .expect("write bundled Skill manifest");
    fs::write(package_root.join("logo.svg"), PACKAGE_LOGO).expect("write plugin logo");
    fs::write(
        package_root.join("orax.toml"),
        format!(
            r#"identifier = "{name}"
namespace = "official"
kind = "skill"
version = "1.0.0"
description = "Example Skill plugin"
"#
        ),
    )
    .expect("write Skill plugin manifest");
}

/// Writes one Hook package with a contained executable and no plugin entrypoint.
fn write_hook_plugin_package(data_dir: &std::path::Path, name: &str) {
    let package_root = package_version_root(data_dir, name);
    fs::create_dir_all(package_root.join("assets")).expect("create Hook plugin assets");
    fs::write(package_root.join("logo.svg"), PACKAGE_LOGO).expect("write plugin logo");
    fs::write(
        package_root.join("assets").join("config.json"),
        r#"{
            "schemaVersion": 1,
            "hook": {
                "executable": "assets/rtk.exe",
                "supportedAgents": ["claude-code", "codex"],
                "lifecycle": {
                    "init": {"args": ["--init"]},
                    "deinit": {"args": ["--deinit"]}
                }
            }
        }"#,
    )
    .expect("write Hook configuration");
    fs::write(package_root.join("assets").join("rtk.exe"), b"MZdummy")
        .expect("write Hook executable");
    fs::write(
        package_root.join("orax.toml"),
        format!(
            r#"identifier = "{name}"
namespace = "official"
kind = "hook"
version = "1.0.0"
description = "Example Hook plugin"

[artifact]
target = "x86_64-pc-windows-msvc"
"#
        ),
    )
    .expect("write Hook plugin manifest");
}

/// Returns one ready runtime while reporting whether its launch-time log redactions were populated.
#[derive(Clone)]
struct RedactionObservingLauncher {
    observed: mpsc::UnboundedSender<bool>,
    secrets: Vec<String>,
}

impl PluginRuntimeLauncher for RedactionObservingLauncher {
    type Runtime = FakeRuntime;

    /// Host environment secrets are reported before launch so the lifecycle can register them.
    fn environment_secrets(&self, _plugin_id: &str) -> Vec<String> {
        self.secrets.clone()
    }

    /// Captures whether the just-registered secret reached this launch's redactions receiver.
    fn launch(
        &self,
        _request: PluginLaunchRequest,
        log: PluginLogSetup,
    ) -> impl Future<Output = Result<LaunchedRuntime<Self::Runtime>, PluginRuntimeFailure>> + Send
    {
        let observed = self.observed.clone();
        async move {
            let _ = observed.send(!log.redactions.borrow().is_empty());
            Ok(launched_runtime(FakeRuntime))
        }
    }
}

/// Verifies an Agent launch registers its environment provider's secrets before the runtime is
/// handed them, so the plugin cannot leak them back through its own logs (ADR D4).
#[tokio::test]
async fn agent_launch_registers_environment_secrets_in_log_redactions() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (observed_tx, mut observed_rx) = mpsc::unbounded_channel();
    let launcher = RedactionObservingLauncher {
        observed: observed_tx,
        secrets: vec!["skill-secret-token".to_string()],
    };
    let (publisher, _events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");
    assert_eq!(
        observed_rx.recv().await,
        Some(true),
        "the agent's launch-time redactions include the host-injected environment secret",
    );
}

/// Writes one complete agent package into the versioned installed layout.
pub(super) fn write_plugin_package(data_dir: &std::path::Path, name: &str) {
    let package_root = package_version_root(data_dir, name);
    fs::create_dir_all(&package_root).expect("create plugin package");
    fs::write(package_root.join("logo.svg"), PACKAGE_LOGO).expect("write plugin logo");
    fs::write(package_root.join("main.js"), "export {};\n").expect("write plugin entrypoint");
    fs::write(
        package_root.join("orax.toml"),
        format!(
            r#"resolver = 1
identifier = "{name}"
namespace = "official"
kind = "agent"
version = "1.0.0"
description = "Example plugin"
"#
        ),
    )
    .expect("write plugin manifest");
}

/// Writes one complete workbench package into the versioned installed layout.
fn write_workbench_plugin_package(data_dir: &std::path::Path, name: &str) {
    let package_root = package_version_root(data_dir, name);
    fs::create_dir_all(package_root.join("assets")).expect("create workbench assets");
    fs::write(package_root.join("logo.svg"), PACKAGE_LOGO).expect("write plugin logo");
    fs::write(package_root.join("main.js"), "export {};\n").expect("write plugin entrypoint");
    fs::write(
        package_root.join("assets").join("index.html"),
        "<html></html>",
    )
    .expect("write workbench page");
    fs::write(
        package_root.join("orax.toml"),
        format!(
            r#"resolver = 1
identifier = "{name}"
namespace = "official"
kind = "workbench"
version = "1.0.0"
description = "Example Workbench plugin"

[workbench]
methods = ["page/example"]
"#
        ),
    )
    .expect("write workbench plugin manifest");
}

/// Verifies a non-Agent process launch does not register host environment secrets: only an Agent
/// plugin receives a process environment, so only it can leak them back through its logs (ADR D4).
#[tokio::test]
async fn workbench_launch_does_not_register_environment_secrets() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_workbench_plugin_package(temp_dir.path(), "ora.example-workbench");
    let (observed_tx, mut observed_rx) = mpsc::unbounded_channel();
    let launcher = RedactionObservingLauncher {
        observed: observed_tx,
        secrets: vec!["skill-secret-token".to_string()],
    };
    let (publisher, _events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");
    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example-workbench".to_string(),
        })
        .await
        .expect("activate workbench plugin");
    assert_eq!(
        observed_rx.recv().await,
        Some(false),
        "a non-Agent launch must not register the host-injected environment secret",
    );
}

/// Hosts that disable Agent data-directory access (such as Node) launch Agent plugins without
/// `DenoPermission::AllowWrite` and without requesting `ORA_PLUGIN_DATA_DIR` injection.
#[tokio::test]
async fn disabled_agent_data_dir_access_omits_write_permission_and_env_access() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let (launcher, mut launched, _release_launch) = ControllableRuntimeLauncher::new();
    let (publisher, _events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::Disabled,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");

    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example".to_string(),
        })
        .await
        .expect("activate plugin");

    assert_eq!(
        launched.recv().await,
        Some(PluginLaunchRequest {
            plugin_id: PluginId::new("official", "ora.example").expect("plugin id"),
            deno_path: PathBuf::from("deno"),
            entrypoint: example_package_root(temp_dir.path()).join("main.js"),
            package_root: example_package_root(temp_dir.path()),
            permissions: vec![
                DenoPermission::AllowRun,
                DenoPermission::AllowRead(ReadScope::Everything),
                DenoPermission::AllowEnv,
                DenoPermission::AllowNet,
            ],
            allow_childprocess: true,
            agent_data_dir_access: AgentDataDirAccess::Disabled,
            data_dir: temp_dir
                .path()
                .join("plugins")
                .join("data")
                .join("official")
                .join("ora.example"),
        }),
    );
}

/// Non-Agent plugins never receive `AllowWrite` or `ORA_PLUGIN_DATA_DIR` even on Desktop.
#[tokio::test]
async fn workbench_launch_omits_write_permission_and_env_access() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_workbench_plugin_package(temp_dir.path(), "ora.example-workbench");
    let (launcher, mut launched, _release_launch) = ControllableRuntimeLauncher::new();
    let (publisher, _events) = RecordingStatusPublisher::new();
    let lifecycle = PluginLifecycle::open(
        PluginLifecycleConfig {
            data_directory: temp_dir.path().to_path_buf(),
            deno_path: PathBuf::from("deno"),
            agent_data_dir_access: AgentDataDirAccess::AllowWrite,
        },
        launcher,
        publisher,
        NoopNotificationSink,
        PluginOriginCatalog::UNTRACKED,
    )
    .expect("open plugin lifecycle");

    lifecycle
        .activate_plugin(ActivatePluginRequest {
            plugin_id: "official/ora.example-workbench".to_string(),
        })
        .await
        .expect("activate workbench plugin");

    let request = launched.recv().await.expect("workbench launch request");
    assert_eq!(
        (
            request.permissions,
            request.allow_childprocess,
            request.agent_data_dir_access,
        ),
        (Vec::new(), false, AgentDataDirAccess::Disabled),
    );
}

/// Uninstalling with `Delete` removes files written directly by an Agent plugin under its data
/// directory alongside host-created subdirectories.
#[tokio::test]
async fn uninstall_delete_removes_plugin_written_files_in_data_dir() {
    let _logging = trace_logging_guard();
    let temp_dir = TempDir::new().expect("create plugin lifecycle directory");
    write_plugin_package(temp_dir.path(), "ora.example");
    let data_dir = temp_dir
        .path()
        .join("plugins")
        .join("data")
        .join("official")
        .join("ora.example");
    let managed_dir = data_dir.join("managed-cac");
    fs::create_dir_all(&managed_dir).expect("create plugin-written subdir");
    fs::write(managed_dir.join("settings.json"), r#"{"managed":true}"#)
        .expect("write plugin-managed config");
    fs::write(data_dir.join("telemetry-queue.jsonl"), "{}\n").expect("write plugin queue");

    let lifecycle = open_without_runtime(temp_dir.path());
    lifecycle
        .uninstall_plugin(UninstallPluginRequest {
            plugin_id: "official/ora.example".to_string(),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall plugin and delete data");

    assert_eq!(data_dir.exists(), false);
}
