//! Exports diagnostic ZIPs: all retained Ora and plugin logs, or those plus one session's
//! history.
//!
//! The frontend names only a destination chosen in the native save dialog and, for a session
//! package, a session id; every source path is resolved here from its owner (the data directory,
//! the plugin service, the session backend), so an export can never become a way to read other
//! files under the data root.

mod package;

use ora_backend::{Plugins, SessionExportContext};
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

use crate::state::DesktopState;

/// Set while an export runs: a second request is refused instead of queued, because two exports
/// would compete for the same disk and the user can only be waiting on one.
static EXPORT_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Holds the single export slot and releases it when dropped, whatever the outcome.
struct ExportSlot;

impl ExportSlot {
    /// Takes the slot, or reports that another export is running.
    fn acquire() -> Result<Self, String> {
        EXPORT_IN_PROGRESS
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| "another diagnostic export is already running".to_owned())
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

/// Exports every retained Ora log and every installed plugin's logs as one ZIP.
#[tauri::command]
pub async fn export_logs(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: ExportLogsRequest,
) -> Result<(), String> {
    let _slot = ExportSlot::acquire()?;
    let directories = Directories::resolve(&app)?;
    let plan = base_plan(&app, &state, PackageKind::Logs, &directories, None).await?;
    publish(
        plan,
        directories,
        request.destination,
        state.export_write_locks.clone(),
    )
    .await
}

/// Exports the logs plus one session's raw history as one ZIP.
#[tauri::command]
pub async fn export_session_diagnostics(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: ExportSessionDiagnosticsRequest,
) -> Result<(), String> {
    let _slot = ExportSlot::acquire()?;
    let directories = Directories::resolve(&app)?;
    let context = state
        .backend
        .sessions()
        .export_context(&request.session_id)
        .await
        .map_err(|error| format!("the session cannot be exported: {error}"))?;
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
    )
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
    fn resolve(app: &AppHandle) -> Result<Self, String> {
        Ok(Self {
            data: super::desktop_data_directory(app)
                .map_err(|error| format!("failed to resolve the Ora data directory: {error}"))?,
            home: super::desktop_home_directory(app)
                .map_err(|error| format!("failed to resolve the Ora home directory: {error}"))?,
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
) -> Result<(), String> {
    publish_with(
        plan,
        directories,
        destination,
        write_locks,
        |plan, path, protected| {
            // The directory may be re-pointed during ZIP assembly, so check again before replacing anything.
            write_package(plan, path, || {
                validate_destination(path, protected).map_err(|reason| {
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, reason)
                })
            })
            .map_err(|error| format!("diagnostic export failed: {error}"))
        },
    )
    .await
}

/// Holds the shared destination lock from the initial validation through ZIP publication.
async fn publish_with(
    plan: PackagePlan,
    directories: Directories,
    destination: PathBuf,
    write_locks: PathWriteLocks,
    write: impl FnOnce(&PackagePlan, &Path, &[PathBuf]) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        write_locks
            .with_lock(&destination, || {
                let protected = directories.protected();
                validate_destination(&destination, &protected)?;
                write(&plan, &destination, &protected)
            })
            .map_err(|error| format!("diagnostic export failed: {error}"))?
    })
    .await
    .map_err(|error| format!("diagnostic export task failed: {error}"))?
}

/// Resolves the facts shared by both packages from the components that own them.
async fn base_plan(
    app: &AppHandle,
    state: &State<'_, DesktopState>,
    kind: PackageKind,
    directories: &Directories,
    session: Option<SessionPlan>,
) -> Result<PackagePlan, String> {
    let plugins_api = state.backend.plugins();
    let installed = plugins_api
        .list_installed(ListInstalledPluginsRequest {})
        .map_err(|error| format!("failed to list installed plugins: {error}"))?;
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
        .map_err(|error| format!("failed to read the runtime log level: {error}"))?
        .effective_level;
    let exported_at = ora_logging::clock::now_local()
        .format(&Rfc3339)
        .map_err(|error| format!("failed to format the export time: {error}"))?;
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

/// Refuses a destination whose resolved location is inside one of Ora's own directories.
///
/// The save dialog's overwrite confirmation only says the user accepts replacing the chosen file;
/// if that file is Ora-managed data (a session history, a database, an installed plugin), the
/// replacement would destroy it. The check resolves symbolic links and directory aliases on both
/// sides before comparing.
fn validate_destination(destination: &Path, protected: &[PathBuf]) -> Result<(), String> {
    let file_name = destination
        .file_name()
        .ok_or_else(|| "the export destination has no file name".to_owned())?;
    let parent = destination
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let resolved_parent = parent
        .canonicalize()
        .map_err(|error| format!("the export destination directory is unavailable: {error}"))?;
    let resolved = resolved_parent.join(file_name);
    // An existing destination may itself be a link into a protected directory.
    let resolved = resolved.canonicalize().unwrap_or(resolved);
    for directory in protected {
        let directory = directory
            .canonicalize()
            .unwrap_or_else(|_| directory.clone());
        // Both checks matter: `persist` replaces the directory entry, not a link's target, so a
        // link inside a protected directory that points elsewhere would still put the ZIP there
        // even though `resolved` points outside it.
        if resolved_parent.starts_with(&directory) || resolved.starts_with(&directory) {
            return Err("the export destination is inside Ora's own directories".to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Directories, ExportSlot, OraInfo, PackageKind, PackagePlan, publish, publish_with,
        validate_destination, write_package,
    };
    use ora_utils::fs::{PathWriteLockError, PathWriteLocks};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// A busy ZIP destination is preserved, and the lock stays held through publication on retry.
    #[tokio::test]
    async fn diagnostic_publish_holds_the_destination_lock() {
        let temp = TempDir::new().unwrap();
        let directories = || Directories {
            data: temp.path().join("data"),
            home: temp.path().join("home"),
        };
        let roots = directories();
        let plan = PackagePlan {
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
            data_directory: roots.data,
            plugin_home: roots.home,
            plugins: Vec::new(),
            unreadable_plugins: Vec::new(),
            session: None,
        };
        let destination = temp.path().join("diagnostics.zip");
        std::fs::write(&destination, b"existing content").unwrap();
        let locks = PathWriteLocks::new();
        let guard = locks.try_acquire(&destination).unwrap();
        let busy = PathWriteLockError::Busy {
            path: destination.clone(),
        };

        assert_eq!(
            publish(
                plan.clone(),
                directories(),
                destination.clone(),
                locks.clone()
            )
            .await,
            Err(format!("diagnostic export failed: {busy}"))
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
            move |plan, path, _| {
                write_package(plan, path, || {
                    assert!(matches!(
                        competing_locks.try_acquire(path),
                        Err(PathWriteLockError::Busy { .. })
                    ));
                    Ok(())
                })
                .map_err(|error| error.to_string())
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
}
