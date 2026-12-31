//! Prepare skill context before recording the turn. Only commit it after ACP admission.
use super::*;
use crate::skill_catalog::SkillCatalogInjection;

pub(super) struct Prepared {
    pub(super) blocks: Vec<ContentBlock>,
    pub(super) title_skills: Vec<String>,
    pub(super) catalog_commit: Option<Option<SkillCatalogInjection>>,
}
impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// `place` puts the catalog text into the message; the caller knows what else goes there.
    pub(super) fn prepare_prompt_skills(
        &self,
        blocks: Vec<ContentBlock>,
        prefix_len: usize,
        place: impl Fn(Vec<ContentBlock>, String) -> Vec<ContentBlock>,
    ) -> Prepared {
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
                    Some(injection) => place(blocks, injection.block_text.clone()),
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

        Prepared {
            blocks,
            title_skills,
            catalog_commit,
        }
    }
    pub(super) fn commit_prompt_skills(
        &mut self,
        catalog_commit: Option<Option<SkillCatalogInjection>>,
    ) {
        // Commit announced skill paths only once the ACP request is accepted on the wire:
        // any failure before admission or send leaves the next prompt free to re-emit.
        // A catalog read error skips both injection and commit so the next turn retries
        // against the previous announced baseline. An initial turn with a readable empty
        // catalog records the empty announced set (ADR D3) so a skill installed later
        // arrives as an incremental update rather than full.
        if let Some(skill_injection) = catalog_commit {
            if let Some(injection) = skill_injection {
                self.announced_skills = Some(injection.next_announced);
            } else {
                self.announced_skills.get_or_insert_with(Default::default);
            }
        }
    }
}
