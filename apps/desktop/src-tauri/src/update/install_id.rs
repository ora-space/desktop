//! A random identifier of this installation, for update servers that admit downloads per client.
//!
//! It is unrelated to any account and carries no personal data: a UUID drawn on first need and
//! kept in the Ora home, so reinstalling Desktop keeps it and deleting `~/.ora/install-id` resets
//! it.
//! Builds that update from the public manifest never ask for it, so the file never appears there.

use ora_logging::ora_warn;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

/// The file below the Ora home that holds the identifier as hyphenated UUID text.
const INSTALL_ID_FILE: &str = "install-id";

/// Reads the identifier from its file, and creates it there when it is missing or damaged.
pub(super) struct InstallId {
    path: PathBuf,
    /// A new identifier that could not be written, reused until a write succeeds.
    fallback: Mutex<Option<String>>,
}

impl InstallId {
    /// Binds the identifier to the Ora home without touching the file system yet.
    pub(super) fn new(home_directory: &Path) -> Self {
        Self {
            path: home_directory.join(INSTALL_ID_FILE),
            fallback: Mutex::new(None),
        }
    }

    /// Returns the persisted identifier, creating it when the file is missing or damaged.
    ///
    /// The file is read on every call, so deleting it resets the identifier without restarting
    /// Desktop. When a new identifier cannot be written, it is still used, kept in memory and
    /// written again on later calls, so the server does not see a new client on every check.
    pub(super) fn get(&self) -> String {
        let mut fallback = self
            .fallback
            .lock()
            .expect("install id mutex is not poisoned");
        if let Some(stored) = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| Uuid::parse_str(text.trim()).ok())
        {
            *fallback = None;
            return stored.hyphenated().to_string();
        }
        let id = fallback
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().hyphenated().to_string());
        let written = self
            .path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| ora_utils::atomic::write(&self.path, id.as_bytes()));
        if let Err(error) = written {
            ora_warn!(
                message = "failed to persist the Desktop installation id",
                path = %self.path.display(),
                error = %error,
            );
            *fallback = Some(id.clone());
        } else {
            *fallback = None;
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    /// The first call creates a UUID file; later calls and later processes read the same value.
    #[test]
    fn the_identifier_is_created_once_and_kept() {
        let home = TempDir::new().expect("temp home");
        let first = InstallId::new(home.path()).get();
        let again = InstallId::new(home.path()).get();
        assert_eq!(
            (
                Uuid::parse_str(&first).is_ok(),
                again,
                std::fs::read_to_string(home.path().join(INSTALL_ID_FILE)).expect("file"),
            ),
            (true, first.clone(), first),
        );
    }

    /// A damaged file is replaced instead of sending its contents to a server.
    #[test]
    fn a_damaged_file_is_replaced() {
        let home = TempDir::new().expect("temp home");
        let path = home.path().join(INSTALL_ID_FILE);
        std::fs::write(&path, "not a uuid").expect("write");
        let id = InstallId::new(home.path()).get();
        assert_eq!(
            (
                Uuid::parse_str(&id).is_ok(),
                std::fs::read_to_string(&path).expect("file"),
            ),
            (true, id),
        );
    }

    /// Deleting the file resets the identifier at the next call, without a new process.
    #[test]
    fn deleting_the_file_resets_the_identifier_in_the_same_process() {
        let home = TempDir::new().expect("temp home");
        let install_id = InstallId::new(home.path());
        let first = install_id.get();
        std::fs::remove_file(home.path().join(INSTALL_ID_FILE)).expect("delete");
        let second = install_id.get();
        assert_eq!(
            (
                second != first,
                Uuid::parse_str(&second).is_ok(),
                std::fs::read_to_string(home.path().join(INSTALL_ID_FILE)).expect("file"),
                install_id.get(),
            ),
            (true, true, second.clone(), second),
        );
    }

    /// An identifier that cannot be written is still used, and stays the same within the process.
    #[test]
    fn an_unwritable_identifier_is_kept_until_it_can_be_written() {
        let root = TempDir::new().expect("temp root");
        let blocker = root.path().join("not-a-directory");
        std::fs::write(&blocker, "file").expect("write");
        let install_id = InstallId::new(&blocker.join(".ora"));
        let first = install_id.get();
        assert_eq!(
            (Uuid::parse_str(&first).is_ok(), install_id.get()),
            (true, first.clone())
        );
        std::fs::remove_file(&blocker).expect("unblock");
        assert_eq!(
            (
                install_id.get(),
                std::fs::read_to_string(blocker.join(".ora").join(INSTALL_ID_FILE)).expect("file")
            ),
            (first.clone(), first)
        );
    }

    /// The Ora home is created if it does not exist yet.
    #[test]
    fn a_missing_home_is_created() {
        let root = TempDir::new().expect("temp root");
        let home = root.path().join(".ora");
        let id = InstallId::new(&home).get();
        assert_eq!(
            std::fs::read_to_string(home.join(INSTALL_ID_FILE)).expect("file"),
            id
        );
    }
}
