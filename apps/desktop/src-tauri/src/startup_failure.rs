use std::path::Path;

use ora_logging::{ErrorReport, ora_error};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::desktop_data_directory;
use crate::error::DesktopBootstrapError;

/// Prevents a pending WebView load or a second launch from revealing the failed splash.
pub(super) struct StartupFailed;

/// Reports startup failures without loading the workbench or invoking a backend command.
pub(super) fn show(app: &AppHandle, error: &DesktopBootstrapError) {
    ora_error!(message = "desktop bootstrap failed", error = %error);
    let data_directory = desktop_data_directory(app).ok();
    let message = dialog_text(error, data_directory.as_deref());

    // Early failures can happen before file logging is available.
    crate::cli::write_parent_console(&message);
    app.manage(StartupFailed);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    let on_close = app.clone();
    app.dialog()
        .message(message)
        .title("Ora Desktop 无法启动 / Could not start")
        .kind(MessageDialogKind::Error)
        .show(move |_| on_close.exit(1));
}

/// Keeps the recovery instructions readable even when the app cannot load language preferences.
fn dialog_text(error: &DesktopBootstrapError, data_directory: Option<&Path>) -> String {
    let (data_path, log_path) = match data_directory {
        Some(path) => (
            path.display().to_string(),
            path.join("logs").display().to_string(),
        ),
        None => {
            let unavailable = "无法确定 / Unavailable".to_owned();
            (unavailable.clone(), unavailable)
        }
    };

    let (cause_zh, cause_en) = match error {
        DesktopBootstrapError::Backend(backend)
            if matches!(
                backend.as_ref(),
                ora_backend::BackendBootstrapError::Database(_)
            ) =>
        {
            (
                "Ora 无法打开或升级本地数据库。",
                "Ora could not open or upgrade its local database.",
            )
        }
        DesktopBootstrapError::AppDataDirectory(_) | DesktopBootstrapError::InstanceLock(_) => (
            "Ora 无法访问应用数据目录或锁定该目录。",
            "Ora could not access or lock the application data directory.",
        ),
        DesktopBootstrapError::Logging(_) => (
            "Ora 无法初始化启动日志。",
            "Ora could not initialize startup logging.",
        ),
        _ => ("Ora 无法完成启动。", "Ora could not finish starting."),
    };
    let report = ErrorReport::from_error(error);
    format!(
        "{cause_zh}请检查磁盘剩余空间和数据目录的写入权限，然后重启 Ora。若仍失败，请把下方错误详情和已有日志发给支持人员。\n\n\
         {cause_en} Check free disk space and write access to the data directory, then restart Ora. If it still fails, send the error details below and any available logs to support.\n\n\
         数据目录 / Data directory: {data_path}\n\
         日志目录（若已创建） / Log directory (if created): {log_path}\n\n\
         错误详情 / Error details:\n{}",
        report.chain(),
    )
}

#[cfg(test)]
mod tests {
    use super::dialog_text;
    use crate::error::DesktopBootstrapError;
    use ora_backend::BackendBootstrapError;
    use std::io;
    use std::path::Path;

    /// Verifies the failure dialog includes the original cause and recovery details.
    #[test]
    fn startup_failure_shows_original_cause_and_paths() {
        let data = Path::new("test-data");
        let error = BackendBootstrapError::DirectoryCreate {
            path: data.to_owned(),
            source: io::Error::new(io::ErrorKind::StorageFull, "disk is full"),
        };
        let message = dialog_text(&error.into(), Some(data));

        assert!(
            message.contains("failed to create backend directory \"test-data\" <- disk is full")
        );
        assert!(message.contains("Data directory: test-data"));
        assert!(message.contains(&data.join("logs").display().to_string()));
        assert!(message.contains("重启 Ora"));
        assert!(message.contains("restart Ora"));
    }

    /// Verifies errors before data directory resolution still provide useful guidance.
    #[test]
    fn startup_failure_handles_an_unavailable_data_directory() {
        let error = DesktopBootstrapError::AppDataDirectory(tauri::Error::UnknownPath);
        let message = dialog_text(&error, None);

        assert!(message.contains("Data directory: 无法确定 / Unavailable"));
        assert!(message.contains("failed to resolve the system application data directory"));
    }
}
