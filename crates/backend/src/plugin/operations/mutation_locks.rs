//! Nonblocking, atomic admission for plugin and pack mutations.
use crate::BackendError;
use crate::error::ErrorClassification;
use ora_contracts::{EmptyErrorParams, PublicError};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
pub(super) struct MutationLocks {
    held: Mutex<BTreeSet<String>>,
}

pub(super) struct MutationGuard {
    locks: Arc<MutationLocks>,
    keys: BTreeSet<String>,
}

impl MutationLocks {
    /// Takes the whole ordered key set in one critical section, so contention never holds
    /// a partial set or waits for another mutation. The mutex protects only admission.
    pub(super) fn claim(self: &Arc<Self>, ids: Vec<String>) -> Result<MutationGuard, BackendError> {
        let keys: BTreeSet<_> = ids.into_iter().collect();
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if !held.is_disjoint(&keys) {
            return Err(BackendError::new(
                ErrorClassification::Conflict,
                PublicError::PluginOperationBusy(EmptyErrorParams {}),
                "another plugin mutation is in progress",
            ));
        }
        held.extend(keys.iter().cloned());
        Ok(MutationGuard {
            locks: Arc::clone(self),
            keys,
        })
    }
}

impl MutationGuard {
    /// Confirms all members in a newly read journal are covered by this claim.
    pub(super) fn covers(&self, keys: &[String]) -> bool {
        keys.iter().all(|key| self.keys.contains(key))
    }
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        let mut held = self
            .locks
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for key in &self.keys {
            held.remove(key);
        }
    }
}
