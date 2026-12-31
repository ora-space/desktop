#[cfg(test)]
mod tests;

use crate::server_skills::examine_for_server;
use crate::skill_revision::SkillRevision;
use ora_agent_runtime::{
    RuntimeError, SkillAccess, SkillCatalogEntry, SkillCatalogSnapshot, SkillCatalogSource,
    SkillLocator,
};
use ora_application::{
    ApplicationError, FilesystemSkillStorage, RepositoryError, SkillRepository as _,
    skill_package_is_usable,
};
use ora_db::{DatabaseError, RepositoryPool, SqliteSkillRepository, SqliteWorkspaceRepository};
use ora_domain::{Skill, SkillId, SkillOrigin, WorkspaceId, WorkspaceLocation};
use ora_logging::ora_warn;
use ora_remote_tools::{DirectoryError, SKILL_ID_ARGUMENT, Tool};
use ora_utils::path::strip_verbatim_prefix;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Resolves live Skill catalog entries and host read roots directly from Ora's formal storage.
///
/// Local skills live under `<app_data>/atoms/skills/<name>` while plugin skills point directly
/// into their installed package directories under `<home>/plugins/installed`. Sessions whose project is
/// on a server get no path at all, since their Agents would run the scripts on this computer. They get
/// IDs for the tool that brings a Skill to the server.
#[derive(Clone)]
pub(crate) struct DesktopSkillCatalog {
    skill_repository: SqliteSkillRepository,
    workspaces: SqliteWorkspaceRepository,
    skills_root: PathBuf,
    plugins_installed_root: PathBuf,
    revision: SkillRevision,
}

impl DesktopSkillCatalog {
    /// Creates a catalog reader backed by the shared SQLite pool and Desktop storage roots.
    pub(crate) fn new(
        pool: RepositoryPool,
        skills_root: PathBuf,
        home_directory: &Path,
        revision: SkillRevision,
    ) -> Self {
        Self {
            skill_repository: SqliteSkillRepository::new(pool.clone()),
            workspaces: SqliteWorkspaceRepository::new(pool),
            skills_root: strip_verbatim_prefix(&skills_root),
            plugins_installed_root: strip_verbatim_prefix(&ora_plugin_manager::installed_root(
                home_directory,
            )),
            revision,
        }
    }

    /// Whether the files of this Workspace are on a server.
    fn is_on_server(&self, workspace_id: &WorkspaceId) -> Result<bool, DatabaseError> {
        let workspace = self.workspaces.find_workspace(workspace_id)?;
        Ok(workspace
            .is_some_and(|workspace| matches!(workspace.location, WorkspaceLocation::Ssh { .. })))
    }
}

/// Where a Skill's package lives, as both the sessions and the settings see it.
///
/// Both readers report what they found available as these paths (see `SkillRevision::observed`), so
/// the same Skills read by either one must give the same set, or each read would count a change.
pub(crate) fn skill_package_dir(skills_root: &Path, skill: &Skill) -> PathBuf {
    match &skill.origin {
        SkillOrigin::Local => strip_verbatim_prefix(&skills_root.join(&skill.name)),
        SkillOrigin::Plugin { package_root, .. } => strip_verbatim_prefix(package_root),
    }
}

/// What a reference to one Skill finds at the moment it is followed.
#[derive(Debug)]
pub(crate) enum ResolvedSkill {
    Usable {
        skill: Box<Skill>,
        skill_md_path: PathBuf,
    },
    /// Nothing is installed under this identity, or its package is confirmed missing or broken.
    Unusable,
    /// The package exists as far as anyone knows but could not be read, so nobody can vouch for it.
    Unreadable {
        skill: Box<Skill>,
        error: ApplicationError,
    },
}

/// Follows one catalog ID to the Skill it names right now, never to a namesake.
///
/// Workflow dispatch and chat messages share this rule. Only a failing catalog query is an error:
/// it says nothing about the Skill, so callers must not report it as one that is gone.
pub(crate) fn resolve_exact_skill(
    skills_root: &Path,
    skill_repository: &SqliteSkillRepository,
    catalog_skill_id: &str,
) -> Result<ResolvedSkill, RepositoryError> {
    Ok(
        match skill_repository.find_skill(&SkillId::new(catalog_skill_id))? {
            Some(skill) => resolve_cataloged_skill(skills_root, skill),
            None => ResolvedSkill::Unusable,
        },
    )
}

/// Checks the package of a Skill already found in the catalog.
pub(crate) fn resolve_cataloged_skill(skills_root: &Path, skill: Skill) -> ResolvedSkill {
    let storage = FilesystemSkillStorage::new(skills_root.to_path_buf());
    match skill_package_is_usable(&storage, &skill) {
        Ok(true) => ResolvedSkill::Usable {
            skill_md_path: skill_package_dir(skills_root, &skill).join("SKILL.md"),
            skill: Box::new(skill),
        },
        Ok(false) => ResolvedSkill::Unusable,
        Err(error) => ResolvedSkill::Unreadable {
            skill: Box::new(skill),
            error,
        },
    }
}

impl SkillCatalogSource for DesktopSkillCatalog {
    fn skill_catalog(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<SkillCatalogSnapshot, RuntimeError> {
        let is_on_server = self.is_on_server(workspace_id).map_err(|error| {
            RuntimeError::internal("failed to find out where a session's files are", error)
        })?;
        // Read first: a change that lands while the packages are read is counted on its own.
        let revision = self.revision.current();
        let skills = self.skill_repository.list_skills().map_err(|error| {
            RuntimeError::internal("failed to query skill catalog for session delivery", error)
        })?;
        let storage = FilesystemSkillStorage::new(self.skills_root.clone());
        let mut entries = Vec::with_capacity(skills.len());
        let mut usable = Vec::with_capacity(skills.len());
        let mut unreadable = BTreeSet::new();
        for skill in skills {
            let skill_md_path = skill_package_dir(&self.skills_root, &skill).join("SKILL.md");
            match skill_package_is_usable(&storage, &skill) {
                Ok(true) => {
                    usable.push(skill_md_path.clone());
                    let locator = if is_on_server {
                        let id = SkillLocator::Id(skill.id.to_string());
                        match examine_for_server(&self.skills_root, &skill) {
                            Ok(_) => id,
                            Err(DirectoryError::Unsuited(_)) => continue,
                            Err(error) => {
                                ora_warn!(
                                    skill_id = %skill.id,
                                    skill_name = %skill.name,
                                    error = %error,
                                    "failed to look through a skill for a server; treating its availability as unknown",
                                );
                                unreadable.insert(id);
                                continue;
                            }
                        }
                    } else {
                        SkillLocator::File(skill_md_path)
                    };
                    entries.push(SkillCatalogEntry {
                        name: skill.name,
                        description: skill.description,
                        locator,
                    });
                }
                Ok(false) => {}
                Err(error) => {
                    ora_warn!(
                        skill_id = %skill.id,
                        skill_name = %skill.name,
                        path = %skill_md_path.display(),
                        error = %error,
                        "failed to read skill package manifest; treating skill availability as unknown",
                    );
                    unreadable.insert(if is_on_server {
                        SkillLocator::Id(skill.id.to_string())
                    } else {
                        SkillLocator::File(skill_md_path)
                    });
                }
            }
        }
        self.revision
            .observed(revision, usable.into_iter().collect());
        Ok(SkillCatalogSnapshot {
            entries,
            unreadable,
            access: if is_on_server {
                SkillAccess::Tool {
                    name: Tool::LoadSkill.name(),
                    argument: SKILL_ID_ARGUMENT,
                }
            } else {
                SkillAccess::File
            },
        })
    }

    fn revision(&self) -> u64 {
        self.revision.current()
    }

    fn extra_read_roots(&self, workspace_id: &WorkspaceId) -> Vec<PathBuf> {
        match self.is_on_server(workspace_id) {
            Ok(false) => vec![
                self.skills_root.clone(),
                self.plugins_installed_root.clone(),
            ],
            Ok(true) => Vec::new(),
            Err(error) => {
                ora_warn!(
                    workspace_id = %workspace_id,
                    error = %error,
                    "it is not known where a session's files are; leaving out the Skill directories",
                );
                Vec::new()
            }
        }
    }
}
