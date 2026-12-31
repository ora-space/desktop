//! Session stop and deletion lifecycle operations.

use super::*;

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Call under the host's exclusive managed workspace permit. Retire every
    /// version before changing its directory so neither cwd nor grants can survive.
    pub async fn retire_managed_sessions(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<(), RuntimeError> {
        let _guard = self.inner.lifecycle.lock().await;
        if !self
            .inner
            .store
            .is_managed_chat(workspace_id)
            .map_err(|e| RuntimeError::internal("check managed workspace", e))?
        {
            return Err(session_busy());
        }
        let members = self
            .inner
            .store
            .list_sessions()
            .map_err(|e| RuntimeError::internal("list managed sessions", e))?;
        for member in members
            .into_iter()
            .filter(|s| &s.workspace_id == workspace_id)
        {
            if let Some(actor) = self.lookup_actor(&member.id)? {
                self.stop_actor(actor).await?;
                self.actors_write()?.remove(&member.id);
            }
        }
        Ok(())
    }

    /// Stops one logical session without terminating its shared CLI process.
    pub async fn stop_session(
        &self,
        request: StopSessionRequest,
    ) -> Result<StopSessionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        let Some(handle) = self.lookup_actor(&session.id)? else {
            return Ok(StopSessionResponse {
                session: contract_session(session),
            });
        };
        self.stop_actor_from(handle, command::StopOrigin::Explicit)
            .await
    }

    /// Stop every version under the lifecycle lock, then atomically tombstone this entry.
    pub async fn delete_entry(
        &self,
        id: &str,
        mut expected: Vec<(String, bool)>,
    ) -> Result<DeleteSessionResponse, RuntimeError> {
        let _guard = self.inner.lifecycle.lock().await;
        let target = self.find_session(id)?;
        let entry = target.entry_id.as_deref().unwrap_or(id);
        let members = self
            .inner
            .store
            .list_sessions()
            .map_err(|e| RuntimeError::internal("read entry members", e))?
            .into_iter()
            .filter(|s| s.entry_id.as_deref().unwrap_or(s.id.as_ref()) == entry)
            .collect::<Vec<_>>();
        let mut actual = members
            .iter()
            .map(|s| (s.id.to_string(), s.edit_accepted.unwrap_or(false)))
            .collect::<Vec<_>>();
        expected.sort();
        actual.sort();
        if actual != expected || actual.is_empty() {
            return Err(session_busy());
        }
        for member in &members {
            if let Some(actor) = self.lookup_actor(&member.id)? {
                self.stop_actor(actor).await?;
            }
        }
        if !self
            .inner
            .store
            .delete_versions(entry, &expected, self.inner.clock.now_timestamp_millis())
            .map_err(|e| RuntimeError::internal("delete entry", e))?
        {
            return Err(session_busy());
        }
        for member in members {
            self.actors_write()?.remove(&member.id);
            if ora_history::remove_session_history(&self.inner.sessions_root, member.id.as_ref())
                .is_ok()
            {
                let _ = self.inner.store.finish_history_cleanup(member.id.as_ref());
            }
        }
        Ok(DeleteSessionResponse {
            session_id: id.to_string(),
        })
    }

    /// Unloads one actor and removes only the Ora-owned session row.
    pub async fn delete_session(
        &self,
        session_id: &str,
    ) -> Result<DeleteSessionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(session_id)?;
        if let Some(handle) = self.lookup_actor(&session.id)? {
            self.stop_actor(handle).await?;
        }
        let deleted = self
            .inner
            .store
            .soft_delete_session(&session.id, self.inner.clock.now_timestamp_millis())
            .map_err(|source| RuntimeError::internal("failed to delete agent session", source))?;
        if !deleted {
            return Err(session_not_found(session_id));
        }
        self.actors_write()?.remove(&session.id);
        // Best effort, like every history removal: the row is already gone, and a file left
        // behind is unreachable while failing here would leave the user unable to delete.
        if let Err(error) =
            ora_history::remove_session_history(&self.inner.sessions_root, session.id.as_ref())
        {
            ora_warn!(
                session_id = %session.id,
                error = %error,
                "failed to remove session history file",
            );
        }
        Ok(DeleteSessionResponse {
            session_id: session.id.to_string(),
        })
    }

    /// Retires a binding for replacement or deletion without reporting a user stop.
    pub(super) async fn stop_actor(
        &self,
        handle: RuntimeActorHandle,
    ) -> Result<StopSessionResponse, RuntimeError> {
        self.stop_actor_from(handle, command::StopOrigin::Retirement)
            .await
    }

    /// Waits for the actor to unload its provider session and persist the stopped state.
    async fn stop_actor_from(
        &self,
        handle: RuntimeActorHandle,
        origin: command::StopOrigin,
    ) -> Result<StopSessionResponse, RuntimeError> {
        let (response_sender, response) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::Stop {
                origin,
                response: response_sender,
            })
            .map_err(runtime_unavailable_with)?;
        // Lifecycle serializes this with both sides of a parked admission.
        // Once enqueued, Stop runs even if its caller drops the response.
        handle.admission_epoch.fetch_add(1, Ordering::AcqRel);
        let stopped = response.await.map_err(runtime_unavailable_with)??;
        if let Some(version) = &handle.managed_version {
            version.wait_stopped().await?;
        }
        Ok(stopped)
    }
}
