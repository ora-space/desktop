use super::ServerSkills;
use crate::workspace::execution_tests::seeding_pool;
use ora_application::SkillRepository as _;
use ora_db::{PluginSkillProjection, SqliteSkillRepository};
use ora_domain::{AuditFields, Namespace, PluginId, Skill, SkillId};
use ora_remote_tools::{SkillProblem, Unsuited};
use pretty_assertions::assert_eq;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const PLUGIN_SKILL: &str = "plugin:official/pack:review";

/// A local Skill and one of a plugin, both named `review`.
struct Installed {
    directory: TempDir,
    skills: ServerSkills,
    repository: SqliteSkillRepository,
}

impl Installed {
    fn new() -> Self {
        let directory = TempDir::new().expect("create directory");
        let pool = seeding_pool(directory.path());
        let skills_root = directory.path().join("skills");
        write_skill(&skills_root.join("review"), "local text");
        let repository = SqliteSkillRepository::new(pool.clone());
        let skill = Skill::new(
            SkillId::new("local-review"),
            Namespace::local(),
            "review",
            "Reviews a change",
            AuditFields::new(1, 1, /*is_deleted*/ false),
        );
        repository
            .create_skill(skill.expect("valid skill"))
            .expect("insert local skill");
        let installed = Self {
            skills: ServerSkills::new(pool, &skills_root),
            repository,
            directory,
        };
        let package_root = installed.plugin().join("assets/review");
        write_skill(&package_root, "plugin text");
        installed.replace_plugin_skill(package_root, 2);
        installed
    }

    fn replace_plugin_skill(&self, package_root: PathBuf, now: i64) {
        self.repository
            .replace_plugin_skills(
                &PluginId::new("official", "pack").expect("plugin id"),
                "1.0.0",
                &[PluginSkillProjection {
                    name: "review".to_owned(),
                    description: "Reviews a change".to_owned(),
                    package_root,
                }],
                now,
            )
            .expect("insert plugin skill");
    }

    fn plugin(&self) -> PathBuf {
        self.directory.path().join("official.pack/1.0.0")
    }

    fn local(&self, file: &str) -> PathBuf {
        self.directory.path().join("skills/review").join(file)
    }

    /// The digest of what would be uploaded.
    fn digest(&self, id: &str) -> Result<String, SkillProblem> {
        let package = self.skills.package(id)?;
        assert_eq!(package.name, "review");
        Ok(package.manifest().digest().as_str().to_owned())
    }
}

fn write_skill(directory: &Path, text: &str) {
    fs::create_dir_all(directory).expect("create skill");
    let manifest = format!("---\nname: review\ndescription: Reviews a change\n---\n{text}");
    fs::write(directory.join("SKILL.md"), manifest).expect("write skill");
}

/// Ids tell namesakes apart, and a changed Skill is read as it is now.
#[test]
fn an_id_leads_to_its_own_skill() {
    let installed = Installed::new();
    let local = installed.digest("local-review").expect("local skill");
    let plugin = installed.digest(PLUGIN_SKILL).expect("plugin skill");
    assert_ne!(local, plugin);
    fs::write(installed.local("more"), "x").expect("change skill");
    assert_ne!(installed.digest("local-review"), Ok(local));
    assert_eq!(installed.digest("review"), Err(SkillProblem::Removed));
    fs::remove_file(installed.local("SKILL.md")).expect("break skill");
    assert_eq!(installed.digest("local-review"), Err(SkillProblem::Removed));
}

/// Settings exclude every Skill of the plugin, whether they are optional, filled in or readable.
#[test]
fn a_plugin_with_settings_offers_nothing() {
    let installed = Installed::new();
    let optional = r#"{ "schemaVersion": 1, "settings": { "note": {
        "type": "string", "title": "Note", "description": "Optional" } } }"#;
    for declaration in [optional, "{ broken"] {
        fs::write(installed.plugin().join("assets/config.json"), declaration)
            .expect("write declaration");
        let excluded = SkillProblem::Unsuited {
            name: "review".to_owned(),
            reason: Unsuited::NeedsConfiguration,
        };
        assert_eq!(installed.digest(PLUGIN_SKILL), Err(excluded));
    }
    assert!(installed.digest("local-review").is_ok());
}

/// Its settings are looked for in the plugin. Where the plugin cannot be told, nothing is offered.
#[test]
fn a_plugin_that_cannot_be_found_offers_nothing() {
    let installed = Installed::new();
    let package_root = installed.plugin().join("elsewhere/review");
    write_skill(&package_root, "plugin text");
    installed.replace_plugin_skill(package_root, 3);
    let problem = installed.digest(PLUGIN_SKILL).expect_err("no plugin");
    assert!(
        matches!(&problem, SkillProblem::Unreadable { name: Some(name), detail }
            if name == "review" && detail.contains("plugin cannot be checked")),
        "{problem:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_skill_with_a_link_to_other_files_is_named_with_the_link() {
    let installed = Installed::new();
    std::os::unix::fs::symlink(installed.plugin(), installed.local("data")).expect("create link");
    let excluded = SkillProblem::Unsuited {
        name: "review".to_owned(),
        reason: Unsuited::OutsideLink("data".to_owned()),
    };
    assert_eq!(installed.digest("local-review"), Err(excluded));
}
