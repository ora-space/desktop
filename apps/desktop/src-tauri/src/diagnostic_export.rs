//! Exports diagnostic ZIPs: all retained Ora and plugin logs, or those plus one session's
//! history.
//!
//! The frontend names only a destination chosen in the native save dialog and, for a session
//! package, a session id; every source path is resolved here from its owner (the data directory,
//! the plugin service, the session backend), so an export can never become a way to read other
//! files under the data root.

mod package;

use ora_backend::{Plugins, SessionExportContext, SessionPromptInactivity};
use ora_contracts::{
    GetPluginLogLevelRequest, InstalledPlugin, ListInstalledPluginsRequest, RuntimeLogLevel,
};
use ora_domain::PromptInactivityPolicy;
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
    let data_directory = super::desktop_data_directory(&app)
        .map_err(|error| format!("failed to resolve the Ora data directory: {error}"))?;
    let plan = base_plan(&app, &state, PackageKind::Logs, &data_directory, None).await?;
    publish(plan, data_directory, request.destination).await
}

/// Exports the logs plus one session's raw history as one ZIP.
#[tauri::command]
pub async fn export_session_diagnostics(
    app: AppHandle,
    state: State<'_, DesktopState>,
    request: ExportSessionDiagnosticsRequest,
) -> Result<(), String> {
    let _slot = ExportSlot::acquire()?;
    let data_directory = super::desktop_data_directory(&app)
        .map_err(|error| format!("failed to resolve the Ora data directory: {error}"))?;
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
        &data_directory,
        Some(session_plan(&context)),
    )
    .await?;
    publish(plan, data_directory, request.destination).await
}

/// Checks the destination and writes the package on a blocking thread.
async fn publish(
    plan: PackagePlan,
    data_directory: PathBuf,
    destination: PathBuf,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_destination(&destination, &data_directory)?;
        write_package(&plan, &destination)
            .map_err(|error| format!("diagnostic export failed: {error}"))
    })
    .await
    .map_err(|error| format!("diagnostic export task failed: {error}"))?
}

/// Resolves the facts shared by both packages from the components that own them.
async fn base_plan(
    app: &AppHandle,
    state: &State<'_, DesktopState>,
    kind: PackageKind,
    data_directory: &Path,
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
        data_directory: data_directory.to_path_buf(),
        ora_log_directory: data_directory.join("logs"),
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
        prompt_inactivity: match context.prompt_inactivity {
            SessionPromptInactivity::Known(PromptInactivityPolicy::Timeout) => "timeout",
            SessionPromptInactivity::Known(PromptInactivityPolicy::Wait) => "wait",
            SessionPromptInactivity::Known(PromptInactivityPolicy::Unbounded) => "unbounded",
            SessionPromptInactivity::Unknown => "unknown",
        },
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

/// Refuses a destination whose resolved location is inside Ora's own data directory.
///
/// The save dialog's overwrite confirmation only says the user accepts replacing the chosen file;
/// if that file is Ora-managed data (a session history, a database), the replacement would destroy
/// it. The check resolves symbolic links and directory aliases on both sides before comparing.
fn validate_destination(destination: &Path, data_directory: &Path) -> Result<(), String> {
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
    // An existing destination may itself be a link into the data directory.
    let resolved = resolved.canonicalize().unwrap_or(resolved);
    let protected = data_directory
        .canonicalize()
        .unwrap_or_else(|_| data_directory.to_path_buf());
    // Both checks matter: `persist` replaces the directory entry, not a link's target, so a link
    // inside the data directory that points elsewhere would still put the ZIP in the data
    // directory even though `resolved` points outside it.
    if resolved_parent.starts_with(&protected) || resolved.starts_with(&protected) {
        return Err("the export destination is inside Ora's data directory".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ExportSlot, validate_destination};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// The single slot refuses a second holder and frees itself when the first one ends.
    #[test]
    fn only_one_export_runs_at_a_time() {
        let first = ExportSlot::acquire().unwrap();
        let second = ExportSlot::acquire();
        drop(first);
        let third = ExportSlot::acquire();

        assert_eq!((second.is_err(), third.is_ok()), (true, true),);
    }

    /// A destination outside the data directory is accepted; one inside it, directly or through
    /// a directory alias, is refused, and so is an existing file that links into it.
    #[test]
    fn destinations_inside_the_data_directory_are_refused() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("data");
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(data.join("sessions/s.jsonl"), "history").unwrap();

        assert!(validate_destination(&elsewhere.join("out.zip"), &data).is_ok());
        assert!(validate_destination(&data.join("out.zip"), &data).is_err());
        assert!(validate_destination(&data.join("sessions/s.jsonl"), &data).is_err());
        assert!(validate_destination(&elsewhere.join("missing/out.zip"), &data).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, elsewhere.join("alias")).unwrap();
            std::os::unix::fs::symlink(data.join("sessions/s.jsonl"), elsewhere.join("link.zip"))
                .unwrap();
            assert!(validate_destination(&elsewhere.join("alias/out.zip"), &data).is_err());
            assert!(validate_destination(&elsewhere.join("link.zip"), &data).is_err());
            // A link inside the data directory that points out of it: the target is outside, but
            // the ZIP would replace the link itself.
            std::fs::write(elsewhere.join("target.zip"), "existing").unwrap();
            std::os::unix::fs::symlink(elsewhere.join("target.zip"), data.join("link.zip"))
                .unwrap();
            assert!(validate_destination(&data.join("link.zip"), &data).is_err());
        }
    }
}
