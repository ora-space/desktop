//! Writing the small files of a record so that a reader never sees half of one.

use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Whether a file must survive a power failure before the call returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Persist {
    Now,
    /// Losing it is harmless.
    Eventually,
}

/// Writes a file that must not exist yet, failing with [`ErrorKind::AlreadyExists`] otherwise.
pub fn create_json(path: &Path, value: &impl Serialize, persist: Persist) -> io::Result<()> {
    let temporary = Temporary::write(path, value, persist)?;
    rename_new(&temporary.0, path)?;
    sync_parent(path, persist)
}

/// Writes a file, replacing an existing one as a whole.
pub fn replace_json(path: &Path, value: &impl Serialize, persist: Persist) -> io::Result<()> {
    let temporary = Temporary::write(path, value, persist)?;
    fs::rename(&temporary.0, path)?;
    sync_parent(path, persist)
}

/// Reads a file written by this module; `None` when it does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(content) => serde_json::from_slice(&content)
            .map(Some)
            .map_err(|error| io::Error::new(ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Gives a file its final name unless that name is taken.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // Old kernels and some network file systems lack this flag. A hard link gives the same
        // guarantee.
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
            fs::hard_link(from, to)?;
            // The second name is only clutter; the caller removes temporary names anyway.
            let _ = fs::remove_file(from);
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Makes the names in a directory survive a power failure.
pub fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn sync_parent(path: &Path, persist: Persist) -> io::Result<()> {
    match (persist, path.parent()) {
        (Persist::Now, Some(parent)) => sync_directory(parent),
        _ => Ok(()),
    }
}

/// A complete file under a temporary name next to its final one, removed when it is not renamed.
struct Temporary(PathBuf);

impl Temporary {
    fn write(path: &Path, value: &impl Serialize, persist: Persist) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let mut name = std::ffi::OsString::from(".");
        name.push(path.file_name().unwrap_or_default());
        name.push(format!(
            ".{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let path = path.with_file_name(name);
        let content = serde_json::to_vec(value)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            // A process of the same number may have left one behind.
            .truncate(true)
            .mode(0o600)
            .open(&path)?;
        let temporary = Self(path);
        file.write_all(&content)?;
        if persist == Persist::Now {
            file.sync_all()?;
        }
        Ok(temporary)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
