//! Creates independent branched sessions from an immutable prefix of the opened conversation.

use super::command::{BranchActorState, RuntimeCommand};
use super::handoff::HandoffDebt;
use super::history::{LocalHistoryClock, SessionRecorder};
use super::routing::SessionChannel;
use super::start::{PendingProviderSession, keep_setup_update};
use super::support::{
    contract_session, history_degraded, prompt_too_large, runtime_unavailable,
    runtime_unavailable_with, session_busy,
};
use super::title_acquisition::TitleAcquisition;
use super::{
    ActorSetup, AgentRuntimeHost, AgentRuntimeManager, ErrorClassification, ManagerInner,
    RuntimeError,
};
use crate::config_changes::ask_during_setup;
use crate::host::{SessionSetup, SessionStore};
use crate::model_config::current_model;
use crate::session_setup::LiveMcpState;
use agent_client_protocol_schema::v1::{
    ContentBlock, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigOptionValue, SessionConfigSelectOptions,
    SessionNotification,
};
use ora_contracts::{
    BranchSessionRequest, BranchSessionResponse, BranchSessionWarning,
    DiscardUnacceptedBranchRequest, DiscardUnacceptedBranchResponse, EmptyErrorParams, PublicError,
    SessionForkKind as ContractForkKind,
};
use ora_domain::{
    AuditFields, Session, SessionForkKind, SessionForkMode, SessionHostCapabilities, SessionId,
    SessionLineage, SessionSourceRange, SessionStatus,
};
use ora_history::{
    BranchError, BranchForkKind, HandoffReason, SCHEMA_VERSION, SessionMeta, SourceRange,
    create_branch_snapshot_from_history, resolve_origin_session, user_message_blocks_at,
    user_message_start_seqs, validate_branch_anchor,
};
use ora_logging::{ora_debug, ora_warn};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

struct BranchInflight<H: AgentRuntimeHost> {
    inner: Arc<ManagerInner<H>>,
    session_id: SessionId,
}

impl<H: AgentRuntimeHost> Drop for BranchInflight<H> {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.inner.branch_inflight.lock() {
            inflight.remove(&self.session_id);
        }
    }
}

impl<H: AgentRuntimeHost> AgentRuntimeManager<H> {
    fn begin_branch_inflight(
        &self,
        session_id: &SessionId,
    ) -> Result<BranchInflight<H>, RuntimeError> {
        let mut inflight = self
            .inner
            .branch_inflight
            .lock()
            .map_err(|_| runtime_unavailable())?;
        if !inflight.insert(session_id.clone()) {
            return Err(session_busy());
        }
        Ok(BranchInflight {
            inner: Arc::clone(&self.inner),
            session_id: session_id.clone(),
        })
    }

    /// Creates an independent branch session from an existing standalone session.
    ///
    /// Snapshot copying, provider session creation, and DB persistence are atomic: on any failure
    /// the child history file is removed, the provider session is released, and no session row is
    /// left behind.
    pub async fn branch_session(
        &self,
        request: BranchSessionRequest,
    ) -> Result<BranchSessionResponse, RuntimeError> {
        let parent = self.find_session(&request.session_id)?;
        let unpublished = self
            .inner
            .unpublished_workflow_sessions
            .read()
            .map_err(|_| runtime_unavailable())?
            .contains_key(&parent.id);
        if unpublished {
            return Err(session_branch_not_allowed());
        }
        if let ora_domain::HistoryState::Degraded { .. } = parent.history_state {
            return Err(history_degraded());
        }
        let _inflight = self.begin_branch_inflight(&parent.id)?;
        let domain_kind = domain_fork_kind(request.fork_kind);
        let history_kind = match domain_kind {
            SessionForkKind::Edit => BranchForkKind::Edit,
            SessionForkKind::AfterTurn => BranchForkKind::AfterTurn,
        };
        let history = read_parent_history(&self.inner.sessions_root, &parent)?;
        validate_branch_anchor(&history, request.cutoff_seq, history_kind)
            .map_err(branch_anchor_error)?;
        if domain_kind == SessionForkKind::Edit {
            validate_edit_replacement(&history, &request)?;
        }
        let parent_ranges = history_source_ranges(&parent);
        let _ = resolve_branch_lineage(&parent, &history, &parent_ranges, &request, domain_kind)?;

        let parent_live_options = self.inspect_actor_for_branch(&parent.id).await?;
        let parent_model = parent_live_options
            .as_ref()
            .and_then(|options| current_model(options));
        let parent_mode = parent_live_options
            .as_ref()
            .and_then(|options| mode_value(options));
        let parent_had_mode = parent_mode.is_some();
        let parent_was_live = parent_live_options.is_some();

        let cwd = self.workspace_cwd(&parent.workspace_id)?;
        let session_mcp = self
            .inner
            .session_mcp
            .view_for_session(parent.mcp_selection.clone(), SessionHostCapabilities::None);
        super::start::readiness::wait_before_provider_request(
            &self.inner.connections,
            &parent.agent_ref,
            /*unpublished*/ false,
            /*startup_cancel*/ None,
        )
        .await?;

        let child_id = SessionId::new(uuid::Uuid::new_v4().to_string());
        let model_intent = parent_model.clone();
        let pending = self
            .create_branch_provider_session(
                &child_id,
                &parent.workspace_id,
                &parent.agent_ref,
                &cwd,
                model_intent.as_deref(),
                &session_mcp,
            )
            .await?;
        session_mcp.mcp_loaded(&pending.mcp_revision);

        let PendingProviderSession {
            release,
            agent_session_id,
            mut channel,
            mut config_options,
            available_commands,
            mcp_revision,
            ..
        } = pending;

        let mut warnings = Vec::new();
        let inherited_model = resolve_inherited_model(
            model_intent.as_deref(),
            parent_was_live,
            parent_model.is_some(),
            &config_options,
            &mut warnings,
        );
        inherit_mode(
            parent_mode,
            &mut channel,
            &agent_session_id,
            &mut config_options,
            &mut warnings,
        )
        .await;
        if !parent_was_live
            && !parent_had_mode
            && !warnings.contains(&BranchSessionWarning::ModeNotInherited)
        {
            warnings.push(BranchSessionWarning::ModeNotInherited);
        }
        warnings.push(BranchSessionWarning::SkillReselectRequired);

        let _lifecycle = self.inner.lifecycle.lock().await;
        let current_parent = self.find_session(&request.session_id)?;
        if current_parent.agent_ref != parent.agent_ref
            || current_parent.agent_session_id != parent.agent_session_id
        {
            return Err(session_busy());
        }
        let parent = current_parent;
        // Re-verify idle state and anchor under the lifecycle lock before persisting any snapshot.
        let _ = self.inspect_actor_for_branch(&parent.id).await?;
        let history = read_parent_history(&self.inner.sessions_root, &parent)?;
        validate_branch_anchor(&history, request.cutoff_seq, history_kind)
            .map_err(branch_anchor_error)?;
        if domain_kind == SessionForkKind::Edit {
            validate_edit_replacement(&history, &request)?;
        }
        let parent_ranges = history_source_ranges(&parent);
        let (resolved_root, resolved_parent, resolved_fork_seq) =
            resolve_branch_lineage(&parent, &history, &parent_ranges, &request, domain_kind)?;

        let questions = user_message_start_seqs(&history);
        let retained = questions
            .iter()
            .take_while(|seq| **seq < request.cutoff_seq)
            .count() as u32;
        let explicit = domain_kind == SessionForkKind::AfterTurn;
        let fork_turn = if explicit { retained } else { retained + 1 };
        let parent_title_turn = parent
            .lineage
            .as_ref()
            .and_then(|l| l.title_turn)
            .unwrap_or(1);
        let title_turn = if explicit {
            retained + 1
        } else if parent_title_turn <= fork_turn {
            parent_title_turn
        } else {
            1
        };
        let inherited_title = if explicit {
            None
        } else if let Some(manual) = parent.manual_title.as_deref() {
            ora_domain::SessionTitle::parse(manual).ok()
        } else if title_turn == fork_turn {
            None
        } else if parent_title_turn <= retained {
            parent.title.clone()
        } else {
            questions
                .first()
                .and_then(|seq| user_message_blocks_at(&history, *seq))
                .and_then(|blocks| visible_title(&blocks))
        };
        let now = self.inner.clock.now_timestamp_millis();
        let mut child_session = Session::new(
            child_id.clone(),
            parent.workspace_id.clone(),
            parent.agent_ref.clone(),
            agent_session_id.clone(),
            SessionStatus::Running,
            parent.mcp_selection.clone(),
            AuditFields::new(now, now, false),
        );
        if let Some(title) = inherited_title {
            child_session = child_session.with_title(Some(title));
        }

        let supervisor = self.inner.connections.for_agent(&parent.agent_ref)?;
        let child_meta = SessionMeta {
            schema_version: SCHEMA_VERSION,
            session_id: child_id.to_string(),
            workspace_id: parent.workspace_id.to_string(),
            agent_ref: parent.agent_ref.clone(),
            agent_session_id: agent_session_id.clone(),
            cwd: cwd.clone(),
        };
        let snapshot = create_branch_snapshot_from_history(
            &self.inner.sessions_root,
            &history,
            parent.id.as_ref(),
            &parent_ranges,
            &child_meta,
            request.cutoff_seq,
            LocalHistoryClock,
        )
        .map_err(|error| match error {
            BranchError::Unreadable(reason) => RuntimeError::new(
                ErrorClassification::Internal,
                PublicError::SessionHistoryDegraded(EmptyErrorParams {}),
                reason,
            ),
            other => RuntimeError::new(
                ErrorClassification::Internal,
                PublicError::InternalError(Box::default()),
                other.to_string(),
            ),
        })?;

        let child_ranges: Vec<SessionSourceRange> = snapshot
            .source_ranges
            .iter()
            .map(|range| SessionSourceRange {
                source_session_id: range.source_session_id.clone(),
                start_seq: range.start_seq,
                end_seq: range.end_seq,
            })
            .collect();
        if domain_kind == SessionForkKind::Edit {
            child_session.entry_id = Some(
                parent
                    .entry_id
                    .clone()
                    .unwrap_or_else(|| parent.id.to_string()),
            );
            child_session.edited_from_id = Some(parent.id.to_string());
            child_session.manual_title = parent.manual_title.clone();
            child_session.edit_accepted = Some(false);
        }
        child_session = child_session.with_lineage(SessionLineage {
            fork_turn: Some(fork_turn),
            title_turn: Some(title_turn),
            root_session_id: resolved_root,
            parent_session_id: resolved_parent,
            fork_from_seq: resolved_fork_seq,
            cutoff_seq: request.cutoff_seq,
            fork_mode: SessionForkMode::TranscriptRebuild,
            fork_kind: domain_kind,
            source_ranges: child_ranges,
        });

        let cleanup_snapshot = |session_id: &str| {
            let _ = ora_history::remove_session_history(&self.inner.sessions_root, session_id);
        };
        let recorder_result = SessionRecorder::open(
            &self.inner.sessions_root,
            child_id.as_ref(),
            snapshot.next_seq,
            &child_session.history_state,
            self.inner.events.clone(),
            LocalHistoryClock,
        );
        let recorder = match recorder_result {
            Ok(recorder) => recorder,
            Err(error) => {
                cleanup_snapshot(child_id.as_ref());
                return Err(RuntimeError::internal(
                    "failed to open branch history",
                    error,
                ));
            }
        };

        child_session = match self.inner.store.create_session(child_session) {
            Ok(stored) => stored,
            Err(error) => {
                cleanup_snapshot(child_id.as_ref());
                return Err(RuntimeError::internal(
                    "failed to persist branched session",
                    error,
                ));
            }
        };
        // The row commits this snapshot as visible history; clearing the pending marker keeps
        // startup cleanup from reclaiming it if the database is later restored to an older copy.
        if let Err(error) = ora_history::mark_branch_snapshot_committed(
            &self.inner.sessions_root,
            child_id.as_ref(),
        ) {
            ora_warn!(
                session_id = %child_id,
                error = %error,
                "failed to clear pending branch snapshot marker",
            );
        }

        let handoff = if snapshot.has_prefix {
            HandoffDebt::Recorded(HandoffReason::Branch)
        } else {
            HandoffDebt::Settled
        };
        let title_acquisition = TitleAcquisition::locked();
        if let Err(error) = self.insert_actor(
            child_session.clone(),
            ActorSetup {
                session_mcp,
                cwd,
                connection: supervisor,
                channel: Some(channel),
                recorder,
                handoff,
                prompt_accepted: false,
                title_acquisition,
                live_mcp: LiveMcpState::Active(mcp_revision),
                config_options: config_options.clone(),
            },
        ) {
            let _ = self
                .inner
                .store
                .soft_delete_session(&child_id, self.inner.clock.now_timestamp_millis());
            cleanup_snapshot(child_id.as_ref());
            return Err(error);
        }

        release.commit();
        ora_debug!(
            parent_session_id = %parent.id,
            child_session_id = %child_id,
            cutoff_seq = request.cutoff_seq,
            fork_from_seq = request.fork_from_seq,
            copied_records = snapshot.copied_records,
            "branched session created"
        );
        Ok(BranchSessionResponse {
            session: contract_session(child_session),
            available_commands,
            config_options,
            inherited_model,
            warnings,
        })
    }

    /// Discards a newly created branch only when no prompt was accepted yet.
    ///
    /// A busy actor, an actor that accepted a prompt, or persisted history with activity beyond
    /// the inherited prefix leaves the branch in place so the user can decide what to do.
    pub async fn discard_unaccepted_branch(
        &self,
        request: DiscardUnacceptedBranchRequest,
    ) -> Result<DiscardUnacceptedBranchResponse, RuntimeError> {
        let _lifecycle = self.inner.lifecycle.lock().await;
        let session = self.find_session(&request.session_id)?;
        if session.lineage.is_none() || session.edit_accepted == Some(true) {
            return Ok(DiscardUnacceptedBranchResponse { discarded: false });
        }
        // A legacy user record alone cannot distinguish a rejected send from
        // a delivered one. Only evidence after this snapshot's own question counts.
        if let Ok(history) = read_parent_history(&self.inner.sessions_root, &session) {
            let prefix = session
                .lineage
                .as_ref()
                .map_or(0, SessionLineage::prefix_end_seq);
            if let Some(seq) = user_message_start_seqs(&history)
                .into_iter()
                .find(|seq| *seq > prefix)
            {
                let delivered = history.lines.iter().any(|line| {
                    line.seq > seq
                        && match &line.record {
                            ora_history::HistoryRecord::HandoffDelivered { agent_session_id } => {
                                agent_session_id == &session.agent_session_id
                            }
                            ora_history::HistoryRecord::Update { update, .. } => matches!(
                                update.as_ref(),
                                agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(
                                    _
                                )
                            ),
                            _ => false,
                        }
                });
                if delivered {
                    let title =
                        user_message_blocks_at(&history, seq).and_then(|b| visible_title(&b));
                    self.inner
                        .store
                        .accept_version(&session, title.as_ref())
                        .map_err(|e| RuntimeError::internal("recover edit acceptance", e))?;
                    return Ok(DiscardUnacceptedBranchResponse { discarded: false });
                }
            }
        }
        if session.edit_accepted.is_none() && session.entry_id.is_some() {
            return Ok(DiscardUnacceptedBranchResponse { discarded: false });
        }
        let can_discard = match self.lookup_actor(&session.id)? {
            Some(handle) => {
                let (response, received) = oneshot::channel();
                if handle
                    .commands
                    .send(RuntimeCommand::InspectBranchState { response })
                    .is_err()
                {
                    false
                } else {
                    matches!(
                        received.await.map_err(runtime_unavailable_with),
                        Ok(BranchActorState::Idle {
                            prompt_accepted: false,
                            ..
                        })
                    )
                }
            }
            None => match ora_history::read_session_history(
                &self.inner.sessions_root,
                session.id.as_ref(),
            ) {
                Ok(history) => !has_own_session_activity(&session, &history),
                Err(_) => false,
            },
        };
        if !can_discard {
            return Ok(DiscardUnacceptedBranchResponse { discarded: false });
        }
        if let Some(handle) = self.lookup_actor(&session.id)? {
            self.stop_actor(handle).await?;
        }
        let deleted = self
            .inner
            .store
            .soft_delete_session(&session.id, self.inner.clock.now_timestamp_millis())
            .map_err(|source| {
                RuntimeError::internal("failed to discard unaccepted branch", source)
            })?;
        if !deleted {
            return Ok(DiscardUnacceptedBranchResponse { discarded: false });
        }
        self.actors_write()?.remove(&session.id);
        if let Err(error) =
            ora_history::remove_session_history(&self.inner.sessions_root, session.id.as_ref())
        {
            ora_warn!(
                session_id = %session.id,
                error = %error,
                "failed to remove discarded branch history file",
            );
        }
        Ok(DiscardUnacceptedBranchResponse { discarded: true })
    }

    async fn create_branch_provider_session(
        &self,
        child_id: &SessionId,
        workspace_id: &ora_domain::WorkspaceId,
        agent_ref: &ora_domain::AgentRef,
        cwd: &std::path::Path,
        model: Option<&str>,
        session_mcp: &H::Setup,
    ) -> Result<PendingProviderSession<H>, RuntimeError> {
        let mut attempt = 0u64;
        loop {
            match self
                .create_provider_session(child_id, workspace_id, agent_ref, cwd, model, session_mcp)
                .await
            {
                Ok(pending) => return Ok(pending),
                Err(error) if attempt < 2 && is_transient_branch_start(&error) => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(50 * attempt)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Asks the parent actor whether it is idle and what options it holds.
    async fn inspect_actor_for_branch(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<Vec<SessionConfigOption>>, RuntimeError> {
        let Some(handle) = self.lookup_actor(session_id)? else {
            return Ok(None);
        };
        let (response, received) = oneshot::channel();
        if handle
            .commands
            .send(RuntimeCommand::InspectBranchState { response })
            .is_err()
        {
            return Ok(None);
        }
        match received.await.map_err(runtime_unavailable_with)? {
            BranchActorState::Idle { config_options, .. } => Ok(config_options),
            BranchActorState::Busy => Err(session_busy()),
        }
    }
}

fn read_parent_history(
    root: &std::path::Path,
    parent: &Session,
) -> Result<ora_history::SessionHistory, RuntimeError> {
    let history = ora_history::read_session_history(root, parent.id.as_ref()).map_err(|error| {
        RuntimeError::new(
            ErrorClassification::Internal,
            PublicError::SessionHistoryDegraded(EmptyErrorParams {}),
            format!("parent session history is unreadable: {error}"),
        )
    })?;
    let valid_meta = history.lines.first().is_some_and(|line| {
        line.seq == 0
            && matches!(
                &line.record,
                ora_history::HistoryRecord::Meta(meta)
                    if meta.session_id == parent.id.as_ref()
                        && meta.workspace_id == parent.workspace_id.as_ref()
                        && matches!(meta.schema_version, 1 | SCHEMA_VERSION)
            )
    });
    if !valid_meta {
        return Err(history_degraded());
    }
    Ok(history)
}

/// Reports whether persisted history holds any record beyond a branch's inherited prefix.
fn has_own_session_activity(session: &Session, history: &ora_history::SessionHistory) -> bool {
    let prefix_end = session
        .lineage
        .as_ref()
        .map_or(0, SessionLineage::prefix_end_seq);
    history.lines.iter().any(|line| {
        line.seq > prefix_end
            && !matches!(
                line.record,
                ora_history::HistoryRecord::Meta(_) | ora_history::HistoryRecord::Gap { .. }
            )
    })
}

fn is_transient_branch_start(error: &RuntimeError) -> bool {
    matches!(
        error.public_error(),
        PublicError::AgentRuntimeUnavailable(_)
            | PublicError::AgentStartFailed(_)
            | PublicError::AgentTimedOut(_)
    )
}

fn branch_anchor_error(error: BranchError) -> RuntimeError {
    invalid_request(error.to_string())
}

fn invalid_request(context: impl Into<String>) -> RuntimeError {
    RuntimeError::new(
        ErrorClassification::InvalidRequest,
        PublicError::InvalidRequest(EmptyErrorParams {}),
        context.into(),
    )
}

fn domain_fork_kind(kind: ContractForkKind) -> SessionForkKind {
    match kind {
        ContractForkKind::Edit => SessionForkKind::Edit,
        ContractForkKind::AfterTurn => SessionForkKind::AfterTurn,
    }
}

fn session_branch_not_allowed() -> RuntimeError {
    RuntimeError::new(
        ErrorClassification::InvalidRequest,
        PublicError::SessionBranchNotAllowed(EmptyErrorParams {}),
        "only standalone chat sessions support branching",
    )
}

pub(super) fn visible_title(blocks: &[ContentBlock]) -> Option<ora_domain::SessionTitle> {
    let text = blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    let text = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("📎 "))
        .collect::<Vec<_>>()
        .join(" ");
    let title = text
        .split_whitespace()
        .filter(|part| !part.starts_with('$') || part.len() == 1)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect::<String>();
    ora_domain::SessionTitle::parse(&title).ok()
}

fn validate_edit_replacement(
    history: &ora_history::SessionHistory,
    request: &BranchSessionRequest,
) -> Result<(), RuntimeError> {
    let replacement = request.replacement_prompt.as_ref().ok_or_else(|| {
        RuntimeError::new(
            ErrorClassification::InvalidRequest,
            PublicError::PromptEmpty(EmptyErrorParams {}),
            "edit requires replacement_prompt",
        )
    })?;
    if replacement.is_empty()
        || replacement
            .iter()
            .all(|block| matches!(block, ContentBlock::Text(text) if text.text.trim().is_empty()))
    {
        return Err(RuntimeError::new(
            ErrorClassification::InvalidRequest,
            PublicError::PromptEmpty(EmptyErrorParams {}),
            "replacement prompt must contain text or media",
        ));
    }
    let bytes = serde_json::to_vec(replacement)
        .map_err(|error| RuntimeError::internal("failed to encode replacement prompt", error))?
        .len();
    if bytes > crate::limits::MAX_PROMPT_BYTES {
        return Err(prompt_too_large());
    }
    let original = user_message_blocks_at(history, request.cutoff_seq).unwrap_or_default();
    if original == *replacement {
        return Err(RuntimeError::new(
            ErrorClassification::InvalidRequest,
            PublicError::SessionBranchMessageUnchanged(EmptyErrorParams {}),
            "edited message is unchanged from the original",
        ));
    }
    Ok(())
}

fn history_source_ranges(parent: &Session) -> Vec<SourceRange> {
    parent
        .lineage
        .as_ref()
        .map(|lineage| {
            lineage
                .source_ranges
                .iter()
                .map(|range| SourceRange {
                    source_session_id: range.source_session_id.clone(),
                    start_seq: range.start_seq,
                    end_seq: range.end_seq,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn resolve_branch_lineage(
    parent: &Session,
    history: &ora_history::SessionHistory,
    parent_ranges: &[SourceRange],
    request: &BranchSessionRequest,
    fork_kind: SessionForkKind,
) -> Result<(String, String, u32), RuntimeError> {
    let parent_id = parent.id.as_ref();
    let root = parent
        .lineage
        .as_ref()
        .map(|lineage| lineage.root_session_id.clone())
        .unwrap_or_else(|| parent_id.to_string());
    let cutoff = request.cutoff_seq;
    let prefix_end = parent
        .lineage
        .as_ref()
        .map_or(0, SessionLineage::prefix_end_seq);
    let resolved = match fork_kind {
        SessionForkKind::AfterTurn => {
            let target_seq = cutoff.saturating_sub(1);
            let origin = resolve_origin_session(parent_id, parent_ranges, target_seq).to_string();
            (origin, cutoff)
        }
        SessionForkKind::Edit => {
            let origin = resolve_origin_session(parent_id, parent_ranges, cutoff);
            let collapse = cutoff > prefix_end
                && origin == parent_id
                && parent
                    .lineage
                    .as_ref()
                    .is_some_and(|lineage| lineage.fork_kind == SessionForkKind::Edit)
                && is_first_own_user_message(history, parent_id, parent_ranges, cutoff);
            if collapse && let Some(lineage) = parent.lineage.as_ref() {
                (lineage.parent_session_id.clone(), lineage.fork_from_seq)
            } else {
                (origin.to_string(), cutoff)
            }
        }
    };
    let (parent_session_id, fork_from_seq) = resolved;
    if request.fork_from_seq != fork_from_seq {
        return Err(invalid_request(format!(
            "fork_from_seq {} does not match lineage anchor {fork_from_seq}",
            request.fork_from_seq
        )));
    }
    Ok((root, parent_session_id, fork_from_seq))
}

fn is_first_own_user_message(
    history: &ora_history::SessionHistory,
    parent_id: &str,
    parent_ranges: &[SourceRange],
    edit_seq: u32,
) -> bool {
    if resolve_origin_session(parent_id, parent_ranges, edit_seq) != parent_id {
        return false;
    }
    user_message_start_seqs(history)
        .into_iter()
        .take_while(|seq| *seq < edit_seq)
        .all(|seq| resolve_origin_session(parent_id, parent_ranges, seq) != parent_id)
}

fn mode_value(options: &[SessionConfigOption]) -> Option<(String, String)> {
    let option = options
        .iter()
        .find(|option| matches!(option.category, Some(SessionConfigOptionCategory::Mode)))
        .or_else(|| options.iter().find(|option| option.id.0.as_ref() == "mode"))?;
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    Some((option.id.0.to_string(), select.current_value.0.to_string()))
}

fn offered_mode_config_id(
    options: &[SessionConfigOption],
    parent_mode_id: &str,
    parent_mode_value: &str,
) -> Option<SessionConfigId> {
    let option = options
        .iter()
        .find(|option| {
            option.id.0.as_ref() == parent_mode_id
                && matches!(option.category, Some(SessionConfigOptionCategory::Mode))
        })
        .or_else(|| {
            options
                .iter()
                .find(|option| option.id.0.as_ref() == parent_mode_id)
        })?;
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let offered = match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => values
            .iter()
            .any(|value| value.value.0.as_ref() == parent_mode_value),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .any(|value| value.value.0.as_ref() == parent_mode_value),
        _ => false,
    };
    offered.then(|| option.id.clone())
}

async fn inherit_mode(
    parent_mode: Option<(String, String)>,
    channel: &mut SessionChannel,
    agent_session_id: &str,
    config_options: &mut Vec<SessionConfigOption>,
    warnings: &mut Vec<BranchSessionWarning>,
) {
    let Some((parent_id, parent_value)) = parent_mode else {
        return;
    };
    let Some(config_id) = offered_mode_config_id(config_options, &parent_id, &parent_value) else {
        warnings.push(BranchSessionWarning::ModeNotInherited);
        return;
    };
    let observe = |channel: &mut SessionChannel, notification: SessionNotification| {
        keep_setup_update(channel, notification, config_options);
    };
    match ask_during_setup(
        channel,
        agent_session_id,
        &config_id,
        &SessionConfigOptionValue::value_id(parent_value),
        observe,
    )
    .await
    {
        Ok(updated) => *config_options = updated,
        Err(_) => warnings.push(BranchSessionWarning::ModeNotInherited),
    }
}

fn resolve_inherited_model(
    requested: Option<&str>,
    parent_was_live: bool,
    parent_had_model: bool,
    config_options: &[SessionConfigOption],
    warnings: &mut Vec<BranchSessionWarning>,
) -> Option<String> {
    match requested {
        Some(expected) => {
            let actual = current_model(config_options);
            if actual.as_deref() == Some(expected) {
                Some(expected.to_string())
            } else {
                warnings.push(BranchSessionWarning::ModelNotInherited);
                None
            }
        }
        None => {
            if !parent_was_live || parent_had_model {
                warnings.push(BranchSessionWarning::ModelNotInherited);
            }
            None
        }
    }
}
