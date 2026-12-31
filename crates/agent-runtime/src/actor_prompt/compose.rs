//! What a message to the agent holds besides the words of its author.

use super::follow::{OwnerDeliveryError, send_owner_update};
use super::*;
use crate::host_tools::HostNews;
use crate::skill_catalog::{SkillCatalogInjection, insert_catalog_block};
use agent_client_protocol_schema::v1::{ContentChunk, MessageId, TextContent};

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Adds what the agent has to know, in the order introduction, Skills, news.
    ///
    /// It goes before the message, except in one that carries the introduction. There the words of
    /// the user come first: agents call a session by the beginning of its first message, and list it
    /// under that name in their own tools as well.
    ///
    /// The Skill catalog in it counts as announced only once the message was sent. It is `None`
    /// if the catalog could not be read. The names of the Skills come last, for a branch that
    /// still has to find its title in this message.
    pub(super) fn complete_message(
        &self,
        blocks: Vec<ContentBlock>,
        prefix_len: usize,
        introduction: Option<String>,
        news: Option<String>,
    ) -> (
        Vec<ContentBlock>,
        Option<Option<SkillCatalogInjection>>,
        Vec<String>,
    ) {
        let end = blocks.len();
        let add = |mut blocks: Vec<ContentBlock>, text: String| {
            if introduction.is_some() {
                blocks.insert(end, ContentBlock::Text(TextContent::new(text)));
                blocks
            } else {
                insert_catalog_block(blocks, text, prefix_len)
            }
        };
        let blocks = match news {
            Some(text) => add(blocks, text),
            None => blocks,
        };
        let mut title_skills = Vec::new();
        let (blocks, catalog_commit) = match self
            .skill_catalog
            .skill_catalog(&self.session.workspace_id)
        {
            Ok(current_skills) => {
                if self.session.lineage.is_some() && self.session.edit_accepted != Some(true) {
                    title_skills = current_skills
                        .entries
                        .iter()
                        .map(|skill| skill.name.clone())
                        .collect();
                }
                let skill_injection = crate::skill_catalog::prepare_skill_catalog_injection(
                    self.announced_skills.as_ref(),
                    &current_skills,
                );
                let blocks = crate::skill_catalog::quote_handoff_skill_mentions(
                    blocks,
                    &current_skills.entries,
                    prefix_len,
                );
                let blocks = match &skill_injection {
                    Some(injection) => add(blocks, injection.block_text.clone()),
                    None => blocks,
                };
                (blocks, Some(skill_injection))
            }
            Err(error) => {
                ora_warn!(
                    session_id = %self.session.id,
                    workspace_id = %self.session.workspace_id,
                    error = %error,
                    "failed to read skill catalog for prompt; skipping catalog injection for this turn",
                );
                (blocks, None)
            }
        };
        let blocks = match introduction.clone() {
            Some(text) => add(blocks, text),
            None => blocks,
        };
        (blocks, catalog_commit, title_skills)
    }

    /// Shows the news in the conversation, where the views have only the message so far. The
    /// error says that the owner of the turn did not get all of it.
    pub(super) fn show_news(
        &self,
        news: Option<&HostNews>,
        message_id: &MessageId,
        followers: &mut SessionFollowers,
        events: &mpsc::Sender<Result<PromptSessionEvent, RuntimeError>>,
    ) -> Result<(), OwnerDeliveryError> {
        let mut delivered = Ok(());
        for block in news.iter().flat_map(|news| &news.recorded) {
            let chunk = SessionUpdate::UserMessageChunk(
                ContentChunk::new(block.clone()).message_id(message_id.clone()),
            );
            followers.send_update(&chunk, /*tool_timing*/ None);
            delivered = delivered.and(send_owner_update(events, chunk, /*tool_timing*/ None));
        }
        delivered
    }
}
