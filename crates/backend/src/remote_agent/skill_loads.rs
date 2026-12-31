//! What became of the skills that agents wanted, for clients that have the conversation open.
//!
//! An upload may end after the turn that began it. The history gets that end as well, but a client
//! reads the history only once, when it opens the conversation.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use ora_contracts::RemoteSkillLoad;
use ora_domain::SessionId;

/// The loads since Ora started. What is still loading ends together with Ora.
#[derive(Default)]
pub(super) struct SkillLoads(Mutex<HashMap<SessionId, BTreeMap<String, RemoteSkillLoad>>>);

impl SkillLoads {
    pub(super) fn record(&self, session: &SessionId, load: RemoteSkillLoad) {
        let mut sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let loads = sessions.entry(session.clone()).or_default();
        loads.insert(load.call_id.clone(), load);
    }

    pub(super) fn of(&self, session: &SessionId) -> Vec<RemoteSkillLoad> {
        let sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let loads = sessions.get(session).into_iter();
        loads.flat_map(BTreeMap::values).cloned().collect()
    }
}
