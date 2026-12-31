//! Skill catalog prompt injection and ACP session setup metadata.
//!
//! The runtime owns when a live session is told the full catalog, when it receives only the
//! changes, and how ACP `session/new` and `session/load` carry readable roots and setup metadata;
//! the host supplies the available entries and storage roots through [`crate::SkillCatalogSource`].

#[cfg(test)]
mod tests;

use crate::host::{
    SkillAccess, SkillCatalogEntry, SkillCatalogSnapshot, SkillCatalogSource, SkillLocator,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, LoadSessionRequest, Meta, NewSessionRequest, TextContent,
};
use ora_domain::WorkspaceId;
use ora_logging::ora_warn;
use ora_plugin_protocol::AgentDiscoverSkills;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;

pub use ora_plugin_protocol::SKILL_DIRECTORIES_META_KEY;

/// In-memory record of the Skill entries already announced to one live provider session.
///
/// Keyed by what the Agent gets each skill by. An Agent that reads files needs no notification for
/// updates at the same path, while renames or plugin version upgrades change the path and must be
/// surfaced as a removal plus addition. An Agent that loads by id gets the new content under the
/// same id. Names are retained so a later removal delta can name the skills that disappeared.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct AnnouncedSkills {
    names: BTreeMap<SkillLocator, String>,
}

impl AnnouncedSkills {
    /// Captures the names in a catalog snapshot just sent to the provider.
    fn from_entries(entries: &[SkillCatalogEntry]) -> Self {
        let names = entries
            .iter()
            .map(|entry| (entry.locator.clone(), entry.name.clone()))
            .collect();
        Self { names }
    }
}

/// Prepared prompt block and the state to commit once the ACP `session/prompt` request is sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkillCatalogInjection {
    pub(crate) block_text: String,
    pub(crate) next_announced: AnnouncedSkills,
}

/// Computes the prompt block to inject for the current turn, or `None` when nothing needs telling.
///
/// When `announced` is `None`, the provider session has not been told yet (new actor, cold
/// `session/load`, rebuilt session, or post-compaction reset) and receives the full catalog if
/// non-empty. When `announced` is `Some`, only additions and removals by locator produce an
/// incremental update block; an identical set emits nothing so prompt prefixes remain stable.
/// Skills in [`SkillCatalogSnapshot::unreadable`] have unknown availability: already announced
/// ones are kept without announcing removal, and unannounced ones are not added.
pub(crate) fn prepare_skill_catalog_injection(
    announced: Option<&AnnouncedSkills>,
    snapshot: &SkillCatalogSnapshot,
) -> Option<SkillCatalogInjection> {
    let sorted = sorted_distinct_entries(&snapshot.entries);

    let Some(previous) = announced else {
        if sorted.is_empty() {
            return None;
        }
        return Some(SkillCatalogInjection {
            block_text: render_full_catalog(snapshot.access, &sorted),
            next_announced: AnnouncedSkills::from_entries(&sorted),
        });
    };

    let current: BTreeSet<&SkillLocator> = sorted.iter().map(|entry| &entry.locator).collect();
    let added: Vec<&SkillCatalogEntry> = sorted
        .iter()
        .filter(|entry| !previous.names.contains_key(&entry.locator))
        .collect();
    let mut removed: Vec<(&SkillLocator, &str)> = previous
        .names
        .iter()
        .filter(|(locator, _)| {
            !current.contains(*locator) && !snapshot.unreadable.contains(*locator)
        })
        .map(|(locator, name)| (locator, name.as_str()))
        .collect();
    removed.sort_by(|(locator_a, name_a), (locator_b, name_b)| {
        name_a
            .to_ascii_lowercase()
            .cmp(&name_b.to_ascii_lowercase())
            .then_with(|| locator_a.cmp(locator_b))
            .then_with(|| name_a.cmp(name_b))
    });

    if added.is_empty() && removed.is_empty() {
        return None;
    }

    let mut next_announced = AnnouncedSkills::from_entries(&sorted);
    for (locator, name) in &previous.names {
        if !current.contains(locator) && snapshot.unreadable.contains(locator) {
            next_announced
                .names
                .entry(locator.clone())
                .or_insert_with(|| name.clone());
        }
    }

    Some(SkillCatalogInjection {
        block_text: render_delta_catalog(snapshot.access, &added, &removed),
        next_announced,
    })
}

/// Inserts a catalog or delta block into the outgoing provider prompt.
///
/// The block precedes user content starting at `user_start_index` (after any transcript handoff
/// block), except when the first text block of user content begins with `/` (a user slash command
/// or workflow node invocation), in which case that leading command stays first so Agent CLIs
/// still parse it as a command.
pub(crate) fn insert_catalog_block(
    mut blocks: Vec<ContentBlock>,
    block_text: String,
    user_start_index: usize,
) -> Vec<ContentBlock> {
    let start = user_start_index.min(blocks.len());
    let first_text_offset = blocks[start..]
        .iter()
        .position(|block| matches!(block, ContentBlock::Text(_)));
    let insert_at = match first_text_offset {
        Some(offset) => match &blocks[start + offset] {
            ContentBlock::Text(text) if text.text.starts_with('/') => start + offset + 1,
            _ => start,
        },
        None => start,
    };
    blocks.insert(insert_at, ContentBlock::Text(TextContent::new(block_text)));
    blocks
}

/// Rewrites `$<skill>` in the handoff blocks ahead of `user_start_index` to `[skill: <skill>]`.
///
/// Codex loads its own skill of that name for every `$<name>` it is sent, so a transcript that
/// merely mentions an Ora Skill would override the one the user picked for the new message. It does
/// so inside code spans and fences too, so those are rewritten as well. Only names in this catalog
/// are touched, which leaves other shell variables as written.
pub(crate) fn quote_handoff_skill_mentions(
    mut blocks: Vec<ContentBlock>,
    entries: &[SkillCatalogEntry],
    user_start_index: usize,
) -> Vec<ContentBlock> {
    for block in blocks.iter_mut().take(user_start_index) {
        if let ContentBlock::Text(text) = block {
            text.text = quote_skill_mentions(&text.text, entries);
        }
    }
    blocks
}

pub(crate) fn quote_skill_mentions(text: &str, entries: &[SkillCatalogEntry]) -> String {
    // Skill names are ASCII, so text in another script right after a mention ends the name.
    let continues_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let mut pieces = text.split('$');
    let mut quoted = pieces.next().unwrap_or_default().to_string();
    for piece in pieces {
        // A name may contain a dot, so `review` also matches the start of `review.v2`.
        let mentioned = entries
            .iter()
            .filter_map(|entry| {
                let rest = piece.strip_prefix(entry.name.as_str())?;
                (!entry.name.is_empty() && !rest.starts_with(continues_name))
                    .then_some((&entry.name, rest))
            })
            .max_by_key(|(name, _)| name.len());
        match mentioned {
            Some((name, rest)) => {
                let _ = write!(quoted, "[skill: {name}]{rest}");
            }
            None => {
                quoted.push('$');
                quoted.push_str(piece);
            }
        }
    }
    quoted
}

/// Lists the package directories of these Skills as session setup and discovery name them. Skills
/// the Agent does not read itself have none.
fn skill_directories(entries: &[SkillCatalogEntry]) -> Vec<String> {
    sorted_distinct_entries(entries)
        .iter()
        .filter_map(|entry| match &entry.locator {
            SkillLocator::File(skill_md) => skill_md.parent(),
            SkillLocator::Id(_) => None,
        })
        .map(|directory| directory.to_string_lossy().into_owned())
        .collect()
}

/// Builds the `_meta` payload carrying current Skill package directories, or `None` when empty.
pub(crate) fn skill_directories_meta(entries: &[SkillCatalogEntry]) -> Option<Meta> {
    let directories = skill_directories(entries);
    if directories.is_empty() {
        return None;
    }
    let mut meta = Meta::new();
    meta.insert(SKILL_DIRECTORIES_META_KEY.to_string(), directories.into());
    Some(meta)
}

/// How often discovery reads the catalog when changes land while it does.
const DISCOVERY_CATALOG_READS: usize = 3;

/// Builds what discovery tells a plugin about the Skills a session set up now would be given.
///
/// The revision is never newer than the catalog read with it: a plugin that caches may then hold a
/// newer answer under an older revision, which nobody asks for again, but never the reverse.
pub(crate) fn discovery_skills<S: SkillCatalogSource>(
    source: &S,
    workspace_id: &WorkspaceId,
) -> AgentDiscoverSkills {
    let mut revision = source.revision();
    let mut reads = 0;
    let entries = loop {
        let entries = match source.skill_catalog(workspace_id) {
            Ok(snapshot) => snapshot.entries,
            Err(error) => {
                ora_warn!(
                    workspace_id = %workspace_id,
                    error = %error,
                    "failed to read skill catalog for agent discovery; omitting skill directories",
                );
                Vec::new()
            }
        };
        reads += 1;
        let now = source.revision();
        if now == revision || reads == DISCOVERY_CATALOG_READS {
            break entries;
        }
        revision = now;
    };
    AgentDiscoverSkills {
        read_roots: source.extra_read_roots(workspace_id),
        directories: skill_directories(&entries),
        revision: revision.to_string(),
    }
}

/// ACP session setup requests that can carry readable roots and skill directory metadata.
pub(crate) trait SkillSetupRequest: Sized {
    fn with_additional_directories(self, directories: Vec<PathBuf>) -> Self;
    fn with_meta(self, meta: Meta) -> Self;
}

impl SkillSetupRequest for NewSessionRequest {
    fn with_additional_directories(self, directories: Vec<PathBuf>) -> Self {
        self.additional_directories(directories)
    }

    fn with_meta(self, meta: Meta) -> Self {
        self.meta(meta)
    }
}

impl SkillSetupRequest for LoadSessionRequest {
    fn with_additional_directories(self, directories: Vec<PathBuf>) -> Self {
        self.additional_directories(directories)
    }

    fn with_meta(self, meta: Meta) -> Self {
        self.meta(meta)
    }
}

/// Attaches skill readable roots and `_meta` to an ACP `session/new` or `session/load` request
/// when applicable.
///
/// Hosts with empty catalogs and roots (such as `ora-node`) leave both fields untouched, keeping
/// the serialized ACP payload identical to prior releases. ACP specifies that `session/load`
/// carries the complete `additionalDirectories` list rather than a diff, so both setup requests
/// send the full list whenever the Agent advertised the capability.
pub(crate) fn apply_skill_setup<R: SkillSetupRequest>(
    mut request: R,
    additional_directories_supported: bool,
    extra_read_roots: Vec<PathBuf>,
    entries: &[SkillCatalogEntry],
) -> R {
    if additional_directories_supported && !extra_read_roots.is_empty() {
        request = request.with_additional_directories(extra_read_roots);
    }
    if let Some(meta) = skill_directories_meta(entries) {
        request = request.with_meta(meta);
    }
    request
}

/// Returns entries sorted deterministically by ASCII-lowercased name, then locator.
fn sorted_distinct_entries(entries: &[SkillCatalogEntry]) -> Vec<SkillCatalogEntry> {
    let mut distinct = BTreeMap::new();
    for entry in entries {
        distinct
            .entry(entry.locator.clone())
            .or_insert_with(|| entry.clone());
    }
    let mut sorted: Vec<SkillCatalogEntry> = distinct.into_values().collect();
    sorted.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.locator.cmp(&b.locator))
            .then_with(|| a.name.cmp(&b.name))
    });
    sorted
}

/// Renders the initial full `<available_skills>` host context block.
fn render_full_catalog(access: SkillAccess, entries: &[SkillCatalogEntry]) -> String {
    let mut text = String::from("<available_skills>\n");
    match access {
        SkillAccess::File => text.push_str(
            "Available skills are listed below. When a task matches a skill's description, read its SKILL.md first and follow its instructions. Relative paths inside SKILL.md resolve against its directory.\n",
        ),
        SkillAccess::Tool { name, argument } => {
            let _ = writeln!(
                text,
                "Skills for this project, which is on a server, are listed below. When a task matches a skill's description, call the tool `{name}` with the skill's {argument} first and follow the instructions it returns. Do not look for these skills with your local tools. If you have a skill of the same name yourself, use the one listed here: yours belongs to this computer, and its scripts would run there instead of on the server."
            );
        }
    }
    for entry in entries {
        write_entry(&mut text, access, entry);
    }
    text.push_str("</available_skills>");
    text
}

/// Renders the incremental `<available_skills_update>` host context block.
fn render_delta_catalog(
    access: SkillAccess,
    added: &[&SkillCatalogEntry],
    removed: &[(&SkillLocator, &str)],
) -> String {
    let mut text = String::from(
        "<available_skills_update>\n\
         Available skills changed during this session.\n",
    );
    if !added.is_empty() {
        match access {
            SkillAccess::File => text.push_str(
                "Added skills (read a skill's SKILL.md before using it; relative paths inside SKILL.md resolve against its directory):\n",
            ),
            SkillAccess::Tool { name, argument } => {
                let _ = writeln!(
                    text,
                    "Added skills (call the tool `{name}` with a skill's {argument} before using it):"
                );
            }
        }
        for entry in added {
            write_entry(&mut text, access, entry);
        }
    }
    if !removed.is_empty() {
        text.push_str("Removed skills (no longer available; do not use):\n");
        for (locator, name) in removed {
            let _ = writeln!(text, "- {name}\n  {}", locate(access, locator));
        }
    }
    text.push_str("</available_skills_update>");
    text
}

/// Appends one skill entry with what the Agent gets it by.
fn write_entry(text: &mut String, access: SkillAccess, entry: &SkillCatalogEntry) {
    let description = normalize_inline_description(&entry.description);
    let place = locate(access, &entry.locator);
    if description.is_empty() {
        let _ = writeln!(text, "- {}\n  {place}", entry.name);
    } else {
        let _ = writeln!(text, "- {}: {description}\n  {place}", entry.name);
    }
}

/// Spells a path natively and unescaped, and an id the way the tool takes it.
fn locate(access: SkillAccess, locator: &SkillLocator) -> String {
    match (locator, access) {
        (SkillLocator::File(skill_md), _) => skill_md.display().to_string(),
        (SkillLocator::Id(id), SkillAccess::Tool { argument, .. }) => format!("{argument}: {id}"),
        (SkillLocator::Id(id), SkillAccess::File) => id.clone(),
    }
}

/// Collapses internal line breaks in descriptions so each skill entry stays compact and readable.
fn normalize_inline_description(description: &str) -> String {
    description.split_whitespace().collect::<Vec<_>>().join(" ")
}
