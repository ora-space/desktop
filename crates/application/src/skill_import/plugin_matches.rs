use super::errors::SkillImportError;
use crate::SkillRepository;
use crate::skill::{SkillStorage, skill_package_is_usable};
use ora_domain::SkillOrigin;
use ora_skill_package::SkillBoundary;
use ora_utils::directory::{DirectoryFingerprint, digest_directory_content};
use std::{fs, path::Path};

/// Frozen identity, availability and content of a particular same-name plugin Skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginMatch {
    pub plugin_id: String,
    pub skill_id: String,
    pub available: bool,
    pub digest: Option<DirectoryFingerprint>,
}

/// Queries the whole active catalog and independently hashes each matching plugin package.
pub(crate) fn plugin_matches(
    repository: &impl SkillRepository,
    storage: &impl SkillStorage,
    name: &str,
) -> Result<Vec<PluginMatch>, SkillImportError> {
    let mut matching = Vec::new();
    for skill in repository
        .list_skills()
        .map_err(|error| SkillImportError::Repository {
            message: error.to_string(),
        })?
    {
        if !skill.name.eq_ignore_ascii_case(name) || skill.audit_fields.is_deleted {
            continue;
        }
        if let SkillOrigin::Plugin {
            plugin_id,
            package_root,
        } = &skill.origin
        {
            let available = skill_package_is_usable(storage, &skill).unwrap_or(false);
            matching.push(PluginMatch {
                plugin_id: plugin_id.to_string(),
                skill_id: skill.id.to_string(),
                available,
                digest: digest_directory_content(package_root).ok(),
            });
        }
    }
    matching.sort_by(|left, right| left.skill_id.cmp(&right.skill_id));
    Ok(matching)
}

/// Hashes exactly the manifest-owned files, excluding any nested Skill boundaries.
pub(crate) fn boundary_digest(
    snapshot: &Path,
    boundary: &SkillBoundary,
) -> Option<DirectoryFingerprint> {
    let root = boundary.manifest_path.parent()?;
    let isolated = tempfile::tempdir().ok()?;
    for file in &boundary.files {
        let relative = file.relative_path.strip_prefix(&root)?;
        let target = relative.to_path(isolated.path());
        fs::create_dir_all(target.parent()?).ok()?;
        fs::copy(file.relative_path.to_path(snapshot), target).ok()?;
    }
    digest_directory_content(isolated.path()).ok()
}
