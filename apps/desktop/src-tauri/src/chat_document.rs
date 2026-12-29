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
    File { revision: String },
    Directory,
    Saved,
    Cancelled,
    Exists,
    Unavailable,
    TooLarge,
    Binary,
    Text { text: String },
}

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

#[cfg(windows)]
fn handle(app: tauri::AppHandle, path: &str, action: Action) -> Outcome {
    use crate::open_location::local_metadata;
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
            let Some(selected) = app.dialog().file().set_file_name(name).blocking_save_file()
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
    match output.persist_noclobber(destination) {
        Ok(_) => Outcome::Saved,
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Outcome::Exists,
        Err(_) => Outcome::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
