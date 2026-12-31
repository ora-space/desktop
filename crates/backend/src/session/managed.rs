//! Managed chat is an explicit start scope. Absent projects never imply this authority.
use super::Sessions;
use crate::{
    BackendError,
    managed_chat::{allocate, db, info, local, lock, verified},
    task::workspace_unavailable,
    worktree_admission::{Holder, WorktreeRegion},
};
use ora_contracts::*;
use ora_db::SqliteWorkspaceRepository;
use uuid::Uuid;

impl Sessions {
    pub(super) fn managed_repo(&self) -> SqliteWorkspaceRepository {
        SqliteWorkspaceRepository::new(self.pool.clone())
    }

    /// Persist a stable allocation before any provider handshake. Concurrent duplicates
    /// may observe a busy start but cannot create another session for the same draft.
    pub async fn start_managed(
        &self,
        request: StartManagedRequest,
    ) -> Result<StartSessionResponse, BackendError> {
        let repo = self.managed_repo();
        let root = &self.managed.root;
        let intent = &request.intent_id;
        if intent.trim().is_empty() || intent.len() > 256 {
            return Err(workspace_unavailable());
        }
        let chat = if let Some(chat) = repo.managed_for_intent(intent).map_err(db)? {
            chat
        } else {
            let (relative, identity) = allocate(root).map_err(local)?;
            repo.create_managed(intent, &Uuid::new_v4().to_string(), &relative, &identity)
                .map_err(db)?
        };
        let _starting = crate::managed_chat::start_lock(root, &chat.workspace_id).map_err(local)?;
        let chat = repo
            .find_managed(&chat.workspace_id)
            .map_err(db)?
            .ok_or_else(workspace_unavailable)?;
        verified(root, &chat)?;
        match (chat.delivery.as_str(), chat.session_id) {
            ("allocated", None) => Ok(self
                .agent_runtime
                .start_session(StartSessionRequest {
                    workspace_id: chat.workspace_id,
                    agent_ref: request.agent_ref,
                    model: request.model,
                })
                .await?),
            ("created", Some(session_id)) => {
                let session = self
                    .get(GetSessionRequest {
                        session_id: session_id.clone(),
                    })?
                    .session;
                if session.agent_ref != request.agent_ref {
                    return Err(workspace_unavailable());
                }
                let options = self
                    .get_options(GetSessionOptionsRequest { session_id })
                    .await?;
                Ok(StartSessionResponse {
                    session,
                    config_options: options.config_options.unwrap_or_default(),
                    available_commands: vec![],
                })
            }
            _ => Err(workspace_unavailable()),
        }
    }

    /// Close an ambiguous first intent without claiming it was delivered or resending it.
    pub async fn acknowledge_managed(
        &self,
        request: AcknowledgeManagedRequest,
    ) -> Result<AcknowledgeManagedResponse, BackendError> {
        if !self
            .managed_repo()
            .acknowledge_managed(&request.intent_id, &request.session_id)
            .map_err(db)?
        {
            return Err(workspace_unavailable());
        }
        Ok(AcknowledgeManagedResponse {})
    }

    /// Reconcile failed receipts from durable replies. Never infer delivery from
    /// a user prompt, a local failure or merely the presence of a session.
    pub async fn list_managed(
        &self,
        request: ListManagedRequest,
    ) -> Result<ListManagedResponse, BackendError> {
        let repo = self.managed_repo();
        let root = self.managed.root.clone();
        let histories = self.sessions_root.clone();
        let chats = tokio::task::spawn_blocking(move || {
            repo.list_managed().map(|rows| {
                rows.into_iter()
                    .map(|mut chat| {
                        if chat.delivery == "unknown"
                            && let Some(id) = chat.session_id.as_deref()
                            && let Ok(history) = ora_history::read_session_history(&histories, id)
                            && history.integrity == ora_history::HistoryIntegrity::Complete
                            // A tool-only turn can finish successfully without assistant text.
                            && ora_history::final_completed_assistant_turn(&history).is_some()
                            && repo.mark_managed_accepted(&chat.intent_id, id).is_ok()
                        {
                            chat.delivery = "accepted".into();
                        }
                        info(&root, chat, request.measure.unwrap_or(false))
                    })
                    .collect()
            })
        })
        .await
        .map_err(|e| BackendError::internal("chat inventory", e))?
        .map_err(db)?;
        Ok(ListManagedResponse {
            chats,
            permissions: self.app_events.managed_permissions(),
            auto_allow_session_ids: self.agent_runtime.managed_auto_allow_sessions()?,
        })
    }

    /// The mode is actor-local and disappears when its binding is replaced.
    pub async fn set_managed_auto_allow(
        &self,
        request: SetManagedAutoAllowRequest,
    ) -> Result<SetManagedAutoAllowResponse, BackendError> {
        let session = self
            .get(GetSessionRequest {
                session_id: request.session_id.clone(),
            })?
            .session;
        let root = &self.managed.root;
        let repo = self.managed_repo();
        let chat = repo
            .find_managed(&session.workspace_id)
            .map_err(db)?
            .ok_or_else(workspace_unavailable)?;
        let _lease = lock(root, &session.workspace_id, false).map_err(local)?;
        let current = repo
            .find_managed(&session.workspace_id)
            .map_err(db)?
            .ok_or_else(workspace_unavailable)?;
        if current.identity != request.expected_identity
            || current.identity != chat.identity
            || current.relative_path != chat.relative_path
        {
            return Err(workspace_unavailable());
        }
        verified(root, &current)?;
        self.agent_runtime.set_managed_auto_allow(
            &request.session_id,
            request.enabled,
            &request.expected_agent_ref,
        )?;
        Ok(SetManagedAutoAllowResponse {})
    }

    /// Confirm only the observed replacement at the original path, or allocate a fresh
    /// directory when the recorded one is verifiably absent. Never change Workspace ID.
    pub async fn recover_managed(
        &self,
        request: RecoverManagedRequest,
    ) -> Result<ManagedChatInfo, BackendError> {
        let repo = self.managed_repo();
        let id = &request.workspace_id;
        let root = &self.managed.root;
        let before = repo
            .find_managed(id)
            .map_err(db)?
            .ok_or_else(workspace_unavailable)?;
        let expected = before.identity.clone();
        let preview = info(root, before, false);
        let state = match (&preview.state, &request.identity) {
            (ManagedDirectoryState::Changed, Some(_)) if preview.identity == request.identity => {
                ManagedDirectoryState::Changed
            }
            (ManagedDirectoryState::Missing, None) => ManagedDirectoryState::Missing,
            _ => return Err(workspace_unavailable()),
        };
        let _starting = crate::managed_chat::start_lock(root, id).map_err(local)?;
        let ids = repo.managed_session_ids(id).map_err(db)?;
        for session_id in &ids {
            self.stop(StopSessionRequest {
                session_id: session_id.clone(),
            })
            .await?;
        }
        let _exclusive = lock(root, id, true).map_err(local)?;
        self.agent_runtime
            .retire_managed_sessions(&ora_domain::WorkspaceId::new(id.as_str()))
            .await?;
        self.managed
            .admission
            .ensure_previous_generations_stopped()
            .map_err(BackendError::from)?;
        let read = || {
            repo.find_managed(id)
                .map_err(db)?
                .ok_or_else(workspace_unavailable)
        };
        let current = read()?;
        if current.identity != expected || repo.managed_session_ids(id).map_err(db)? != ids {
            return Err(workspace_unavailable());
        }
        let observed = info(root, current.clone(), false);
        if observed.state != state || observed.identity != request.identity {
            return Err(workspace_unavailable());
        }
        let (relative, identity) = match request.identity {
            Some(identity) => (current.relative_path, identity),
            None => allocate(root).map_err(local)?,
        };
        let path = root.join(&relative);
        let region = WorktreeRegion::resolve(&path)
            .map_err(|e| BackendError::internal("chat recovery", e))?;
        let _permit = self
            .managed
            .admission
            .try_exclusive(
                region,
                Holder {
                    kind: "session",
                    id: id.clone(),
                    name: "Chat".into(),
                    status: "restoring",
                },
            )
            .map_err(BackendError::from)?;
        let canonical = ora_utils::path::canonicalize(&path).map_err(local)?;
        for workspace in repo.list_all_workspaces().map_err(db)? {
            if let ora_domain::WorkspaceLocation::LocalFilesystem { path } = workspace.location {
                let project = self.managed.base.join(path);
                let project = ora_utils::path::canonicalize(&project).unwrap_or(project);
                if project.starts_with(&canonical) || canonical.starts_with(project) {
                    return Err(workspace_unavailable());
                }
            }
        }
        let observed = info(root, read()?, false);
        if observed.state != state || observed.identity != preview.identity {
            return Err(workspace_unavailable());
        }
        let candidate = ora_db::ManagedChat {
            relative_path: relative.clone(),
            identity: identity.clone(),
            ..read()?
        };
        verified(root, &candidate)?;
        repo.replace_managed_location(id, &expected, &relative, &identity)
            .map_err(db)?;
        Ok(info(root, read()?, false))
    }
}
