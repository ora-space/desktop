//! Derive version titles and recover acceptance from the snapshot's own history.
use super::{read_parent_history, user_message_blocks_at, user_message_start_seqs};
use agent_client_protocol_schema::v1::ContentBlock;
use ora_domain::{Session, SessionForkKind, SessionLineage, SessionTitle};
use ora_history::SessionHistory;

pub(super) fn title_for_branch(
    parent: &Session,
    history: &SessionHistory,
    cutoff_seq: u32,
    domain_kind: SessionForkKind,
) -> (u32, u32, Option<SessionTitle>) {
    let questions = user_message_start_seqs(history);
    let retained = questions
        .iter()
        .take_while(|seq| **seq < cutoff_seq)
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
    } else if parent_title_turn <= retained && parent.title.is_some() {
        parent.title.clone()
    } else {
        questions
            .first()
            .and_then(|seq| user_message_blocks_at(history, *seq))
            .and_then(|blocks| visible_title(&blocks, &[]))
    };

    (fork_turn, title_turn, inherited_title)
}

pub(crate) fn visible_title(
    blocks: &[ContentBlock],
    skills: &[String],
) -> Option<ora_domain::SessionTitle> {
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
        .filter(|part| {
            !part
                .strip_prefix('$')
                .is_some_and(|name| skills.iter().any(|skill| skill == name))
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect::<String>();
    ora_domain::SessionTitle::parse(&title).ok()
}

/// An accepted image-only prompt has no display title.
pub(super) struct AcceptedEdit {
    pub title: Option<SessionTitle>,
}
pub(super) fn recovered_title(root: &std::path::Path, session: &Session) -> Option<AcceptedEdit> {
    // A legacy user record alone cannot distinguish a rejected send from
    // a delivered one. Only evidence after this snapshot's own question counts.
    if let Ok(history) = read_parent_history(root, session) {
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
                            agent_client_protocol_schema::v1::SessionUpdate::AgentMessageChunk(_)
                        ),
                        _ => false,
                    }
            });
            if delivered {
                let title =
                    user_message_blocks_at(&history, seq).and_then(|b| visible_title(&b, &[]));

                return Some(AcceptedEdit { title });
            }
        }
    }
    None
}

impl<H: crate::AgentRuntimeHost> crate::RuntimeActor<H> {
    pub(crate) fn accept_branch_version(
        &mut self,
        recorded: &[ContentBlock],
        title_skills: &[String],
    ) {
        use crate::host::{RuntimeEvents, SessionStore};
        use ora_logging::ora_warn;
        if self.session.lineage.is_some() && self.session.edit_accepted != Some(true) {
            let title = visible_title(recorded, title_skills);
            match self
                .repository
                .accept_version(&self.session, title.as_ref())
            {
                Ok(stored) => {
                    self.session = stored;
                    self.events.session_title_updated(&self.session.id);
                }
                Err(error) => {
                    ora_warn!(session_id=%self.session.id,error=%error,"failed to persist version acceptance")
                }
            }
        }
    }
}
