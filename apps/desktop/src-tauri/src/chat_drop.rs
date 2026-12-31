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

#[derive(Debug, PartialEq)]
enum Dropped {
    File(PathBuf, u64),
    Reference { path: String, kind: &'static str },
}

/// Broadcast leaf names only. A reference needs a one-use grant for the dropped item.
/// Tauri delivers drops on the main window content as WindowEvent, not a child webview event.
pub(crate) fn capture<R: tauri::Runtime>(window: &tauri::Window<R>, event: &tauri::WindowEvent) {
    if window.label() != "main" || !matches!(event, tauri::WindowEvent::DragDrop(_)) {
        return;
    }
    if let Some(notification) = window.state::<Drops>().notification(event) {
        let _ = window.emit_to("main", "chat-file-drop", notification);
    }
}

impl Drops {
    fn notification(&self, event: &tauri::WindowEvent) -> Option<Notification> {
        let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
            paths, position, ..
        }) = event
        else {
            return None;
        };
        let (id, names) = self.grant(paths)?;
        Some(Notification {
            id,
            x: position.x,
            y: position.y,
            names,
            overflow: paths.len() > 10,
        })
    }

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
    fn take(&self, id: u64, index: usize, reference_only: bool) -> Result<Dropped, String> {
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
        if metadata.is_symlink() || !(metadata.is_file() || metadata.is_dir()) {
            return Err("unreadable".into());
        }
        if reference_only || metadata.is_dir() {
            let text = path.to_str().ok_or("unreadable")?;
            if !path.is_absolute() || text.contains('`') || text.chars().any(char::is_control) {
                return Err("unreadable".into());
            }
            return Ok(Dropped::Reference {
                path: text.to_owned(),
                kind: if metadata.is_dir() {
                    "directory"
                } else {
                    "file"
                },
            });
        }
        let size = metadata.len();
        if size > 10 * MIB || size > batch.remaining {
            return Err("limit".into());
        }
        batch.remaining -= size;
        Ok(Dropped::File(path, size))
    }
}

/// Consume the grant before leaving the lock, including when the file cannot be opened.
#[tauri::command]
pub(crate) async fn read_chat_drop(
    state: tauri::State<'_, Drops>,
    id: u64,
    index: usize,
    reference_only: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    let (path, size) = match state.take(id, index, reference_only.unwrap_or(false))? {
        Dropped::File(path, size) => (path, size),
        Dropped::Reference { path, kind } => {
            let json = serde_json::json!({ "path": path, "kind": kind });
            return Ok(tauri::ipc::Response::new(json.to_string()));
        }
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
    fn window_drop_reports_physical_position_and_bounded_leaf_names_only() {
        use tauri::{DragDropEvent, PhysicalPosition, WindowEvent};

        let drops = Drops::default();
        let position = PhysicalPosition::new(871.0, 589.0);
        let paths: Vec<_> = (0..11)
            .map(|i| PathBuf::from(format!("private/{i}.txt")))
            .collect();
        let enter = WindowEvent::DragDrop(DragDropEvent::Enter {
            paths: paths.clone(),
            position,
        });
        assert!(drops.notification(&enter).is_none());
        assert!(drops.0.lock().unwrap().is_none());
        let event = WindowEvent::DragDrop(DragDropEvent::Drop { paths, position });
        let notice = drops.notification(&event).unwrap();
        assert_eq!((notice.x, notice.y), (871.0, 589.0));
        assert_eq!(notice.names.len(), 10);
        assert_eq!(notice.names[0], "0.txt");
        assert_eq!(notice.names[9], "9.txt");
        assert!(notice.overflow);
        assert!(drops.take(notice.id, 10, false).is_err());
    }

    #[test]
    fn references_consume_only_the_dropped_entry_without_reading_contents() {
        let drops = Drops::default();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("example.bin");
        fs::write(&file, b"ignored").unwrap();
        let folder = dir.path().join("reports.pdf");
        fs::create_dir(&folder).unwrap();
        let (id, _) = drops.grant(&[file.clone(), folder.clone()]).unwrap();
        for (index, path, kind) in [(0, file, "file"), (1, folder, "directory")] {
            assert_eq!(
                drops.take(id, index, index == 0).unwrap(),
                Dropped::Reference {
                    path: path.to_str().unwrap().to_owned(),
                    kind
                }
            );
            assert!(drops.take(id, index, false).is_err());
        }
        assert_eq!(
            drops.0.lock().unwrap().as_ref().unwrap().remaining,
            20 * MIB
        );
    }

    #[test]
    fn grants_expire_and_are_replaced_and_consumed_once() {
        let drops = Drops::default();
        let dir = tempfile::tempdir().unwrap();
        let paths = [dir.path().join("sample"); 1];
        fs::write(&paths[0], b"abc").unwrap();
        let (old, _) = drops.grant(&paths).unwrap();
        let (id, _) = drops.grant(&paths).unwrap();
        assert!(drops.take(old, 0, false).is_err());
        assert!(drops.take(id, 1, false).is_err());
        assert_eq!(
            drops.take(id, 0, false).unwrap(),
            Dropped::File(paths[0].clone(), 3)
        );
        assert!(drops.take(id, 0, false).is_err());
        let (id, _) = drops.grant(&paths).unwrap();
        drops.0.lock().unwrap().as_mut().unwrap().created -= std::time::Duration::from_secs(60);
        assert!(drops.take(id, 0, false).is_err());
    }

    #[test]
    fn grants_charge_only_accepted_files_and_consume_rejections() {
        let drops = Drops::default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        fs::write(&path, b"abc").unwrap();
        let (id, _) = drops.grant(&[path.clone(), path]).unwrap();
        drops.0.lock().unwrap().as_mut().unwrap().remaining = 5;
        assert!(matches!(drops.take(id, 0, false), Ok(Dropped::File(_, 3))));
        assert_eq!(drops.take(id, 1, false).unwrap_err(), "limit");
        assert_eq!(drops.take(id, 1, false).unwrap_err(), "unreadable");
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
