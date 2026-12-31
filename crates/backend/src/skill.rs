use crate::BackendError;
use crate::clock::SystemClock;
use crate::plugin_origins::SourceNamespaceOrigins;
use crate::server_skills::{examine_for_server, exclusion};
use crate::skill_catalog::skill_package_dir;
use crate::skill_reconciliation::SkillStorageRecovery;
use crate::skill_revision::{CountedSkillRepository, CountedSkillStorage, SkillRevision};
use ora_application::{
    CreateSkillHandler, DeleteSkillHandler, FilesystemSkillStorage, GetSkillHandler,
    ListSkillsHandler, NoopSkillImportProgressPublisher, SkillImportConfig, SkillImportService,
    SkillRepository, UpdateSkillHandler, UuidSkillIdGenerator, UuidSkillImportIdGenerator,
    skill_package_is_usable,
};
use ora_contracts::{
    CancelSkillImportRequest, CancelSkillImportResponse, CommitSkillImportRequest,
    CommitSkillImportResponse, CreateSkillRequest, CreateSkillResponse, DeleteSkillRequest,
    DeleteSkillResponse, DigestLocalSkillsRequest, DigestLocalSkillsResponse,
    GetSkillImportSessionRequest, GetSkillImportSessionResponse, GetSkillRequest, GetSkillResponse,
    ListServerSkillExclusionsRequest, ListServerSkillExclusionsResponse, ListSkillsRequest,
    ListSkillsResponse, PrepareSkillImportRequest, PrepareSkillImportResponse,
    ServerSkillExclusion, UpdateSkillRequest, UpdateSkillResponse,
};
use ora_db::{RepositoryPool, SqlitePluginSourceNamespaceRepository, SqliteSkillRepository};
use ora_domain::SkillOrigin;
use ora_logging::ora_warn;
use ora_remote_tools::DirectoryError;
use ora_utils::directory::digest_directory_content;
use ora_utils::path::strip_verbatim_prefix;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[cfg(test)]
mod package_tests;

/// The package storage the settings change Skills through.
type Storage = CountedSkillStorage<FilesystemSkillStorage>;

/// Context attached when a local Skill write is refused until deferred recovery completes.
pub(crate) const SKILL_STORAGE_RECOVERY_PENDING: &str =
    "skill storage root is unreachable; write refused until startup recovery completes";

/// Groups the concrete skill handlers and import service shared by runtime adapters.
pub struct SkillApi {
    create: CreateSkillHandler<CountedSkillRepository, Storage, UuidSkillIdGenerator, SystemClock>,
    get: GetSkillHandler<CountedSkillRepository, Storage, SourceNamespaceOrigins>,
    list: ListSkillsHandler<CountedSkillRepository, Storage, SourceNamespaceOrigins>,
    update: UpdateSkillHandler<CountedSkillRepository, Storage, SystemClock>,
    delete: DeleteSkillHandler<CountedSkillRepository, Storage, SystemClock>,
    import: SkillImportService<
        CountedSkillRepository,
        Storage,
        UuidSkillImportIdGenerator,
        SystemClock,
        NoopSkillImportProgressPublisher,
    >,
    repository: SqliteSkillRepository,
    revision: SkillRevision,
    /// The local packages' root, as the sessions' catalog spells it.
    skills_root: PathBuf,
    /// Keeps local writes behind a startup reconciliation an unreachable root deferred.
    recovery: SkillStorageRecovery,
}

impl SkillApi {
    /// Builds skill handlers from the shared repository pool and formal skills root.
    pub(crate) fn new(
        pool: RepositoryPool,
        skills_root: PathBuf,
        revision: SkillRevision,
        clock: SystemClock,
        recovery: SkillStorageRecovery,
    ) -> Self {
        let origins =
            SourceNamespaceOrigins::new(SqlitePluginSourceNamespaceRepository::new(pool.clone()));
        let repository =
            CountedSkillRepository::new(SqliteSkillRepository::new(pool.clone()), revision.clone());
        let storage = CountedSkillStorage::new(
            FilesystemSkillStorage::new(skills_root.clone()),
            revision.clone(),
        );

        Self {
            create: CreateSkillHandler::new(
                repository.clone(),
                storage.clone(),
                UuidSkillIdGenerator::new(),
                clock,
            ),
            get: GetSkillHandler::new(repository.clone(), storage.clone(), origins.clone()),
            list: ListSkillsHandler::new(repository.clone(), storage.clone(), origins),
            update: UpdateSkillHandler::new(repository.clone(), storage.clone(), clock),
            delete: DeleteSkillHandler::new(repository.clone(), storage.clone(), clock),
            import: SkillImportService::new(
                repository,
                storage,
                UuidSkillImportIdGenerator,
                clock,
                NoopSkillImportProgressPublisher,
                SkillImportConfig::default(),
            ),
            repository: SqliteSkillRepository::new(pool),
            revision,
            skills_root: strip_verbatim_prefix(&skills_root),
            recovery,
        }
    }

    /// Refuses local writes until a startup reconciliation deferred by an unreachable root finishes.
    fn ensure_storage_recovered(&self) -> Result<(), BackendError> {
        self.recovery
            .ensure_recovered()
            .map_err(|error| BackendError::internal(SKILL_STORAGE_RECOVERY_PENDING, error))
    }

    /// Executes skill creation through the application handler.
    pub fn create(&self, request: CreateSkillRequest) -> Result<CreateSkillResponse, BackendError> {
        self.ensure_storage_recovered()?;
        self.create.handle(request).map_err(BackendError::from)
    }

    /// Executes one skill lookup through the application handler.
    pub fn get(&self, request: GetSkillRequest) -> Result<GetSkillResponse, BackendError> {
        self.get.handle(request).map_err(BackendError::from)
    }

    /// Executes skill listing through the application handler.
    ///
    /// What it found available is observed like a session's catalog read, so a package that broke
    /// or came back without a commit invalidates the discovered commands once the settings show it.
    pub fn list(&self, request: ListSkillsRequest) -> Result<ListSkillsResponse, BackendError> {
        // Read first: a change that lands while the packages are read is counted on its own.
        let revision = self.revision.current();
        let mut response = self
            .list
            .handle_observed(request, |available| {
                self.revision.observed(
                    revision,
                    available
                        .iter()
                        .map(|skill| skill_package_dir(&self.skills_root, skill).join("SKILL.md"))
                        .collect(),
                );
            })
            .map_err(BackendError::from)?;
        response.local_skill_names_for_export = Some(
            self.repository
                .local_skill_names_for_export()
                .map_err(|error| BackendError::internal("read local Skill export names", error))?,
        );
        response.retired_skill_ids = Some(
            self.repository
                .retired_skill_ids()
                .map_err(|error| BackendError::internal("read retired Skill identities", error))?,
        );
        Ok(response)
    }

    /// Looks through every Skill for what keeps it from being used on a server.
    ///
    /// One that cannot be read is named too: sending a message that picked it would be refused.
    pub fn server_exclusions(
        &self,
        _request: ListServerSkillExclusionsRequest,
    ) -> Result<ListServerSkillExclusionsResponse, BackendError> {
        let skills = self
            .repository
            .list_skills()
            .map_err(|error| BackendError::internal("read Skills for servers", error))?;
        let exclusions = skills.iter().filter_map(|skill| {
            let reason = match examine_for_server(&self.skills_root, skill) {
                Ok(_) => return None,
                Err(DirectoryError::Unsuited(reason)) => exclusion(&reason),
                Err(DirectoryError::Unreadable { .. }) => ServerSkillExclusion::Unreadable,
            };
            Some((skill.id.to_string(), reason))
        });
        Ok(ListServerSkillExclusionsResponse {
            exclusions: exclusions.collect(),
        })
    }

    /// Digests the content of the named local Skills, leaving out those it cannot.
    ///
    /// Names match like a workflow's `local:<name>` references do: only the local library, ignoring
    /// ASCII case.
    pub fn digest_local(
        &self,
        request: DigestLocalSkillsRequest,
    ) -> Result<DigestLocalSkillsResponse, BackendError> {
        let mut digests = BTreeMap::new();
        if request.names.is_empty() {
            return Ok(DigestLocalSkillsResponse { digests });
        }
        let skills = self
            .repository
            .list_skills()
            .map_err(|error| BackendError::internal("read local Skills to digest", error))?;
        let storage = FilesystemSkillStorage::new(self.skills_root.clone());
        for name in request.names {
            let Some(skill) = skills.iter().find(|skill| {
                matches!(skill.origin, SkillOrigin::Local) && skill.name.eq_ignore_ascii_case(&name)
            }) else {
                continue;
            };
            if !matches!(skill_package_is_usable(&storage, skill), Ok(true)) {
                continue;
            }
            match digest_directory_content(&skill_package_dir(&self.skills_root, skill)) {
                Ok(digest) => {
                    digests.insert(name, digest.to_string());
                }
                Err(error) => ora_warn!(
                    skill_id = %skill.id,
                    skill_name = %skill.name,
                    error = %error,
                    "failed to digest a local skill package; leaving its digest out"
                ),
            }
        }
        Ok(DigestLocalSkillsResponse { digests })
    }

    /// Executes skill replacement through the application handler.
    pub fn update(&self, request: UpdateSkillRequest) -> Result<UpdateSkillResponse, BackendError> {
        self.ensure_storage_recovered()?;
        self.update.handle(request).map_err(BackendError::from)
    }

    /// Executes skill deletion through the application handler.
    pub fn delete(&self, request: DeleteSkillRequest) -> Result<DeleteSkillResponse, BackendError> {
        self.ensure_storage_recovered()?;
        self.delete.handle(request).map_err(BackendError::from)
    }

    /// Prepares one import source into a previewed session.
    pub fn prepare_import(
        &self,
        request: PrepareSkillImportRequest,
    ) -> Result<PrepareSkillImportResponse, BackendError> {
        self.ensure_storage_recovered()?;
        self.import.prepare(request).map_err(BackendError::from)
    }

    /// Returns one import session projection.
    pub fn get_import(
        &self,
        request: GetSkillImportSessionRequest,
    ) -> Result<GetSkillImportSessionResponse, BackendError> {
        self.import.get_session(request).map_err(BackendError::from)
    }

    /// Accepts and freezes one import commit.
    pub fn commit_import(
        &self,
        request: CommitSkillImportRequest,
    ) -> Result<CommitSkillImportResponse, BackendError> {
        self.ensure_storage_recovered()?;
        self.import.commit(request).map_err(BackendError::from)
    }

    /// Cancels one prepared import session.
    pub fn cancel_import(
        &self,
        request: CancelSkillImportRequest,
    ) -> Result<CancelSkillImportResponse, BackendError> {
        self.import.cancel(request).map_err(BackendError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ora_application::{
        AgentDefinitionRepository, CreateHandle, DeleteHandle, SkillRepository, SkillStorage,
        SkillStorageError, SwapHandle, TransactionJournal,
    };
    use ora_db::{
        DatabaseBootstrapper, DatabaseLocation, SqliteAgentDefinitionRepository,
        default_migration_catalog,
    };
    use ora_domain::{AgentDefinition, AgentDefinitionId, AuditFields, Namespace, SkillId};
    use ora_logging::with_trace_logging;
    use ora_utils::path::StrictRelativePath;
    use pretty_assertions::assert_eq;
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use tempfile::TempDir;

    /// Delegates every storage operation but parks `commit_create` on a barrier.
    ///
    /// The park lets a test hold the package promote open for as long as it wants, which is the
    /// slow-storage case the promote ordering has to tolerate.
    struct PausingSkillStorage {
        inner: FilesystemSkillStorage,
        promote: Arc<Barrier>,
    }

    impl SkillStorage for PausingSkillStorage {
        fn mutation_lock(&self) -> &std::sync::Mutex<()> {
            self.inner.mutation_lock()
        }

        fn commit_create(
            &self,
            name: &str,
            skill_id: &SkillId,
            staging: &Path,
        ) -> Result<CreateHandle, SkillStorageError> {
            let handle = self.inner.commit_create(name, skill_id, staging)?;
            // Enter the promote window, then hold it until the observing thread releases it.
            self.promote.wait();
            self.promote.wait();
            Ok(handle)
        }

        fn create_staging(&self) -> Result<std::path::PathBuf, SkillStorageError> {
            self.inner.create_staging()
        }

        fn stage_existing(&self, name: &str, staging: &Path) -> Result<(), SkillStorageError> {
            self.inner.stage_existing(name, staging)
        }

        fn write_file(
            &self,
            staging: &Path,
            relative: &StrictRelativePath,
            bytes: &[u8],
        ) -> Result<(), SkillStorageError> {
            self.inner.write_file(staging, relative, bytes)
        }

        fn copy_file(
            &self,
            staging: &Path,
            relative: &StrictRelativePath,
            source: &Path,
        ) -> Result<(), SkillStorageError> {
            self.inner.copy_file(staging, relative, source)
        }

        fn write_manifest(&self, staging: &Path, content: &[u8]) -> Result<(), SkillStorageError> {
            self.inner.write_manifest(staging, content)
        }

        fn rollback_create(&self, handle: &CreateHandle) -> Result<(), SkillStorageError> {
            self.inner.rollback_create(handle)
        }

        fn finish_create(&self, handle: &CreateHandle) -> Result<(), SkillStorageError> {
            self.inner.finish_create(handle)
        }

        fn commit_swap(
            &self,
            name: &str,
            from_name: &str,
            skill_id: &SkillId,
            previous_updated_at: Option<i64>,
            staging: &Path,
        ) -> Result<SwapHandle, SkillStorageError> {
            self.inner
                .commit_swap(name, from_name, skill_id, previous_updated_at, staging)
        }

        fn rollback_swap(&self, handle: &SwapHandle) -> Result<(), SkillStorageError> {
            self.inner.rollback_swap(handle)
        }

        fn finish_swap(&self, handle: &SwapHandle) -> Result<(), SkillStorageError> {
            self.inner.finish_swap(handle)
        }

        fn commit_delete(
            &self,
            name: &str,
            skill_id: &SkillId,
        ) -> Result<DeleteHandle, SkillStorageError> {
            self.inner.commit_delete(name, skill_id)
        }

        fn rollback_delete(&self, handle: &DeleteHandle) -> Result<(), SkillStorageError> {
            self.inner.rollback_delete(handle)
        }

        fn finish_delete(&self, handle: &DeleteHandle) -> Result<(), SkillStorageError> {
            self.inner.finish_delete(handle)
        }

        fn formal_exists(&self, name: &str) -> bool {
            self.inner.formal_exists(name)
        }

        fn check_formal_root(&self) -> Result<(), SkillStorageError> {
            self.inner.check_formal_root()
        }

        fn read_manifest(&self, name: &str) -> Result<Option<Vec<u8>>, SkillStorageError> {
            self.inner.read_manifest(name)
        }

        fn list_formal_names(&self) -> Result<Vec<String>, SkillStorageError> {
            self.inner.list_formal_names()
        }

        fn remove_temp(&self, path: &Path) -> Result<(), SkillStorageError> {
            self.inner.remove_temp(path)
        }

        fn restore_backup(&self, backup: &Path, name: &str) -> Result<(), SkillStorageError> {
            self.inner.restore_backup(backup, name)
        }

        fn remove_dir(&self, path: &Path) -> Result<(), SkillStorageError> {
            self.inner.remove_dir(path)
        }

        fn remove_formal(&self, name: &str) -> Result<(), SkillStorageError> {
            self.inner.remove_formal(name)
        }

        fn list_journals(&self) -> Result<Vec<TransactionJournal>, SkillStorageError> {
            self.inner.list_journals()
        }

        fn remove_journal(&self, journal: &TransactionJournal) -> Result<(), SkillStorageError> {
            self.inner.remove_journal(journal)
        }
    }

    /// Verifies a stalled package promote never blocks unrelated catalog writers.
    ///
    /// Skill creation and import promote the package directory before writing their row, so the
    /// SQLite write lock is never held across the rename. A promote parked indefinitely must
    /// therefore leave concurrent writers free instead of starving them into the 5 second busy
    /// timeout that the pool configures.
    #[test]
    fn stalled_package_promote_leaves_concurrent_catalog_writes_unblocked() {
        with_trace_logging(|| {
            let temp_dir = TempDir::new().unwrap();
            let pool = DatabaseBootstrapper::new(crate::test_clock::TestClock)
                .bootstrap_repository_pool(
                    &DatabaseLocation::path(temp_dir.path().join("ora.sqlite3")),
                    &default_migration_catalog().unwrap(),
                )
                .unwrap();
            let skill_repository = SqliteSkillRepository::new(pool.clone());
            let agent_repository = SqliteAgentDefinitionRepository::new(pool);
            let promote = Arc::new(Barrier::new(2));
            let handler = CreateSkillHandler::new(
                skill_repository.clone(),
                PausingSkillStorage {
                    inner: FilesystemSkillStorage::new(
                        temp_dir.path().join("atoms").join("skills"),
                    ),
                    promote: promote.clone(),
                },
                UuidSkillIdGenerator::new(),
                SystemClock,
            );
            let created_agent = AgentDefinition::new(
                AgentDefinitionId::new("agent-1"),
                Namespace::local(),
                "opencode",
                "Assists",
                "",
                AuditFields::new(1, 1, false),
            )
            .unwrap();

            thread::scope(|scope| {
                scope.spawn(|| {
                    handler
                        .handle(CreateSkillRequest {
                            name: "review".to_string(),
                            description: "Reviews changes".to_string(),
                            content: None,
                        })
                        .unwrap();
                });
                scope.spawn(|| {
                    promote.wait();
                    // Runs strictly inside the parked promote: a lock held across the rename
                    // would fail this write with SQLITE_BUSY instead.
                    agent_repository
                        .create_agent_definition(created_agent.clone())
                        .unwrap();
                    promote.wait();
                });
            });

            assert_eq!(
                agent_repository.list_agent_definitions().unwrap(),
                vec![created_agent]
            );
            assert_eq!(
                skill_repository
                    .list_skills()
                    .unwrap()
                    .into_iter()
                    .map(|skill| skill.name)
                    .collect::<Vec<_>>(),
                vec!["review".to_string()]
            );
        });
    }
}
