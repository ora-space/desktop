//! Points the agent at the exact Skills a message picked.
//!
//! The text a message carries marks where a Skill was picked as `[skill 1: name]`, but namesake Skills
//! share that name. The pick travels beside it as a catalog ID, and this module turns each ID into the `SKILL.md` path the
//! Skill has right now, so a plugin upgraded since the pick still resolves.
//!
//! In a project on a server the Agent gets the ID itself, for the tool that brings the Skill there.

#[cfg(test)]
mod tests;

use crate::error::{BackendError, ErrorClassification};
use crate::server_skills::examine_for_server;
use crate::skill_catalog::{ResolvedSkill, resolve_exact_skill};
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_contracts::{
    EmptyErrorParams, PromptSessionRequest, PublicError, SelectedSkill,
    SelectedSkillUnavailableParams,
};
use ora_db::SqliteSkillRepository;
use ora_logging::ora_warn;
use ora_remote_tools::{DirectoryError, SKILL_ID_ARGUMENT, Tool};
use std::fmt::Write;
use std::path::Path;

/// How the agent gets at a picked Skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkillsFrom {
    /// It reads them where they are installed.
    ThisComputer,
    /// The project is on a server, so it asks a tool of Ora for them.
    RemoteTool,
}

/// Appends where to get the picked Skills to what the agent receives and records the user's own text.
///
/// A pick that no longer resolves refuses the message: falling back to a namesake would follow
/// instructions the user did not choose. A message without picks reads no Skill state at all.
pub(super) fn point_at_selected_skills(
    mut request: PromptSessionRequest,
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    from: SkillsFrom,
) -> Result<PromptSessionRequest, BackendError> {
    let selected = std::mem::take(&mut request.selected_skills);
    // An empty turn stays empty so prompt validation still rejects it.
    if selected.is_empty() || request.prompt.is_empty() {
        return Ok(request);
    }
    let resolved = selected
        .into_iter()
        .zip(1..)
        .map(|(skill, position)| {
            let place = resolve(&skill, position, skills_root, skill_repository, from)?;
            Ok((skill.name, place))
        })
        .collect::<Result<Vec<_>, BackendError>>()?;
    if !carries_markers(&request.prompt, &resolved) {
        return Err(BackendError::new(
            ErrorClassification::InvalidRequest,
            PublicError::InvalidRequest(EmptyErrorParams {}),
            "the prompt does not mark where its picked skills belong",
        ));
    }
    request
        .record_prompt
        .get_or_insert_with(|| request.prompt.clone());
    request
        .prompt
        .push(ContentBlock::Text(TextContent::new(render(
            &resolved, from,
        ))));
    Ok(request)
}

/// Finds one pick by the rule workflow dispatch uses for a frozen binding, and returns its current
/// `SKILL.md` or its ID for the tool.
///
/// What cannot be used on a server is refused before the message is sent, not when the agent loads it.
/// A package that cannot be read is refused like a missing one, because its contents are what the
/// message relies on. Only a failing catalog query is reported as Ora's own fault.
fn resolve(
    skill: &SelectedSkill,
    position: u32,
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    from: SkillsFrom,
) -> Result<String, BackendError> {
    let resolved = resolve_exact_skill(skills_root, skill_repository, &skill.skill_id)
        .map_err(|error| BackendError::internal("failed to look up a picked skill", error))?;
    match resolved {
        ResolvedSkill::Usable {
            skill: found,
            skill_md_path,
        } => match from {
            SkillsFrom::ThisComputer => Ok(skill_md_path.display().to_string()),
            SkillsFrom::RemoteTool => match examine_for_server(skills_root, &found) {
                Ok(_) => Ok(skill.skill_id.clone()),
                Err(DirectoryError::Unsuited(_)) => Err(unavailable(skill, position)),
                Err(error) => {
                    ora_warn!(
                        skill_id = %skill.skill_id,
                        error = %error,
                        "failed to look through a picked skill for a server; refusing the message",
                    );
                    Err(unavailable(skill, position))
                }
            },
        },
        ResolvedSkill::Unusable => Err(unavailable(skill, position)),
        ResolvedSkill::Unreadable { error, .. } => {
            ora_warn!(
                skill_id = %skill.skill_id,
                error = %error,
                "failed to read a picked skill's package; refusing the message",
            );
            Err(unavailable(skill, position))
        }
    }
}

/// Builds the refusal for one pick, named as the message names it and placed among its namesakes.
fn unavailable(skill: &SelectedSkill, position: u32) -> BackendError {
    BackendError::new(
        ErrorClassification::NotFound,
        PublicError::SelectedSkillUnavailable(SelectedSkillUnavailableParams {
            skill_name: skill.name.clone(),
            position,
        }),
        "a skill picked for this message is no longer usable",
    )
}

/// The marker the composer writes in place of a picked mention (`composer-skill-picks.ts`).
fn marker(position: usize, name: &str) -> String {
    format!("[skill {position}: {name}]")
}

/// Reports whether the prompt holds every pick's marker, in order.
///
/// A path under a marker the text lacks would leave the agent to guess which mention it belongs to.
fn carries_markers(prompt: &[ContentBlock], skills: &[(String, String)]) -> bool {
    let text = prompt
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut rest = text.as_str();
    skills.iter().zip(1..).all(|((name, _), position)| {
        match rest.split_once(&marker(position, name)) {
            Some((_, after)) => {
                rest = after;
                true
            }
            None => false,
        }
    })
}

/// Renders one line per mention under the marker the text carries for it.
///
/// The leading blank line keeps the block apart from the user's text for providers that
/// concatenate text blocks verbatim.
fn render(skills: &[(String, String)], from: SkillsFrom) -> String {
    let mut text = String::from(
        "\n\n<selected_skills>\n\
         The user picked the skills below for this message. Each marker in square brackets stands for the place in the message with the same marker. ",
    );
    let label = match from {
        SkillsFrom::ThisComputer => {
            text.push_str("Before starting, read every SKILL.md at the path shown and follow it there. Never use a different skill that has the same name.\n");
            String::new()
        }
        SkillsFrom::RemoteTool => {
            let _ = writeln!(
                text,
                "Before starting, call the tool `{}` with every {SKILL_ID_ARGUMENT} shown, exactly as it is written, and follow what it returns. Do not look for these skills in any other way. Never use a different skill that has the same name, such as one on this computer.",
                Tool::LoadSkill.name()
            );
            format!("{SKILL_ID_ARGUMENT}: ")
        }
    };
    for ((name, place), position) in skills.iter().zip(1..) {
        let _ = writeln!(text, "- {} {label}{place}", marker(position, name));
    }
    text.push_str("</selected_skills>");
    text
}
