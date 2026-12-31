//! Unit tests for Skill catalog rendering, path-based deltas, placement, and ACP setup fields.
//!
//! Covers obligations in `specs/test-cases/desktop/core/agent/session/skill/catalog-delivery.md`
//! and `specs/test-cases/desktop/core/agent/session/skill/session-setup-and-hosts.md`.

use super::{
    AnnouncedSkills, SKILL_DIRECTORIES_META_KEY, apply_skill_setup, discovery_skills,
    insert_catalog_block, prepare_skill_catalog_injection, quote_handoff_skill_mentions,
    skill_directories_meta,
};
use crate::RuntimeError;
use crate::host::{
    SkillAccess, SkillCatalogEntry, SkillCatalogSnapshot, SkillCatalogSource, SkillLocator,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, ImageContent, LoadSessionRequest, NewSessionRequest, TextContent,
};
use ora_domain::WorkspaceId;
use ora_plugin_protocol::AgentDiscoverSkills;
use pretty_assertions::assert_eq;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn snapshot(entries: Vec<SkillCatalogEntry>) -> SkillCatalogSnapshot {
    SkillCatalogSnapshot {
        entries,
        ..SkillCatalogSnapshot::default()
    }
}

fn entry(name: &str, description: &str, skill_md: &str) -> SkillCatalogEntry {
    SkillCatalogEntry {
        name: name.to_string(),
        description: description.to_string(),
        locator: SkillLocator::File(PathBuf::from(skill_md)),
    }
}

/// First prompt lists all available entries sorted by ASCII-lowercased name then path, keeping
/// duplicate names separate by path and preserving unescaped spaces / non-ASCII paths
/// (`catalog-delivery.md#first-prompt-must-carry-the-full-catalog-of-available-skills`).
#[test]
fn full_catalog_sorts_deterministically_keeps_duplicate_names_and_preserves_native_paths() {
    let entries = vec![
        entry(
            "zeta",
            "Last alphabetically.",
            "/home/user name/技能目录/zeta/SKILL.md",
        ),
        entry(
            "Review",
            "Security review.",
            "/opt/ora/plugins/installed/acme/sec/1.0.0/assets/review/SKILL.md",
        ),
        entry(
            "review",
            "Checklist\n  review.",
            "/home/user name/atoms/skills/review/SKILL.md",
        ),
    ];

    let injection = prepare_skill_catalog_injection(/*announced*/ None, &snapshot(entries))
        .expect("non-empty catalog must inject");

    assert_eq!(
        injection.block_text,
        "<available_skills>\n\
Available skills are listed below. When a task matches a skill's description, read its SKILL.md first and follow its instructions. Relative paths inside SKILL.md resolve against its directory.\n\
- review: Checklist review.\n  /home/user name/atoms/skills/review/SKILL.md\n\
- Review: Security review.\n  /opt/ora/plugins/installed/acme/sec/1.0.0/assets/review/SKILL.md\n\
- zeta: Last alphabetically.\n  /home/user name/技能目录/zeta/SKILL.md\n\
</available_skills>"
    );
}

/// Empty catalog emits no prompt block and no `_meta` field
/// (`catalog-delivery.md#first-prompt-must-carry-the-full-catalog-of-available-skills`).
#[test]
fn empty_catalog_emits_no_block_and_no_meta() {
    assert_eq!(
        prepare_skill_catalog_injection(/*announced*/ None, &SkillCatalogSnapshot::default()),
        None
    );
    assert_eq!(skill_directories_meta(&[]), None);
}

/// Unchanged paths emit nothing even if name or description text changed; additions, removals,
/// and upgrades emit only deltas (`catalog-delivery.md#later-prompts-must-carry-only-path-deltas`).
#[test]
fn delta_tracks_path_identity_across_unchanged_add_remove_and_upgrade() {
    let local = entry(
        "local-lint",
        "Original description.",
        "/data/atoms/skills/local-lint/SKILL.md",
    );
    let plugin_v1 = entry(
        "sec-audit",
        "Audit v1.",
        "/home/plugins/installed/acme.1/sec/1.0.0/assets/sec-audit/SKILL.md",
    );
    let initial = prepare_skill_catalog_injection(
        /*announced*/ None,
        &snapshot(vec![local.clone(), plugin_v1]),
    )
    .expect("initial full");
    let announced = initial.next_announced;

    let same_path_updated = entry(
        "local-lint-renamed-meta",
        "Updated description.",
        "/data/atoms/skills/local-lint/SKILL.md",
    );
    let plugin_v1_same = entry(
        "sec-audit",
        "Audit v1.",
        "/home/plugins/installed/acme.1/sec/1.0.0/assets/sec-audit/SKILL.md",
    );
    assert_eq!(
        prepare_skill_catalog_injection(
            Some(&announced),
            &snapshot(vec![same_path_updated, plugin_v1_same]),
        ),
        None
    );

    // Upgrade plugin 1.0.0 -> 1.1.0 and install a second local skill.
    let plugin_v2 = entry(
        "sec-audit",
        "Audit v2.",
        "/home/plugins/installed/acme.1/sec/1.1.0/assets/sec-audit/SKILL.md",
    );
    let added = entry(
        "deploy",
        "Deploy helper.",
        "/data/atoms/skills/deploy/SKILL.md",
    );
    let delta = prepare_skill_catalog_injection(
        Some(&announced),
        &snapshot(vec![local, plugin_v2.clone(), added.clone()]),
    )
    .expect("upgrade + add must emit delta");
    assert_eq!(
        delta.block_text,
        "<available_skills_update>\n\
Available skills changed during this session.\n\
Added skills (read a skill's SKILL.md before using it; relative paths inside SKILL.md resolve against its directory):\n\
- deploy: Deploy helper.\n  /data/atoms/skills/deploy/SKILL.md\n\
- sec-audit: Audit v2.\n  /home/plugins/installed/acme.1/sec/1.1.0/assets/sec-audit/SKILL.md\n\
Removed skills (no longer available; do not use):\n\
- sec-audit\n  /home/plugins/installed/acme.1/sec/1.0.0/assets/sec-audit/SKILL.md\n\
</available_skills_update>"
    );

    // Uninstalling everything still emits removals and resets cumulative paths to empty.
    let cleared = prepare_skill_catalog_injection(
        Some(&delta.next_announced),
        &SkillCatalogSnapshot::default(),
    )
    .expect("removing all skills emits removal delta");
    assert!(cleared.block_text.contains("Removed skills"));
    assert!(!cleared.block_text.contains("Added skills"));
    assert_eq!(
        prepare_skill_catalog_injection(
            Some(&cleared.next_announced),
            &SkillCatalogSnapshot::default(),
        ),
        None
    );

    // Explicitly verify forgetting announced state yields full catalog on next turn.
    let reset: Option<&AnnouncedSkills> = None;
    let resent = prepare_skill_catalog_injection(reset, &snapshot(vec![plugin_v2, added]))
        .expect("reset resends full catalog");
    assert!(resent.block_text.starts_with("<available_skills>\n"));
}

/// Covers N6: per-entry unreadable paths are treated as "unknown" — unannounced ones are not
/// added, already-announced ones are not announced as removed and stay remembered across turns,
/// and all other readable entries proceed normally.
#[test]
fn unreadable_entries_are_neither_added_nor_removed_while_other_entries_proceed() {
    let alpha = entry("alpha", "Alpha skill.", "/data/atoms/skills/alpha/SKILL.md");
    let beta = entry("beta", "Beta skill.", "/data/atoms/skills/beta/SKILL.md");
    let gamma = entry("gamma", "Gamma skill.", "/data/atoms/skills/gamma/SKILL.md");

    // Turn 1: `alpha` is readable, `beta` is unreadable -> full catalog includes only `alpha`.
    let initial = prepare_skill_catalog_injection(
        /*announced*/ None,
        &SkillCatalogSnapshot {
            entries: vec![alpha.clone()],
            unreadable: BTreeSet::from([beta.locator.clone()]),
            ..SkillCatalogSnapshot::default()
        },
    )
    .expect("readable entry must still produce initial full catalog");
    assert!(initial.block_text.starts_with("<available_skills>\n"));
    assert!(initial.block_text.contains("alpha: Alpha skill."));
    assert!(!initial.block_text.contains("beta"));

    // Turn 2: `alpha` becomes unreadable (already announced -> must NOT be removed), `beta` stays
    // unreadable (unannounced -> must NOT be added), and `gamma` is added.
    let turn2 = prepare_skill_catalog_injection(
        Some(&initial.next_announced),
        &SkillCatalogSnapshot {
            entries: vec![gamma.clone()],
            unreadable: BTreeSet::from([alpha.locator.clone(), beta.locator.clone()]),
            ..SkillCatalogSnapshot::default()
        },
    )
    .expect("adding gamma while alpha/beta are unreadable must emit addition delta");
    assert!(turn2.block_text.starts_with("<available_skills_update>\n"));
    assert!(turn2.block_text.contains("gamma: Gamma skill."));
    assert!(!turn2.block_text.contains("Removed skills"));
    assert!(!turn2.block_text.contains("alpha"));
    assert!(!turn2.block_text.contains("beta"));

    // Turn 3: `alpha` stays unreadable and nothing else changed -> no delta emitted.
    assert_eq!(
        prepare_skill_catalog_injection(
            Some(&turn2.next_announced),
            &SkillCatalogSnapshot {
                entries: vec![gamma.clone()],
                unreadable: BTreeSet::from([alpha.locator.clone(), beta.locator.clone()]),
                ..SkillCatalogSnapshot::default()
            },
        ),
        None
    );

    // Turn 4: both `alpha` and `beta` recover readable -> only `beta` is newly added (`alpha` was
    // preserved in `next_announced` across its unreadable turns).
    let turn4 = prepare_skill_catalog_injection(
        Some(&turn2.next_announced),
        &snapshot(vec![alpha.clone(), beta.clone(), gamma.clone()]),
    )
    .expect("recovering unannounced beta must emit addition delta");
    assert!(turn4.block_text.contains("beta: Beta skill."));
    assert!(!turn4.block_text.contains("alpha"));
    assert!(!turn4.block_text.contains("Removed skills"));

    // Turn 5: `alpha` is genuinely deleted (not unreadable) -> now announced as removed.
    let turn5 =
        prepare_skill_catalog_injection(Some(&turn4.next_announced), &snapshot(vec![beta, gamma]))
            .expect("deleting alpha must emit removal delta");
    assert!(turn5.block_text.contains("Removed skills"));
    assert!(turn5.block_text.contains("alpha"));
    assert!(!turn5.block_text.contains("Added skills"));
}

/// The Skills of a session whose files are elsewhere: `(name, description, id)`.
fn by_id(skills: &[(&str, &str, &str)], unreadable: &[&str]) -> SkillCatalogSnapshot {
    SkillCatalogSnapshot {
        entries: skills
            .iter()
            .map(|(name, description, id)| SkillCatalogEntry {
                name: name.to_string(),
                description: description.to_string(),
                locator: SkillLocator::Id(id.to_string()),
            })
            .collect(),
        unreadable: unreadable
            .iter()
            .map(|id| SkillLocator::Id(id.to_string()))
            .collect(),
        access: SkillAccess::Tool {
            name: "load_it",
            argument: "the_id",
        },
    }
}

/// An Agent that loads Skills with a tool gets ids and the tool's exact names, never a path, and
/// neither roots nor directories with its setup.
#[test]
fn a_catalog_by_id_names_the_tool_and_holds_no_path() {
    let current = by_id(
        &[("notes", "Release\n notes", "id-2"), ("notes", "", "id-1")],
        &[],
    );
    let injection =
        prepare_skill_catalog_injection(/*announced*/ None, &current).expect("full catalog");
    assert_eq!(
        injection.block_text,
        "<available_skills>\n\
Skills for this project, which is on a server, are listed below. When a task matches a skill's description, call the tool `load_it` with the skill's the_id first and follow the instructions it returns. Do not look for these skills with your local tools. If you have a skill of the same name yourself, use the one listed here: yours belongs to this computer, and its scripts would run there instead of on the server.\n\
- notes\n  the_id: id-1\n\
- notes: Release notes\n  the_id: id-2\n\
</available_skills>"
    );
    assert_eq!(skill_directories_meta(&current.entries), None);
}

/// An id outlives renames and updates, so neither is worth a message.
#[test]
fn a_catalog_by_id_changes_only_with_its_ids() {
    let full = |snapshot| {
        prepare_skill_catalog_injection(/*announced*/ None, snapshot)
            .expect("full catalog")
            .next_announced
    };
    let announced = full(&by_id(&[("a", "", "id-1"), ("b", "", "id-2")], &[]));
    let quiet = [
        by_id(&[("renamed", "New text", "id-1"), ("b", "", "id-2")], &[]),
        // Nobody knows whether these are still installed.
        by_id(&[("a", "", "id-1")], &["id-2", "id-3"]),
    ];
    for snapshot in quiet {
        assert_eq!(
            prepare_skill_catalog_injection(Some(&announced), &snapshot),
            None
        );
    }
    let changed = by_id(&[("a", "", "id-1"), ("c", "", "id-3")], &[]);
    let delta = prepare_skill_catalog_injection(Some(&announced), &changed).expect("changes");
    assert_eq!(
        delta.block_text,
        "<available_skills_update>\n\
Available skills changed during this session.\n\
Added skills (call the tool `load_it` with a skill's the_id before using it):\n\
- c\n  the_id: id-3\n\
Removed skills (no longer available; do not use):\n\
- b\n  the_id: id-2\n\
</available_skills_update>"
    );
}

/// Leading slash commands stay first while ordinary prompts receive the block before user content
/// (`catalog-delivery.md#catalog-blocks-must-follow-a-leading-slash-command-and-stay-out-of-user-input`).
#[test]
fn catalog_block_follows_leading_slash_command_and_precedes_ordinary_prompt() {
    let ordinary = insert_catalog_block(
        vec![ContentBlock::Text(TextContent::new("fix the tests"))],
        "<available_skills>catalog</available_skills>".to_string(),
        /*user_start_index*/ 0,
    );
    assert_eq!(
        ordinary,
        vec![
            ContentBlock::Text(TextContent::new(
                "<available_skills>catalog</available_skills>"
            )),
            ContentBlock::Text(TextContent::new("fix the tests")),
        ]
    );

    let slash = insert_catalog_block(
        vec![
            ContentBlock::Text(TextContent::new("/review src/lib.rs")),
            ContentBlock::Text(TextContent::new("extra context")),
        ],
        "<available_skills>catalog</available_skills>".to_string(),
        /*user_start_index*/ 0,
    );
    assert_eq!(
        slash,
        vec![
            ContentBlock::Text(TextContent::new("/review src/lib.rs")),
            ContentBlock::Text(TextContent::new(
                "<available_skills>catalog</available_skills>"
            )),
            ContentBlock::Text(TextContent::new("extra context")),
        ]
    );

    let with_handoff = insert_catalog_block(
        vec![
            ContentBlock::Text(TextContent::new("# Transcript")),
            ContentBlock::Image(ImageContent::new("img", "image/png")),
            ContentBlock::Text(TextContent::new("/deploy")),
        ],
        "<available_skills_update>delta</available_skills_update>".to_string(),
        /*user_start_index*/ 1,
    );
    assert_eq!(
        with_handoff,
        vec![
            ContentBlock::Text(TextContent::new("# Transcript")),
            ContentBlock::Image(ImageContent::new("img", "image/png")),
            ContentBlock::Text(TextContent::new("/deploy")),
            ContentBlock::Text(TextContent::new(
                "<available_skills_update>delta</available_skills_update>"
            )),
        ]
    );
}

/// ACP `session/new` and `session/load` include `additionalDirectories` only when the agent
/// declared support, and omit `_meta` when the catalog is empty
/// (`session-setup-and-hosts.md#readable-roots-must-follow-the-declared-capability-without-failing-setup`).
#[test]
fn setup_requests_follow_capability_negotiation_and_preserve_empty_wire_shape() {
    let roots = vec![
        PathBuf::from("/app-data/atoms/skills"),
        PathBuf::from("/ora-home/plugins/installed"),
    ];
    let entries = vec![entry(
        "review",
        "Review changes.",
        "/app-data/atoms/skills/review/SKILL.md",
    )];

    let with_cap_new = apply_skill_setup(
        NewSessionRequest::new("/workspace"),
        /*additional_directories_supported*/ true,
        roots.clone(),
        &entries,
    );
    assert_eq!(with_cap_new.additional_directories, roots);
    assert_eq!(
        with_cap_new
            .meta
            .as_ref()
            .and_then(|meta| meta.get(SKILL_DIRECTORIES_META_KEY)),
        Some(&serde_json::json!(["/app-data/atoms/skills/review"]))
    );

    let without_cap_load = apply_skill_setup(
        LoadSessionRequest::new("provider-1", "/workspace"),
        /*additional_directories_supported*/ false,
        roots,
        &entries,
    );
    assert!(without_cap_load.additional_directories.is_empty());
    assert!(without_cap_load.meta.is_some());

    // Empty host (Node) produces the exact same JSON as bare NewSessionRequest / LoadSessionRequest.
    let node_new = apply_skill_setup(
        NewSessionRequest::new("/workspace"),
        /*additional_directories_supported*/ true,
        Vec::new(),
        &[],
    );
    assert_eq!(
        serde_json::to_value(&node_new).unwrap(),
        serde_json::to_value(NewSessionRequest::new("/workspace")).unwrap()
    );
    let node_load = apply_skill_setup(
        LoadSessionRequest::new("provider-1", "/workspace"),
        /*additional_directories_supported*/ true,
        Vec::new(),
        &[],
    );
    assert_eq!(
        serde_json::to_value(&node_load).unwrap(),
        serde_json::to_value(LoadSessionRequest::new("provider-1", "/workspace")).unwrap()
    );
}

/// Reads as a catalog that changes during its first `changes` reads.
#[derive(Clone)]
struct ChangingCatalog {
    reads: Arc<AtomicU64>,
    changes: u64,
    fails: bool,
}

impl SkillCatalogSource for ChangingCatalog {
    fn skill_catalog(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SkillCatalogSnapshot, RuntimeError> {
        assert_eq!(workspace_id, &WorkspaceId::new("workspace"));
        // Names what was there when the read began; the change lands right after.
        let read = self.reads.fetch_add(1, Ordering::Relaxed);
        if self.fails {
            return Err(RuntimeError::internal(
                "unreadable",
                std::io::Error::other("disk unavailable"),
            ));
        }
        let name = format!("/skills/{read}");
        Ok(snapshot(vec![
            entry("b", "", "/skills/b/SKILL.md"),
            entry("a", "", &format!("{name}/SKILL.md")),
        ]))
    }

    fn revision(&self) -> u64 {
        self.reads.load(Ordering::Relaxed).min(self.changes)
    }

    fn extra_read_roots(&self, _workspace_id: &WorkspaceId) -> Vec<PathBuf> {
        vec![PathBuf::from("/skills")]
    }
}

/// Discovery is told the values session setup carries, under a revision no newer than they are.
#[test]
fn discovery_is_given_what_session_setup_carries() {
    for (changes, read, revision) in [(0, 0, 0), (1, 1, 1), (2, 2, 2), (9, 2, 2)] {
        let source = ChangingCatalog {
            reads: Arc::default(),
            changes,
            fails: false,
        };
        let skills = discovery_skills(&source, &WorkspaceId::new("workspace"));

        let newest = format!("/skills/{read}");
        assert_eq!(
            skills,
            AgentDiscoverSkills {
                read_roots: vec![PathBuf::from("/skills")],
                directories: vec![newest.clone(), "/skills/b".to_string()],
                revision: revision.to_string(),
            },
            "{changes}"
        );
        let meta = skill_directories_meta(&[
            entry("b", "", "/skills/b/SKILL.md"),
            entry("a", "", &format!("{newest}/SKILL.md")),
        ]);
        assert_eq!(
            meta.unwrap()[SKILL_DIRECTORIES_META_KEY],
            serde_json::json!(skills.directories)
        );
    }
}

/// A catalog that cannot be read costs discovery its Skill directories, as it does session setup.
#[test]
fn an_unreadable_catalog_leaves_discovery_without_directories() {
    let source = ChangingCatalog {
        reads: Arc::default(),
        changes: 0,
        fails: true,
    };
    assert_eq!(
        discovery_skills(&source, &WorkspaceId::new("workspace")).directories,
        Vec::<String>::new()
    );
}

/// A transcript handed to a new agent must not trigger that agent's own namesake skill, while the
/// user's new message and text that only looks like a mention stay exactly as written.
#[test]
fn handoff_mentions_of_catalog_skills_are_quoted_and_everything_else_is_untouched() {
    let text = |text: &str| ContentBlock::Text(TextContent::new(text));
    let entries = [
        entry("review", "", "/a/review/SKILL.md"),
        entry("review-all", "", "/a/review-all/SKILL.md"),
        entry("review.v2", "", "/a/review.v2/SKILL.md"),
    ];

    let blocks = quote_handoff_skill_mentions(
        vec![
            text("$review a, $review-all b, $reviewer, $HOME, cost $5, `$review`$"),
            text("$review.v2 c, 用$review一下, $review.\n```sh\necho $review $PATH\n```"),
            text("$review again"),
        ],
        &entries,
        /*user_start_index*/ 2,
    );

    assert_eq!(
        blocks,
        vec![
            text(
                "[skill: review] a, [skill: review-all] b, $reviewer, $HOME, cost $5, `[skill: review]`$"
            ),
            text(
                "[skill: review.v2] c, 用[skill: review]一下, [skill: review].\n```sh\necho [skill: review] $PATH\n```"
            ),
            text("$review again"),
        ]
    );
}
