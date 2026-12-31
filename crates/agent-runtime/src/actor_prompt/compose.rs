//! What a message to the agent holds besides the words of its author.

use super::follow::{OwnerDeliveryError, send_owner_update};
use super::*;
use crate::host_tools::HostNews;
use crate::skill_catalog::insert_catalog_block;
use agent_client_protocol_schema::v1::{ContentChunk, MessageId, TextContent};

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Asks what Ora has to tell along with this message and puts it in.
    ///
    /// The news comes back as well, for the conversation to show. `None` means there is nothing
    /// to send: the author wrote no words and Ora has no news.
    pub(super) async fn compose_message(
        &mut self,
        blocks: Vec<ContentBlock>,
        prefix_len: usize,
        wordless: bool,
    ) -> Option<(skills::Prepared, Option<HostNews>)> {
        // Asked before the news: a new context has to hear again what an earlier one knew.
        let introduction = self.host_tools.introduction(&self.session.id).await;
        let news = self.host_tools.news(&self.session.id).await;
        if wordless && news.is_none() {
            return None;
        }
        let text = news.as_ref().map(|news| news.text.clone());
        let composed = self.complete_message(blocks, prefix_len, introduction, text);
        Some((composed, news))
    }

    /// Adds what the agent has to know, in the order introduction, Skills, news.
    ///
    /// It goes before the message, except in one that carries the introduction. There the words of
    /// the user come first: agents call a session by the beginning of its first message, and list it
    /// under that name in their own tools as well.
    ///
    /// The Skill catalog in it counts as announced only once the message was sent. It is `None`
    /// if the catalog could not be read. The names of the Skills come last, for a branch that
    /// still has to find its title in this message.
    fn complete_message(
        &self,
        blocks: Vec<ContentBlock>,
        prefix_len: usize,
        introduction: Option<String>,
        news: Option<String>,
    ) -> skills::Prepared {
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
        let skills::Prepared {
            blocks,
            title_skills,
            catalog_commit,
        } = self.prepare_prompt_skills(blocks, prefix_len, add);
        let blocks = match introduction.clone() {
            Some(text) => add(blocks, text),
            None => blocks,
        };
        skills::Prepared {
            blocks,
            title_skills,
            catalog_commit,
        }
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
