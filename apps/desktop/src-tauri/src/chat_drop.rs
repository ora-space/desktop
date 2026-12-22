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
    let Some((id, names)) = state.grant(paths) else {
        return;
    };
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

impl Drops {
    fn grant(&self, paths: &[PathBuf]) -> Option<(u64, Vec<String>)> {
        let mut pending = self.0.lock().ok()?;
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
        Some((id, names))
    }
    fn take(&self, id: u64, index: usize) -> Result<(PathBuf, u64), String> {
        let mut pending = self.0.lock().map_err(|_| "unreadable")?;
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
        Ok((path, size))
    }
}

/// Consume the grant before leaving the lock, including when the file cannot be opened.
#[tauri::command]
pub(crate) async fn read_chat_drop(
    state: tauri::State<'_, Drops>,
    id: u64,
    index: usize,
) -> Result<tauri::ipc::Response, String> {
    let (path, size) = state.take(id, index)?;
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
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

    #[test]
    fn grants_expire_and_are_replaced_and_consumed_once() {
        let drops = Drops::default();
        let dir = tempfile::tempdir().unwrap();
        let paths = [dir.path().join("sample"); 1];
        fs::write(&paths[0], b"abc").unwrap();
        let (old, _) = drops.grant(&paths).unwrap();
        let (id, _) = drops.grant(&paths).unwrap();
        assert!(drops.take(old, 0).is_err());
        assert!(drops.take(id, 1).is_err());
        assert_eq!(drops.take(id, 0).unwrap(), (paths[0].clone(), 3));
        assert!(drops.take(id, 0).is_err());
        let (id, _) = drops.grant(&paths).unwrap();
        drops.0.lock().unwrap().as_mut().unwrap().created -= std::time::Duration::from_secs(60);
        assert!(drops.take(id, 0).is_err());
    }

    #[test]
    fn grants_charge_only_accepted_files_and_consume_rejections() {
        let drops = Drops::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        fs::write(&path, b"abc").unwrap();
        let (id, _) = drops.grant(&[path.clone(), path]).unwrap();
        drops.0.lock().unwrap().as_mut().unwrap().remaining = 5;
        assert_eq!(drops.take(id, 0).unwrap().1, 3);
        assert_eq!(drops.take(id, 1).unwrap_err(), "limit");
        assert_eq!(drops.take(id, 1).unwrap_err(), "unreadable");
        assert_eq!(drops.0.lock().unwrap().as_ref().unwrap().remaining, 2);
    }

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
