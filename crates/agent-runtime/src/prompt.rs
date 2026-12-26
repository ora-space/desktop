//! Admission of prompt turns onto a session's actor.
//!
//! Validation and the recorded shape of a user turn are decided here, before the actor sees the
//! command, so a prompt that could never run fails as a rejected send rather than as a turn.

use super::*;
use crate::AgentRuntimeHost;

/// Supplies host-only instructions for a single provider send, including automatic resends.
pub type AttemptInstruction = Box<dyn Fn() -> ContentBlock + Send + Sync>;

enum PromptSource<'a> {
    Ordinary,
    WorkflowOpening(&'a ora_domain::WorkflowRunId, WorkflowRecovery),
    WorkflowFollowUp { allow_rebuild: bool },
}

pub(crate) const RECOVERY_KEY: &str = "ora/workflowRecovery";

/// Only a qualifying workflow opening turn may delegate a continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowRecovery {
    NotApplicable,
    Forbidden,
    Allowed,
}

impl WorkflowRecovery {
    /// Only the original physical send can spend the opening turn's grant.
    pub(crate) fn apply(
        self,
        request: &mut agent_client_protocol_schema::v1::PromptRequest,
        replayed: bool,
    ) {
        if self != Self::NotApplicable {
            request.meta.get_or_insert_with(Default::default).insert(
                RECOVERY_KEY.to_owned(),
                serde_json::Value::Bool(self == Self::Allowed && !replayed),
            );
        }
    }
}

/// What Ora records as the user turn of one prompt.
pub(crate) struct RecordedTurn {
    pub(crate) workflow: bool,
    pub(crate) allow_rebuild: bool,
    pub(crate) workflow_recovery: WorkflowRecovery,
    /// The blocks to record when they differ from the prompt the agent receives.
    pub(crate) blocks: Option<Vec<ContentBlock>>,
    /// The host's identity for this user message, written as the ACP `messageId` of every
    /// recorded user block so the file itself says which turn a message was.
    pub(crate) message_id: Option<MessageId>,
    pub(crate) attempt_instruction: Option<AttemptInstruction>,
    pub(crate) reservation: Option<Arc<dyn crate::PromptReservation>>,
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Starts one structured ACP prompt stream after validating the public payload limit.
    pub async fn prompt_session(
        &self,
        request: PromptSessionRequest,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            /*message_id*/ None,
            PromptInactivityPolicy::Timeout,
            None,
            None,
            PromptSource::Ordinary,
        )
        .await
    }

    /// Starts one prompt with the host's turn-local response to inactivity.
    ///
    /// The policy is separate from the public request so only the owning host can opt a workflow
    /// turn into waiting; callers of the ordinary session API keep the default watchdog.
    pub async fn prompt_session_with_inactivity_policy(
        &self,
        request: PromptSessionRequest,
        inactivity_policy: PromptInactivityPolicy,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.prompt_session_with_attempt_instruction(request, inactivity_policy, None)
            .await
    }

    /// Starts a prompt with a fresh, unrecorded host capability for each provider send.
    pub async fn prompt_session_with_attempt_instruction(
        &self,
        request: PromptSessionRequest,
        inactivity_policy: PromptInactivityPolicy,
        instruction: Option<AttemptInstruction>,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            /*message_id*/ None,
            inactivity_policy,
            None,
            instruction,
            PromptSource::Ordinary,
        )
        .await
    }

    /// A human message in a workflow still belongs to that workflow's single-send policy.
    pub async fn prompt_workflow_follow_up(
        &self,
        request: PromptSessionRequest,
        inactivity_policy: PromptInactivityPolicy,
        instruction: Option<AttemptInstruction>,
        allow_rebuild: bool,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            None,
            inactivity_policy,
            None,
            instruction,
            PromptSource::WorkflowFollowUp { allow_rebuild },
        )
        .await
    }

    /// Admits a workflow's owning prompt only after the host commits its attempt binding.
    pub async fn prompt_workflow_session_with_admission(
        &self,
        request: PromptSessionRequest,
        workflow_owner: &ora_domain::WorkflowRunId,
        workflow_recovery: WorkflowRecovery,
        inactivity_policy: PromptInactivityPolicy,
        instruction: Option<AttemptInstruction>,
        commit: impl FnOnce() -> Result<(), RuntimeError> + Send + Sync + 'static,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            /*message_id*/ None,
            inactivity_policy,
            Some(Box::new(commit)),
            instruction,
            PromptSource::WorkflowOpening(workflow_owner, workflow_recovery),
        )
        .await
    }

    /// Starts a prompt whose recorded user message carries the host's identity for it.
    ///
    /// A host that tracks turns by its own identifiers, such as a Node relaying Cloud user turns,
    /// uses this so the history file names the turn each user message belongs to.
    pub async fn prompt_session_as_message(
        &self,
        request: PromptSessionRequest,
        message_id: MessageId,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            Some(message_id),
            PromptInactivityPolicy::Timeout,
            None,
            None,
            PromptSource::Ordinary,
        )
        .await
    }

    /// Commits host admission after ACP/MCP readiness, before recording or sending any prompt.
    /// A failed commit rejects the send without running the turn. The callback must be short and
    /// synchronous; it runs on the serialized session actor and is invoked at most once.
    pub async fn prompt_session_with_admission(
        &self,
        request: PromptSessionRequest,
        message_id: MessageId,
        commit: impl FnOnce() -> Result<(), RuntimeError> + Send + Sync + 'static,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        self.send_prompt(
            request,
            Some(message_id),
            PromptInactivityPolicy::Timeout,
            Some(Box::new(commit)),
            None,
            PromptSource::Ordinary,
        )
        .await
    }

    /// Validates and admits one prompt on its session's actor.
    async fn send_prompt(
        &self,
        request: PromptSessionRequest,
        message_id: Option<MessageId>,
        inactivity_policy: PromptInactivityPolicy,
        commit_admission: Option<Box<dyn FnOnce() -> Result<(), RuntimeError> + Send + Sync>>,
        attempt_instruction: Option<AttemptInstruction>,
        source: PromptSource<'_>,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        // Resolving a pick takes the host's Skill catalog, so one that gets here would be lost.
        if !request.selected_skills.is_empty() {
            return Err(RuntimeError::new(
                ErrorClassification::InvalidRequest,
                PublicError::InvalidRequest(EmptyErrorParams {}),
                "picked skills must be resolved before the prompt reaches the agent runtime",
            ));
        }
        let prompt = request.prompt;
        let mut record_prompt = RecordedTurn {
            allow_rebuild: matches!(
                source,
                PromptSource::Ordinary
                    | PromptSource::WorkflowFollowUp {
                        allow_rebuild: true
                    }
            ),
            workflow: !matches!(source, PromptSource::Ordinary),
            workflow_recovery: match source {
                PromptSource::WorkflowOpening(_, recovery) => recovery,
                _ => WorkflowRecovery::NotApplicable,
            },
            blocks: request.record_prompt,
            message_id,
            attempt_instruction,
            reservation: None,
        };
        let model = request.model;
        if prompt.is_empty()
            || prompt.iter().all(|content| {
                matches!(content, ContentBlock::Text(text) if text.text.trim().is_empty())
            })
        {
            return Err(RuntimeError::new(
                ErrorClassification::InvalidRequest,
                PublicError::PromptEmpty(EmptyErrorParams {}),
                "prompt must contain text or media",
            ));
        }
        let prompt_bytes = serde_json::to_vec(&prompt)
            .map_err(|error| RuntimeError::internal("failed to encode prompt", error))?
            .len();
        if prompt_bytes > MAX_PROMPT_BYTES {
            return Err(RuntimeError::new(
                ErrorClassification::InvalidRequest,
                PublicError::PromptTooLarge(EmptyErrorParams {}),
                "prompt exceeds 16 MiB",
            ));
        }
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        // Lifecycle status is not a precondition: a session that has only been read holds no
        // provider, and acquiring one is part of sending rather than something the caller has to
        // arrange first. The actor attaches, and reports its own failure if it cannot.
        //
        // A session whose history stopped recording refuses new turns rather than
        // producing conversation that would never be part of the record.
        if let HistoryState::Degraded { .. } = session.history_state {
            return Err(history_degraded());
        }
        // CodeAgent treats an absent flag as ordinary chat. A human workflow turn
        // must not inherit chat recovery, even if the host may rebuild a stale session.
        if matches!(source, PromptSource::WorkflowFollowUp { .. })
            && session.agent_ref.as_str() == "official/ora-space.codeagent"
        {
            record_prompt.workflow_recovery = WorkflowRecovery::Forbidden;
        }
        record_prompt.reservation = self.inner.directory.admit_prompt(
            &session,
            match source {
                PromptSource::WorkflowOpening(owner, _) => Some(owner),
                _ => None,
            },
        )?;
        let handle = self.actor_for(session)?;
        if let Some(reservation) = &record_prompt.reservation {
            let physical =
                ora_utils::path::PhysicalDirectory::open(&handle.cwd).map_err(|error| {
                    RuntimeError::internal("cannot verify existing session cwd", error)
                })?;
            if handle.physical_cwd.as_ref() != Some(&physical) {
                return Err(RuntimeError::internal(
                    "existing session cwd changed",
                    std::io::Error::other("reopen the session before sending a new prompt"),
                ));
            }
            reservation.verify_cwd(&handle.cwd)?;
        }
        let operation_id = self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed);
        let (events_sender, events) = mpsc::channel(CONTRACT_QUEUE_CAPACITY);
        let (accepted_sender, accepted) = oneshot::channel();
        // Created here so the owner of this turn holds the same report the actor writes its end
        // cause into; the stream exposes it for consumers that classify the turn after it settled.
        let end_report = PromptEndReport::new();
        handle
            .commands
            .send(RuntimeCommand::Prompt {
                operation_id,
                prompt,
                record_prompt,
                commit_admission,
                inactivity_policy,
                model,
                end_report: end_report.clone(),
                events: events_sender,
                accepted: accepted_sender,
            })
            .map_err(runtime_unavailable_with)?;
        accepted.await.map_err(runtime_unavailable_with)??;
        Ok(
            SessionEventStream::new(events, handle.commands, operation_id)
                .with_end_report(end_report),
        )
    }
}
