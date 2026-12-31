//! Pending permission writes and replies deferred during a finite wait's deadline arbitration.
use crate::connection::AgentAcpClient;
use crate::prompt_liveness::PromptLiveness;
use crate::support::{
    permission_not_pending, runtime_unavailable, runtime_unavailable_with, session_busy,
};
use crate::support::{pick_auto_allow_option, respond_permission, runtime_unavailable_because};
use crate::{
    AgentRuntimeHost, AgentRuntimeManager, RuntimeCommand, RuntimeError, RuntimeEvents,
    SessionStore,
};
use agent_client_protocol_schema::v1::{PermissionOption, PermissionOptionKind};
use agent_client_protocol_schema::v1::{
    RequestId, RequestPermissionOutcome, RequestPermissionResponse,
};
use ora_acp::PermissionRequest;
use ora_contracts::RespondToPermissionRequest;
use ora_contracts::{RespondToPermissionResponse, SessionPermissionRequest};
use ora_domain::SessionId;
use ora_logging::ora_debug;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use tokio::sync::oneshot;
use tokio::time::Instant;

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Mirror live, version-scoped grants into the managed-chat snapshot.
    /// Replacing a binding revokes its grant even when the actor itself survives.
    pub fn managed_auto_allow_sessions(&self) -> Result<Vec<String>, RuntimeError> {
        let actors = self
            .inner
            .actors
            .read()
            .map_err(|_| runtime_unavailable())?;
        let mut sessions = actors
            .iter()
            .filter(|(_, actor)| {
                actor
                    .managed_version
                    .as_ref()
                    .is_some_and(|version| version.auto_allow.load(Ordering::Acquire))
            })
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>();
        sessions.sort_unstable();
        Ok(sessions)
    }

    /// This preference lives only on this version's current actor. Agent switches,
    /// directory replacement, restart and new versions all install a fresh actor.
    pub fn set_managed_auto_allow(
        &self,
        session_id: &str,
        enabled: bool,
        expected_agent_ref: &str,
    ) -> Result<(), RuntimeError> {
        let _guard = self
            .inner
            .lifecycle
            .try_lock()
            .map_err(|_| session_busy())?;
        let session = self.find_session(session_id)?;
        let store = &self.inner.store;
        if session.agent_ref.as_str() != expected_agent_ref
            || !store
                .is_managed_chat(&session.workspace_id)
                .map_err(|e| RuntimeError::internal("verify managed permission owner", e))?
            || (enabled
                && store
                    .managed_binding_stale(&session.id)
                    .map_err(|e| RuntimeError::internal("verify managed permission binding", e))?)
        {
            return Err(permission_not_pending());
        }
        let handle = match self.lookup_actor(&session.id)? {
            Some(handle) => handle,
            None if !enabled => return Ok(()),
            // Detached history replay deliberately does not start an actor. Establish
            // local state on explicit opt-in; provider setup still waits for the next send.
            None => self.actor_for(session)?,
        };
        let mode = handle.managed_version.ok_or_else(runtime_unavailable)?;
        mode.auto_allow.store(enabled, Ordering::Release);
        Ok(())
    }

    /// Routes one opaque permission response to the actor that registered the request.
    pub async fn respond_to_permission(
        &self,
        request: RespondToPermissionRequest,
    ) -> Result<RespondToPermissionResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        let handle = match self.lookup_actor(&session.id)? {
            Some(handle) => handle,
            None if self
                .inner
                .store
                .is_managed_chat(&session.workspace_id)
                .map_err(|e| RuntimeError::internal("check permission owner", e))? =>
            {
                return Err(permission_not_pending());
            }
            None => self.actor_for(session)?,
        };
        let (response_sender, response) = oneshot::channel();
        handle
            .commands
            .send(RuntimeCommand::RespondToPermission {
                request,
                response: response_sender,
            })
            .map_err(runtime_unavailable_with)?;
        response.await.map_err(runtime_unavailable_with)?
    }
}

#[derive(Default)]
pub(super) struct PromptPermissions {
    pub(super) pending: HashMap<String, (RequestId, Vec<String>)>,
    deferred: VecDeque<PermissionRequest>,
}

impl PromptPermissions {
    /// Resume only unanswered requests when a queued progress event renewed the window.
    pub(super) fn take_deferred(&mut self) -> Option<PermissionRequest> {
        while let Some(request) = self.deferred.pop_front() {
            if self.pending.contains_key(&request.request_id.to_string()) {
                return Some(request);
            }
        }
        None
    }

    /// Register before attempting a write so expiry can cancel an unanswered request.
    pub(super) async fn answer(
        &mut self,
        client: &AgentAcpClient,
        session_id: &SessionId,
        permission: PermissionRequest,
        liveness: &mut PromptLiveness,
        boundary_deadline: Option<Instant>,
    ) -> Result<(), RuntimeError> {
        let id = permission.request_id.to_string();
        self.pending.entry(id.clone()).or_insert_with(|| {
            (
                permission.request_id.clone(),
                permission
                    .request
                    .options
                    .iter()
                    .map(|option| option.option_id.to_string())
                    .collect(),
            )
        });
        let deadline = boundary_deadline.or(liveness.wait_deadline());
        if deadline.is_some_and(|end| Instant::now() >= end) {
            self.deferred.push_back(permission);
            return Ok(());
        }
        let Some(option) = pick_auto_allow_option(&permission.request.options) else {
            // The prompt's cancellation path still owns this pending reply.
            self.deferred.push_back(permission);
            return Err(runtime_unavailable_because(
                "permission request offered no allow option",
            ));
        };
        ora_debug!(%session_id, request_id = %id, option_count = permission.request.options.len(), "answering permission request");
        let reply = respond_permission(
            client,
            RespondToPermissionRequest {
                session_id: session_id.to_string(),
                permission_request_id: id,
                option_id: option.option_id.to_string(),
            },
            &mut self.pending,
        );
        if let Some(deadline) = deadline {
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(deadline) => {
                    self.deferred.push_back(permission);
                    return Ok(());
                }
                result = reply => { result?; }
            }
        } else {
            reply.await?;
        }
        liveness.permission_settled(&permission.request.tool_call);
        Ok(())
    }
}

/// ACP ids are provider-controlled and may repeat across bindings or turns. Never
/// expose them as capabilities. Each live prompt owns an independent token map, and
/// keeps the ingress credit until the actual write (dropping it cancels the RPC).
pub(super) struct ManagedRequests<E: RuntimeEvents> {
    events: E,
    session_id: SessionId,
    requests: HashMap<String, PermissionRequest>,
}

fn once(options: &[PermissionOption], kind: PermissionOptionKind) -> Option<&PermissionOption> {
    options.iter().find(|option| {
        option.kind == kind
            && !option.option_id.to_string().is_empty()
            && options
                .iter()
                .filter(|other| other.option_id == option.option_id)
                .count()
                == 1
    })
}

impl<E: RuntimeEvents> ManagedRequests<E> {
    pub(super) fn new(events: E, session_id: SessionId) -> Self {
        Self {
            events,
            session_id,
            requests: HashMap::new(),
        }
    }

    pub(super) fn register(
        &mut self,
        permission: PermissionRequest,
        pending: &mut PromptPermissions,
        liveness: &mut PromptLiveness,
    ) -> SessionPermissionRequest {
        let id = uuid::Uuid::new_v4().to_string();
        let options = once(&permission.request.options, PermissionOptionKind::AllowOnce).cloned();
        let payload = SessionPermissionRequest {
            permission_request_id: id.clone(),
            tool_call: permission.request.tool_call.clone(),
            options: options.into_iter().collect(),
        };
        pending.pending.insert(
            id.clone(),
            (
                permission.request_id.clone(),
                payload
                    .options
                    .iter()
                    .map(|item| item.option_id.to_string())
                    .collect(),
            ),
        );
        self.requests.insert(id, permission);
        liveness.pause_permission();
        payload
    }

    pub(super) fn announce(&self, payload: &SessionPermissionRequest) {
        self.events.managed_permission(
            &self.session_id,
            &payload.permission_request_id,
            Some(payload),
        );
    }

    pub(super) async fn reply(
        &mut self,
        client: &AgentAcpClient,
        request: RespondToPermissionRequest,
        pending: &mut PromptPermissions,
        liveness: &mut PromptLiveness,
        stop: &crate::turn_cancel::TurnCancelState,
    ) -> Result<RespondToPermissionResponse, RuntimeError> {
        let id = request.permission_request_id.clone();
        let Some(permission) = self
            .requests
            .get(&id)
            .filter(|_| request.session_id == self.session_id.as_ref())
        else {
            return Err(crate::support::permission_not_pending());
        };
        let write = async {
            if request.option_id.is_empty() {
                // Explicit refusal should allow the agent to continue without this tool.
                // Never persist a deny decision. Stop and abandonment still cancel the RPC.
                let outcome = once(
                    &permission.request.options,
                    PermissionOptionKind::RejectOnce,
                )
                .map_or(RequestPermissionOutcome::Cancelled, |option| {
                    RequestPermissionOutcome::Selected(
                        agent_client_protocol_schema::v1::SelectedPermissionOutcome::new(
                            option.option_id.clone(),
                        ),
                    )
                });
                client
                    .respond(
                        &permission.request_id,
                        &RequestPermissionResponse::new(outcome),
                    )
                    .await
                    .map_err(crate::support::map_acp_error)?;
                pending.pending.remove(&id);
                Ok(RespondToPermissionResponse {})
            } else {
                respond_permission(client, request, &mut pending.pending).await
            }
        };
        let response = tokio::select! {
            biased;
            () = stop.requested() => return Err(crate::support::permission_not_pending()),
            result = tokio::time::timeout(crate::limits::CANCELLATION_GRACE, write) =>
                result.map_err(|_|runtime_unavailable_because("permission response write timed out"))??,
        };
        liveness.resume_permission(&permission.request.tool_call, self.requests.len() > 1);
        self.requests.remove(&id);
        self.events.managed_permission(&self.session_id, &id, None);
        Ok(response)
    }
}

impl<E: RuntimeEvents> Drop for ManagedRequests<E> {
    fn drop(&mut self) {
        for id in self.requests.keys() {
            self.events.managed_permission(&self.session_id, id, None);
        }
    }
}

/// Release pending requests without cancelling a prompt that already has a terminal result.
pub(super) async fn cancel_pending(
    client: &AgentAcpClient,
    permissions: &HashMap<String, (RequestId, Vec<String>)>,
) {
    for (request_id, _) in permissions.values() {
        let _ = client
            .respond(
                request_id,
                &RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
            )
            .await;
    }
}
