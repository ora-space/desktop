//! Session use cases own persisted projections, actor coordination, and workflow-aware prompts.

use crate::agent_runtime::{AgentRuntimeManager, SessionEventStream};
use crate::app_event::AppEventPublisher;
use crate::clock::SystemClock;
use crate::error::BackendError;
use crate::remote_agent::{RemoteAgents, refuse_deleted_connection};
use crate::task::workspace_execution;
use crate::workflow::run::interactive::WorkflowSessionTurns;
use crate::workspace::WorkspaceExecution;
use ora_application::{
    GetSessionHandler, ListSessionsHandler, RenameSessionHandler, SessionOwner, SessionRepository,
};
use ora_contracts::*;
use ora_db::{RepositoryPool, SqliteSessionRepository, SqliteSkillRepository};
use ora_domain::{SessionId, WorkspaceId};
use selected_skills::SkillsFrom;
use std::sync::Arc;

pub(crate) mod bindings;
mod export_context;
mod managed;
mod selected_skills;
pub use export_context::{SessionExportContext, SessionPromptInactivity};
#[cfg(test)]
mod tests;

/// Executes session use cases while keeping runtime actors and workflow admission private.
///
/// Lists exclude unpublished workflow sessions, title edits commit before actor adoption and
/// notification, and prompt streams retain the workflow-owned cleanup hook when dropped.
pub struct Sessions {
    managed: crate::managed_chat::ManagedDirectories,
    pool: RepositoryPool,
    repository: SqliteSessionRepository,
    sessions_root: std::path::PathBuf,
    get: GetSessionHandler<SqliteSessionRepository>,
    list: ListSessionsHandler<SqliteSessionRepository>,
    rename: RenameSessionHandler<SqliteSessionRepository, SystemClock>,
    agent_runtime: Arc<AgentRuntimeManager>,
    remote_agents: RemoteAgents,
    workflow_turns: WorkflowSessionTurns,
    app_events: AppEventPublisher,
    skill_repository: SqliteSkillRepository,
    skills_root: std::path::PathBuf,
}

/// What the composition hands to [`Sessions`].
pub(crate) struct SessionsSetup {
    pub(crate) pool: RepositoryPool,
    pub(crate) skills_root: std::path::PathBuf,
    pub(crate) sessions_root: std::path::PathBuf,
    pub(crate) agent_runtime: Arc<AgentRuntimeManager>,
    pub(crate) remote_agents: RemoteAgents,
    pub(crate) workflow_turns: WorkflowSessionTurns,
    pub(crate) managed: crate::managed_chat::ManagedDirectories,
    pub(crate) app_events: AppEventPublisher,
}

impl Sessions {
    /// Captures the shared runtime and restricted workflow-turn coordination from composition.
    pub(crate) fn new(setup: SessionsSetup) -> Self {
        let SessionsSetup {
            pool,
            skills_root,
            sessions_root,
            agent_runtime,
            remote_agents,
            workflow_turns,
            managed,
            app_events,
        } = setup;
        let repository = SqliteSessionRepository::new(pool.clone());
        let skill_repository = SqliteSkillRepository::new(pool.clone());
        Self {
            managed,
            pool,
            repository: repository.clone(),
            sessions_root,
            get: GetSessionHandler::new(repository.clone()),
            list: ListSessionsHandler::new(repository.clone()),
            rename: RenameSessionHandler::new(repository, SystemClock),
            agent_runtime,
            remote_agents,
            workflow_turns,
            app_events,
            skill_repository,
            skills_root,
        }
    }

    /// Reads bounded diagnostic batches off the async executor; each session fails independently.
    pub async fn bindings(
        &self,
        request: GetSessionBindingsRequest,
    ) -> Result<GetSessionBindingsResponse, BackendError> {
        let ids: Vec<_> = request
            .session_ids
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if ids.len() > 32 {
            return Err(BackendError::new(
                crate::error::ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "at most 32 diagnostic sessions per batch",
            ));
        }
        let repository = self.repository.clone();
        let root = self.sessions_root.clone();
        tokio::task::spawn_blocking(move || GetSessionBindingsResponse {
            sessions: ids
                .iter()
                .map(|id| bindings::read(&repository, &root, id))
                .collect(),
        })
        .await
        .map_err(|error| BackendError::internal("binding query worker failed", error))
    }
    /// Creates and persists a provider session on first use.
    pub async fn start(
        &self,
        request: StartSessionRequest,
    ) -> Result<StartSessionResponse, BackendError> {
        refuse_deleted_connection(&self.pool, &WorkspaceId::new(&request.workspace_id))?;
        if self
            .managed_repo()
            .find_managed(&request.workspace_id)
            .map_err(crate::managed_chat::db)?
            .is_some()
        {
            return Err(crate::task::workspace_unavailable());
        }
        Ok(self.agent_runtime.start_session(request).await?)
    }

    /// Check or steer only the attempt held by the owning session actor.
    pub async fn steer(
        &self,
        request: SteerSessionRequest,
    ) -> Result<SteerSessionResponse, BackendError> {
        Ok(self.agent_runtime.steer_session(request).await?)
    }

    /// Applies one configuration option to a persisted session.
    pub async fn set_config(
        &self,
        request: SetSessionConfigRequest,
    ) -> Result<SetSessionConfigResponse, BackendError> {
        Ok(self.agent_runtime.set_session_config(request).await?)
    }

    /// Reads the options a session is on, or that it has no provider, without asking its agent.
    pub async fn get_options(
        &self,
        request: GetSessionOptionsRequest,
    ) -> Result<GetSessionOptionsResponse, BackendError> {
        Ok(self.agent_runtime.get_session_options(request).await?)
    }

    /// Gets one session through the shared application composition.
    pub fn get(&self, request: GetSessionRequest) -> Result<GetSessionResponse, BackendError> {
        self.get.handle(request).map_err(BackendError::from)
    }
    /// Lists sessions through the shared application composition.
    pub fn list(&self, request: ListSessionsRequest) -> Result<ListSessionsResponse, BackendError> {
        // Snapshot unpublished ownership before reading SQLite. If a node binding commits between
        // these reads, this snapshot still excludes the row returned by the earlier database view;
        // a later request instead sees the committed binding through the repository filter.
        let unpublished = self.agent_runtime.unpublished_workflow_session_ids()?;
        let mut response = self.list.handle(request).map_err(BackendError::from)?;
        response
            .sessions
            .retain(|session| !unpublished.contains(&session.id));
        Ok(response)
    }
    /// Renames one session, locks agent title acquisition, then notifies subscribers.
    pub async fn rename(
        &self,
        request: RenameSessionRequest,
    ) -> Result<RenameSessionResponse, BackendError> {
        let session_id = request.session_id.clone();
        let response = self.rename.handle(request).map_err(BackendError::from)?;
        if let Some(title) = response.session.title.as_deref()
            && let Ok(parsed) = ora_domain::SessionTitle::parse(title)
        {
            // A missing or busy actor must not fail the rename: the row is already updated.
            let _ = self
                .agent_runtime
                .adopt_user_title(&session_id, parsed)
                .await;
        }
        self.app_events
            .try_publish(AppEvent::SessionTitleUpdated { session_id });
        Ok(response)
    }
    /// Loads one session conversation and continues its active turn when present.
    pub async fn load(
        &self,
        request: LoadSessionRequest,
    ) -> Result<SessionEventStream<LoadSessionEvent>, BackendError> {
        Ok(self.agent_runtime.load_session(request).await?.into())
    }

    /// A session that is gone is left for the prompt itself to report.
    fn skills_from(&self, session: &SessionId) -> Result<SkillsFrom, BackendError> {
        let session = self
            .repository
            .find_session(session)
            .map_err(|error| BackendError::internal("read the session of a message", error))?;
        let Some(session) = session else {
            return Ok(SkillsFrom::ThisComputer);
        };
        // A chat without a project is no workspace of a project, and runs on this computer.
        let is_chat = self
            .managed_repo()
            .find_managed(session.workspace_id.as_ref())
            .map_err(crate::managed_chat::db)?
            .is_some();
        if is_chat {
            return Ok(SkillsFrom::ThisComputer);
        }
        Ok(
            match workspace_execution(&self.pool, &session.workspace_id)? {
                WorkspaceExecution::Local(_) => SkillsFrom::ThisComputer,
                WorkspaceExecution::Remote(_) => SkillsFrom::RemoteTool,
            },
        )
    }

    /// A session of a project whose SSH connection was deleted can be read, but not continued.
    fn refuse_without_server(&self, session: &SessionId) -> Result<(), BackendError> {
        let session = self
            .repository
            .find_session(session)
            .map_err(|error| BackendError::internal("read the session of a message", error))?;
        match session {
            Some(session) => refuse_deleted_connection(&self.pool, &session.workspace_id),
            None => Ok(()),
        }
    }

    /// Streams a human prompt with workflow admission and drop cleanup owned by the run module.
    ///
    /// Picked Skills resolve before admission, so a message refused over one leaves an awaiting
    /// workflow node untouched.
    pub async fn prompt(
        &self,
        request: PromptSessionRequest,
    ) -> Result<SessionEventStream<PromptSessionEvent>, BackendError> {
        self.refuse_without_server(&SessionId::new(&request.session_id))?;
        // Reject stale first sends before writing a local transcript. The runtime repeats
        // the check atomically at the provider boundary to cover overlapping requests.
        if let Some(intent) = request.managed_intent_id.as_deref() {
            let chat = self
                .managed_repo()
                .managed_for_intent(intent)
                .map_err(crate::managed_chat::db)?
                .ok_or_else(crate::task::workspace_unavailable)?;
            if chat.delivery != "created"
                || chat.session_id.as_deref() != Some(request.session_id.as_str())
            {
                return Err(crate::task::workspace_unavailable());
            }
        } else {
            let session = self
                .get(GetSessionRequest {
                    session_id: request.session_id.clone(),
                })?
                .session;
            if let Some(chat) = self
                .managed_repo()
                .find_managed(&session.workspace_id)
                .map_err(crate::managed_chat::db)?
                && chat.session_id.as_deref() == Some(request.session_id.as_str())
                && !matches!(chat.delivery.as_str(), "accepted" | "acknowledged")
            {
                return Err(crate::task::workspace_unavailable());
            }
        }
        let from = if request.selected_skills.is_empty() {
            SkillsFrom::ThisComputer
        } else {
            self.skills_from(&SessionId::new(&request.session_id))?
        };
        let request = selected_skills::point_at_selected_skills(
            request,
            &self.skills_root,
            &self.skill_repository,
            from,
        )?;
        self.workflow_turns
            .prompt(&self.agent_runtime, request)
            .await
    }

    /// Delivers one validated permission response to the owning session actor.
    pub async fn respond_to_permission(
        &self,
        request: RespondToPermissionRequest,
    ) -> Result<RespondToPermissionResponse, BackendError> {
        Ok(self.agent_runtime.respond_to_permission(request).await?)
    }

    /// Unloads one running session while retaining its provider history and Ora record.
    pub async fn stop(
        &self,
        request: StopSessionRequest,
    ) -> Result<StopSessionResponse, BackendError> {
        Ok(self.agent_runtime.stop_session(request).await?)
    }

    /// Cancels one active prompt while keeping its session available for another turn.
    ///
    /// The runtime attributes the stop itself: `cancelSessionPrompt` reaches the actor as the
    /// user's own cancellation, which the park of the interrupted turn reads as `user_stopped`.
    pub fn cancel_prompt(
        &self,
        request: CancelSessionPromptRequest,
    ) -> Result<CancelSessionPromptResponse, BackendError> {
        self.workflow_turns
            .admit_stop(&request.session_id, request.node_run_id.as_deref())?;
        Ok(self.agent_runtime.cancel_session_prompt(request)?)
    }

    /// Moves one existing conversation onto a different agent CLI.
    pub async fn switch_agent(
        &self,
        request: SwitchSessionAgentRequest,
    ) -> Result<SwitchSessionAgentResponse, BackendError> {
        Ok(self.agent_runtime.switch_agent(request).await?)
    }

    /// Returns a session whose history writes failed to a writable state.
    pub async fn resume_history(
        &self,
        request: ResumeSessionHistoryRequest,
    ) -> Result<ResumeSessionHistoryResponse, BackendError> {
        Ok(self.agent_runtime.resume_history(request).await?)
    }

    /// A previous Desktop process may still have a writer even when no local actor exists.
    fn ensure_managed_removal_safe(&self, session_id: &str) -> Result<(), BackendError> {
        let session = self
            .get(GetSessionRequest {
                session_id: session_id.to_owned(),
            })?
            .session;
        if self
            .managed_repo()
            .find_managed(&session.workspace_id)
            .map_err(crate::managed_chat::db)?
            .is_some()
        {
            self.managed
                .admission
                .ensure_previous_generations_stopped()
                .map_err(BackendError::from)?;
        }
        Ok(())
    }

    /// Stops one session before removing its Ora-owned record and recorded history.
    pub async fn delete(
        &self,
        request: DeleteSessionRequest,
    ) -> Result<DeleteSessionResponse, BackendError> {
        self.ensure_managed_removal_safe(&request.session_id)?;
        if let Some(expected) = request.expected_versions {
            // Every version of the entry goes with it, so the commands of each of them end.
            let versions = expected
                .iter()
                .map(|(id, _)| ora_domain::SessionId::new(id))
                .collect();
            let deleted = self
                .agent_runtime
                .delete_entry(&request.session_id, expected)
                .await?;
            self.remote_agents.discard_sessions(versions).await;
            return Ok(deleted);
        }
        let deleted = self
            .agent_runtime
            .delete_session(&request.session_id)
            .await?;
        // Its agent has stopped, so nothing new can begin while this ends its commands.
        let session = ora_domain::SessionId::new(&deleted.session_id);
        self.remote_agents.discard_sessions(vec![session]).await;
        Ok(deleted)
    }

    /// Creates an independent branch session from an existing standalone conversation.
    pub async fn branch(
        &self,
        request: BranchSessionRequest,
    ) -> Result<BranchSessionResponse, BackendError> {
        let session_id = ora_domain::SessionId::new(request.session_id.clone());
        let owner = self
            .repository
            .session_owner(&session_id)
            .map_err(|error| {
                BackendError::internal("failed to inspect session ownership", error)
            })?;
        if owner != SessionOwner::Standalone {
            return Err(BackendError::new(
                crate::error::ErrorClassification::InvalidRequest,
                PublicError::SessionBranchNotAllowed(EmptyErrorParams {}),
                "only standalone chat sessions support branching",
            ));
        }
        Ok(self.agent_runtime.branch_session(request).await?)
    }

    /// Checks whether a branch point needs non-rollback workspace confirmation.
    pub async fn check_branch_risk(
        &self,
        request: CheckSessionBranchRiskRequest,
    ) -> Result<CheckSessionBranchRiskResponse, BackendError> {
        let session_id = ora_domain::SessionId::new(request.session_id.clone());
        let owner = self
            .repository
            .session_owner(&session_id)
            .map_err(|error| {
                BackendError::internal("failed to inspect session ownership", error)
            })?;
        if owner != SessionOwner::Standalone {
            return Err(BackendError::new(
                crate::error::ErrorClassification::InvalidRequest,
                PublicError::SessionBranchNotAllowed(EmptyErrorParams {}),
                "only standalone chat sessions support branching",
            ));
        }
        Ok(self
            .agent_runtime
            .check_session_branch_risk(request)
            .await?)
    }

    /// Discards a newly created branch only when no prompt has been accepted yet.
    pub async fn discard_unaccepted_branch(
        &self,
        request: DiscardUnacceptedBranchRequest,
    ) -> Result<DiscardUnacceptedBranchResponse, BackendError> {
        self.ensure_managed_removal_safe(&request.session_id)?;
        Ok(self
            .agent_runtime
            .discard_unaccepted_branch(request)
            .await?)
    }
}
