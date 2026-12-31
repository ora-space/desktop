//! Main-window document actions. Only a native Save dialog chooses the destination.
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Inspect,
    CopyText,
    SaveAs,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Outcome {
    #[cfg(windows)]
    File {
        revision: String,
    },
    #[cfg(windows)]
    Directory,
    #[cfg(any(windows, test))]
    Saved,
    #[cfg(windows)]
    Cancelled,
    #[cfg(any(windows, test))]
    Exists,
    Unavailable,
    #[cfg(any(windows, test))]
    TooLarge,
    #[cfg(any(windows, test))]
    Binary,
    #[cfg(any(windows, test))]
    Text {
        text: String,
    },
}

/// Dispatch blocking filesystem work off the main thread on supported hosts.
#[tauri::command]
pub async fn chat_document(app: tauri::AppHandle, path: String, action: Action) -> Outcome {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || handle(app, &path.replace('/', "\\"), action))
            .await
            .unwrap_or(Outcome::Unavailable)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, path, action);
        Outcome::Unavailable
    }
}

/// Validate the source before prompting, then check again after user interaction.
#[cfg(windows)]
fn handle(app: tauri::AppHandle, path: &str, action: Action) -> Outcome {
    use crate::open_location::local_metadata;
    use tauri::Manager;
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
    let Ok(meta) = local_metadata(path) else {
        return Outcome::Unavailable;
    };
    if meta.is_dir() {
        return Outcome::Directory;
    }
    if !meta.is_file() {
        return Outcome::Unavailable;
    }
    let source = std::path::Path::new(path);
    let Some(parent) = app.get_webview_window(crate::surface::MAIN_WINDOW_LABEL) else {
        return Outcome::Unavailable;
    };
    match action {
        Action::Inspect => Outcome::File {
            revision: format!("{}:{:?}", meta.len(), meta.modified().ok()),
        },
        Action::CopyText => {
            if meta.len() > LIMIT {
                return Outcome::TooLarge;
            }
            // Never return arbitrary local text to a renderer without native consent.
            if !app
                .dialog()
                .message(format!(
                    "复制此文件的内容到剪贴板？ / Copy file contents to clipboard?\n{path}"
                ))
                .parent(&parent)
                .title("Ora · 复制文件内容 / Copy file contents")
                .buttons(MessageDialogButtons::OkCancel)
                .blocking_show()
            {
                return Outcome::Cancelled;
            }
            if local_metadata(path).is_err() {
                return Outcome::Unavailable;
            }
            read_text(source)
        }
        Action::SaveAs => {
            let Some(name) = source.file_name().and_then(|n| n.to_str()) else {
                return Outcome::Unavailable;
            };
            let Some(selected) = app
                .dialog()
                .file()
                .set_parent(&parent)
                .set_file_name(name)
                .blocking_save_file()
            else {
                return Outcome::Cancelled;
            };
            let Ok(destination) = selected.into_path() else {
                return Outcome::Unavailable;
            };
            if local_metadata(path).is_err() {
                return Outcome::Unavailable;
            }
            save_copy(source, &destination)
        }
    }
}

#[cfg(any(windows, test))]
const LIMIT: u64 = 1024 * 1024;

/// Enforce the byte limit during the read even when the file grows.
#[cfg(any(windows, test))]
fn read_text(path: &std::path::Path) -> Outcome {
    use std::io::Read;
    let Ok(input) = std::fs::File::open(path) else {
        return Outcome::Unavailable;
    };
    let mut data = Vec::new();
    if input.take(LIMIT + 1).read_to_end(&mut data).is_err() {
        return Outcome::Unavailable;
    }
    if data.len() as u64 > LIMIT {
        return Outcome::TooLarge;
    }
    match String::from_utf8(data) {
        Ok(text) if !text.chars().any(|c| c.is_control() && !c.is_whitespace()) => {
            Outcome::Text { text }
        }
        _ => Outcome::Binary,
    }
}

/// Stage the copy beside the destination for a non-overwriting publish.
#[cfg(any(windows, test))]
fn save_copy(source: &std::path::Path, destination: &std::path::Path) -> Outcome {
    let Some(dir) = destination.parent() else {
        return Outcome::Unavailable;
    };
    if destination.exists() {
        return Outcome::Exists;
    }
    let Ok(mut input) = std::fs::File::open(source) else {
        return Outcome::Unavailable;
    };
    let Ok(mut output) = tempfile::NamedTempFile::new_in(dir) else {
        return Outcome::Unavailable;
    };
    if std::io::copy(&mut input, &mut output).is_err() {
        return Outcome::Unavailable;
    }
    #[cfg(windows)]
    if copy_zone(source, output.path()).is_err() {
        return Outcome::Unavailable;
    }
    publish(output, destination)
}

/// Preserve Windows download provenance without copying unrelated alternate streams.
#[cfg(windows)]
fn copy_zone(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    let zone = |p: &std::path::Path| {
        let mut name = p.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name
    };
    let mut input = match std::fs::File::open(zone(source)) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut output = std::fs::File::create(zone(destination))?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
}

/// The final operation must reject a destination created while copying.
#[cfg(any(windows, test))]
fn publish(output: tempfile::NamedTempFile, destination: &std::path::Path) -> Outcome {
    match output.persist_noclobber(destination) {
        Ok(_) => Outcome::Saved,
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Outcome::Exists,
        Err(_) => Outcome::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Simulate a concurrent writer after staging, bypassing the early exists check.
    #[test]
    fn rejects_late_destination() {
        let dir = tempfile::tempdir().unwrap();
        let staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let dst = dir.path().join("existing");
        std::fs::write(&dst, "keep").unwrap();
        assert!(matches!(publish(staged, &dst), Outcome::Exists));
        assert_eq!(std::fs::read(dst).unwrap(), b"keep");
    }
    /// A downloaded document retains its original trust zone on NTFS.
    #[cfg(windows)]
    #[test]
    fn keeps_zone_identifier() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("file.txt");
        let dst = dir.path().join("copy.txt");
        std::fs::write(&src, "test").unwrap();
        let zone = "[ZoneTransfer]\r\nZoneId=3";
        std::fs::write(dir.path().join("file.txt:Zone.Identifier"), zone).unwrap();
        assert!(matches!(save_copy(&src, &dst), Outcome::Saved));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("copy.txt:Zone.Identifier")).unwrap(),
            zone
        );
    }
    /// Copies are binary-safe and never replace existing files.
    #[test]
    fn copies_binary_without_overwriting_a_destination() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.bin");
        let dst = dir.path().join("b.bin");
        assert!(matches!(save_copy(&src, &dst), Outcome::Unavailable));
        std::fs::write(&src, [0, 255]).unwrap();
        assert!(matches!(read_text(&src), Outcome::Binary));
        assert!(matches!(save_copy(&src, &dst), Outcome::Saved));
        std::fs::write(&src, "changed").unwrap();
        assert!(matches!(save_copy(&src, &dst), Outcome::Exists));
        assert_eq!(std::fs::read(dst).unwrap(), [0, 255]);
    }
    /// Only bounded UTF-8 content may be copied.
    #[test]
    fn bounds_clipboard_and_preserves_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.txt");
        std::fs::write(&src, "内容\n").unwrap();
        assert!(matches!(read_text(&src),Outcome::Text{text} if text=="内容\n"));
        std::fs::write(&src, vec![b'a'; LIMIT as usize + 1]).unwrap();
        assert!(matches!(read_text(&src), Outcome::TooLarge));
    }
}
