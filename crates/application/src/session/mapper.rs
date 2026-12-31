use ora_contracts::{
    Session as ContractSession, SessionForkKind as ContractForkKind,
    SessionForkMode as ContractForkMode, SessionHistoryState as ContractSessionHistoryState,
    SessionMcpSelection as ContractSessionMcpSelection, SessionSourceRange as ContractSourceRange,
    SessionStatus as ContractSessionStatus,
};
use ora_domain::{
    HistoryState as DomainHistoryState, Session as DomainSession,
    SessionForkKind as DomainForkKind, SessionForkMode as DomainForkMode, SessionMcpSelection,
    SessionStatus as DomainSessionStatus,
};

/// Maps a domain session into the app-facing contract shape.
pub(crate) fn map_session(session: DomainSession) -> ContractSession {
    let lineage = session.lineage.as_ref();
    ContractSession {
        id: session.id.to_string(),
        workspace_id: session.workspace_id.to_string(),
        title: session.title.map(|title| title.as_str().to_owned()),
        agent_ref: session.agent_ref.into(),
        status: map_session_status(session.status),
        history_state: map_history_state(session.history_state),
        mcp_selection: map_mcp_selection(session.mcp_selection),
        fork_turn: lineage.and_then(|l| l.fork_turn),
        entry_id: session.entry_id,
        edited_from_id: session.edited_from_id,
        branch_number: session.branch_number,
        edit_accepted: session.edit_accepted,
        manual_title: session.manual_title,
        root_session_id: lineage.map(|lineage| lineage.root_session_id.clone()),
        parent_session_id: lineage.map(|lineage| lineage.parent_session_id.clone()),
        fork_from_seq: lineage.map(|lineage| lineage.fork_from_seq),
        cutoff_seq: lineage.map(|lineage| lineage.cutoff_seq),
        fork_mode: lineage.map(|lineage| map_fork_mode(lineage.fork_mode)),
        fork_kind: lineage.map(|lineage| map_fork_kind(lineage.fork_kind)),
        source_ranges: lineage
            .map(|lineage| {
                lineage
                    .source_ranges
                    .iter()
                    .map(|range| ContractSourceRange {
                        source_session_id: range.source_session_id.clone(),
                        start_seq: range.start_seq,
                        end_seq: range.end_seq,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Translates the internal fork mode into the transport-facing enum.
fn map_fork_mode(mode: DomainForkMode) -> ContractForkMode {
    match mode {
        DomainForkMode::TranscriptRebuild => ContractForkMode::TranscriptRebuild,
        DomainForkMode::NativeFork => ContractForkMode::NativeFork,
    }
}

/// Translates the internal fork kind into the transport-facing enum.
fn map_fork_kind(kind: DomainForkKind) -> ContractForkKind {
    match kind {
        DomainForkKind::Edit => ContractForkKind::Edit,
        DomainForkKind::AfterTurn => ContractForkKind::AfterTurn,
    }
}

/// Projects the persisted MCP authorization as canonical plugin IDs only.
fn map_mcp_selection(selection: SessionMcpSelection) -> ContractSessionMcpSelection {
    match selection {
        SessionMcpSelection::Automatic => ContractSessionMcpSelection::Automatic,
        SessionMcpSelection::Explicit(ids) => ContractSessionMcpSelection::Explicit(
            ids.iter().map(ora_domain::PluginId::canonical).collect(),
        ),
    }
}

/// Translates whether the session's history can still be extended.
fn map_history_state(history_state: DomainHistoryState) -> ContractSessionHistoryState {
    match history_state {
        DomainHistoryState::Writable => ContractSessionHistoryState::Writable,
        DomainHistoryState::Degraded { reason } => ContractSessionHistoryState::Degraded { reason },
    }
}

/// Translates the internal session status into the transport-facing enum.
fn map_session_status(status: DomainSessionStatus) -> ContractSessionStatus {
    match status {
        DomainSessionStatus::Running => ContractSessionStatus::Running,
        DomainSessionStatus::Stopped => ContractSessionStatus::Stopped,
    }
}
