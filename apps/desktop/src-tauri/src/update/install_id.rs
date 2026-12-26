//! A random identifier of this installation, for update servers that admit downloads per client.
//!
//! It is unrelated to any account and carries no personal data: a UUID drawn on first need and
//! kept in the Ora home, so reinstalling Desktop keeps it and only removing `~/.ora` changes it.
//! Builds that update from the public manifest never ask for it, so the file never appears there.

use ora_logging::ora_warn;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

/// The file below the Ora home that holds the identifier as hyphenated UUID text.
const INSTALL_ID_FILE: &str = "install-id";

/// Loads the identifier once and hands out the same value for the rest of the process.
pub(super) struct InstallId {
    path: PathBuf,
    value: Mutex<Option<String>>,
}

impl InstallId {
    /// Binds the identifier to the Ora home without touching the file system yet.
    pub(super) fn new(home_directory: &Path) -> Self {
        Self {
            path: home_directory.join(INSTALL_ID_FILE),
            value: Mutex::new(None),
        }
    }

    /// Returns the persisted identifier, creating it on first use.
    ///
    /// A missing or unreadable file is replaced with a new identifier. When the new one cannot be
    /// written, it is still used for this process: admission works, and the server only counts
    /// this installation again after the next start.
    pub(super) fn get(&self) -> String {
        let mut value = self.value.lock().expect("install id mutex is not poisoned");
        if let Some(value) = value.as_ref() {
            return value.clone();
        }
        let loaded = std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| Uuid::parse_str(text.trim()).ok())
            .map(|id| id.hyphenated().to_string());
        let id = loaded.unwrap_or_else(|| {
            let id = Uuid::new_v4().hyphenated().to_string();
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
            }
            id
        });
        *value = Some(id.clone());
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
