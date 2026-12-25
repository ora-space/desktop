//! Admission of prompt turns onto a session's actor.
//!
//! Validation and the recorded shape of a user turn are decided here, before the actor sees the
//! command, so a prompt that could never run fails as a rejected send rather than as a turn.

use super::*;
use crate::AgentRuntimeHost;
use crate::host_tools::TurnOrigin;

/// Supplies host-only instructions for a single provider send, including automatic resends.
pub type AttemptInstruction = Box<dyn Fn() -> ContentBlock + Send + Sync>;

/// What Ora records as the user turn of one prompt.
pub(crate) struct RecordedTurn {
    /// The blocks to record when they differ from the prompt the agent receives.
    pub(crate) blocks: Option<Vec<ContentBlock>>,
    /// The number of this turn, written as the ACP `messageId` of every recorded user block. The
    /// record alone then says where a turn begins, also after one that Ora did not live to end, and
    /// whoever sent the message recognizes it there.
    pub(crate) message_id: MessageId,
    pub(crate) attempt_instruction: Option<AttemptInstruction>,
    pub(crate) reservation: Option<Arc<dyn crate::PromptReservation>>,
    pub(crate) origin: TurnOrigin,
}

impl RecordedTurn {
    /// A turn whose message is recorded under the sender's number, or a new one.
    fn of_message(
        message_id: Option<MessageId>,
        attempt_instruction: Option<AttemptInstruction>,
    ) -> Self {
        Self {
            blocks: None,
            message_id: message_id
                .unwrap_or_else(|| MessageId::new(uuid::Uuid::new_v4().to_string())),
            attempt_instruction,
            reservation: None,
            origin: TurnOrigin::Message,
        }
    }

    /// A turn without a message, for the news of the host.
    fn of_host() -> Self {
        Self {
            origin: TurnOrigin::Host,
            ..Self::of_message(/*message_id*/ None, /*attempt_instruction*/ None)
        }
    }
}

/// The number the sender gave its message.
fn message_id(request: &PromptSessionRequest) -> Option<MessageId> {
    request.message_id.as_deref().map(MessageId::new)
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    /// Starts one structured ACP prompt stream after validating the public payload limit.
    pub async fn prompt_session(
        &self,
        request: PromptSessionRequest,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        let message_id = message_id(&request);
        self.send_prompt(
            request,
            RecordedTurn::of_message(message_id, /*attempt_instruction*/ None),
            PromptInactivityPolicy::Timeout,
            /*commit_admission*/ None,
            /*workflow_owner*/ None,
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
        let message_id = message_id(&request);
        self.send_prompt(
            request,
            RecordedTurn::of_message(message_id, instruction),
            inactivity_policy,
            /*commit_admission*/ None,
            /*workflow_owner*/ None,
        )
        .await
    }

    /// Admits a workflow's owning prompt only after the host commits its attempt binding.
    pub async fn prompt_workflow_session_with_admission(
        &self,
        request: PromptSessionRequest,
        workflow_owner: &ora_domain::WorkflowRunId,
        inactivity_policy: PromptInactivityPolicy,
        instruction: Option<AttemptInstruction>,
        commit: impl FnOnce() -> Result<(), RuntimeError> + Send + Sync + 'static,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        let message_id = message_id(&request);
        self.send_prompt(
            request,
            RecordedTurn::of_message(message_id, instruction),
            inactivity_policy,
            Some(Box::new(commit)),
            Some(workflow_owner),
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
            RecordedTurn::of_message(Some(message_id), /*attempt_instruction*/ None),
            PromptInactivityPolicy::Timeout,
            /*commit_admission*/ None,
            /*workflow_owner*/ None,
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
            RecordedTurn::of_message(Some(message_id), /*attempt_instruction*/ None),
            PromptInactivityPolicy::Timeout,
            Some(Box::new(commit)),
            /*workflow_owner*/ None,
        )
        .await
    }

    /// Starts a turn that nobody sent a message for, so that the agent gets the host's news.
    ///
    /// `commit` runs like that of [`Self::prompt_session_with_admission`] and is the last moment
    /// to give up. The turn fails if [`HostTools::news`](crate::HostTools::news) has nothing.
    pub async fn continue_session(
        &self,
        session_id: &SessionId,
        commit: impl FnOnce() -> Result<(), RuntimeError> + Send + Sync + 'static,
    ) -> Result<SessionEventStream<PromptSessionEvent>, RuntimeError> {
        let request = PromptSessionRequest {
            message_id: None,
            session_id: session_id.to_string(),
            prompt: Vec::new(),
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        };
        self.send_prompt(
            request,
            RecordedTurn::of_host(),
            PromptInactivityPolicy::Timeout,
            Some(Box::new(commit)),
            /*workflow_owner*/ None,
        )
        .await
    }

    /// Validates and admits one prompt on its session's actor.
    async fn send_prompt(
        &self,
        request: PromptSessionRequest,
        mut record_prompt: RecordedTurn,
        inactivity_policy: PromptInactivityPolicy,
        commit_admission: Option<Box<dyn FnOnce() -> Result<(), RuntimeError> + Send + Sync>>,
        workflow_owner: Option<&ora_domain::WorkflowRunId>,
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
        record_prompt.blocks = request.record_prompt;
        let model = request.model;
        let is_empty = prompt.iter().all(
            |content| matches!(content, ContentBlock::Text(text) if text.text.trim().is_empty()),
        );
        if is_empty && record_prompt.origin == TurnOrigin::Message {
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
        record_prompt.reservation = self
            .inner
            .directory
            .admit_prompt(&session, workflow_owner)?;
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
