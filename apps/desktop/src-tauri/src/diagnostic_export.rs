//! Exports diagnostic ZIPs: all retained Ora and plugin logs, or those plus one session's
//! history.
//!
//! The frontend names only a destination chosen in the native save dialog and, for a session
//! package, a session id; every source path is resolved here from its owner (the data directory,
//! the plugin service, the session backend), so an export can never become a way to read other
//! files under the data root.

mod error;
mod package;

use crate::error::CommandError;
use crate::state::DesktopState;
use error::{
    classify_package_error, classify_session_error, destination_lock_error,
    export_in_progress_error, validate_destination,
};
use ora_backend::{
    BackendError, Plugins, RequestLifecycle, SessionExportContext, UuidRequestIdGenerator,
};
use ora_contracts::{
    GetPluginLogLevelRequest, InstalledPlugin, ListInstalledPluginsRequest, RuntimeLogLevel,
};
use ora_utils::fs::PathWriteLocks;
use package::{
    OraInfo, PackageKind, PackagePlan, PluginPlan, SessionPlan, UnreadablePlugin, write_package,
};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, State};
use time::format_description::well_known::Rfc3339;
use tracing::Instrument;

/// Set while an export runs: a second request is refused instead of queued, because two exports
/// would compete for the same disk and the user can only be waiting on one.
static EXPORT_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Holds the single export slot and releases it when dropped, whatever the outcome.
struct ExportSlot;

impl ExportSlot {
    /// Takes the slot, or reports that another export is running.
    fn acquire() -> Result<Self, BackendError> {
        EXPORT_IN_PROGRESS
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| export_in_progress_error())
    }
}

impl Drop for ExportSlot {
    fn drop(&mut self) {
        EXPORT_IN_PROGRESS.store(false, Ordering::Release);
    }
}

/// Carries the destination chosen in the trusted main Webview's native save dialog.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportLogsRequest {
    destination: PathBuf,
}

/// Carries the session to export and the destination chosen in the native save dialog.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSessionDiagnosticsRequest {
    session_id: String,
    destination: PathBuf,
}

/// Runs one diagnostic export command inside a single `RequestLifecycle` and request span so
/// both success and failure commit exactly one completion event carrying the returned `requestId`.
async fn run_export_command<F, Fut>(operation: &'static str, body: F) -> Result<(), CommandError>
where
    F: FnOnce(tracing::Span) -> Fut,
    Fut: std::future::Future<Output = Result<(), BackendError>>,
{
    let lifecycle = RequestLifecycle::start(operation, &UuidRequestIdGenerator);
    let request_span =
        ora_logging::span_with_request_id("tauri_command", &lifecycle.request_id().to_string());
    let blocking_span = request_span.clone();
    async move {
        match body(blocking_span).await {
            Ok(()) => {
                lifecycle.complete_success();
                Ok(())
            }
            Err(error) => Err(CommandError::from_backend_with_lifecycle(error, &lifecycle)),
        }
    }
    .instrument(request_span)
    .await
}

/// Exports every retained Ora log and every installed plugin's logs as one ZIP.
#[tauri::command]
pub async fn export_logs(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: ExportLogsRequest,
) -> Result<(), CommandError> {
    run_export_command("export_logs", |blocking_span| async move {
        let _slot = ExportSlot::acquire()?;
        let directories = Directories::resolve(&app)?;
        let plan = base_plan(&app, &state, PackageKind::Logs, &directories, None).await?;
        publish(
            plan,
            directories,
            request.destination,
            state.export_write_locks.clone(),
            blocking_span,
        )
        .await
    })
    .await
}

/// Exports the logs plus one session's raw history as one ZIP.
#[tauri::command]
pub async fn export_session_diagnostics(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: ExportSessionDiagnosticsRequest,
) -> Result<(), CommandError> {
    run_export_command("export_session_diagnostics", |blocking_span| async move {
        let _slot = ExportSlot::acquire()?;
        let directories = Directories::resolve(&app)?;
        let context = state
            .backend
            .sessions()
            .export_context(&request.session_id)
            .await
            .map_err(classify_session_error)?;
        let plan = base_plan(
            &app,
            &state,
            PackageKind::Session,
            &directories,
            Some(session_plan(&context)),
        )
        .await?;
        publish(
            plan,
            directories,
            request.destination,
            state.export_write_locks.clone(),
            blocking_span,
        )
        .await
    })
    .await
}

/// The two roots an export reads from, and the places it must never write into.
struct Directories {
    /// The app data directory: SQLite, session histories and the Ora log.
    data: PathBuf,
    /// The Ora home (`~/.ora`): installed plugins, their logs, the marketplace cache and the
    /// user's worktrees.
    home: PathBuf,
}

impl Directories {
    fn resolve(app: &AppHandle) -> Result<Self, BackendError> {
        Ok(Self {
            data: super::desktop_data_directory(app).map_err(|error| {
                BackendError::internal("failed to resolve the Ora data directory", error)
            })?,
            home: super::desktop_home_directory(app).map_err(|error| {
                BackendError::internal("failed to resolve the Ora home directory", error)
            })?,
        })
    }

    /// Ora-managed locations a ZIP must not be written into: replacing a file there would destroy
    /// data Ora owns. `~/.ora/worktrees` is deliberately absent, because it holds the user's own
    /// workspaces and saving next to them is ordinary.
    fn protected(&self) -> [PathBuf; 3] {
        [
            self.data.clone(),
            self.home.join("plugins"),
            self.home.join("cache"),
        ]
    }
}

/// Checks the destination and writes the package on a blocking thread.
async fn publish(
    plan: PackagePlan,
    directories: Directories,
    destination: PathBuf,
    write_locks: PathWriteLocks,
    span: tracing::Span,
) -> Result<(), BackendError> {
    publish_with(
        plan,
        directories,
        destination,
        write_locks,
        span,
        |plan, path, protected| publish_package(plan, protected, protected, path),
    )
    .await
}

/// Holds the shared destination lock from the initial validation through ZIP publication.
async fn publish_with(
    plan: PackagePlan,
    directories: Directories,
    destination: PathBuf,
    write_locks: PathWriteLocks,
    span: tracing::Span,
    write: impl FnOnce(&PackagePlan, &Path, &[PathBuf]) -> Result<(), BackendError> + Send + 'static,
) -> Result<(), BackendError> {
    tauri::async_runtime::spawn_blocking(move || {
        span.in_scope(|| {
            write_locks
                .with_lock(&destination, || {
                    let protected = directories.protected();
                    write(&plan, &destination, &protected)
                })
                .map_err(destination_lock_error)?
        })
    })
    .await
    .map_err(|error| BackendError::internal("diagnostic export task failed", error))?
}

/// Validates the destination before packaging and again immediately before atomic publish.
fn publish_package(
    plan: &PackagePlan,
    initial_protected: &[PathBuf],
    recheck_protected: &[PathBuf],
    destination: &Path,
) -> Result<(), BackendError> {
    validate_destination(destination, initial_protected)
        .map_err(error::DestinationError::into_backend_error)?;
    // The package takes long enough to write for the save directory to be re-pointed, so the
    // destination is checked again right before it replaces anything.
    write_package(plan, destination, || {
        validate_destination(destination, recheck_protected)
            .map_err(error::DestinationError::into_io_error)
    })
    .map_err(classify_package_error)
}

/// Resolves the facts shared by both packages from the components that own them.
async fn base_plan(
    app: &AppHandle,
    state: &State<'_, DesktopState>,
    kind: PackageKind,
    directories: &Directories,
    session: Option<SessionPlan>,
) -> Result<PackagePlan, BackendError> {
    let plugins_api = state.backend.plugins();
    let installed = plugins_api
        .list_installed(ListInstalledPluginsRequest {})
        .map_err(|error| BackendError::internal("failed to list installed plugins", error))?;
    let mut plugins = Vec::with_capacity(installed.plugins.len());
    let mut unreadable_plugins = Vec::new();
    for plugin in installed.plugins {
        match plugin_plan(&plugins_api, &plugin) {
            Ok(plan) => plugins.push(plan),
            // One plugin's metadata must not cost the user the whole export: its absence is
            // recorded in the manifest, where support can see it.
            Err(reason) => unreadable_plugins.push(UnreadablePlugin {
                id: plugin.id,
                reason,
            }),
        }
    }
    let runtime_level = state
        .runtime_log_level
        .state()
        .await
        .map_err(|error| BackendError::internal("failed to read the runtime log level", error))?
        .effective_level;
    let exported_at = ora_logging::clock::now_local()
        .format(&Rfc3339)
        .map_err(|error| BackendError::internal("failed to format the export time", error))?;
    Ok(PackagePlan {
        kind,
        exported_at,
        ora: OraInfo {
            version: app.package_info().version.to_string(),
            build: if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            runtime_log_level: runtime_level.as_str().to_owned(),
        },
        data_directory: directories.data.clone(),
        plugin_home: directories.home.clone(),
        ora_log_directory: directories.data.join("logs"),
        plugins,
        unreadable_plugins,
        session,
    })
}

/// Resolves one installed plugin's log directory and level, or says what could not be read.
fn plugin_plan(plugins_api: &Plugins, plugin: &InstalledPlugin) -> Result<PluginPlan, String> {
    let log_file = plugins_api
        .log_file_path(&plugin.id)
        .map_err(|error| format!("the plugin log could not be located: {error}"))?;
    let level = plugins_api
        .get_log_level(GetPluginLogLevelRequest {
            plugin_id: plugin.id.clone(),
        })
        .map_err(|error| format!("the plugin log level could not be read: {error}"))?
        .level;
    Ok(PluginPlan {
        log_directory: log_file
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "the plugin log path has no directory".to_owned())?,
        id: plugin.id.clone(),
        namespace: plugin.namespace.clone(),
        name: plugin.name.clone(),
        version: plugin.version.clone(),
        log_level: level_name(level).to_owned(),
    })
}

/// Maps the backend's export context to the plan fields, naming the policy in the manifest.
fn session_plan(context: &SessionExportContext) -> SessionPlan {
    SessionPlan {
        session_id: context.session_id.clone(),
        agent_ref: context
            .current_binding
            .as_ref()
            .map(|binding| binding.agent_ref.clone()),
        agent_session_id: context
            .current_binding
            .as_ref()
            .map(|binding| binding.agent_session_id.clone()),
        prompt_inactivity: context.prompt_inactivity.as_str(),
        history_path: context.history_path.clone(),
    }
}

/// Names a plugin log level the way the Ora runtime level is named.
fn level_name(level: RuntimeLogLevel) -> &'static str {
    match level {
        RuntimeLogLevel::Trace => "trace",
        RuntimeLogLevel::Debug => "debug",
        RuntimeLogLevel::Info => "info",
        RuntimeLogLevel::Warn => "warn",
        RuntimeLogLevel::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::error::{classify_package_error, validate_destination};
    use super::package::{OraInfo, PackageKind, PackagePlan, write_package};
    use super::{
        Directories, ExportSlot, publish, publish_package, publish_with, run_export_command,
    };
    use ora_backend::ErrorClassification;
    use ora_contracts::{ContractError, EmptyErrorParams, PublicError};
    use ora_logging::with_recorded_trace_logging;
    use ora_utils::fs::{PathWriteLockError, PathWriteLocks};
    use pretty_assertions::assert_eq;
    use std::collections::BTreeMap;
    use std::error::Error;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::Context;

    #[derive(Clone, Default)]
    struct EventRecorder(Arc<Mutex<Vec<BTreeMap<String, String>>>>);

    #[derive(Default)]
    struct FieldCollector(BTreeMap<String, String>);

    impl Visit for FieldCollector {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }

        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for EventRecorder {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
            let mut collector = FieldCollector::default();
            event.record(&mut collector);
            self.0.lock().unwrap().push(collector.0);
        }
    }

    /// Builds a logs-only package plan for destination publication tests.
    fn empty_log_plan(roots: &Directories) -> PackagePlan {
        PackagePlan {
            kind: PackageKind::Logs,
            exported_at: "2026-12-15T12:00:00+08:00".to_owned(),
            ora: OraInfo {
                version: "0.1.0".to_owned(),
                build: "test",
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                runtime_log_level: "info".to_owned(),
            },
            ora_log_directory: roots.data.join("logs"),
            data_directory: roots.data.clone(),
            plugin_home: roots.home.clone(),
            plugins: Vec::new(),
            unreadable_plugins: Vec::new(),
            session: None,
        }
    }

    /// A busy ZIP destination is preserved, and the lock stays held through publication on retry.
    #[tokio::test]
    async fn diagnostic_publish_holds_the_destination_lock() {
        let temp = TempDir::new().unwrap();
        let directories = || Directories {
            data: temp.path().join("data"),
            home: temp.path().join("home"),
        };
        let plan = empty_log_plan(&directories());
        let destination = temp.path().join("diagnostics.zip");
        std::fs::write(&destination, b"existing content").unwrap();
        let locks = PathWriteLocks::new();
        let guard = locks.try_acquire(&destination).unwrap();

        let busy_error = publish(
            plan.clone(),
            directories(),
            destination.clone(),
            locks.clone(),
            tracing::Span::none(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (
                busy_error.classification(),
                busy_error.public_error().code(),
            ),
            (
                ErrorClassification::Conflict,
                "diagnostic_export_destination_busy",
            )
        );
        assert!(
            !busy_error.to_string().contains("diagnostics.zip")
                && std::error::Error::source(&busy_error).is_none(),
            "busy error must not leak destination path into host logs: {busy_error}"
        );
        assert_eq!(
            std::fs::read(&destination).unwrap().as_slice(),
            b"existing content"
        );
        drop(guard);

        let competing_locks = locks.clone();
        publish_with(
            plan,
            directories(),
            destination.clone(),
            locks.clone(),
            tracing::Span::none(),
            move |plan, path, _| {
                write_package(plan, path, || {
                    assert!(matches!(
                        competing_locks.try_acquire(path),
                        Err(PathWriteLockError::Busy { .. })
                    ));
                    Ok(())
                })
                .map_err(classify_package_error)
            },
        )
        .await
        .unwrap();

        assert!(std::fs::read(&destination).unwrap().starts_with(b"PK"));
        assert!(locks.try_acquire(&destination).is_ok());
    }

    /// The single slot refuses a second holder and frees itself when the first one ends.
    #[test]
    fn only_one_export_runs_at_a_time() {
        let first = ExportSlot::acquire().unwrap();
        let second = ExportSlot::acquire();
        drop(first);
        let third = ExportSlot::acquire();

        assert_eq!((second.is_err(), third.is_ok()), (true, true),);
    }

    /// A destination outside Ora's directories is accepted; one inside the data directory,
    /// directly or through a directory alias, is refused, and so is an existing file that links
    /// into it.
    #[test]
    fn destinations_inside_the_data_directory_are_refused() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("data");
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(data.join("sessions/s.jsonl"), "history").unwrap();
        let protected = [data.clone()];

        assert!(validate_destination(&elsewhere.join("out.zip"), &protected).is_ok());
        assert!(validate_destination(&data.join("out.zip"), &protected).is_err());
        assert!(validate_destination(&data.join("sessions/s.jsonl"), &protected).is_err());
        assert!(validate_destination(&elsewhere.join("missing/out.zip"), &protected).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, elsewhere.join("alias")).unwrap();
            std::os::unix::fs::symlink(data.join("sessions/s.jsonl"), elsewhere.join("link.zip"))
                .unwrap();
            assert!(validate_destination(&elsewhere.join("alias/out.zip"), &protected).is_err());
            assert!(validate_destination(&elsewhere.join("link.zip"), &protected).is_err());
            // A link inside the data directory that points out of it: the target is outside, but
            // the ZIP would replace the link itself.
            std::fs::write(elsewhere.join("target.zip"), "existing").unwrap();
            std::os::unix::fs::symlink(elsewhere.join("target.zip"), data.join("link.zip"))
                .unwrap();
            assert!(validate_destination(&data.join("link.zip"), &protected).is_err());
        }
    }

    /// The Ora home is protected where Ora owns the files (installed plugins, the marketplace
    /// cache) and open where it holds the user's own workspaces.
    #[test]
    fn the_ora_home_protects_plugins_and_cache_but_not_worktrees() {
        let temp = TempDir::new().unwrap();
        let directories = Directories {
            data: temp.path().join("data"),
            home: temp.path().join("home"),
        };
        for directory in ["data", "home/plugins/logs", "home/cache", "home/worktrees"] {
            std::fs::create_dir_all(temp.path().join(directory)).unwrap();
        }
        let protected = directories.protected();
        let check = |relative: &str| validate_destination(&temp.path().join(relative), &protected);

        assert_eq!(
            [
                check("home/plugins/out.zip").is_err(),
                check("home/plugins/logs/out.zip").is_err(),
                check("home/cache/out.zip").is_err(),
                check("home/worktrees/out.zip").is_err(),
                check("home/out.zip").is_err(),
            ],
            [true, true, true, false, false]
        );
    }

    /// Both initial validation and the pre-publish recheck preserve
    /// `diagnostic_export_destination_protected` without masking it as generic permission denied.
    #[test]
    fn publish_package_enforces_initial_and_pre_publish_protected_checks() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("data");
        let home = temp.path().join("home");
        let logs = data.join("logs");
        let target_dir = temp.path().join("exports");
        for dir in [&logs, &home, &target_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let plan = PackagePlan {
            kind: PackageKind::Logs,
            exported_at: "2026-12-15T00:00:00Z".to_owned(),
            ora: OraInfo {
                version: "0.8.0".to_owned(),
                build: "debug",
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                runtime_log_level: "info".to_owned(),
            },
            data_directory: data.clone(),
            plugin_home: home,
            ora_log_directory: logs,
            plugins: Vec::new(),
            unreadable_plugins: Vec::new(),
            session: None,
        };
        let destination = target_dir.join("out.zip");

        let initial_refusal = publish_package(
            &plan,
            std::slice::from_ref(&target_dir),
            std::slice::from_ref(&target_dir),
            &destination,
        )
        .unwrap_err();
        assert_eq!(
            initial_refusal.public_error().code(),
            "diagnostic_export_destination_protected"
        );
        assert!(!destination.exists());

        let pre_publish_refusal = publish_package(
            &plan,
            std::slice::from_ref(&data),
            std::slice::from_ref(&target_dir),
            &destination,
        )
        .unwrap_err();
        assert_eq!(
            pre_publish_refusal.public_error().code(),
            "diagnostic_export_destination_protected"
        );
        assert!(!destination.exists());
    }

    /// A missing parent fails through publication and the command lifecycle without disclosing paths.
    #[test]
    fn diagnostic_publish_redacts_a_missing_parent() {
        let temp = TempDir::new().unwrap();
        let destination = temp
            .path()
            .join("private-parent")
            .join("private-export.zip");
        assert_unavailable_publish(
            temp.path(),
            destination,
            &["private-parent", "private-export.zip"],
            ErrorClassification::HostUnavailable,
        );
    }

    /// A dangling link fails without creating its target or disclosing either path.
    #[cfg(unix)]
    #[test]
    fn diagnostic_publish_redacts_a_dangling_symlink() {
        let temp = TempDir::new().unwrap();
        let destination = temp.path().join("private-link.zip");
        let target = temp.path().join("private-target.zip");
        std::os::unix::fs::symlink(&target, &destination).unwrap();

        assert_unavailable_publish(
            temp.path(),
            destination.clone(),
            &["private-link.zip", "private-target.zip"],
            ErrorClassification::HostUnavailable,
        );
        assert_eq!(std::fs::read_link(destination).unwrap(), target);
        assert!(!target.exists());
    }

    /// Publication preserves invalid-request classification when a path has no filename.
    #[test]
    fn diagnostic_publish_redacts_a_path_without_a_filename() {
        let temp = TempDir::new().unwrap();
        let destination = temp.path().join("private-directory").join("..");
        assert_unavailable_publish(
            temp.path(),
            destination,
            &["private-directory"],
            ErrorClassification::InvalidRequest,
        );
    }

    /// Verifies the typed publish failure, its error chain, and the matching host completion event.
    fn assert_unavailable_publish(
        root: &Path,
        destination: PathBuf,
        private_names: &[&str],
        classification: ErrorClassification,
    ) {
        let recorder = EventRecorder::default();
        let assert_no_paths = |text: &str| {
            for name in private_names {
                assert!(!text.contains(name), "destination path leaked: {text}");
            }
        };
        let command_error = with_recorded_trace_logging(recorder.clone(), || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    run_export_command("export_logs", |span| async {
                        let directories = Directories {
                            data: root.join("data"),
                            home: root.join("home"),
                        };
                        let error = publish(
                            empty_log_plan(&directories),
                            directories,
                            destination,
                            PathWriteLocks::new(),
                            span,
                        )
                        .await
                        .unwrap_err();
                        assert_eq!(error.classification(), classification);
                        assert_no_paths(&error.to_string());
                        let mut source = error.source();
                        assert!(source.is_some(), "expected a sanitized error source");
                        while let Some(cause) = source {
                            assert_no_paths(&cause.to_string());
                            source = cause.source();
                        }
                        Err(error)
                    })
                    .await
                    .unwrap_err()
                })
        });

        let public: ContractError =
            serde_json::from_value(serde_json::to_value(command_error).unwrap()).unwrap();
        assert_eq!(
            public,
            ContractError {
                error: PublicError::DiagnosticExportDestinationUnavailable(EmptyErrorParams {}),
                request_id: public.request_id,
            }
        );

        let events = recorder.0.lock().unwrap();
        let completions: Vec<_> = events
            .iter()
            .filter(|fields| fields.get("message").map(String::as_str) == Some("request completed"))
            .collect();
        let request_id = public.request_id.to_string();
        assert_eq!(
            completions
                .iter()
                .map(|fields| {
                    ["operation", "outcome", "request_id"]
                        .map(|key| fields.get(key).unwrap().as_str())
                })
                .collect::<Vec<_>>(),
            vec![["export_logs", "failure", request_id.as_str()]]
        );
        assert_no_paths(&format!("{events:?}"));
    }
}
