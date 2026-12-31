//! Admission of prompt turns onto a session's actor.
//!
//! Validation and the recorded shape of a user turn are decided here, before the actor sees the
//! command, so a prompt that could never run fails as a rejected send rather than as a turn.

use super::*;
use crate::AgentRuntimeHost;
use crate::host_tools::TurnOrigin;

/// Supplies host-only instructions for a single provider send, including automatic resends.
pub type AttemptInstruction = Box<dyn Fn() -> ContentBlock + Send + Sync>;

/// Evidence carried across an idle close. Cancellation can race even a
/// manager holding lifecycle, so the actor checks it again before attaching.
pub(crate) struct ParkedAdmission {
    epoch: Arc<AtomicU64>,
    observed: u64,
    identity: routing::ChannelIdentity,
}

/// Reports pre-admission cancellation so chat can end the send without retrying.
pub(super) fn cancelled_before_admission() -> RuntimeError {
    RuntimeError::new(
        ErrorClassification::Conflict,
        PublicError::PromptCancelled(EmptyErrorParams {}),
        "prompt cancelled before admission",
    )
}

impl ParkedAdmission {
    /// A fresh send after stop or cancel observes a new epoch and remains eligible.
    pub(crate) fn check_epoch(&self) -> Result<(), RuntimeError> {
        if self.epoch.load(Ordering::Acquire) != self.observed {
            return Err(cancelled_before_admission());
        }
        Ok(())
    }

    /// Workspace admission can take long enough for the process to be replaced.
    pub(crate) fn validate<H: AgentRuntimeHost>(
        &self,
        connections: &ConnectionSupervisors<H>,
        agent: &AgentRef,
    ) -> Result<(), RuntimeError> {
        self.check_epoch()?;
        connections
            .for_agent(agent)?
            .ensure_identity_current(&self.identity)
    }
}

enum PromptSource<'a> {
    Ordinary,
    /// Nobody sent a message: the turn exists for the news of the host.
    Host,
    WorkflowOpening(&'a ora_domain::WorkflowRunId),
    WorkflowFollowUp {
        allow_rebuild: bool,
    },
}

/// What Ora records as the user turn of one prompt.
pub(crate) struct RecordedTurn {
    pub(crate) queued: bool,
    /// First delivery token is host state only: never send it to ACP or record it in history.
    pub(crate) managed_intent_id: Option<String>,
    /// A named first-send choice must still be confirmed after provider attachment.
    pub(crate) managed_model: Option<Box<str>>,
    pub(crate) workflow: bool,
    pub(crate) allow_rebuild: bool,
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
            // Preserve human provenance even if the opening turn becomes unreadable.
            // This host ID is recorded on every block, never sent to the provider.
            Some(MessageId::new(format!(
                "ora:workflow-follow-up:{}",
                uuid::Uuid::new_v4()
            ))),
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
            PromptSource::WorkflowOpening(workflow_owner),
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
            queued: false,
            managed_intent_id: None,
            session_id: session_id.to_string(),
            prompt: Vec::new(),
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        };
        self.send_prompt(
            request,
            /*message_id*/ None,
            PromptInactivityPolicy::Timeout,
            Some(Box::new(commit)),
            None,
            PromptSource::Host,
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
        let origin = match source {
            PromptSource::Host => TurnOrigin::Host,
            _ => TurnOrigin::Message,
        };
        let record_prompt = RecordedTurn {
            managed_model: request
                .managed_intent_id
                .as_ref()
                .and(request.model.as_deref())
                .map(Box::from),
            managed_intent_id: request.managed_intent_id,
            queued: request.queued,
            allow_rebuild: !request.queued
                && matches!(
                    source,
                    PromptSource::Ordinary
                        | PromptSource::Host
                        | PromptSource::WorkflowFollowUp {
                            allow_rebuild: true
                        }
                ),
            workflow: !matches!(source, PromptSource::Ordinary | PromptSource::Host),
            blocks: request.record_prompt,
            // The sender's own number for its message, or a new one.
            message_id: message_id
                .or_else(|| request.message_id.as_deref().map(MessageId::new))
                .unwrap_or_else(|| MessageId::new(uuid::Uuid::new_v4().to_string())),
            attempt_instruction,
            reservation: None,
            origin,
        };
        let model = request.model;
        let is_empty = prompt.iter().all(
            |content| matches!(content, ContentBlock::Text(text) if text.text.trim().is_empty()),
        );
        if is_empty && origin == TurnOrigin::Message {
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
        let operation_id = self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed);
        let (events_sender, events) = mpsc::channel(CONTRACT_QUEUE_CAPACITY);
        // Created here so the owner of this turn holds the same report the actor writes its end
        // cause into; the stream exposes it for consumers that classify the turn after it settled.
        let (end_report, deferred) = PromptEndReport::for_owner();
        let mut send = command::PromptCommand {
            resumed: None,
            operation_id,
            prompt,
            record_prompt,
            commit_admission,
            inactivity_policy,
            model,
            end_report: end_report.clone(),
            events: events_sender,
        };
        let handle = loop {
            let lifecycle = self.inner.lifecycle.lock().await;
            let handle = self.prepare_prompt(
                &request.session_id,
                &source,
                &mut send.record_prompt,
                send.resumed.as_ref(),
            )?;
            // Snapshot before the first dispatch, never after the actor returned
            // the request: cancellation may already be queued behind it.
            let observed = send.resumed.as_ref().map_or_else(
                || handle.admission_epoch.load(Ordering::Acquire),
                |prior| prior.observed,
            );
            let (accepted, response) = oneshot::channel();
            handle
                .commands
                .send(RuntimeCommand::Prompt {
                    request: send,
                    accepted,
                })
                .map_err(runtime_unavailable_with)?;
            match response.await.map_err(runtime_unavailable_with)?? {
                command::PromptAdmission::Accepted => break handle,
                command::PromptAdmission::Parked { request, closed } => {
                    // No admission has committed. Release both the host reservation
                    // and lifecycle until this registration's own close settles.
                    send = *request;
                    send.record_prompt.reservation = None;
                    let epoch = Arc::clone(&handle.admission_epoch);
                    drop(handle);
                    drop(lifecycle);
                    send.resumed = Some(ParkedAdmission {
                        epoch,
                        observed,
                        identity: closed.await.map_err(runtime_unavailable_with)??,
                    });
                }
            }
        };
        Ok(
            SessionEventStream::new(events, handle.commands, operation_id)
                .with_end_report(end_report, deferred),
        )
    }

    /// Reserve the current workspace under lifecycle. Only a fresh request may
    /// restore an actor. A resumed request must still belong to the original one.
    fn prepare_prompt(
        &self,
        session_id: &str,
        source: &PromptSource<'_>,
        record_prompt: &mut RecordedTurn,
        previous: Option<&ParkedAdmission>,
    ) -> Result<RuntimeActorHandle, RuntimeError> {
        let session = self.find_session(session_id)?;
        // Lifecycle status is not a precondition: a session that has only been read holds no
        // provider, and acquiring one is part of sending rather than something the caller has to
        // arrange first. The actor attaches, and reports its own failure if it cannot.
        //
        // A session whose history stopped recording refuses new turns rather than
        // producing conversation that would never be part of the record.
        if let HistoryState::Degraded { .. } = session.history_state {
            return Err(history_degraded());
        }
        let resumed = if let Some(prior) = previous {
            // A switch can keep the Ora ID and a replacement supervisor can
            // reuse a generation number. Neither may inherit a waiting send.
            let current = self
                .lookup_actor(&session.id)?
                .ok_or_else(runtime_unavailable)?;
            if !Arc::ptr_eq(&current.admission_epoch, &prior.epoch) {
                return Err(runtime_unavailable());
            }
            prior.validate(&self.inner.connections, &session.agent_ref)?;
            Some(current)
        } else {
            None
        };
        record_prompt.reservation = self.inner.directory.admit_prompt(
            &session,
            match source {
                PromptSource::WorkflowOpening(owner) => Some(*owner),
                _ => None,
            },
        )?;
        let handle = match resumed {
            Some(handle) => handle,
            None => self.actor_for(session)?,
        };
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
        Ok(handle)
    }
}
