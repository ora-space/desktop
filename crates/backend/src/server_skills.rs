//! Which installed Skills can be used for projects on a server, and what goes there.

use crate::skill_catalog::{ResolvedSkill, resolve_exact_skill, skill_package_dir};
use ora_contracts::ServerSkillExclusion;
use ora_db::{RepositoryPool, SqliteSkillRepository};
use ora_domain::{Skill, SkillOrigin};
use ora_plugin_config::{ConfigurationError, ConfigurationService};
use ora_plugin_manager::contributing_package_root;
use ora_remote_tools::{DirectoryError, SkillDirectory, SkillPackage, SkillProblem, Unsuited};
use std::io;
use std::path::{Path, PathBuf};

/// Reads Skills for servers from the same catalog and packages that local sessions use.
#[derive(Clone)]
pub(crate) struct ServerSkills {
    repository: SqliteSkillRepository,
    skills_root: PathBuf,
}

impl ServerSkills {
    pub(crate) fn new(pool: RepositoryPool, skills_root: &Path) -> Self {
        Self {
            repository: SqliteSkillRepository::new(pool),
            skills_root: skills_root.to_path_buf(),
        }
    }

    /// Reads one Skill by its catalog ID, never a namesake.
    pub(crate) fn package(&self, id: &str) -> Result<SkillPackage, SkillProblem> {
        let unreadable = |name, detail: String| SkillProblem::Unreadable { name, detail };
        let skill = match resolve_exact_skill(&self.skills_root, &self.repository, id) {
            Ok(ResolvedSkill::Usable { skill, .. }) => skill,
            Ok(ResolvedSkill::Unusable) => return Err(SkillProblem::Removed),
            Ok(ResolvedSkill::Unreadable { error, .. }) => {
                return Err(unreadable(None, error.to_string()));
            }
            Err(error) => return Err(unreadable(None, error.to_string())),
        };
        let name = skill.name.clone();
        examine_for_server(&self.skills_root, &skill)
            .and_then(|directory| directory.read(name.clone()))
            .map_err(|error| match error {
                DirectoryError::Unsuited(reason) => SkillProblem::Unsuited { name, reason },
                DirectoryError::Unreadable { .. } => unreadable(Some(name), error.to_string()),
            })
    }
}

/// Decides whether an installed Skill can be offered for projects on a server.
///
/// The catalog of a session, loading, a message that picked the Skill and the lists people see all
/// ask here, so none of them can offer what another refuses. No file is read, only looked at.
pub(crate) fn examine_for_server(
    skills_root: &Path,
    skill: &Skill,
) -> Result<SkillDirectory, DirectoryError> {
    if let SkillOrigin::Plugin { package_root, .. } = &skill.origin {
        // Without the plugin nobody can tell whether it has settings.
        let plugin = contributing_package_root(package_root).ok_or_else(|| {
            unreadable(
                package_root,
                "it is not where a plugin keeps its skills, so the plugin cannot be checked",
            )
        })?;
        if declares_configuration(plugin)? {
            return Err(Unsuited::NeedsConfiguration.into());
        }
    }
    SkillDirectory::examine(&skill_package_dir(skills_root, skill))
}

/// Whether the plugin has settings, filled in or not: its scripts may ask for them.
fn declares_configuration(plugin: &Path) -> Result<bool, DirectoryError> {
    match ConfigurationService::declaration_from_package(plugin) {
        Ok(declaration) => Ok(declaration.is_some()),
        Err(ConfigurationError::InvalidDeclaration(_)) => Ok(true),
        Err(error) => Err(unreadable(plugin, error)),
    }
}

fn unreadable(
    path: &Path,
    source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> DirectoryError {
    DirectoryError::Unreadable {
        path: path.display().to_string(),
        source: io::Error::other(source),
    }
}

/// The reason as clients get it, without the file concerned.
pub(crate) fn exclusion(reason: &Unsuited) -> ServerSkillExclusion {
    match reason {
        Unsuited::OutsideLink(_) => ServerSkillExclusion::OutsideLink,
        Unsuited::UnusableFile(_) => ServerSkillExclusion::UnusableFile,
        Unsuited::TooManyFiles => ServerSkillExclusion::TooManyFiles,
        Unsuited::TooLarge => ServerSkillExclusion::TooLarge,
        Unsuited::NeedsConfiguration => ServerSkillExclusion::NeedsConfiguration,
    }
}

#[cfg(test)]
mod tests;
