use super::{SkillsFrom, point_at_selected_skills};
use crate::error::BackendError;
use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use ora_application::SkillRepository as _;
use ora_contracts::{
    EmptyErrorParams, PromptSessionRequest, PublicError, SelectedSkill,
    SelectedSkillUnavailableParams,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, PluginSkillProjection, SqliteSkillRepository,
    default_migration_catalog,
};
use ora_domain::{AuditFields, Namespace, PluginId, Skill, SkillId};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const PLUGIN_REVIEW: &str = "plugin:official/pack:review";

/// A real catalog holding a local `review` and a plugin `review`, the namesakes a pick must split.
struct Namesakes {
    skills_root: PathBuf,
    repository: SqliteSkillRepository,
    local: PathBuf,
    plugins: PathBuf,
    temporary: TempDir,
}

impl Namesakes {
    fn installed() -> Self {
        let temporary = TempDir::new().expect("temp dir");
        let skills_root = temporary.path().join("atoms").join("skills");
        let home = temporary.path().join("home");
        let pool = DatabaseBootstrapper::system()
            .bootstrap_repository_pool(
                &DatabaseLocation::path(temporary.path().join("ora.sqlite3")),
                &default_migration_catalog().expect("migration catalog"),
            )
            .expect("bootstrap pool");
        let repository = SqliteSkillRepository::new(pool);
        let local = write_skill(&skills_root.join("review"));
        repository
            .create_skill(
                Skill::new(
                    SkillId::new("local-review"),
                    Namespace::local(),
                    "review",
                    "Reviews a change",
                    AuditFields::new(1, 1, /*is_deleted*/ false),
                )
                .expect("valid skill"),
            )
            .expect("insert local skill");
        let namesakes = Self {
            skills_root,
            repository,
            local,
            plugins: ora_plugin_manager::installed_root(&home),
            temporary,
        };
        namesakes.install_plugin("1.0.0");
        namesakes
    }

    /// Installs or upgrades the plugin Skill, returning the `SKILL.md` of that version.
    fn install_plugin(&self, version: &str) -> PathBuf {
        let package_root = self.plugin_package(version);
        let manifest = write_skill(&package_root);
        self.repository
            .replace_plugin_skills(
                &PluginId::new("official", "pack").expect("plugin id"),
                version,
                &[PluginSkillProjection {
                    name: "review".to_string(),
                    description: "Reviews a change".to_string(),
                    package_root,
                }],
                2,
            )
            .expect("project plugin skills");
        manifest
    }

    /// Runs the step under test against this catalog.
    fn point(&self, request: PromptSessionRequest) -> Result<PromptSessionRequest, BackendError> {
        self.point_from(request, SkillsFrom::ThisComputer)
    }

    fn point_from(
        &self,
        request: PromptSessionRequest,
        from: SkillsFrom,
    ) -> Result<PromptSessionRequest, BackendError> {
        point_at_selected_skills(request, &self.skills_root, &self.repository, from)
    }

    fn plugin_package(&self, version: &str) -> PathBuf {
        self.plugins
            .join("official/pack")
            .join(version)
            .join("assets/review")
    }
}

fn write_skill(directory: &Path) -> PathBuf {
    fs::create_dir_all(directory).expect("skill directory");
    let manifest = directory.join("SKILL.md");
    fs::write(
        &manifest,
        "---\nname: review\ndescription: Reviews a change\n---\nInstructions",
    )
    .expect("skill manifest");
    manifest
}

fn text(value: &str) -> ContentBlock {
    ContentBlock::Text(TextContent::new(value))
}

/// Builds a message that picked these catalog IDs, all named `review`.
fn message(prompt: Vec<ContentBlock>, picked: &[&str]) -> PromptSessionRequest {
    PromptSessionRequest {
        message_id: None,
        queued: false,
        managed_intent_id: None,
        session_id: "session-1".to_string(),
        prompt,
        model: None,
        record_prompt: None,
        selected_skills: picked
            .iter()
            .map(|skill_id| SelectedSkill {
                skill_id: skill_id.to_string(),
                name: "review".to_string(),
            })
            .collect(),
    }
}

/// The paths the agent was given, checked to be numbered in order.
fn pointed_paths(request: &PromptSessionRequest) -> Vec<String> {
    let Some(ContentBlock::Text(block)) = request.prompt.last() else {
        panic!("expected a trailing text block");
    };
    block
        .text
        .lines()
        .filter_map(|line| line.strip_prefix("- [skill ")?.split_once(": review] "))
        .zip(1..)
        .map(|((marker, path), position)| {
            assert_eq!(marker, position.to_string());
            path.to_string()
        })
        .collect()
}

/// Two namesakes in one message each reach the agent as their own path, in mention order, while
/// the recorded turn stays what the user wrote.
#[test]
fn namesakes_reach_the_agent_as_their_own_paths_in_mention_order() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        let plugin = skills.plugin_package("1.0.0").join("SKILL.md");
        let marked = vec![text("compare [skill 1: review] with [skill 2: review]")];
        let written = Some(vec![text("compare $review with $review")]);
        let mut request = message(marked.clone(), &[PLUGIN_REVIEW, "local-review"]);
        request.record_prompt = written.clone();

        let sent = skills.point(request).expect("both skills are usable");

        assert_eq!(
            pointed_paths(&sent),
            vec![
                plugin.display().to_string(),
                skills.local.display().to_string()
            ]
        );
        assert_eq!(sent.prompt[..1], marked);
        assert_eq!(sent.record_prompt, written);
        assert_eq!(sent.selected_skills, Vec::new());
    });
}

/// The agent of a server project gets exactly the picked IDs and the names of the tool, no path.
#[test]
fn picks_in_a_server_project_are_loaded_by_id() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        let marked = vec![text("compare [skill 1: review] with [skill 2: review]")];
        let request = message(marked, &[PLUGIN_REVIEW, "local-review"]);
        let sent = skills
            .point_from(request, SkillsFrom::RemoteTool)
            .expect("both skills are usable");
        assert_eq!(
            pointed_paths(&sent),
            vec![
                format!("skill_id: {PLUGIN_REVIEW}"),
                "skill_id: local-review".to_string()
            ]
        );
        let Some(ContentBlock::Text(block)) = sent.prompt.last() else {
            panic!("expected a trailing text block");
        };
        assert!(block.text.contains("call the tool `remote_load_skill`"));
        assert!(!block.text.contains("SKILL.md"));
        assert_eq!(sent.selected_skills, Vec::new());
    });
}

/// What cannot go to a server refuses the whole message there, and only there.
#[cfg(unix)]
#[test]
fn a_pick_that_cannot_be_used_on_a_server_refuses_the_message() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        let link = skills.skills_root.join("review/outside");
        std::os::unix::fs::symlink(skills.temporary.path(), link).expect("link");
        let picked = || message(vec![text("[skill 1: review]")], &["local-review"]);
        let error = skills
            .point_from(picked(), SkillsFrom::RemoteTool)
            .expect_err("it must not be sent");
        assert_eq!(
            error.public_error(),
            &PublicError::SelectedSkillUnavailable(SelectedSkillUnavailableParams {
                skill_name: "review".to_string(),
                position: 1,
            })
        );
        skills.point(picked()).expect("usable on this computer");
    });
}

/// A pick made before an upgrade points at the version installed when the message is sent.
#[test]
fn a_pick_follows_its_plugin_to_the_upgraded_version() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        let upgraded = skills.install_plugin("2.0.0");

        let sent = skills
            .point(message(vec![text("[skill 1: review]")], &[PLUGIN_REVIEW]))
            .expect("the upgraded skill is usable");

        assert_eq!(pointed_paths(&sent), vec![upgraded.display().to_string()]);
    });
}

/// An uninstalled, broken or unreadable pick refuses the message even though a usable namesake remains.
#[test]
fn an_unusable_pick_refuses_the_message_instead_of_using_a_namesake() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        let refused = PublicError::SelectedSkillUnavailable(SelectedSkillUnavailableParams {
            skill_name: "review".to_string(),
            // The usable namesake comes first, so the refusal must name the second pick.
            position: 2,
        });

        let refuses = |picked: &str| {
            let error = skills
                .point(message(vec![text("$review")], &["local-review", picked]))
                .expect_err("an unusable pick must not be sent");
            assert_eq!(error.public_error(), &refused);
        };
        let manifest = skills.plugin_package("1.0.0").join("SKILL.md");

        refuses("plugin:official/gone:review");
        fs::remove_file(&manifest).expect("break the package");
        refuses(PLUGIN_REVIEW);
        // A link to itself cannot be read, even by root, which is not the same as being gone.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&manifest, &manifest).expect("make the manifest unreadable");
            refuses(PLUGIN_REVIEW);
        }
    });
}

/// A catalog that cannot be queried is Ora's own fault, so it must not blame the picked Skill.
#[test]
fn a_failing_catalog_is_not_reported_as_an_unusable_pick() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        rusqlite::Connection::open(skills.temporary.path().join("ora.sqlite3"))
            .expect("open catalog")
            .execute_batch("DROP TABLE skills")
            .expect("break the catalog");

        let error = skills
            .point(message(vec![text("$review")], &["local-review"]))
            .expect_err("a failing catalog must not be ignored");

        assert_eq!(
            error.public_error(),
            &PublicError::InternalError(Box::default())
        );
    });
}

/// A path under a marker the text lacks would leave the agent to guess, so it is never sent.
#[test]
fn refuses_a_prompt_that_does_not_mark_its_picks_in_order() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        for unmarked in [
            "$review and $review",
            "[skill 1: review] and $review",
            "[skill 2: review] and [skill 1: review]",
            "  ",
        ] {
            let error = skills
                .point(message(
                    vec![text(unmarked)],
                    &[PLUGIN_REVIEW, "local-review"],
                ))
                .expect_err("an unmarked pick must not be sent");
            assert_eq!(
                error.public_error(),
                &PublicError::InvalidRequest(EmptyErrorParams {}),
                "{unmarked}"
            );
        }
    });
}

/// A message without picks, and an empty one left for prompt validation to reject, pass unchanged.
#[test]
fn leaves_messages_without_picks_alone() {
    with_trace_logging(|| {
        let skills = Namesakes::installed();
        for plain in [
            message(vec![text("$review")], &[]),
            message(Vec::new(), &["local-review"]),
        ] {
            let sent = skills.point(plain.clone()).expect("nothing to point");
            assert_eq!(
                sent,
                PromptSessionRequest {
                    message_id: None,
                    selected_skills: Vec::new(),
                    ..plain
                }
            );
        }
    });
}
