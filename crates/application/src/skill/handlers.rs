use crate::skill::mapper::{map_skill, map_skill_details};
use crate::skill::package_health::{
    claim_untracked_name, commit_existing_package, commit_restored_package,
    commit_unclaimed_package, has_usable_package, manifest_is_usable, package_availability,
    persist_promoted_package, read_skill_manifest,
};
use crate::skill::ports::{SkillIdGenerator, SkillRepository};
use crate::skill::storage::{SkillStorage, SkillStorageError};
use crate::{ApplicationError, Clock};
use gray_matter::{Matter, engine::YAML};
use ora_contracts::{
    CreateSkillRequest, CreateSkillResponse, DeleteSkillRequest, DeleteSkillResponse,
    GetSkillRequest, GetSkillResponse, ListSkillsRequest, ListSkillsResponse, SkillAvailability,
    UpdateSkillRequest, UpdateSkillResponse,
};
use ora_domain::{
    AuditFields, Namespace, PluginOriginCatalog, PluginOriginSource, Skill, SkillId, SkillOrigin,
};
use ora_skill_package::manifest::{render_manifest, rewrite_manifest, rewrite_manifest_body};

/// Origin snapshot for handlers that only ever return user-owned Skills.
///
/// Create and update work in the local namespace, and update rejects read-only plugin Skills
/// before writing, so their responses never carry a plugin origin that a snapshot would name.
static LOCAL_ONLY: PluginOriginCatalog = PluginOriginCatalog::UNTRACKED;

/// Handles atomic creation of a reusable skill definition (database plus formal directory).
pub struct CreateSkillHandler<Repository, Storage, IdGenerator, ClockSource> {
    repository: Repository,
    storage: Storage,
    id_generator: IdGenerator,
    clock: ClockSource,
}

impl<Repository, Storage, IdGenerator, ClockSource>
    CreateSkillHandler<Repository, Storage, IdGenerator, ClockSource>
{
    pub fn new(
        repository: Repository,
        storage: Storage,
        id_generator: IdGenerator,
        clock: ClockSource,
    ) -> Self {
        Self {
            repository,
            storage,
            id_generator,
            clock,
        }
    }
}

impl<Repository, Storage, IdGenerator, ClockSource>
    CreateSkillHandler<Repository, Storage, IdGenerator, ClockSource>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    IdGenerator: SkillIdGenerator,
    ClockSource: Clock,
{
    /// Creates a normalized skill and its minimal manifest atomically.
    pub fn handle(
        &self,
        request: CreateSkillRequest,
    ) -> Result<CreateSkillResponse, ApplicationError> {
        let _mutation = self.storage.mutation_lock().lock().map_err(|error| {
            ApplicationError::from_skill_storage_error(SkillStorageError::OperationFailed {
                message: error.to_string(),
            })
        })?;
        let name = request.name.trim().to_string();
        let namespace = Namespace::local();
        let now = self.clock.now_timestamp_millis();
        if let Some(existing) = self
            .repository
            .find_skill_by_name(&namespace, &name)
            .map_err(ApplicationError::from_skill_repository_error)?
        {
            if has_usable_package(&self.storage, &existing.name)? {
                return Err(ApplicationError::SkillNameConflict {
                    namespace: namespace.to_string(),
                    name,
                });
            }
            let restored = restore_unavailable_skill(
                &self.repository,
                &self.storage,
                existing,
                name,
                request.description,
                request.content.as_deref(),
                now,
            )?;
            return Ok(CreateSkillResponse {
                skill: map_skill(restored, SkillAvailability::Available, &LOCAL_ONLY),
            });
        }

        let had_untracked_package = self.storage.formal_exists(&name);
        let skill = Skill::new(
            self.id_generator.generate_skill_id(),
            namespace,
            name,
            request.description,
            AuditFields::new(now, now, /*is_deleted*/ false),
        )
        .map_err(ApplicationError::from_skill_domain_error)?;

        let staging = self
            .storage
            .create_staging()
            .map_err(ApplicationError::from_skill_storage_error)?;
        let manifest = render_manifest(
            &skill.name,
            &skill.description,
            request.content.as_deref().unwrap_or(""),
        );
        self.storage
            .write_manifest(&staging, manifest.as_bytes())
            .map_err(ApplicationError::from_skill_storage_error)?;
        let promoted = commit_unclaimed_package(
            &self.storage,
            &skill.id,
            &skill.name,
            &staging,
            had_untracked_package,
        )?;
        let created = persist_promoted_package(&self.storage, &promoted, || {
            self.repository.create_skill(skill)
        })
        .map_err(ApplicationError::from_skill_repository_error)?;

        Ok(CreateSkillResponse {
            skill: map_skill(created, SkillAvailability::Available, &LOCAL_ONLY),
        })
    }
}

/// Handles lookup of one reusable skill definition.
pub struct GetSkillHandler<Repository, Storage, Origins> {
    repository: Repository,
    storage: Storage,
    origins: Origins,
}

impl<Repository, Storage, Origins> GetSkillHandler<Repository, Storage, Origins> {
    pub fn new(repository: Repository, storage: Storage, origins: Origins) -> Self {
        Self {
            repository,
            storage,
            origins,
        }
    }
}

impl<Repository, Storage, Origins> GetSkillHandler<Repository, Storage, Origins>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    Origins: PluginOriginSource,
{
    /// Loads one visible skill or reports a stable not-found error.
    pub fn handle(&self, request: GetSkillRequest) -> Result<GetSkillResponse, ApplicationError> {
        let skill_id = SkillId::new(request.skill_id);
        let skill = self
            .repository
            .find_skill(&skill_id)
            .map_err(ApplicationError::from_skill_repository_error)?
            .ok_or_else(|| ApplicationError::SkillNotFound {
                skill_id: skill_id.to_string(),
            })?;
        let manifest = read_skill_manifest(&self.storage, &skill)?;
        let origins = self.origins.plugin_origins();
        let Some(manifest) = manifest else {
            return Ok(GetSkillResponse {
                skill: map_skill_details(
                    skill,
                    String::new(),
                    SkillAvailability::Unavailable,
                    &origins,
                ),
            });
        };
        if !manifest_is_usable(&manifest) {
            return Ok(GetSkillResponse {
                skill: map_skill_details(
                    skill,
                    String::new(),
                    SkillAvailability::Unavailable,
                    &origins,
                ),
            });
        }
        let content = std::str::from_utf8(&manifest)
            .ok()
            .and_then(|text| Matter::<YAML>::new().parse::<serde_json::Value>(text).ok())
            .map(|parsed| parsed.content)
            .unwrap_or_default();
        Ok(GetSkillResponse {
            skill: map_skill_details(skill, content, SkillAvailability::Available, &origins),
        })
    }
}

/// Handles listing reusable skill definitions.
pub struct ListSkillsHandler<Repository, Storage, Origins> {
    repository: Repository,
    storage: Storage,
    origins: Origins,
}

impl<Repository, Storage, Origins> ListSkillsHandler<Repository, Storage, Origins> {
    pub fn new(repository: Repository, storage: Storage, origins: Origins) -> Self {
        Self {
            repository,
            storage,
            origins,
        }
    }
}

impl<Repository, Storage, Origins> ListSkillsHandler<Repository, Storage, Origins>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    Origins: PluginOriginSource,
{
    /// Lists every visible skill and reports whether its formal package is still loadable.
    ///
    /// A package that cannot be read is reported as `Unknown` instead of failing the list.
    /// An unreachable storage root is diagnosed once and reported through
    /// [`ListSkillsResponse::storage_root_reachable`] instead of letting each local row look
    /// like an independent package failure.
    pub fn handle(
        &self,
        request: ListSkillsRequest,
    ) -> Result<ListSkillsResponse, ApplicationError> {
        self.handle_observed(request, |_| {})
    }

    /// Lists like [`Self::handle`] and hands the Skills it found available to `observe`.
    ///
    /// Availability also changes with package files, which commit nothing; a caller that tracks
    /// it learns what this read saw without reading the packages a second time. A list that fails
    /// observes nothing.
    pub fn handle_observed(
        &self,
        _request: ListSkillsRequest,
        observe: impl FnOnce(&[Skill]),
    ) -> Result<ListSkillsResponse, ApplicationError> {
        let skills = self
            .repository
            .list_skills()
            .map_err(ApplicationError::from_skill_repository_error)?;
        let storage_root_reachable = match self.storage.check_formal_root() {
            Ok(()) => true,
            Err(error) => {
                ora_logging::ora_warn!(
                    error = %error,
                    "skill storage root is unreachable; reporting local skill availability as unknown"
                );
                false
            }
        };
        let origins = self.origins.plugin_origins();
        let mut mapped = Vec::new();
        let mut available = Vec::new();
        for skill in skills {
            let availability =
                if !storage_root_reachable && matches!(&skill.origin, SkillOrigin::Local) {
                    SkillAvailability::Unknown
                } else {
                    package_availability(&self.storage, &skill)
                };
            if availability == SkillAvailability::Available {
                available.push(skill.clone());
            }
            mapped.push(map_skill(skill, availability, &origins));
        }
        observe(&available);
        Ok(ListSkillsResponse {
            skills: mapped,
            storage_root_reachable,
            local_skill_names_for_export: Default::default(),
            retired_skill_ids: None,
        })
    }
}

/// Handles atomic replacement of reusable skill definitions including folder renames.
pub struct UpdateSkillHandler<Repository, Storage, ClockSource> {
    repository: Repository,
    storage: Storage,
    clock: ClockSource,
}

impl<Repository, Storage, ClockSource> UpdateSkillHandler<Repository, Storage, ClockSource> {
    pub fn new(repository: Repository, storage: Storage, clock: ClockSource) -> Self {
        Self {
            repository,
            storage,
            clock,
        }
    }
}

impl<Repository, Storage, ClockSource> UpdateSkillHandler<Repository, Storage, ClockSource>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    ClockSource: Clock,
{
    /// Replaces editable skill fields while preserving identity, creation time, and package
    /// content that the user did not modify.
    pub fn handle(
        &self,
        request: UpdateSkillRequest,
    ) -> Result<UpdateSkillResponse, ApplicationError> {
        let _mutation = self.storage.mutation_lock().lock().map_err(|error| {
            ApplicationError::from_skill_storage_error(SkillStorageError::OperationFailed {
                message: error.to_string(),
            })
        })?;
        let skill_id = SkillId::new(request.skill_id);
        let existing = self
            .repository
            .find_skill(&skill_id)
            .map_err(ApplicationError::from_skill_repository_error)?
            .ok_or_else(|| ApplicationError::SkillNotFound {
                skill_id: skill_id.to_string(),
            })?;
        if existing.is_read_only() {
            return Err(ApplicationError::SkillReadOnly);
        }

        let name = request.name.trim().to_string();
        reject_conflicting_name(&self.repository, &existing.namespace, &name, &existing.id)?;
        if !has_usable_package(&self.storage, &existing.name)? {
            let restored = restore_unavailable_skill(
                &self.repository,
                &self.storage,
                existing,
                name,
                request.description,
                request.content.as_deref(),
                self.clock.now_timestamp_millis(),
            )?;
            return Ok(UpdateSkillResponse {
                skill: map_skill(restored, SkillAvailability::Available, &LOCAL_ONLY),
            });
        }

        let previous_updated_at = existing.audit_fields.updated_at;
        let updated_at = next_updated_at(previous_updated_at, self.clock.now_timestamp_millis());
        let skill = Skill::new(
            skill_id,
            existing.namespace,
            name,
            request.description,
            AuditFields::new(
                existing.audit_fields.created_at,
                updated_at,
                /*is_deleted*/ false,
            ),
        )
        .map_err(ApplicationError::from_skill_domain_error)?;

        let staging = self
            .storage
            .create_staging()
            .map_err(ApplicationError::from_skill_storage_error)?;
        // Preserve every package file the user did not modify; only the manifest is rewritten.
        self.storage
            .stage_existing(&existing.name, &staging)
            .map_err(ApplicationError::from_skill_storage_error)?;
        let rewritten = match self
            .storage
            .read_manifest(&existing.name)
            .map_err(ApplicationError::from_skill_storage_error)?
        {
            Some(content) => match request.content.as_deref() {
                Some(body) => {
                    rewrite_manifest_body(&content, &skill.name, &skill.description, body)
                }
                None => rewrite_manifest(&content, &skill.name, &skill.description),
            }
            .map_err(ApplicationError::from_manifest_error)?,
            None => render_manifest(
                &skill.name,
                &skill.description,
                request.content.as_deref().unwrap_or(""),
            ),
        };
        self.storage
            .write_manifest(&staging, rewritten.as_bytes())
            .map_err(ApplicationError::from_skill_storage_error)?;
        let promoted = commit_existing_package(
            &self.storage,
            &skill.id,
            previous_updated_at,
            &skill.name,
            &existing.name,
            &staging,
        )?;
        let updated = persist_promoted_package(&self.storage, &promoted, || {
            self.repository.update_skill(skill)
        });
        let updated = updated.map_err(ApplicationError::from_skill_repository_error)?;

        Ok(UpdateSkillResponse {
            skill: map_skill(updated, SkillAvailability::Available, &LOCAL_ONLY),
        })
    }
}

/// Returns a timestamp that always distinguishes an update from its previous database version.
pub(crate) fn next_updated_at(previous_updated_at: i64, clock_updated_at: i64) -> i64 {
    clock_updated_at.max(previous_updated_at.saturating_add(1))
}

/// Handles atomic soft deletion of reusable skill definitions and their formal directories.
pub struct DeleteSkillHandler<Repository, Storage, ClockSource> {
    repository: Repository,
    storage: Storage,
    clock: ClockSource,
}

impl<Repository, Storage, ClockSource> DeleteSkillHandler<Repository, Storage, ClockSource> {
    pub fn new(repository: Repository, storage: Storage, clock: ClockSource) -> Self {
        Self {
            repository,
            storage,
            clock,
        }
    }
}

impl<Repository, Storage, ClockSource> DeleteSkillHandler<Repository, Storage, ClockSource>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    ClockSource: Clock,
{
    /// Soft-deletes one visible skill and removes its formal directory atomically.
    pub fn handle(
        &self,
        request: DeleteSkillRequest,
    ) -> Result<DeleteSkillResponse, ApplicationError> {
        let _mutation = self.storage.mutation_lock().lock().map_err(|error| {
            ApplicationError::from_skill_storage_error(SkillStorageError::OperationFailed {
                message: error.to_string(),
            })
        })?;
        let skill_id = SkillId::new(request.skill_id);
        let existing = self
            .repository
            .find_skill(&skill_id)
            .map_err(ApplicationError::from_skill_repository_error)?
            .ok_or_else(|| ApplicationError::SkillNotFound {
                skill_id: skill_id.to_string(),
            })?;
        if existing.is_read_only() {
            return Err(ApplicationError::SkillReadOnly);
        }

        let handle = match self.storage.commit_delete(&existing.name, &skill_id) {
            Ok(handle) => Some(handle),
            Err(SkillStorageError::FormalDirectoryMissing { .. }) => None,
            Err(error) => return Err(ApplicationError::from_skill_storage_error(error)),
        };
        let deleted = self
            .repository
            .soft_delete_skill(&skill_id, self.clock.now_timestamp_millis())
            .map_err(|error| {
                if let Some(handle) = &handle {
                    let _ = self.storage.rollback_delete(handle);
                }
                ApplicationError::from_skill_repository_error(error)
            })?;
        if !deleted {
            if let Some(handle) = &handle {
                let _ = self.storage.rollback_delete(handle);
            }
            return Err(ApplicationError::SkillNotFound {
                skill_id: skill_id.to_string(),
            });
        }
        if let Some(handle) = handle {
            self.storage
                .finish_delete(&handle)
                .map_err(ApplicationError::from_skill_storage_error)?;
        } else {
            // The catalog row is gone; free the name so a later import is not blocked
            // by a leftover that `exists()` missed when the package was already absent.
            claim_untracked_name(&self.storage, &existing.name)?;
        }

        Ok(DeleteSkillResponse {
            skill_id: skill_id.to_string(),
        })
    }
}

/// Rejects a rename that would collide with a different visible skill.
fn reject_conflicting_name<Repository: SkillRepository>(
    repository: &Repository,
    namespace: &Namespace,
    name: &str,
    own_id: &SkillId,
) -> Result<(), ApplicationError> {
    match repository
        .find_skill_by_name(namespace, name)
        .map_err(ApplicationError::from_skill_repository_error)?
    {
        Some(other) if &other.id != own_id => Err(ApplicationError::SkillNameConflict {
            namespace: namespace.to_string(),
            name: name.to_string(),
        }),
        _ => Ok(()),
    }
}

/// Writes a new formal package onto an unavailable catalog row, preserving its identity.
///
/// Restoring in place copies any leftover package files first so a truncated `SKILL.md`
/// does not destroy sibling scripts; the manifest is then replaced.
fn restore_unavailable_skill<Repository, Storage>(
    repository: &Repository,
    storage: &Storage,
    existing: Skill,
    name: String,
    description: String,
    content: Option<&str>,
    now: i64,
) -> Result<Skill, ApplicationError>
where
    Repository: SkillRepository,
    Storage: SkillStorage,
{
    let previous_updated_at = existing.audit_fields.updated_at;
    let updated_at = next_updated_at(previous_updated_at, now);
    let skill = Skill::new(
        existing.id.clone(),
        existing.namespace.clone(),
        name,
        description,
        AuditFields::new(
            existing.audit_fields.created_at,
            updated_at,
            /*is_deleted*/ false,
        ),
    )
    .map_err(ApplicationError::from_skill_domain_error)?;
    if skill.name != existing.name && storage.formal_exists(&skill.name) {
        return Err(ApplicationError::SkillNameConflict {
            namespace: skill.namespace.to_string(),
            name: skill.name,
        });
    }
    let staging = storage
        .create_staging()
        .map_err(ApplicationError::from_skill_storage_error)?;
    // Preserve the entire residual package for both same-name restore and rename.
    if storage.formal_exists(&existing.name) {
        storage
            .stage_existing(&existing.name, &staging)
            .map_err(ApplicationError::from_skill_storage_error)?;
    }
    let manifest = render_manifest(&skill.name, &skill.description, content.unwrap_or(""));
    storage
        .write_manifest(&staging, manifest.as_bytes())
        .map_err(ApplicationError::from_skill_storage_error)?;
    let promoted = commit_restored_package(
        storage,
        &skill.namespace,
        &skill.id,
        Some(previous_updated_at),
        &skill.name,
        &existing.name,
        &staging,
    )?;
    let updated = persist_promoted_package(storage, &promoted, || repository.update_skill(skill));
    updated.map_err(ApplicationError::from_skill_repository_error)
}
