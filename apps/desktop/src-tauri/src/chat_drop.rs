//! A one-use capability for each file actually dropped onto the main webview.
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Instant,
};
use tauri::{Emitter, Manager};

const MIB: u64 = 1024 * 1024;
#[derive(Default)]
pub(crate) struct Drops(Mutex<Option<Batch>>);
struct Batch {
    id: u64,
    created: Instant,
    paths: Vec<Option<PathBuf>>,
    remaining: u64,
}

#[derive(Clone, serde::Serialize)]
struct Notification {
    id: u64,
    x: f64,
    y: f64,
    names: Vec<String>,
    overflow: bool,
}

/// Only hand out leaf names. The renderer cannot supply an arbitrary path to read.
pub(crate) fn capture<R: tauri::Runtime>(view: &tauri::Webview<R>, event: &tauri::WebviewEvent) {
    if view.label() != "main" {
        return;
    }
    let tauri::WebviewEvent::DragDrop(tauri::DragDropEvent::Drop {
        paths, position, ..
    }) = event
    else {
        return;
    };
    let state = view.state::<Drops>();
    let Ok(mut pending) = state.0.lock() else {
        return;
    };
    let id = pending.as_ref().map_or(1, |old| old.id.wrapping_add(1));
    let files = paths.iter().take(10);
    let names = files
        .clone()
        .map(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    *pending = Some(Batch {
        id,
        created: Instant::now(),
        paths: files.cloned().map(Some).collect(),
        remaining: 20 * MIB,
    });
    drop(pending);
    let _ = view.emit_to(
        "main",
        "chat-file-drop",
        Notification {
            id,
            x: position.x,
            y: position.y,
            names,
            overflow: paths.len() > 10,
        },
    );
}

/// Consume the grant before leaving the lock, including when the file cannot be opened.
#[tauri::command]
pub(crate) async fn read_chat_drop(
    state: tauri::State<'_, Drops>,
    id: u64,
    index: usize,
) -> Result<tauri::ipc::Response, String> {
    let (path, size) = {
        let mut pending = state.0.lock().map_err(|_| "unreadable")?;
        let batch = pending
            .as_mut()
            .filter(|b| b.id == id && b.created.elapsed().as_secs() < 60)
            .ok_or("unreadable")?;
        let path = batch
            .paths
            .get_mut(index)
            .and_then(Option::take)
            .ok_or("unreadable")?;
        let metadata = fs::symlink_metadata(&path).map_err(|_| "unreadable")?;
        if !metadata.is_file() || metadata.is_symlink() {
            return Err("unreadable".into());
        }
        let size = metadata.len();
        if size > 10 * MIB || size > batch.remaining {
            return Err("limit".into());
        }
        batch.remaining -= size;
        (path, size)
    };
    tauri::async_runtime::spawn_blocking(move || read_snapshot(&path, size))
        .await
        .map_err(|_| "unreadable")?
        .map(tauri::ipc::Response::new)
        .map_err(|_| "unreadable".to_owned())
}

/// Reject redirection or changes during a bounded read instead of returning partial data.
fn read_snapshot(path: &Path, size: u64) -> std::io::Result<Vec<u8>> {
    let invalid = || std::io::Error::other("file changed");
    if path.canonicalize()?
        != path
            .parent()
            .ok_or_else(invalid)?
            .canonicalize()?
            .join(path.file_name().ok_or_else(invalid)?)
    {
        return Err(invalid());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.is_symlink() || before.len() != size {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(size + 1).read_to_end(&mut bytes)?;
    let after = fs::symlink_metadata(path)?;
    if after.is_symlink()
        || bytes.len() as u64 != size
        || after.len() != size
        || after.modified()? != before.modified()?
    {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Exercise the same bounded read used by the webview command.
    #[test]
    fn snapshot_rejects_changed_missing_and_non_file_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("same.txt");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(read_snapshot(&path, 3).unwrap(), b"abc");
        assert!(read_snapshot(&path, 2).is_err());
        assert!(read_snapshot(dir.path(), 0).is_err());
        assert!(read_snapshot(&dir.path().join("missing"), 0).is_err());
    }
}
