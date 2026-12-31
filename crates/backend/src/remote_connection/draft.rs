//! Servers that are only being added. A draft is a connection like the others, so its test is the
//! real login and the connection stays up once it is kept. Until then nobody decided to have it:
//! leaving it takes everything away again, on the server as well.

use std::collections::HashSet;
use std::sync::{MutexGuard, PoisonError};

use ora_application::Clock as _;
use ora_contracts::DraftRemoteConnectionRequest;
use ora_domain::{
    AuditFields, RemoteAddress, RemoteConnection, RemoteConnectionId, RemoteCredential,
    RemoteHostKey,
};
use ora_logging::ora_warn;
use ora_remote::ConnectionState;
use uuid::Uuid;

use super::input::{checked_name, checked_program, invalid, stored_login};
use super::records::profile;
use super::{Active, CHECK_LIMIT, RemoteConnections, changed, not_found, storage_failed};
use crate::BackendError;

impl RemoteConnections {
    /// Starts to add a server, or starts over with what the person changed.
    ///
    /// The draft it replaces is discarded instead of changed, so each draft stands for one account
    /// and logs in from the beginning. Only the confirmed key is taken over, and only for the very
    /// same address: at another one, another machine may answer.
    pub async fn draft(
        &self,
        request: DraftRemoteConnectionRequest,
    ) -> Result<ora_contracts::RemoteConnection, BackendError> {
        let now = self.0.clock.now_timestamp_millis();
        let mut connection = RemoteConnection {
            id: RemoteConnectionId::new(Uuid::new_v4().to_string()),
            name: checked_name(&request.name)?,
            address: RemoteAddress {
                host: request.host.trim().to_owned(),
                port: request.port,
            },
            user: request.user.trim().to_owned(),
            login: stored_login(request.login),
            ssh_program: checked_program(request.ssh_program),
            host_key: RemoteHostKey::Unconfirmed,
            credential: RemoteCredential::None,
            known_epoch: 0,
            is_draft: true,
            audit_fields: AuditFields::new(now, now, false),
        };
        profile(&connection).map_err(|error| invalid(error.to_string()))?;
        if let Some(replaced) = request.replaces {
            let replaced = RemoteConnectionId::new(replaced);
            if let Some(previous) = self.find_draft(&replaced).await?
                && previous.address == connection.address
            {
                connection.host_key = previous.host_key;
            }
            self.discard(&replaced).await?;
        }
        // Before it is stored, so that it is never taken for one of an earlier run.
        self.lock_drafts().insert(connection.id.clone());
        let stored = connection.clone();
        self.read(move |repository| repository.insert(&stored).map_err(storage_failed))
            .await?;
        self.0.events.try_publish(changed(&connection.id));
        Ok(self.view(connection))
    }

    /// Makes the draft a saved connection, which stays logged in. Fails if it was discarded first.
    pub async fn keep_draft(
        &self,
        id: &str,
    ) -> Result<ora_contracts::RemoteConnection, BackendError> {
        let id = RemoteConnectionId::new(id);
        self.find_draft(&id).await?.ok_or_else(not_found)?;
        let active = self.active(&id);
        let _editing = active.editing.lock().await;
        let (target, now) = (id.clone(), self.0.clock.now_timestamp_millis());
        let was_draft = self
            .read(move |repository| repository.keep(&target, now).map_err(storage_failed))
            .await?;
        if !was_draft {
            return Err(not_found());
        }
        self.lock_drafts().remove(&id);
        self.0.events.try_publish(changed(&id));
        Ok(self.view(self.find(&id).await?))
    }

    /// Takes a draft away, whatever it is doing. One that is gone or was kept is left alone.
    pub async fn discard_draft(&self, id: &str) -> Result<(), BackendError> {
        self.discard(&RemoteConnectionId::new(id)).await
    }

    /// Removes the drafts an earlier run of Ora left behind. What they left on a server stays
    /// there, since only their login could reach it.
    pub(super) async fn remove_leftover_drafts(&self) -> Result<(), BackendError> {
        let stored = self
            .read(|repository| repository.list().map_err(storage_failed))
            .await?;
        for draft in stored.into_iter().filter(|stored| stored.is_draft) {
            if !self.lock_drafts().contains(&draft.id) {
                self.remove(draft.id, Vec::new(), false).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn discard(&self, id: &RemoteConnectionId) -> Result<(), BackendError> {
        if self.find_draft(id).await?.is_none() {
            return Ok(());
        }
        let active = self.active(id);
        // Until the draft is gone nobody can save it, and one that was saved first stays.
        let _editing = active.editing.lock().await;
        if self.find_draft(id).await?.is_none() {
            return Ok(());
        }
        // Nothing may use a draft. Should it happen all the same, the server keeps what is needed.
        if !self.dependents(id.as_ref()).await?.is_empty() {
            ora_warn!(connection_id = %id, "a server that was not added is in use and stays");
            return Ok(());
        }
        self.leave_server(&active, id).await;
        self.remove_locked(&active, id.clone(), Vec::new(), false)
            .await?;
        self.lock_drafts().remove(id);
        Ok(())
    }

    /// Removes what the login left on the server, which is possible only while it is up.
    async fn leave_server(&self, active: &Active, id: &RemoteConnectionId) {
        let cleaned = tokio::time::timeout(CHECK_LIMIT, async {
            let mut status = active.connection.subscribe();
            // The server is being written to, so its answer tells whether anything is there.
            let _ = status
                .wait_for(|status| !matches!(status.state, ConnectionState::Preparing))
                .await;
            if active.connection.link().is_some() {
                // Nothing is removed before the earlier operations of the login are looked up,
                // which only begins once it is up.
                self.0.operations.ready(id).await;
                self.0.operations.remove_from_server(id).await.is_ok()
            } else {
                // The login may be about to succeed, so it ends before anybody looks. A number is
                // known only after one that did.
                active.connection.disconnect().await;
                matches!(self.find(id).await, Ok(draft) if draft.known_epoch == 0)
            }
        })
        .await;
        if !matches!(cleaned, Ok(true)) {
            ora_warn!(connection_id = %id, "a server that was not added keeps a record of the test");
        }
    }

    /// The drafts of this run.
    pub(super) fn lock_drafts(&self) -> MutexGuard<'_, HashSet<RemoteConnectionId>> {
        self.0.drafts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn find_draft(
        &self,
        id: &RemoteConnectionId,
    ) -> Result<Option<RemoteConnection>, BackendError> {
        let id = id.clone();
        let found = self
            .read(move |repository| repository.find(&id).map_err(storage_failed))
            .await?;
        Ok(found.filter(|connection| connection.is_draft))
    }
}
