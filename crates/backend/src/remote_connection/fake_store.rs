//! A secure store in memory.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use ora_remote::Secret;

use super::{CredentialStore, CredentialStoreError};

/// What a test does at one moment inside the store.
type Interruption = Box<dyn FnOnce() + Send>;

/// A secure store in memory whose deletions can be made to fail.
#[derive(Default)]
pub(crate) struct FakeStore {
    pub(super) entries: Mutex<BTreeMap<String, Secret>>,
    pub(super) refuses_deletion: AtomicBool,
    /// Runs once, when the next entry is written and its saving has not returned yet.
    pub(super) after_next_save: Mutex<Option<Interruption>>,
    /// Stands for a system without a secure store.
    pub(super) is_broken: AtomicBool,
}

impl CredentialStore for FakeStore {
    fn load(&self, connection_id: &str) -> Result<Option<Secret>, CredentialStoreError> {
        if self.is_broken.load(Ordering::Relaxed) {
            return Err(CredentialStoreError("no secure store".to_owned()));
        }
        Ok(self
            .entries
            .lock()
            .expect("entries")
            .get(connection_id)
            .cloned())
    }

    fn save(&self, connection_id: &str, entry: &Secret) -> Result<(), CredentialStoreError> {
        self.entries
            .lock()
            .expect("entries")
            .insert(connection_id.to_owned(), entry.clone());
        let interruption = self.after_next_save.lock().expect("interruption").take();
        if let Some(interruption) = interruption {
            interruption();
        }
        Ok(())
    }

    fn delete(&self, connection_id: &str) -> Result<(), CredentialStoreError> {
        if self.refuses_deletion.load(Ordering::Relaxed) {
            return Err(CredentialStoreError("locked".to_owned()));
        }
        self.entries.lock().expect("entries").remove(connection_id);
        Ok(())
    }
}
