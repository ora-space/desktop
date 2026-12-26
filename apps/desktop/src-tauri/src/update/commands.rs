//! Tauri command seam for the Desktop updater.

use super::{DesktopUpdateStatus, UpdateError};
use crate::error::CommandError;
use crate::state::DesktopState;
use ora_backend::{BackendError, ErrorClassification};
use ora_contracts::{EmptyErrorParams, PublicError};

/// Reads current local work for manual update details and deferred reminders.
#[tauri::command]
pub async fn get_desktop_update_impact(
    state: tauri::State<'_, DesktopState>,
) -> Result<ora_backend::UpdateImpact, CommandError> {
    let backend = state.backend.clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || backend.update_impact())
            .await
            .unwrap_or(ora_backend::UpdateImpact::Unknown),
    )
}

/// Issues an opaque confirmation for the release and its currently displayed impact.
#[tauri::command]
pub async fn prepare_desktop_update_confirmation(
    version: String,
    state: tauri::State<'_, DesktopState>,
) -> Result<super::service::UpdateConfirmation, CommandError> {
    let backend = state.backend.clone();
    let update = state.update.clone();
    tauri::async_runtime::spawn_blocking(move || update.prepare_confirmation(&version, &backend))
        .await
        .map_err(|_| install_command_error(UpdateError::ImpactChanged))?
        .map_err(install_command_error)
}

/// Exposes the current status so a freshly mounted webview does not have to wait for an event.
#[tauri::command]
pub async fn get_desktop_update_status(
    state: tauri::State<'_, DesktopState>,
) -> Result<DesktopUpdateStatus, CommandError> {
    Ok(state.update.status())
}

/// Installs the verified cached update of the version the user confirmed.
#[tauri::command]
pub async fn install_desktop_update(
    version: String,
    confirmation: String,
    state: tauri::State<'_, DesktopState>,
) -> Result<bool, CommandError> {
    // Boxed for the same IPC-stack reason every deep domain future is; see
    // `commands::run_async_backend`.
    match Box::pin(
        state
            .update
            .install(&version, &confirmation, &state.backend),
    )
    .await
    {
        Ok(()) => Ok(true),
        Err(UpdateError::ImpactChanged) => Ok(false),
        Err(error) => Err(install_command_error(error)),
    }
}

/// Completes a refused installation request and projects it for the webview.
///
/// A confirmation that went stale before the installation began is an expected race, not a fault of
/// Ora's own: another release replaced the confirmed one, or the request waited for an in-progress
/// check, download, or installation to finish and nothing is `Ready` any more — a check withdrew
/// the release or discarded its package, or an earlier installation already finished. The host has
/// already published the state that replaced the confirmed one, so both are conflicts the webview
/// can ignore and the request log records at WARN.
pub(super) fn install_command_error(error: UpdateError) -> CommandError {
    let error = match error {
        UpdateError::ReleaseReplaced => BackendError::with_source(
            ErrorClassification::Conflict,
            PublicError::DesktopUpdateReleaseReplaced(EmptyErrorParams {}),
            "the confirmed Desktop update was replaced",
            error,
        ),
        UpdateError::NoPendingUpdate => BackendError::with_source(
            ErrorClassification::Conflict,
            PublicError::DesktopUpdateNoPendingUpdate(EmptyErrorParams {}),
            "the confirmed Desktop update is no longer ready",
            error,
        ),
        error => BackendError::internal("failed to install Desktop update", error),
    };
    CommandError::from_backend(error)
}

/// Runs an update check on demand; it restarts the periodic interval like a scheduled check.
#[tauri::command]
pub async fn check_desktop_update(
    state: tauri::State<'_, DesktopState>,
) -> Result<(), CommandError> {
    Box::pin(state.update.check_and_download()).await;
    Ok(())
}
