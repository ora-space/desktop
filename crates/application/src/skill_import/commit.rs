use super::plugin_matches::{boundary_digest, plugin_matches};
use super::ports::{
    CandidateDecision, CandidateResultStatus, ConflictSkillInfo, EXISTING_PACKAGE_UNREADABLE_CODE,
    ImportCandidate, ImportResult, ImportSessionState, SkillImportProgressEvent,
    SkillImportRepository, SkillImportWrite,
};
use crate::skill::{
    SkillNameClaimedError, SkillStorage, commit_existing_package, commit_restored_package,
    commit_unclaimed_package, has_usable_package, next_updated_at, persist_promoted_package,
};
use crate::{ApplicationError, Clock, SkillRepository};
use ora_domain::{AuditFields, Namespace, Skill, SkillId};
use ora_skill_package::{
    Limits,
    manifest::{parse_manifest, rewrite_manifest},
};
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Internal snapshot handle materialized from the session's source tree.
pub(crate) struct SnapshotHandle {
    root: std::path::PathBuf,
}

/// The catalog target an unambiguous import would write to.
enum ImportTarget {
    New,
    RestoreActive(Skill),
    RestoreRetired(Skill),
}

impl ImportTarget {
    /// Returns the existing catalog row, if any, whose identity is reused.
    fn existing(&self) -> Option<&Skill> {
        match self {
            Self::New => None,
            Self::RestoreActive(skill) | Self::RestoreRetired(skill) => Some(skill),
        }
    }

    /// Returns the row that still owns the package directory.
    ///
    /// A deleted row owns nothing, so a directory under its name is an untracked package. Startup
    /// recovery cannot see deleted rows and restores the directory only if it was journaled as one.
    fn package_owner(&self) -> Option<&Skill> {
        match self {
            Self::New | Self::RestoreRetired(_) => None,
            Self::RestoreActive(skill) => Some(skill),
        }
    }
}

/// The outcome of processing one candidate during the background commit.
#[derive(Debug, Clone)]
pub(crate) enum CandidateOutcome {
    Imported,
    Overwritten,
    Skipped,
    StaleConflict,
    Failed { error_code: String },
}

impl CandidateOutcome {
    /// Converts the outcome into its stored result projection.
    fn into_result(self, candidate: &ImportCandidate) -> ImportResult {
        let (status, error_code) = match self {
            CandidateOutcome::Imported => (CandidateResultStatus::Imported, None),
            CandidateOutcome::Overwritten => (CandidateResultStatus::Overwritten, None),
            CandidateOutcome::Skipped => (CandidateResultStatus::Skipped, None),
            CandidateOutcome::StaleConflict => (CandidateResultStatus::StaleConflict, None),
            CandidateOutcome::Failed { error_code } => {
                (CandidateResultStatus::Failed, Some(error_code))
            }
        };
        ImportResult {
            candidate_id: candidate.candidate_id.clone(),
            name: candidate.name.clone(),
            status,
            error_code,
        }
    }
}

/// Runs the whole commit in a detached thread: sequential candidates, per-item continuation.
///
/// The session state is mutated under its mutex so GET requests observe progress live, and the
/// temporary source snapshot is removed only after the last candidate finishes.
pub(crate) fn run_commit<Repository, Storage, IdGenerator, ClockSource, Progress>(
    repository: Repository,
    storage: Storage,
    id_generator: IdGenerator,
    clock: ClockSource,
    progress_publisher: Progress,
    session: Arc<Mutex<ImportSessionState>>,
) where
    Repository: SkillImportRepository + Send + Sync + 'static,
    Storage: SkillStorage + Send + Sync + 'static,
    IdGenerator: super::ports::SkillImportIdGenerator + Send + Sync + 'static,
    ClockSource: Clock + Send + Sync + 'static,
    Progress: super::ports::SkillImportProgressPublisher + Send + Sync + 'static,
{
    let locked = match session.lock() {
        Ok(state) => state,
        Err(_) => return,
    };
    let candidates = locked.candidates.clone();
    let decisions = locked.frozen_decisions.clone().unwrap_or_default();
    let session_root = locked.session_root.clone();
    drop(locked);

    let decisions: HashMap<String, CandidateDecision> = decisions.into_iter().collect();
    let snapshot = SnapshotHandle {
        root: session_root.join("snapshot"),
    };
    let mut reserved_names: HashSet<String> = candidates
        .iter()
        .filter(|candidate| candidate.status != super::ports::CandidateStatus::Invalid)
        .map(|candidate| candidate.name.to_ascii_lowercase())
        .collect();
    let mut duplicate_renames = HashSet::new();
    for candidate in &candidates {
        if candidate.status == super::ports::CandidateStatus::PluginConflict
            && let Some(CandidateDecision::Rename { new_name }) =
                decisions.get(&candidate.candidate_id)
            && !reserved_names.insert(new_name.to_ascii_lowercase())
        {
            duplicate_renames.insert(new_name.to_ascii_lowercase());
        }
    }
    let mut ordered = candidates;
    ordered.sort_by(|left, right| left.source_path.cmp(&right.source_path));

    for candidate in &ordered {
        let outcome = if candidate.status == super::ports::CandidateStatus::PluginConflict
            && matches!(decisions.get(&candidate.candidate_id), Some(CandidateDecision::Rename { new_name }) if duplicate_renames.contains(&new_name.to_ascii_lowercase()))
        {
            CandidateOutcome::StaleConflict
        } else {
            commit_candidate(
                &repository,
                &storage,
                &id_generator,
                &clock,
                &snapshot,
                candidate,
                &decisions,
            )
        };
        let mut result = outcome.into_result(candidate);
        if candidate.status == super::ports::CandidateStatus::PluginConflict
            && result.status == CandidateResultStatus::Imported
            && let Some(CandidateDecision::Rename { new_name }) =
                decisions.get(&candidate.candidate_id)
        {
            result.name = new_name.clone();
        }
        if let Ok(mut state) = session.lock() {
            // Preparation only counts importable candidates in `total`; invalid and unreadable
            // candidates still report their failure result but must not advance `processed` or
            // progress events.
            let counts_progress = !matches!(
                candidate.status,
                super::ports::CandidateStatus::Invalid | super::ports::CandidateStatus::Unreadable
            );
            if counts_progress {
                state.processed += 1;
            }
            state.results.push(result);
            if counts_progress {
                progress_publisher.publish(SkillImportProgressEvent {
                    session_id: state.id.clone(),
                    total: state.total,
                    processed: state.processed,
                });
            }
        }
    }

    if let Ok(mut state) = session.lock() {
        state.status = ora_contracts::SkillImportSessionStatus::Completed;
        state.terminal_at = Some(clock.now_timestamp_millis());
    }
    let _ = std::fs::remove_dir_all(&session_root);
}

/// Commits one candidate under its frozen decision, never aborting sibling candidates.
fn commit_candidate<Repository, Storage, IdGenerator, ClockSource>(
    repository: &Repository,
    storage: &Storage,
    id_generator: &IdGenerator,
    clock: &ClockSource,
    snapshot: &SnapshotHandle,
    candidate: &ImportCandidate,
    decisions: &HashMap<String, CandidateDecision>,
) -> CandidateOutcome
where
    Repository: SkillImportRepository,
    Storage: SkillStorage,
    IdGenerator: super::ports::SkillImportIdGenerator,
    ClockSource: Clock,
{
    // Hold the local mutation until the candidate commits or rolls back. Plugin names
    // are still revalidated atomically at the catalog boundary.
    let Ok(_mutation) = storage.mutation_lock().lock() else {
        return CandidateOutcome::Failed {
            error_code: "skill_storage_error".to_string(),
        };
    };
    if matches!(
        candidate.status,
        super::ports::CandidateStatus::Ready | super::ports::CandidateStatus::PluginConflict
    ) {
        let current = match plugin_matches(repository, storage, &candidate.name) {
            Ok(current) => current,
            Err(_) => {
                return CandidateOutcome::Failed {
                    error_code: "skill_repository_error".to_string(),
                };
            }
        };
        if current != candidate.plugin_matches
            || (!current.is_empty()
                && boundary_digest(&snapshot.root, &candidate.boundary) != candidate.source_digest)
        {
            return CandidateOutcome::StaleConflict;
        }
    }
    match candidate.status {
        super::ports::CandidateStatus::Invalid => CandidateOutcome::Failed {
            error_code: "invalid_candidate".to_string(),
        },
        super::ports::CandidateStatus::Unreadable => CandidateOutcome::Failed {
            error_code: EXISTING_PACKAGE_UNREADABLE_CODE.to_string(),
        },
        super::ports::CandidateStatus::Ready => import_new(
            repository,
            storage,
            id_generator,
            clock,
            snapshot,
            candidate,
            /*new_name*/ None,
        ),
        super::ports::CandidateStatus::PluginConflict => match decisions
            .get(&candidate.candidate_id)
        {
            Some(CandidateDecision::Skip) => CandidateOutcome::Skipped,
            Some(CandidateDecision::ImportLocal) => import_new(
                repository,
                storage,
                id_generator,
                clock,
                snapshot,
                candidate,
                /*new_name*/ None,
            ),
            Some(CandidateDecision::Rename { new_name }) => {
                let occupied = repository.list_skills().map(|skills| {
                    skills.iter().any(|skill| {
                        !skill.audit_fields.is_deleted && skill.name.eq_ignore_ascii_case(new_name)
                    })
                });
                match occupied {
                    Ok(false) => import_new(
                        repository,
                        storage,
                        id_generator,
                        clock,
                        snapshot,
                        candidate,
                        Some(new_name),
                    ),
                    Ok(true) => CandidateOutcome::StaleConflict,
                    Err(_) => CandidateOutcome::Failed {
                        error_code: "skill_repository_error".to_string(),
                    },
                }
            }
            Some(CandidateDecision::Overwrite) | None => CandidateOutcome::Failed {
                error_code: "decision_missing".to_string(),
            },
        },
        super::ports::CandidateStatus::Conflict => match decisions.get(&candidate.candidate_id) {
            Some(CandidateDecision::Skip) => CandidateOutcome::Skipped,
            Some(CandidateDecision::Overwrite) => overwrite_existing(
                repository,
                storage,
                id_generator,
                clock,
                snapshot,
                candidate,
            ),
            Some(CandidateDecision::ImportLocal | CandidateDecision::Rename { .. }) | None => {
                CandidateOutcome::Failed {
                    error_code: "decision_missing".to_string(),
                }
            }
        },
    }
}

/// Creates one new skill, staging its boundary and promoting it atomically with the DB row.
fn import_new<Repository, Storage, IdGenerator, ClockSource>(
    repository: &Repository,
    storage: &Storage,
    id_generator: &IdGenerator,
    clock: &ClockSource,
    snapshot: &SnapshotHandle,
    candidate: &ImportCandidate,
    new_name: Option<&str>,
) -> CandidateOutcome
where
    Repository: SkillImportRepository,
    Storage: SkillStorage,
    IdGenerator: super::ports::SkillImportIdGenerator,
    ClockSource: Clock,
{
    let now = clock.now_timestamp_millis();
    let namespace = Namespace::local();
    let name = new_name.unwrap_or(&candidate.name);
    let renamed_manifest = if new_name.is_some() {
        let content = std::fs::read(candidate.boundary.manifest_path.to_path(&snapshot.root)).ok();
        let manifest = content
            .and_then(|content| rewrite_manifest(&content, name, &candidate.description).ok())
            .filter(|content| {
                parse_manifest(content.as_bytes(), Limits::default().max_manifest_bytes)
                    .is_ok_and(|manifest| manifest.name == name)
            });
        let Some(manifest) = manifest else {
            return CandidateOutcome::Failed {
                error_code: "skill_name_invalid".to_string(),
            };
        };
        Some(manifest)
    } else {
        None
    };
    let target = match repository.find_skill_by_name(&namespace, name) {
        Ok(Some(_)) if new_name.is_some() => return CandidateOutcome::StaleConflict,
        Ok(Some(existing)) => match has_usable_package(storage, &existing.name) {
            Ok(true) => return CandidateOutcome::StaleConflict,
            Ok(false) => ImportTarget::RestoreActive(existing),
            Err(_) => {
                return CandidateOutcome::Failed {
                    error_code: "skill_storage_error".to_string(),
                };
            }
        },
        Ok(None) if new_name.is_some() => ImportTarget::New,
        Ok(None) => match repository.find_retired_local_skill_by_name(&namespace, name) {
            Ok(Some(existing)) => ImportTarget::RestoreRetired(existing),
            Ok(None) => ImportTarget::New,
            Err(_) => {
                return CandidateOutcome::Failed {
                    error_code: "skill_repository_error".to_string(),
                };
            }
        },
        Err(_) => {
            return CandidateOutcome::Failed {
                error_code: "skill_repository_error".to_string(),
            };
        }
    };
    let existing = target.existing();
    let package_owner = target.package_owner();

    let had_untracked_package = package_owner.is_none() && storage.formal_exists(name);
    if new_name.is_some() && had_untracked_package {
        return CandidateOutcome::StaleConflict;
    }
    let updated_at = existing.map_or(now, |skill| {
        next_updated_at(skill.audit_fields.updated_at, now)
    });
    let skill = match Skill::new(
        existing
            .map(|skill| skill.id.clone())
            .unwrap_or_else(|| SkillId::new(id_generator.generate_import_id())),
        namespace,
        name.to_string(),
        candidate.description.clone(),
        AuditFields::new(
            existing
                .map(|skill| skill.audit_fields.created_at)
                .unwrap_or(now),
            updated_at,
            /*is_deleted*/ false,
        ),
    ) {
        Ok(skill) => skill,
        Err(_) => {
            return CandidateOutcome::Failed {
                error_code: "skill_name_invalid".to_string(),
            };
        }
    };

    let staging = match storage.create_staging() {
        Ok(staging) => staging,
        Err(_) => {
            return CandidateOutcome::Failed {
                error_code: "skill_storage_error".to_string(),
            };
        }
    };
    if let Some(existing) = package_owner
        && storage.formal_exists(&existing.name)
        && storage.stage_existing(&existing.name, &staging).is_err()
    {
        return CandidateOutcome::Failed {
            error_code: "skill_storage_error".to_string(),
        };
    }
    if let Err(error_code) = stage_boundary(storage, &staging, snapshot, candidate) {
        let _ = storage.remove_temp(&staging);
        return CandidateOutcome::Failed { error_code };
    }
    if let Some(manifest) = renamed_manifest
        && storage
            .write_manifest(&staging, manifest.as_bytes())
            .is_err()
    {
        let _ = storage.remove_temp(&staging);
        return CandidateOutcome::Failed {
            error_code: "skill_storage_error".to_string(),
        };
    }
    let promoted = if let Some(existing) = package_owner {
        match commit_restored_package(
            storage,
            &skill.namespace,
            &skill.id,
            existing.audit_fields.updated_at,
            &skill.name,
            &existing.name,
            &staging,
        ) {
            Ok(promoted) => promoted,
            Err(error) => return promote_failure(storage, &staging, error),
        }
    } else {
        match commit_unclaimed_package(
            storage,
            &skill.id,
            &skill.name,
            &staging,
            had_untracked_package,
        ) {
            Ok(promoted) => promoted,
            Err(error) => return promote_failure(storage, &staging, error),
        }
    };
    let prevents_ambiguity =
        new_name.is_some() || candidate.status == super::ports::CandidateStatus::Ready;
    let persisted =
        persist_promoted_package(storage, &promoted, || match (&target, prevents_ambiguity) {
            (ImportTarget::New, true) => {
                repository.persist_unambiguous_skill(skill, SkillImportWrite::Create)
            }
            (ImportTarget::New, false) => repository.create_skill(skill),
            (ImportTarget::RestoreActive(_), true) => {
                repository.persist_unambiguous_skill(skill, SkillImportWrite::Restore)
            }
            (ImportTarget::RestoreActive(_), false) => repository.update_skill(skill),
            (ImportTarget::RestoreRetired(_), true) => {
                repository.persist_unambiguous_skill(skill, SkillImportWrite::RestoreRetired)
            }
            (ImportTarget::RestoreRetired(_), false) => {
                repository.restore_retired_local_skill(skill)
            }
        });
    match persisted {
        Ok(_) => CandidateOutcome::Imported,
        // The catalog write rejected a concurrent local or plugin name claim. The package
        // promoted before that write has already been rolled back.
        Err(error) if error.is::<SkillNameClaimedError>() => CandidateOutcome::StaleConflict,
        Err(_) => CandidateOutcome::Failed {
            error_code: "skill_repository_error".to_string(),
        },
    }
}

/// Overwrites an existing skill, revalidating the frozen id/updatedAt before writing.
#[allow(clippy::too_many_arguments)]
fn overwrite_existing<Repository, Storage, IdGenerator, ClockSource>(
    repository: &Repository,
    storage: &Storage,
    _id_generator: &IdGenerator,
    clock: &ClockSource,
    snapshot: &SnapshotHandle,
    candidate: &ImportCandidate,
) -> CandidateOutcome
where
    Repository: SkillRepository,
    Storage: SkillStorage,
    IdGenerator: super::ports::SkillImportIdGenerator,
    ClockSource: Clock,
{
    let Some(existing) = &candidate.existing_skill else {
        return CandidateOutcome::Failed {
            error_code: "invalid_candidate".to_string(),
        };
    };
    let Some(frozen) = frozen_conflict(existing, repository, candidate) else {
        return CandidateOutcome::StaleConflict;
    };

    let now = clock.now_timestamp_millis();
    let skill = match Skill::new(
        frozen.id.clone(),
        frozen.namespace.clone(),
        candidate.name.clone(),
        candidate.description.clone(),
        AuditFields::new(
            frozen.created_at,
            next_updated_at(frozen.updated_at, now),
            /*is_deleted*/ false,
        ),
    ) {
        Ok(skill) => skill,
        Err(_) => {
            return CandidateOutcome::Failed {
                error_code: "skill_name_invalid".to_string(),
            };
        }
    };

    let staging = match storage.create_staging() {
        Ok(staging) => staging,
        Err(_) => {
            return CandidateOutcome::Failed {
                error_code: "skill_storage_error".to_string(),
            };
        }
    };
    if let Err(error_code) = stage_boundary(storage, &staging, snapshot, candidate) {
        let _ = storage.remove_temp(&staging);
        return CandidateOutcome::Failed { error_code };
    }
    let promoted = match commit_existing_package(
        storage,
        &skill.id,
        frozen.updated_at,
        &candidate.name,
        &existing.name,
        &staging,
    ) {
        Ok(promoted) => promoted,
        Err(error) => return promote_failure(storage, &staging, error),
    };
    let persisted = persist_promoted_package(storage, &promoted, || repository.update_skill(skill));
    if persisted.is_err() {
        return CandidateOutcome::Failed {
            error_code: "skill_repository_error".to_string(),
        };
    }
    CandidateOutcome::Overwritten
}

/// Revalidates the frozen conflict target against the live database at commit time.
fn frozen_conflict<Repository>(
    existing: &ConflictSkillInfo,
    repository: &Repository,
    candidate: &ImportCandidate,
) -> Option<SkillSnapshot>
where
    Repository: SkillRepository,
{
    let current = match repository.find_skill(&existing.skill_id) {
        Ok(Some(current)) => current,
        _ => return None,
    };
    if current.audit_fields.updated_at != existing.updated_at {
        return None;
    }
    // The name must not have been claimed by a different visible skill since preview.
    if let Ok(Some(other)) = repository.find_skill_by_name(&current.namespace, &candidate.name)
        && other.id != existing.skill_id
    {
        return None;
    }
    Some(SkillSnapshot {
        id: current.id,
        namespace: current.namespace,
        created_at: current.audit_fields.created_at,
        updated_at: current.audit_fields.updated_at,
    })
}

/// The revalidated identity snapshot needed to overwrite one skill.
struct SkillSnapshot {
    id: SkillId,
    namespace: Namespace,
    created_at: i64,
    updated_at: i64,
}

/// Maps a promotion failure onto the candidate result and drops leftover staging.
///
/// Both application conflict variants represent a permanent name claim discovered after preview;
/// other promotion failures remain retryable storage failures.
fn promote_failure<Storage: SkillStorage>(
    storage: &Storage,
    staging: &Path,
    error: ApplicationError,
) -> CandidateOutcome {
    let _ = storage.remove_temp(staging);
    match error {
        ApplicationError::SkillFolderConflict { .. }
        | ApplicationError::SkillNameConflict { .. } => CandidateOutcome::StaleConflict,
        _ => CandidateOutcome::Failed {
            error_code: "skill_storage_error".to_string(),
        },
    }
}

/// Copies every boundary file from the snapshot into a staging directory.
fn stage_boundary<Storage: SkillStorage>(
    storage: &Storage,
    staging: &Path,
    snapshot: &SnapshotHandle,
    candidate: &ImportCandidate,
) -> Result<(), String> {
    let Some(root) = candidate.boundary.manifest_path.parent() else {
        return Err("skill_storage_error".to_string());
    };
    for file in &candidate.boundary.files {
        let within = file
            .relative_path
            .strip_prefix(&root)
            .ok_or_else(|| "skill_storage_error".to_string())?;
        let source = file.relative_path.to_path(&snapshot.root);
        storage
            .copy_file(staging, &within, &source)
            .map_err(|_| "skill_storage_error".to_string())?;
    }
    Ok(())
}
