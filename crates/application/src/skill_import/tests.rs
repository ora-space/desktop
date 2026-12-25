use super::{
    NoopSkillImportProgressPublisher, SkillImportConfig, SkillImportError, SkillImportIdGenerator,
    SkillImportProgressEvent, SkillImportProgressPublisher, SkillImportRepository,
    SkillImportService, SkillImportWrite,
};
use crate::skill::{
    BACKUP_DIR_NAME, DeleteSkillHandler, FilesystemSkillStorage, JOURNAL_DIR_NAME,
    STAGING_DIR_NAME, SkillNameClaimedError,
};
use crate::{Clock, RepositoryError, SkillRepository};
use ora_contracts::{
    CommitSkillImportRequest, DeleteSkillRequest, GetSkillImportSessionRequest,
    PrepareSkillImportRequest, SkillImportConflictDecision, SkillImportDecision,
    SkillImportSession, SkillImportSessionStatus, SkillImportSource,
};
use ora_domain::{AuditFields, Namespace, Skill, SkillId};
use pretty_assertions::assert_eq;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Writes one minimal SKILL.md manifest with the given name and description.
fn write_manifest(dir: &Path, relative: &str, name: &str, description: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: {name}\ndescription: {description}\n---\nBody.\n"),
    )
    .unwrap();
}

/// Writes one ordinary file under a skill folder.
fn write_file(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Builds a `.zip` archive from a source folder.
fn build_zip(source: &Path, destination: &Path) {
    let file = fs::File::create(destination).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for entry in walk_files(source) {
        let relative = entry
            .strip_prefix(source)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if entry.is_dir() {
            writer
                .add_directory(format!("{relative}/"), options)
                .unwrap();
        } else {
            writer.start_file(relative, options).unwrap();
            writer.write_all(&fs::read(&entry).unwrap()).unwrap();
        }
    }
    writer.finish().unwrap();
}

/// Walks a source tree returning files and directories in deterministic order.
fn walk_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        entries.push(path.clone());
        if path.is_dir() {
            entries.extend(walk_files(&path));
        }
    }
    entries
}

/// Builds a `.tar.gz` archive from a source folder.
fn build_tar_gz(source: &Path, destination: &Path) {
    let file = fs::File::create(destination).unwrap();
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for entry in walk_files(source) {
        let relative = entry
            .strip_prefix(source)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if entry.is_dir() {
            builder.append_dir(&relative, ".").unwrap();
        } else {
            let content = fs::read(&entry).unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, &relative, content.as_slice())
                .unwrap();
        }
    }
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap();
}

type TestService<Repository = Arc<FakeSkillRepository>> = SkillImportService<
    Repository,
    FilesystemSkillStorage,
    SequentialIdGenerator,
    TestClock,
    NoopSkillImportProgressPublisher,
>;

/// Records every progress event emitted by a background commit for assertions.
#[derive(Clone, Default)]
struct RecordingProgressPublisher {
    events: Arc<Mutex<Vec<SkillImportProgressEvent>>>,
}

impl RecordingProgressPublisher {
    /// Returns the published events in the order the commit emitted them.
    fn events(&self) -> Vec<SkillImportProgressEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl SkillImportProgressPublisher for RecordingProgressPublisher {
    /// Appends one progress snapshot to the recorded sequence.
    fn publish(&self, event: SkillImportProgressEvent) {
        self.events.lock().unwrap().push(event);
    }
}

/// Builds one import service over a fake repository and real filesystem storage.
fn test_service<Repository: SkillImportRepository + Clone + Send + Sync + 'static>(
    repository: Repository,
    temp_dir: &TempDir,
    idle_timeout: Duration,
) -> (TestService<Repository>, Arc<TestClock>) {
    test_service_with_storage(
        repository,
        temp_dir,
        FilesystemSkillStorage::new(temp_dir.path().join("atoms").join("skills")),
        idle_timeout,
    )
}

/// Builds one import service that reports the formal `review` package as unreadable.
fn unreadable_package_service(
    repository: Arc<FakeSkillRepository>,
    temp_dir: &TempDir,
) -> TestService {
    let storage = FilesystemSkillStorage::new(temp_dir.path().join("atoms").join("skills"));
    storage.make_unreadable("review");
    test_service_with_storage(repository, temp_dir, storage, Duration::from_secs(30)).0
}

/// Builds one import service over a fake repository and caller-supplied filesystem storage.
fn test_service_with_storage<Repository: SkillImportRepository + Clone + Send + Sync + 'static>(
    repository: Repository,
    temp_dir: &TempDir,
    storage: FilesystemSkillStorage,
    idle_timeout: Duration,
) -> (TestService<Repository>, Arc<TestClock>) {
    let clock = Arc::new(TestClock::new(1_000_000));
    let config = SkillImportConfig {
        temp_root: temp_dir.path().join("os-temp"),
        limits: ora_skill_package::Limits::default(),
        idle_timeout,
        max_lifetime: Duration::from_secs(60),
        result_retention: Duration::from_secs(60),
        preparation_timeout: Duration::from_secs(30),
    };
    let service = SkillImportService::new(
        repository,
        storage,
        SequentialIdGenerator::default(),
        (*clock).clone(),
        NoopSkillImportProgressPublisher,
        config,
    );
    (service, clock)
}

/// Builds one import service whose commit progress events are recorded by `publisher`.
fn test_service_with_progress<Repository: SkillImportRepository + Clone + Send + Sync + 'static>(
    repository: Repository,
    temp_dir: &TempDir,
    publisher: RecordingProgressPublisher,
) -> SkillImportService<
    Repository,
    FilesystemSkillStorage,
    SequentialIdGenerator,
    TestClock,
    RecordingProgressPublisher,
> {
    test_service_with_progress_and_storage(
        repository,
        temp_dir,
        FilesystemSkillStorage::new(temp_dir.path().join("atoms").join("skills")),
        publisher,
    )
}

/// Builds a progress-recording import service over caller-supplied filesystem storage.
fn test_service_with_progress_and_storage<
    Repository: SkillImportRepository + Clone + Send + Sync + 'static,
>(
    repository: Repository,
    temp_dir: &TempDir,
    storage: FilesystemSkillStorage,
    publisher: RecordingProgressPublisher,
) -> SkillImportService<
    Repository,
    FilesystemSkillStorage,
    SequentialIdGenerator,
    TestClock,
    RecordingProgressPublisher,
> {
    let clock = Arc::new(TestClock::new(1_000_000));
    SkillImportService::new(
        repository,
        storage,
        SequentialIdGenerator::default(),
        (*clock).clone(),
        publisher,
        SkillImportConfig {
            temp_root: temp_dir.path().join("os-temp"),
            limits: ora_skill_package::Limits::default(),
            idle_timeout: Duration::from_secs(30),
            max_lifetime: Duration::from_secs(60),
            result_retention: Duration::from_secs(60),
            preparation_timeout: Duration::from_secs(30),
        },
    )
}

/// Creates the on-disk formal directory that backs one pre-seeded skill.
fn seed_formal_skill(temp_dir: &TempDir, name: &str, description: &str) {
    let dir = temp_dir.path().join("atoms").join("skills").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n"),
    )
    .unwrap();
}

/// Prepares a folder source and returns the prepared session.
fn prepare_folder<Repository, Progress>(
    service: &SkillImportService<
        Repository,
        FilesystemSkillStorage,
        SequentialIdGenerator,
        TestClock,
        Progress,
    >,
    source: &Path,
) -> SkillImportSession
where
    Repository: SkillImportRepository + Clone + Send + Sync + 'static,
    Progress: SkillImportProgressPublisher + Clone + Send + Sync + 'static,
{
    service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Folder {
                path: source.to_string_lossy().into_owned(),
            },
        })
        .unwrap()
        .session
}

/// Polls a session until the commit finishes or the timeout elapses.
fn wait_for_completion<Repository, Progress>(
    service: &SkillImportService<
        Repository,
        FilesystemSkillStorage,
        SequentialIdGenerator,
        TestClock,
        Progress,
    >,
    session_id: &str,
) -> SkillImportSession
where
    Repository: SkillImportRepository + Clone + Send + Sync + 'static,
    Progress: SkillImportProgressPublisher + Clone + Send + Sync + 'static,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let session = service
            .get_session(GetSkillImportSessionRequest {
                session_id: session_id.to_string(),
            })
            .unwrap()
            .session;
        if session.status == SkillImportSessionStatus::Completed {
            return session;
        }
        if Instant::now() > deadline {
            panic!("commit did not complete in time");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn prepares_folder_with_ready_invalid_and_missing_manifest_cases() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    write_manifest(&source, "skills/alpha/SKILL.md", "alpha", "Alpha skill");
    write_file(&source, "skills/alpha/helper.txt", "x");
    fs::create_dir_all(source.join("skills").join("broken")).unwrap();
    fs::write(
        source.join("skills").join("broken").join("SKILL.md"),
        "not valid front matter",
    )
    .unwrap();

    let repository = FakeSkillRepository::new();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);

    assert_eq!(session.status, SkillImportSessionStatus::Prepared);
    assert_eq!(session.candidates.len(), 2);

    let alpha = session
        .candidates
        .iter()
        .find(|candidate| candidate.name == "alpha")
        .unwrap();
    assert_eq!(
        alpha.status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    assert_eq!(alpha.source_path, "skills/alpha/SKILL.md");
    assert_eq!(alpha.file_count, 2);
    let manifest_len =
        format!("---\nname: alpha\ndescription: Alpha skill\n---\nBody.\n").len() as u64;
    assert_eq!(alpha.total_size, manifest_len + 1);

    let broken = session
        .candidates
        .iter()
        .find(|candidate| candidate.name.is_empty())
        .unwrap();
    assert_eq!(
        broken.status,
        ora_contracts::SkillImportCandidateStatus::Invalid
    );
    assert_eq!(broken.error_code.as_deref(), Some("name_missing"));
}

#[test]
fn commit_progress_skips_invalid_candidates_without_hiding_their_result() {
    use ora_contracts::{SkillImportCandidateStatus, SkillImportResultStatus};

    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "a/SKILL.md", "alpha", "Alpha");
    fs::create_dir_all(source.join("b")).unwrap();
    fs::write(source.join("b").join("SKILL.md"), "not valid front matter").unwrap();
    write_manifest(&source, "c/SKILL.md", "beta", "Beta");
    write_manifest(&source, "d/SKILL.md", "gamma", "Gamma");
    let publisher = RecordingProgressPublisher::default();
    let service = test_service_with_progress(repository, &temp, publisher.clone());

    let prepared = prepare_folder(&service, &source);
    assert_eq!(prepared.candidates.len(), 4);
    assert_eq!(
        prepared
            .candidates
            .iter()
            .filter(|candidate| candidate.status == SkillImportCandidateStatus::Invalid)
            .count(),
        1
    );
    assert_eq!(prepared.progress.total, 3);
    assert_eq!(prepared.progress.processed, 0);

    service
        .commit(CommitSkillImportRequest {
            session_id: prepared.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &prepared.session_id);

    assert_eq!(completed.progress.total, 3);
    assert_eq!(completed.progress.processed, 3);
    let events = publisher.events();
    assert_eq!(
        events
            .iter()
            .map(|event| (event.processed, event.total))
            .collect::<Vec<_>>(),
        vec![(1, 3), (2, 3), (3, 3)]
    );
    assert!(
        events
            .iter()
            .all(|event| event.processed <= event.total && event.total == 3)
    );

    assert_eq!(completed.progress.results.len(), 4);
    let invalid = completed
        .progress
        .results
        .iter()
        .find(|result| result.name.is_empty())
        .unwrap();
    assert_eq!(invalid.status, SkillImportResultStatus::Failed);
    assert_eq!(invalid.error_code.as_deref(), Some("invalid_candidate"));
    assert_eq!(
        completed
            .progress
            .results
            .iter()
            .filter(|result| result.status == SkillImportResultStatus::Imported)
            .count(),
        3
    );
}

#[test]
fn invalid_only_session_reports_no_progress_steps() {
    use ora_contracts::SkillImportResultStatus;

    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    fs::create_dir_all(source.join("broken")).unwrap();
    fs::write(
        source.join("broken").join("SKILL.md"),
        "not valid front matter",
    )
    .unwrap();
    let publisher = RecordingProgressPublisher::default();
    let service = test_service_with_progress(repository, &temp, publisher.clone());

    let prepared = prepare_folder(&service, &source);
    assert_eq!(prepared.candidates.len(), 1);
    assert_eq!(prepared.progress.total, 0);
    assert_eq!(prepared.progress.processed, 0);

    service
        .commit(CommitSkillImportRequest {
            session_id: prepared.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &prepared.session_id);

    assert_eq!(completed.progress.total, 0);
    assert_eq!(completed.progress.processed, 0);
    assert!(publisher.events().is_empty());
    assert_eq!(completed.progress.results.len(), 1);
    assert_eq!(
        completed.progress.results[0].status,
        SkillImportResultStatus::Failed
    );
    assert_eq!(
        completed.progress.results[0].error_code.as_deref(),
        Some("invalid_candidate")
    );
}

#[test]
fn commit_progress_skips_invalid_and_unreadable_candidates_in_mixed_batch() {
    use ora_contracts::{SkillImportCandidateStatus, SkillImportResultStatus};

    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "conflict", "Existing conflict", 100, 100);
    repository.push_skill("skill-2", "unreadable", "Existing unreadable", 100, 100);
    seed_formal_skill(&temp, "conflict", "Existing conflict");
    seed_formal_skill(&temp, "unreadable", "Existing unreadable");
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");
    fs::create_dir_all(source.join("broken")).unwrap();
    fs::write(
        source.join("broken").join("SKILL.md"),
        "not valid front matter",
    )
    .unwrap();
    write_manifest(
        &source,
        "conflict/SKILL.md",
        "conflict",
        "Imported conflict",
    );
    write_manifest(
        &source,
        "unreadable/SKILL.md",
        "unreadable",
        "Imported unreadable",
    );
    let storage = FilesystemSkillStorage::new(temp.path().join("atoms").join("skills"));
    storage.make_unreadable("unreadable");
    let publisher = RecordingProgressPublisher::default();
    let service =
        test_service_with_progress_and_storage(repository, &temp, storage, publisher.clone());

    let prepared = prepare_folder(&service, &source);
    assert_eq!(prepared.candidates.len(), 4);
    assert_eq!(
        prepared
            .candidates
            .iter()
            .find(|candidate| candidate.name == "unreadable")
            .unwrap()
            .status,
        SkillImportCandidateStatus::Unreadable
    );
    assert_eq!(prepared.progress.total, 2);
    assert_eq!(prepared.progress.processed, 0);

    let conflict = prepared
        .candidates
        .iter()
        .find(|candidate| candidate.name == "conflict")
        .unwrap();
    service
        .commit(CommitSkillImportRequest {
            session_id: prepared.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: conflict.candidate_id.clone(),
                decision: SkillImportDecision::Skip,
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &prepared.session_id);

    assert_eq!(completed.progress.total, 2);
    assert_eq!(completed.progress.processed, 2);
    let events = publisher.events();
    assert_eq!(
        events
            .iter()
            .map(|event| (event.processed, event.total))
            .collect::<Vec<_>>(),
        vec![(1, 2), (2, 2)]
    );
    assert!(
        events
            .iter()
            .all(|event| event.processed <= event.total && event.total == 2)
    );

    assert_eq!(completed.progress.results.len(), 4);
    let result_by_name = |name: &str| {
        completed
            .progress
            .results
            .iter()
            .find(|result| result.name == name)
            .unwrap()
    };
    assert_eq!(
        result_by_name("alpha").status,
        SkillImportResultStatus::Imported
    );
    assert_eq!(
        result_by_name("conflict").status,
        SkillImportResultStatus::Skipped
    );
    let unreadable = result_by_name("unreadable");
    assert_eq!(unreadable.status, SkillImportResultStatus::Failed);
    assert_eq!(
        unreadable.error_code.as_deref(),
        Some("existing_package_unreadable")
    );
    let invalid = completed
        .progress
        .results
        .iter()
        .find(|result| result.name.is_empty())
        .unwrap();
    assert_eq!(invalid.status, SkillImportResultStatus::Failed);
    assert_eq!(invalid.error_code.as_deref(), Some("invalid_candidate"));
}

#[test]
fn prepares_zip_and_tar_gz_archives() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    write_manifest(&source, "skills/alpha/SKILL.md", "alpha", "Alpha");
    write_manifest(&source, "skills/beta/SKILL.md", "beta", "Beta");

    let zip_path = temp.path().join("skills.zip");
    build_zip(&source, &zip_path);
    let repository = FakeSkillRepository::new();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Archive {
                path: zip_path.to_string_lossy().into_owned(),
                file_name: "skills.zip".to_string(),
            },
        })
        .unwrap()
        .session;
    assert_eq!(session.candidates.len(), 2);

    let tar_path = temp.path().join("skills.tar.gz");
    build_tar_gz(&source, &tar_path);
    let repository = FakeSkillRepository::new();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Archive {
                path: tar_path.to_string_lossy().into_owned(),
                file_name: "skills.tar.gz".to_string(),
            },
        })
        .unwrap()
        .session;
    assert_eq!(session.candidates.len(), 2);
}

#[test]
fn reports_manifest_not_found_and_unsupported_archives() {
    let temp = TempDir::new().unwrap();
    let empty = temp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    write_file(&empty, "readme.txt", "no skills here");

    let repository = FakeSkillRepository::new();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let error = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Folder {
                path: empty.to_string_lossy().into_owned(),
            },
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::SkillManifestNotFound)
    );

    let rar = temp.path().join("skills.rar");
    fs::write(&rar, b"RAR!").unwrap();
    let error = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Archive {
                path: rar.to_string_lossy().into_owned(),
                file_name: "skills.rar".to_string(),
            },
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::ArchiveFormatUnsupported)
    );
}

#[test]
fn rejects_duplicate_names_within_one_source() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    write_manifest(&source, "a/SKILL.md", "review", "Reviews");
    write_manifest(&source, "b/SKILL.md", "REVIEW", "Reviews again");

    let repository = FakeSkillRepository::new();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let error = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Folder {
                path: source.to_string_lossy().into_owned(),
            },
        })
        .unwrap_err();

    match error {
        crate::ApplicationError::SkillImport(SkillImportError::DuplicateSkillNames {
            duplicates,
        }) => {
            assert_eq!(duplicates.len(), 1);
            assert_eq!(duplicates[0].name, "review");
            assert_eq!(duplicates[0].source_paths.len(), 2);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn previews_conflicts_with_existing_skills() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "New review");
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);

    let candidate = &session.candidates[0];
    assert_eq!(
        candidate.status,
        ora_contracts::SkillImportCandidateStatus::Conflict
    );
    let existing = candidate.existing_skill.as_ref().unwrap();
    assert_eq!(existing.skill_id, "skill-1");
    assert_eq!(existing.description, "Existing review");
}

#[test]
fn previews_other_candidates_when_an_existing_same_name_package_is_unreadable() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");

    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha skill");
    write_manifest(&source, "review/SKILL.md", "review", "New review");
    let service = unreadable_package_service(repository, &temp);
    let session = prepare_folder(&service, &source);

    assert_eq!(session.status, SkillImportSessionStatus::Prepared);
    assert_eq!(session.candidates.len(), 2);
    let by_name = |name: &str| {
        session
            .candidates
            .iter()
            .find(|candidate| candidate.name == name)
            .unwrap()
    };
    let review = by_name("review");
    assert_eq!(
        review.status,
        ora_contracts::SkillImportCandidateStatus::Unreadable
    );
    assert_eq!(
        review.error_code.as_deref(),
        Some("existing_package_unreadable")
    );
    assert!(review.existing_skill.is_none());
    let alpha = by_name("alpha");
    assert_eq!(
        alpha.status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    assert!(alpha.error_code.is_none());
}

#[test]
fn commits_an_unreadable_same_name_candidate_as_failed_without_overwriting_the_package() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");
    let formal = temp.path().join("atoms").join("skills").join("review");
    fs::write(formal.join("keep.txt"), "still here").unwrap();

    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha skill");
    write_manifest(&source, "review/SKILL.md", "review", "New review");
    let service = unreadable_package_service(repository.clone(), &temp);
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session_id);

    assert_eq!(completed.progress.total, 1);
    assert_eq!(completed.progress.processed, 1);
    assert_eq!(completed.progress.results.len(), 2);
    let result_by_name = |name: &str| {
        completed
            .progress
            .results
            .iter()
            .find(|result| result.name == name)
            .unwrap()
    };
    let review = result_by_name("review");
    assert_eq!(
        review.status,
        ora_contracts::SkillImportResultStatus::Failed
    );
    assert_eq!(
        review.error_code.as_deref(),
        Some("existing_package_unreadable")
    );
    assert_eq!(
        result_by_name("alpha").status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(
        repository
            .find_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .description,
        "Existing review"
    );
    assert!(
        fs::read_to_string(formal.join("SKILL.md"))
            .unwrap()
            .contains("Existing review")
    );
    assert_eq!(
        fs::read_to_string(formal.join("keep.txt")).unwrap(),
        "still here"
    );
    assert!(
        temp.path()
            .join("atoms")
            .join("skills")
            .join("alpha")
            .join("SKILL.md")
            .is_file()
    );
}

#[test]
fn commits_ready_skip_and_overwrite_candidates() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");

    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha skill");
    write_file(&source, "alpha/tool.txt", "tool");
    write_manifest(&source, "review/SKILL.md", "review", "New review");
    write_file(&source, "review/new-file.md", "new content");
    write_manifest(&source, "beta/SKILL.md", "beta", "Beta skill");

    let (service, clock) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    let decisions = session
        .candidates
        .iter()
        .filter(|candidate| candidate.status == ora_contracts::SkillImportCandidateStatus::Conflict)
        .map(|candidate| SkillImportConflictDecision {
            candidate_id: candidate.candidate_id.clone(),
            decision: SkillImportDecision::Overwrite,
        })
        .collect::<Vec<_>>();
    let response = service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions,
        })
        .unwrap();
    assert_eq!(response.status, SkillImportSessionStatus::Committing);

    let completed = wait_for_completion(&service, &session_id);
    assert_eq!(completed.status, SkillImportSessionStatus::Completed);
    assert_eq!(completed.progress.total, 3);
    assert_eq!(completed.progress.processed, 3);

    let by_name = |name: &str| {
        completed
            .progress
            .results
            .iter()
            .find(|result| result.name == name)
            .unwrap()
            .status
            .clone()
    };
    assert_eq!(
        by_name("alpha"),
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(
        by_name("review"),
        ora_contracts::SkillImportResultStatus::Overwritten
    );
    assert_eq!(
        by_name("beta"),
        ora_contracts::SkillImportResultStatus::Imported
    );

    // The database now reflects all three skills, with the overwrite keeping its id.
    let skills = repository.snapshot();
    assert_eq!(skills.len(), 3);
    let review = repository
        .find_skill_by_name(&Namespace::local(), "review")
        .unwrap()
        .unwrap();
    assert_eq!(review.id.to_string(), "skill-1");
    assert_eq!(review.description, "New review");
    assert_eq!(review.audit_fields.created_at, 100);
    assert!(review.audit_fields.updated_at > 100);
    let _ = clock;

    // Formal directories and manifests exist on disk.
    let skills_root = temp.path().join("atoms").join("skills");
    for name in ["alpha", "review", "beta"] {
        assert!(skills_root.join(name).join("SKILL.md").is_file());
    }
    let review_manifest = fs::read_to_string(skills_root.join("review").join("SKILL.md")).unwrap();
    assert!(review_manifest.contains("name: review"));
    assert!(skills_root.join("review").join("new-file.md").is_file());
    assert!(!skills_root.join("review").join("SKILL.md.tmp").exists());
    // The old review content is gone (full replacement, no merge).
    assert!(
        !fs::read_to_string(skills_root.join("review").join("SKILL.md"))
            .unwrap()
            .contains("Existing review")
    );
}

#[test]
fn reimport_after_delete_restores_the_latest_retired_local_skill_identity() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-old", "review", "Old review", 100, 100);
    repository.push_skill("skill-newer", "review", "Newer review", 120, 120);
    assert!(
        repository
            .soft_delete_skill(&SkillId::new("skill-old"), 150)
            .unwrap()
    );
    assert!(
        repository
            .soft_delete_skill(&SkillId::new("skill-newer"), 200)
            .unwrap()
    );

    let source = temp.path().join("source");
    write_manifest(&source, "review/SKILL.md", "review", "Modified review");

    let (service, clock) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    let session_id = session.session_id.clone();
    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap();

    let completed = wait_for_completion(&service, &session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    let review = repository
        .find_skill_by_name(&Namespace::local(), "review")
        .unwrap()
        .unwrap();
    assert_eq!(review.id.to_string(), "skill-newer");
    assert_eq!(review.description, "Modified review");
    assert_eq!(review.audit_fields.created_at, 120);
    assert!(review.audit_fields.updated_at > 200);
    assert_eq!(
        repository
            .find_retired_local_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .id
            .to_string(),
        "skill-old"
    );
    let _ = clock;
    assert!(
        temp.path()
            .join("atoms")
            .join("skills")
            .join("review")
            .join("SKILL.md")
            .is_file()
    );
}

#[test]
fn overwrite_decision_replaces_package_that_became_unreadable_before_commit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");
    let skills_root = temp.path().join("atoms").join("skills");
    let formal = skills_root.join("review");
    fs::write(formal.join("old-sibling.txt"), "old sibling").unwrap();
    let storage = FilesystemSkillStorage::new(skills_root);
    let source = temp.path().join("source");
    write_manifest(&source, "review/SKILL.md", "review", "Imported review");
    write_file(&source, "review/new-file.md", "new content");
    let (service, _) = test_service_with_storage(
        repository.clone(),
        &temp,
        storage.clone(),
        Duration::from_secs(30),
    );
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Conflict
    );
    storage.make_unreadable("review");
    let reads_before_commit = storage.manifest_read_count();

    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: session.candidates[0].candidate_id.clone(),
                decision: SkillImportDecision::Overwrite,
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(storage.manifest_read_count(), reads_before_commit);

    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Overwritten
    );
    let row = repository
        .find_skill_by_name(&Namespace::local(), "review")
        .unwrap()
        .unwrap();
    assert_eq!(row.id.to_string(), "skill-1");
    assert_eq!(row.description, "Imported review");
    assert!(row.audit_fields.updated_at > 100);
    assert!(
        fs::read_to_string(formal.join("SKILL.md"))
            .unwrap()
            .contains("Imported review")
    );
    assert_eq!(
        fs::read_to_string(formal.join("new-file.md")).unwrap(),
        "new content"
    );
    assert!(!formal.join("old-sibling.txt").exists());
}

#[test]
fn skips_conflict_candidates_on_skip_decision() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");

    let source = temp.path().join("source");
    write_manifest(&source, "review/SKILL.md", "review", "New review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: session.candidates[0].candidate_id.clone(),
                decision: SkillImportDecision::Skip,
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session_id);

    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Skipped
    );
    // The existing skill is untouched.
    assert_eq!(
        repository
            .find_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .description,
        "Existing review"
    );
    assert!(
        temp.path()
            .join("atoms")
            .join("skills")
            .join("review")
            .join("SKILL.md")
            .is_file()
    );
}

/// Guards the namespace split between committed skills and reserved transaction directories.
///
/// A skill named after a reserved directory used to be promoted onto that directory, leaving
/// startup reconciliation to delete the package while sweeping transaction leftovers. The name
/// must now be refused during preparation, before anything reaches the formal tree.
#[test]
fn rejects_skill_names_reserved_by_the_storage_layer() {
    for reserved in [STAGING_DIR_NAME, BACKUP_DIR_NAME, JOURNAL_DIR_NAME] {
        let temp = TempDir::new().unwrap();
        let repository = FakeSkillRepository::new();
        let source = temp.path().join("source");
        write_manifest(&source, "pkg/SKILL.md", reserved, "Collides with reserved");

        let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
        let session = prepare_folder(&service, &source);
        let session_id = session.session_id.clone();

        assert_eq!(session.candidates.len(), 1);
        assert_eq!(
            session.candidates[0].status,
            ora_contracts::SkillImportCandidateStatus::Invalid
        );
        assert_eq!(
            session.candidates[0].error_code.as_deref(),
            Some("name_invalid")
        );

        service
            .commit(CommitSkillImportRequest {
                session_id: session_id.clone(),
                decisions: vec![],
            })
            .unwrap();
        let completed = wait_for_completion(&service, &session_id);

        assert_eq!(
            completed.progress.results[0].status,
            ora_contracts::SkillImportResultStatus::Failed
        );
        // Neither the database nor the reserved directory may be touched by the refused import.
        assert_eq!(
            repository
                .find_skill_by_name(&Namespace::local(), reserved)
                .unwrap(),
            None
        );
        assert_eq!(
            temp.path()
                .join("atoms")
                .join("skills")
                .join(reserved)
                .join("SKILL.md")
                .is_file(),
            false
        );
    }
}

#[test]
fn rejects_skills_exceeding_the_per_skill_file_limit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "alpha", "Alpha");
    write_file(&source, "extra.txt", "x");

    let clock = Arc::new(TestClock::new(1_000_000));
    let mut config = SkillImportConfig {
        temp_root: temp.path().join("os-temp"),
        limits: ora_skill_package::Limits::default(),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(60),
        result_retention: Duration::from_secs(60),
        preparation_timeout: Duration::from_secs(30),
    };
    config.limits.max_files_per_skill = 1;
    let service = SkillImportService::new(
        repository,
        FilesystemSkillStorage::new(temp.path().join("atoms").join("skills")),
        SequentialIdGenerator::default(),
        (*clock).clone(),
        NoopSkillImportProgressPublisher,
        config,
    );

    let error = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Folder {
                path: source.to_string_lossy().into_owned(),
            },
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::TooManyFiles { max_files: 1 })
    );
}

#[test]
fn rejects_more_skills_than_the_session_limit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");
    write_manifest(&source, "beta/SKILL.md", "beta", "Beta");

    let clock = Arc::new(TestClock::new(1_000_000));
    let mut config = SkillImportConfig {
        temp_root: temp.path().join("os-temp"),
        limits: ora_skill_package::Limits::default(),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(60),
        result_retention: Duration::from_secs(60),
        preparation_timeout: Duration::from_secs(30),
    };
    config.limits.max_skills = 1;
    let service = SkillImportService::new(
        repository,
        FilesystemSkillStorage::new(temp.path().join("atoms").join("skills")),
        SequentialIdGenerator::default(),
        (*clock).clone(),
        NoopSkillImportProgressPublisher,
        config,
    );

    let error = service
        .prepare(PrepareSkillImportRequest {
            source: SkillImportSource::Folder {
                path: source.to_string_lossy().into_owned(),
            },
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::TooManySkills { max_skills: 1 })
    );
}

#[test]
fn reports_missing_decisions_before_commit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing", 100, 100);
    seed_formal_skill(&temp, "review", "Existing");

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "New review");
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);

    let error = service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap_err();
    match error {
        crate::ApplicationError::SkillImport(SkillImportError::DecisionMissing {
            candidate_ids,
        }) => {
            assert_eq!(candidate_ids.len(), 1);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn marks_stale_conflict_when_target_changes_before_commit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "New review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    // The target's updated_at changes between preview and commit.
    repository.push_skill("skill-2", "fresh", "Fresh skill", 200, 200);
    let existing = repository
        .find_skill_by_name(&Namespace::local(), "review")
        .unwrap()
        .unwrap();
    repository.replace(existing.id, "review", "Changed before commit", 300);

    let decisions = vec![SkillImportConflictDecision {
        candidate_id: session.candidates[0].candidate_id.clone(),
        decision: SkillImportDecision::Overwrite,
    }];
    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions,
        })
        .unwrap();

    let completed = wait_for_completion(&service, &session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::StaleConflict
    );
    // The stale candidate must not have modified the target.
    assert_eq!(
        repository
            .find_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .description,
        "Changed before commit"
    );
}

#[test]
fn concurrent_same_name_imports_do_not_report_storage_failure() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source_a = temp.path().join("source-a");
    let source_b = temp.path().join("source-b");
    write_manifest(&source_a, "SKILL.md", "grilling", "First");
    write_manifest(&source_b, "SKILL.md", "grilling", "Second");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session_a = prepare_folder(&service, &source_a);
    let session_b = prepare_folder(&service, &source_b);
    assert_eq!(
        session_a.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    assert_eq!(
        session_b.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );

    service
        .commit(CommitSkillImportRequest {
            session_id: session_a.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    service
        .commit(CommitSkillImportRequest {
            session_id: session_b.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();

    let completed_a = wait_for_completion(&service, &session_a.session_id);
    let completed_b = wait_for_completion(&service, &session_b.session_id);
    let statuses = [
        completed_a.progress.results[0].status.clone(),
        completed_b.progress.results[0].status.clone(),
    ];
    let imported = statuses
        .iter()
        .filter(|status| **status == ora_contracts::SkillImportResultStatus::Imported)
        .count();
    let stale = statuses
        .iter()
        .filter(|status| **status == ora_contracts::SkillImportResultStatus::StaleConflict)
        .count();

    assert_eq!((imported, stale), (1, 1));
    assert_eq!(repository.snapshot().len(), 1);
    assert!(
        completed_a.progress.results[0].error_code.is_none()
            && completed_b.progress.results[0].error_code.is_none()
    );
}

/// Wraps the fake repository so one importer can be parked right after observing a free name.
///
/// The reported race needed one importer to be descheduled between its name lookup and its
/// leftover check for exactly as long as a sibling import takes. Parking the first post-arm lookup
/// reproduces that interleaving deterministically instead of relying on thread scheduling.
struct PausableRepository {
    inner: Arc<FakeSkillRepository>,
    armed: AtomicBool,
    pause_before_persist: AtomicBool,
    parked: Mutex<bool>,
    parked_count: AtomicUsize,
    released: AtomicBool,
    wake: std::sync::Condvar,
}

impl PausableRepository {
    fn new(inner: Arc<FakeSkillRepository>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            armed: AtomicBool::new(false),
            pause_before_persist: AtomicBool::new(false),
            parked: Mutex::new(false),
            parked_count: AtomicUsize::new(0),
            released: AtomicBool::new(false),
            wake: std::sync::Condvar::new(),
        })
    }
    /// Starts parking the next name lookup that observes the catalog without the name.
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
    /// Parks at the final catalog write, after the staged package has been promoted.
    fn arm_persistence(&self) {
        self.pause_before_persist.store(true, Ordering::SeqCst);
        self.arm();
    }
    /// Parks the first armed operation until another catalog writer has committed.
    fn park_once(&self) {
        if self.armed.load(Ordering::SeqCst)
            && self.parked_count.fetch_add(1, Ordering::SeqCst) == 0
        {
            *self.parked.lock().unwrap() = true;
            self.wake.notify_all();
            while !self.released.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    /// Blocks until one importer is parked inside its name lookup or write.
    fn wait_until_parked(&self) {
        let mut parked = self.parked.lock().unwrap();
        while !*parked {
            let (guard, timeout) = self
                .wake
                .wait_timeout(parked, Duration::from_secs(30))
                .unwrap();
            parked = guard;
            assert!(
                !timeout.timed_out(),
                "import did not reach the guarded write"
            );
        }
    }
    /// Lets the parked importer continue with its stale "name is free" observation.
    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl SkillRepository for Arc<PausableRepository> {
    fn create_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        self.inner.create_skill(skill)
    }
    fn find_skill(&self, skill_id: &SkillId) -> Result<Option<Skill>, RepositoryError> {
        self.inner.find_skill(skill_id)
    }
    fn find_skill_by_name(
        &self,
        namespace: &Namespace,
        name: &str,
    ) -> Result<Option<Skill>, RepositoryError> {
        let observed = self.inner.find_skill_by_name(namespace, name)?;
        if !self.pause_before_persist.load(Ordering::SeqCst) && observed.is_none() {
            self.park_once();
        }
        Ok(observed)
    }
    fn list_skills(&self) -> Result<Vec<Skill>, RepositoryError> {
        self.inner.list_skills()
    }
    fn update_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        self.inner.update_skill(skill)
    }
    fn soft_delete_skill(
        &self,
        skill_id: &SkillId,
        deleted_at: i64,
    ) -> Result<bool, RepositoryError> {
        self.inner.soft_delete_skill(skill_id, deleted_at)
    }
}

impl SkillImportRepository for Arc<PausableRepository> {
    fn persist_unambiguous_skill(
        &self,
        skill: Skill,
        write: SkillImportWrite,
    ) -> Result<Skill, RepositoryError> {
        if self.pause_before_persist.load(Ordering::SeqCst) {
            self.park_once();
        }
        self.inner.persist_unambiguous_skill(skill, write)
    }

    fn find_retired_local_skill_by_name(
        &self,
        namespace: &Namespace,
        name: &str,
    ) -> Result<Option<Skill>, RepositoryError> {
        self.inner.find_retired_local_skill_by_name(namespace, name)
    }

    fn restore_retired_local_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        if self.pause_before_persist.load(Ordering::SeqCst) {
            self.park_once();
        }
        self.inner.restore_retired_local_skill(skill)
    }
}

#[test]
fn queued_same_name_import_reports_stale_conflict_after_first_commits() {
    let temp = TempDir::new().unwrap();
    let inner = FakeSkillRepository::new();
    let repository = PausableRepository::new(inner.clone());
    let source_a = temp.path().join("source-a");
    let source_b = temp.path().join("source-b");
    write_manifest(&source_a, "SKILL.md", "grilling", "First");
    write_manifest(&source_b, "SKILL.md", "grilling", "Second");

    let service = SkillImportService::new(
        repository.clone(),
        FilesystemSkillStorage::new(temp.path().join("atoms").join("skills")),
        SequentialIdGenerator::default(),
        TestClock::new(1_000_000),
        NoopSkillImportProgressPublisher,
        SkillImportConfig {
            temp_root: temp.path().join("os-temp"),
            limits: ora_skill_package::Limits::default(),
            idle_timeout: Duration::from_secs(30),
            max_lifetime: Duration::from_secs(60),
            result_retention: Duration::from_secs(60),
            preparation_timeout: Duration::from_secs(30),
        },
    );
    let prepare = |source: &Path| {
        service
            .prepare(PrepareSkillImportRequest {
                source: SkillImportSource::Folder {
                    path: source.to_string_lossy().into_owned(),
                },
            })
            .unwrap()
            .session
    };
    let read_session = |session_id: &str| {
        service
            .get_session(GetSkillImportSessionRequest {
                session_id: session_id.to_string(),
            })
            .unwrap()
            .session
    };
    let wait_completed = |session_id: &str| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let session = read_session(session_id);
            if session.status == SkillImportSessionStatus::Completed {
                return session;
            }
            assert!(
                Instant::now() <= deadline,
                "commit {session_id} did not complete in time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let session_a = prepare(&source_a);
    let session_b = prepare(&source_b);
    assert_eq!(
        session_a.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    assert_eq!(
        session_b.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );

    // Park the first importer at its lookup while the other queues for the mutation.
    repository.arm();
    for session in [&session_a, &session_b] {
        service
            .commit(CommitSkillImportRequest {
                session_id: session.session_id.clone(),
                decisions: vec![],
            })
            .unwrap();
    }
    repository.wait_until_parked();
    repository.release();

    let completed_a = wait_completed(&session_a.session_id);
    let completed_b = wait_completed(&session_b.session_id);
    let statuses = [
        completed_a.progress.results[0].status.clone(),
        completed_b.progress.results[0].status.clone(),
    ];
    let imported = statuses
        .iter()
        .filter(|status| **status == ora_contracts::SkillImportResultStatus::Imported)
        .count();
    let stale = statuses
        .iter()
        .filter(|status| **status == ora_contracts::SkillImportResultStatus::StaleConflict)
        .count();

    assert_eq!((imported, stale), (1, 1));
    assert_eq!(inner.snapshot().len(), 1);
    let winner = if completed_a.progress.results[0].status
        == ora_contracts::SkillImportResultStatus::Imported
    {
        "First"
    } else {
        "Second"
    };
    let manifest = fs::read_to_string(
        temp.path()
            .join("atoms")
            .join("skills")
            .join("grilling")
            .join("SKILL.md"),
    )
    .unwrap();
    assert!(
        manifest.contains(&format!("description: {winner}")),
        "the loser must not replace the winner's package: {manifest}"
    );
}

#[test]
fn losing_the_name_claim_at_insert_reports_stale_conflict_and_rolls_the_package_back() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "grilling", "First");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();
    repository.claim_next_create();

    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session_id);

    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::StaleConflict
    );
    assert!(completed.progress.results[0].error_code.is_none());
    assert!(repository.snapshot().is_empty());
    // A lost claim rolls the package transaction back instead of leaving the promoted directory
    // for the next startup reconciliation to clean up.
    assert!(
        !temp
            .path()
            .join("atoms")
            .join("skills")
            .join("grilling")
            .exists()
    );
    let journals = temp
        .path()
        .join("atoms")
        .join("skills")
        .join(JOURNAL_DIR_NAME);
    assert!(
        !journals.exists() || fs::read_dir(&journals).unwrap().next().is_none(),
        "a lost name claim must not leave a transaction journal behind"
    );
}

#[test]
fn continues_after_individual_candidate_failure() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");
    write_manifest(&source, "beta/SKILL.md", "beta", "Beta");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();
    // Alpha commits first (sorted by source path) and its DB insert fails once.
    repository.fail_next_create();

    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session_id);

    assert_eq!(completed.progress.total, 2);
    assert_eq!(completed.progress.processed, 2);
    let alpha = completed
        .progress
        .results
        .iter()
        .find(|result| result.name == "alpha")
        .unwrap();
    assert_eq!(alpha.status, ora_contracts::SkillImportResultStatus::Failed);
    assert_eq!(alpha.error_code.as_deref(), Some("skill_repository_error"));
    let beta = completed
        .progress
        .results
        .iter()
        .find(|result| result.name == "beta")
        .unwrap();
    assert_eq!(
        beta.status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    // Alpha's failed transaction left no formal directory behind.
    assert!(
        !temp
            .path()
            .join("atoms")
            .join("skills")
            .join("alpha")
            .exists()
    );
}

#[test]
fn imports_over_an_untracked_package_when_the_name_is_unclaimed() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    seed_formal_skill(&temp, "review", "Untracked review");

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Imported review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );

    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    let result = &completed.progress.results[0];
    assert_eq!(
        result.status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(repository.snapshot().len(), 1);
    assert!(
        fs::read_to_string(
            temp.path()
                .join("atoms")
                .join("skills")
                .join("review")
                .join("SKILL.md")
        )
        .unwrap()
        .contains("Imported review")
    );
}

#[test]
fn importing_over_an_unavailable_row_preserves_residual_sibling_files() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Reviews", 100, 100);
    let formal = temp.path().join("atoms").join("skills").join("review");
    fs::create_dir_all(formal.join("scripts")).unwrap();
    fs::write(formal.join("SKILL.md"), "---\nname: [unterminated").unwrap();
    fs::write(formal.join("scripts/helper.js"), "preserve me").unwrap();

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Imported review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );

    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);

    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(repository.snapshot()[0].id.to_string(), "skill-1");
    assert_eq!(
        fs::read_to_string(formal.join("scripts/helper.js")).unwrap(),
        "preserve me"
    );
    assert!(
        fs::read_to_string(formal.join("SKILL.md"))
            .unwrap()
            .contains("Imported review")
    );
}

#[test]
fn imports_the_same_name_after_deleting_an_unavailable_skill() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Reviews", 100, 100);
    let leftover = temp.path().join("atoms").join("skills").join("review");
    fs::create_dir_all(&leftover).unwrap();
    fs::write(leftover.join("notes.md"), "stale leftover").unwrap();

    DeleteSkillHandler::new(
        repository.clone(),
        FilesystemSkillStorage::new(temp.path().join("atoms").join("skills")),
        TestClock::new(200),
    )
    .handle(DeleteSkillRequest {
        skill_id: "skill-1".to_string(),
    })
    .unwrap();
    assert!(repository.snapshot().is_empty());

    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Imported review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );

    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(repository.snapshot().len(), 1);
    // Re-importing the same local name restores the retired identity so existing workflow
    // bindings keep resolving instead of pointing at a fresh UUID.
    assert_eq!(repository.snapshot()[0].id.to_string(), "skill-1");
    assert_eq!(repository.snapshot()[0].description, "Imported review");
    assert!(
        fs::read_to_string(
            temp.path()
                .join("atoms")
                .join("skills")
                .join("review")
                .join("SKILL.md")
        )
        .unwrap()
        .contains("Imported review")
    );
}

#[test]
fn commit_is_idempotent_and_rejects_different_decisions() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing", 100, 100);
    seed_formal_skill(&temp, "review", "Existing");

    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");
    write_manifest(&source, "review/SKILL.md", "review", "New review");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();
    let decisions = vec![SkillImportConflictDecision {
        candidate_id: session.candidates[1].candidate_id.clone(),
        decision: SkillImportDecision::Overwrite,
    }];

    service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: decisions.clone(),
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session_id);
    let results = completed.progress.results.len();

    // Same decisions replay the stored results without writing again.
    let replay = service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: decisions.clone(),
        })
        .unwrap();
    assert_eq!(replay.status, SkillImportSessionStatus::Completed);
    assert_eq!(replay.progress.results.len(), results);
    assert_eq!(repository.snapshot().len(), 2);

    // Different decisions are rejected.
    let error = service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: session.candidates[1].candidate_id.clone(),
                decision: SkillImportDecision::Skip,
            }],
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::AlreadyCommitted)
    );
}

#[test]
fn cancels_prepared_sessions_and_blocks_cancel_during_commit() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    let cancelled = service
        .cancel(ora_contracts::CancelSkillImportRequest {
            session_id: session_id.clone(),
        })
        .unwrap();
    assert!(cancelled.cancelled);

    let commit_error = service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap_err();
    assert_eq!(
        commit_error,
        crate::ApplicationError::SkillImport(SkillImportError::SessionCancelled)
    );

    // A committing session rejects cancellation.
    let session = prepare_folder(&service, &source);
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let cancel_error = service
        .cancel(ora_contracts::CancelSkillImportRequest {
            session_id: session.session_id.clone(),
        })
        .unwrap_err();
    assert_eq!(
        cancel_error,
        crate::ApplicationError::SkillImport(SkillImportError::CommitInProgress)
    );
    wait_for_completion(&service, &session.session_id);
}

#[test]
fn expires_idle_sessions_on_access() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");

    let (service, clock) = test_service(repository, &temp, Duration::from_millis(100));
    let session = prepare_folder(&service, &source);
    let session_id = session.session_id.clone();

    clock.advance(200);
    let error = service
        .get_session(GetSkillImportSessionRequest {
            session_id: session_id.clone(),
        })
        .unwrap_err();
    assert_eq!(
        error,
        crate::ApplicationError::SkillImport(SkillImportError::SessionExpired)
    );

    let commit_error = service
        .commit(CommitSkillImportRequest {
            session_id: session_id.clone(),
            decisions: vec![],
        })
        .unwrap_err();
    assert_eq!(
        commit_error,
        crate::ApplicationError::SkillImport(SkillImportError::SessionNotFound { session_id })
    );
}

/// In-memory skill repository shared across import and commit threads.
struct FakeSkillRepository {
    skills: Mutex<Vec<Skill>>,
    fail_create: std::sync::atomic::AtomicUsize,
    claim_next_create: std::sync::atomic::AtomicUsize,
}

impl FakeSkillRepository {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            skills: Mutex::new(Vec::new()),
            fail_create: std::sync::atomic::AtomicUsize::new(0),
            claim_next_create: std::sync::atomic::AtomicUsize::new(0),
        })
    }
    fn push_skill(&self, id: &str, name: &str, description: &str, created: i64, updated: i64) {
        let skill = Skill::new(
            SkillId::new(id),
            Namespace::local(),
            name,
            description,
            AuditFields::new(created, updated, false),
        )
        .unwrap();
        self.skills.lock().unwrap().push(skill);
    }
    fn replace(&self, id: SkillId, name: &str, description: &str, updated: i64) {
        let mut skills = self.skills.lock().unwrap();
        let existing = skills
            .iter_mut()
            .find(|skill| skill.id == id && !skill.audit_fields.is_deleted)
            .unwrap();
        existing.name = name.to_string();
        existing.description = description.to_string();
        existing.audit_fields.updated_at = updated;
    }
    fn fail_next_create(&self) {
        self.fail_create.fetch_add(1, Ordering::SeqCst);
    }
    /// Reports the next create as a lost name claim, as the active-name index would.
    fn claim_next_create(&self) {
        self.claim_next_create.fetch_add(1, Ordering::SeqCst);
    }
    fn snapshot(&self) -> Vec<Skill> {
        self.skills
            .lock()
            .unwrap()
            .iter()
            .filter(|skill| !skill.audit_fields.is_deleted)
            .cloned()
            .collect()
    }
}

impl FakeSkillRepository {
    fn create_with_plugin_guard(
        &self,
        skill: Skill,
        reject_plugin_claim: bool,
    ) -> Result<Skill, RepositoryError> {
        if self.fail_create.load(Ordering::SeqCst) > 0 {
            self.fail_create.fetch_sub(1, Ordering::SeqCst);
            return Err(RepositoryError::new(std::io::Error::other(
                "injected create failure",
            )));
        }
        if self.claim_next_create.load(Ordering::SeqCst) > 0 {
            self.claim_next_create.fetch_sub(1, Ordering::SeqCst);
            return Err(RepositoryError::new(SkillNameClaimedError {
                namespace: skill.namespace.as_ref().to_string(),
                name: skill.name.clone(),
            }));
        }
        let mut skills = self.skills.lock().unwrap();
        // Mirrors `skills_active_namespace_name_unique`: a visible row owns its name atomically.
        let claimed = skills.iter().any(|existing| {
            (existing.namespace == skill.namespace
                || (reject_plugin_claim
                    && matches!(existing.origin, ora_domain::SkillOrigin::Plugin { .. })))
                && !existing.audit_fields.is_deleted
                && existing.name.eq_ignore_ascii_case(&skill.name)
        });
        if claimed {
            return Err(RepositoryError::new(SkillNameClaimedError {
                namespace: skill.namespace.as_ref().to_string(),
                name: skill.name.clone(),
            }));
        }
        skills.push(skill.clone());
        Ok(skill)
    }
    fn update_with_plugin_guard(
        &self,
        skill: Skill,
        reject_plugin_claim: bool,
    ) -> Result<Skill, RepositoryError> {
        let mut skills = self.skills.lock().unwrap();
        if reject_plugin_claim
            && skills.iter().any(|existing| {
                !existing.audit_fields.is_deleted
                    && matches!(existing.origin, ora_domain::SkillOrigin::Plugin { .. })
                    && existing.name.eq_ignore_ascii_case(&skill.name)
            })
        {
            return Err(RepositoryError::new(SkillNameClaimedError {
                namespace: skill.namespace.as_ref().to_string(),
                name: skill.name.clone(),
            }));
        }
        if let Some(existing) = skills
            .iter_mut()
            .find(|existing| existing.id == skill.id && !existing.audit_fields.is_deleted)
        {
            *existing = skill.clone();
            Ok(skill)
        } else {
            Err(RepositoryError::new(std::io::Error::other("skill missing")))
        }
    }

    /// Re-activates one deleted local row, checking the plugin name claim when requested.
    fn restore_retired_with_plugin_guard(
        &self,
        skill: Skill,
        reject_plugin_claim: bool,
    ) -> Result<Skill, RepositoryError> {
        let mut skills = self.skills.lock().unwrap();
        if reject_plugin_claim
            && skills.iter().any(|existing| {
                !existing.audit_fields.is_deleted
                    && matches!(existing.origin, ora_domain::SkillOrigin::Plugin { .. })
                    && existing.name.eq_ignore_ascii_case(&skill.name)
            })
        {
            return Err(RepositoryError::new(SkillNameClaimedError {
                namespace: skill.namespace.as_ref().to_string(),
                name: skill.name.clone(),
            }));
        }
        if let Some(existing) = skills
            .iter_mut()
            .find(|existing| existing.id == skill.id && existing.audit_fields.is_deleted)
        {
            *existing = skill.clone();
            Ok(skill)
        } else {
            Err(RepositoryError::new(std::io::Error::other(
                "retired skill missing",
            )))
        }
    }
}

impl SkillImportRepository for Arc<FakeSkillRepository> {
    fn persist_unambiguous_skill(
        &self,
        skill: Skill,
        write: SkillImportWrite,
    ) -> Result<Skill, RepositoryError> {
        match write {
            SkillImportWrite::Create => {
                self.create_with_plugin_guard(skill, /*reject_plugin_claim*/ true)
            }
            SkillImportWrite::Restore => {
                self.update_with_plugin_guard(skill, /*reject_plugin_claim*/ true)
            }
            SkillImportWrite::RestoreRetired => {
                self.restore_retired_with_plugin_guard(skill, /*reject_plugin_claim*/ true)
            }
        }
    }

    fn find_retired_local_skill_by_name(
        &self,
        namespace: &Namespace,
        name: &str,
    ) -> Result<Option<Skill>, RepositoryError> {
        Ok(self
            .skills
            .lock()
            .unwrap()
            .iter()
            .filter(|skill| {
                skill.namespace == *namespace
                    && skill.audit_fields.is_deleted
                    && matches!(skill.origin, ora_domain::SkillOrigin::Local)
                    && skill.name.eq_ignore_ascii_case(name)
            })
            .max_by(|left, right| {
                (left.audit_fields.updated_at, left.id.as_ref())
                    .cmp(&(right.audit_fields.updated_at, right.id.as_ref()))
            })
            .cloned())
    }

    fn restore_retired_local_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        self.restore_retired_with_plugin_guard(skill, /*reject_plugin_claim*/ false)
    }
}

impl SkillRepository for Arc<FakeSkillRepository> {
    fn create_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        self.create_with_plugin_guard(skill, /*reject_plugin_claim*/ false)
    }

    fn find_skill(&self, skill_id: &SkillId) -> Result<Option<Skill>, RepositoryError> {
        Ok(self
            .skills
            .lock()
            .unwrap()
            .iter()
            .find(|skill| skill.id == *skill_id && !skill.audit_fields.is_deleted)
            .cloned())
    }
    fn find_skill_by_name(
        &self,
        namespace: &Namespace,
        name: &str,
    ) -> Result<Option<Skill>, RepositoryError> {
        Ok(self
            .skills
            .lock()
            .unwrap()
            .iter()
            .find(|skill| {
                skill.namespace == *namespace
                    && !skill.audit_fields.is_deleted
                    && skill.name.eq_ignore_ascii_case(name)
            })
            .cloned())
    }
    fn list_skills(&self) -> Result<Vec<Skill>, RepositoryError> {
        Ok(self.snapshot())
    }
    fn update_skill(&self, skill: Skill) -> Result<Skill, RepositoryError> {
        self.update_with_plugin_guard(skill, /*reject_plugin_claim*/ false)
    }

    fn soft_delete_skill(
        &self,
        skill_id: &SkillId,
        deleted_at: i64,
    ) -> Result<bool, RepositoryError> {
        if let Some(skill) = self
            .skills
            .lock()
            .unwrap()
            .iter_mut()
            .find(|skill| skill.id == *skill_id && !skill.audit_fields.is_deleted)
        {
            skill.audit_fields.updated_at = deleted_at;
            skill.audit_fields.is_deleted = true;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

/// Produces deterministic unique identifiers for sessions and candidates.
#[derive(Clone, Default)]
struct SequentialIdGenerator {
    next: Arc<AtomicU64>,
}

impl SkillImportIdGenerator for SequentialIdGenerator {
    fn generate_import_id(&self) -> String {
        let value = self.next.fetch_add(1, Ordering::SeqCst);
        format!("id-{value}")
    }
}

/// A clock tests can advance explicitly.
#[derive(Clone)]
struct TestClock {
    now: Arc<AtomicI64>,
}

impl TestClock {
    fn new(now: i64) -> Self {
        Self {
            now: Arc::new(AtomicI64::new(now)),
        }
    }
    fn advance(&self, milliseconds: i64) {
        self.now.fetch_add(milliseconds, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now_timestamp_millis(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Adds one installed plugin Skill with real package contents to the test catalog.
fn seed_plugin_skill(
    repository: &FakeSkillRepository,
    temp: &TempDir,
    plugin: &str,
    name: &str,
    description: &str,
) -> std::path::PathBuf {
    let id = ora_domain::PluginId::new("official", plugin).unwrap();
    let root = temp.path().join("plugins").join(plugin).join(name);
    write_manifest(&root, "SKILL.md", name, description);
    repository.skills.lock().unwrap().push(
        Skill::new_plugin(
            SkillId::new(format!("plugin:{id}:{name}")),
            Namespace::new(id.to_string()).unwrap(),
            name,
            description,
            id,
            root.clone(),
            AuditFields::new(1, 1, /*is_deleted*/ false),
        )
        .unwrap(),
    );
    root
}

#[test]
fn plugin_name_conflicts_report_each_matching_digest_and_require_explicit_decisions() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    seed_plugin_skill(&repository, &temp, "a-different", "review", "Other version");
    seed_plugin_skill(&repository, &temp, "b-matching", "review", "New review");
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "New review");
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let candidate = &session.candidates[0];
    assert_eq!(
        candidate.status,
        ora_contracts::SkillImportCandidateStatus::PluginConflict
    );
    assert_eq!(
        candidate.plugin_matches,
        vec![
            ora_contracts::SkillImportPluginMatch {
                plugin_id: "official/a-different".into(),
                content_matches: false
            },
            ora_contracts::SkillImportPluginMatch {
                plugin_id: "official/b-matching".into(),
                content_matches: true
            },
        ]
    );
    assert!(matches!(
        service.commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        }),
        Err(crate::ApplicationError::SkillImport(
            SkillImportError::DecisionMissing { .. }
        ))
    ));
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: candidate.candidate_id.clone(),
                decision: SkillImportDecision::Rename {
                    new_name: "review-local".into(),
                },
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(completed.progress.results[0].name, "review-local");
    let content =
        fs::read_to_string(temp.path().join("atoms/skills/review-local/SKILL.md")).unwrap();
    assert!(content.contains("name: review-local"));
    assert!(content.ends_with("Body.\n"));
    assert!(!temp.path().join("atoms/skills/review").exists());
}

#[test]
fn plugin_claim_after_package_promotion_rolls_back_ready_rename_and_restore() {
    use ora_contracts::{SkillImportCandidateStatus, SkillImportResultStatus};
    for (original, target, restore) in [
        ("ready", "ready", false),
        ("rename", "new-name", false),
        ("restore", "restore", true),
    ] {
        let temp = TempDir::new().unwrap();
        let inner = FakeSkillRepository::new();
        if original != target {
            seed_plugin_skill(&inner, &temp, "original", original, "Existing plugin");
        }
        let formal = temp.path().join("atoms/skills").join(target);
        if restore {
            inner.push_skill("existing", target, "Existing local", 1, 1);
            write_file(&formal, "leftover.txt", "old files");
        }
        let repository = PausableRepository::new(inner.clone());
        let source = temp.path().join("source");
        write_manifest(&source, "a/SKILL.md", original, "Imported");
        write_manifest(&source, "z/SKILL.md", "sibling", "Sibling");
        let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
        let session = prepare_folder(&service, &source);
        let candidate = &session.candidates[0];
        let decisions = if original != target {
            assert_eq!(candidate.status, SkillImportCandidateStatus::PluginConflict);
            vec![SkillImportConflictDecision {
                candidate_id: candidate.candidate_id.clone(),
                decision: SkillImportDecision::Rename {
                    new_name: target.into(),
                },
            }]
        } else {
            assert_eq!(candidate.status, SkillImportCandidateStatus::Ready);
            vec![]
        };
        repository.arm_persistence();
        service
            .commit(CommitSkillImportRequest {
                session_id: session.session_id.clone(),
                decisions,
            })
            .unwrap();
        repository.wait_until_parked();
        let promoted_before_write = formal.join("SKILL.md").is_file();
        seed_plugin_skill(&inner, &temp, "winner", target, "Concurrent plugin");
        repository.release();
        assert!(
            promoted_before_write,
            "test must reach the write after package promotion"
        );
        let completed = wait_for_completion(&service, &session.session_id);
        assert_eq!(
            completed
                .progress
                .results
                .iter()
                .map(|result| result.status.clone())
                .collect::<Vec<_>>(),
            vec![
                SkillImportResultStatus::StaleConflict,
                SkillImportResultStatus::Imported
            ]
        );
        let local = inner
            .find_skill_by_name(&Namespace::local(), target)
            .unwrap();
        if restore {
            assert_eq!(local.unwrap().description, "Existing local");
            assert_eq!(
                fs::read_to_string(formal.join("leftover.txt")).unwrap(),
                "old files"
            );
            assert!(!formal.join("SKILL.md").exists());
        } else {
            assert!(local.is_none());
            assert!(!formal.exists());
        }
        assert!(
            inner
                .find_skill_by_name(&Namespace::local(), "sibling")
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn plugin_conflict_import_local_restores_retired_local_skill_identity() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("retired-review", "review", "Old local review", 100, 100);
    repository
        .soft_delete_skill(&SkillId::new("retired-review"), 200)
        .unwrap();
    seed_plugin_skill(&repository, &temp, "review-pack", "review", "Plugin review");
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Modified local review");

    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    let candidate = &session.candidates[0];
    assert_eq!(
        candidate.status,
        ora_contracts::SkillImportCandidateStatus::PluginConflict
    );
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: candidate.candidate_id.clone(),
                decision: SkillImportDecision::ImportLocal,
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    let restored = repository
        .find_skill_by_name(&Namespace::local(), "review")
        .unwrap()
        .unwrap();
    assert_eq!(restored.id.to_string(), "retired-review");
    assert_eq!(restored.description, "Modified local review");
}

#[test]
fn plugin_claim_after_package_promotion_rolls_back_retired_restore() {
    let temp = TempDir::new().unwrap();
    let inner = FakeSkillRepository::new();
    inner.push_skill("existing", "retired", "Existing local", 1, 1);
    inner
        .soft_delete_skill(&SkillId::new("existing"), 2)
        .unwrap();
    let formal = temp.path().join("atoms/skills/retired");
    write_file(&formal, "leftover.txt", "old files");
    let repository = PausableRepository::new(inner.clone());
    let source = temp.path().join("source");
    write_manifest(&source, "a/SKILL.md", "retired", "Imported");
    write_manifest(&source, "z/SKILL.md", "sibling", "Sibling");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Ready
    );
    repository.arm_persistence();
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    repository.wait_until_parked();
    let promoted_before_write = formal.join("SKILL.md").is_file();
    seed_plugin_skill(&inner, &temp, "winner", "retired", "Concurrent plugin");
    repository.release();
    assert!(promoted_before_write);
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed
            .progress
            .results
            .iter()
            .map(|result| result.status.clone())
            .collect::<Vec<_>>(),
        vec![
            ora_contracts::SkillImportResultStatus::StaleConflict,
            ora_contracts::SkillImportResultStatus::Imported
        ]
    );
    assert!(
        inner
            .find_skill_by_name(&Namespace::local(), "retired")
            .unwrap()
            .is_none()
    );
    assert!(
        inner
            .find_retired_local_skill_by_name(&Namespace::local(), "retired")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        fs::read_to_string(formal.join("leftover.txt")).unwrap(),
        "old files"
    );
    assert!(!formal.join("SKILL.md").exists());
}

#[test]
fn plugin_conflict_drift_blocks_only_changed_candidate_and_checks_both_ready_and_rename_targets() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let root = seed_plugin_skill(&repository, &temp, "review", "review", "Review");
    seed_plugin_skill(&repository, &temp, "rename", "rename", "Rename");
    let source = temp.path().join("source");
    for name in ["review", "ready", "rename", "sibling"] {
        write_manifest(&source, &format!("{name}/SKILL.md"), name, "Imported");
    }
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    write_manifest(&root, "SKILL.md", "review", "Content changed");
    seed_plugin_skill(&repository, &temp, "new-ready", "ready", "Now installed");
    seed_plugin_skill(&repository, &temp, "occupied", "new-name", "Now occupied");
    let decisions = session
        .candidates
        .iter()
        .filter_map(|candidate| {
            let decision = match candidate.name.as_str() {
                "review" => SkillImportDecision::ImportLocal,
                "rename" => SkillImportDecision::Rename {
                    new_name: "new-name".into(),
                },
                _ => return None,
            };
            Some(SkillImportConflictDecision {
                candidate_id: candidate.candidate_id.clone(),
                decision,
            })
        })
        .collect();
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions,
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    let results: std::collections::BTreeMap<_, _> = completed
        .progress
        .results
        .iter()
        .map(|result| (result.name.as_str(), result.status.clone()))
        .collect();
    use ora_contracts::SkillImportResultStatus::{Imported, StaleConflict};
    assert_eq!(
        results,
        std::collections::BTreeMap::from([
            ("ready", StaleConflict),
            ("rename", StaleConflict),
            ("review", StaleConflict),
            ("sibling", Imported)
        ])
    );
    assert!(
        repository
            .find_skill_by_name(&Namespace::local(), "sibling")
            .unwrap()
            .is_some()
    );
    for name in ["review", "ready", "rename", "new-name"] {
        assert!(
            repository
                .find_skill_by_name(&Namespace::local(), name)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn local_conflict_remains_in_local_partition_even_when_plugin_has_same_name() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing", 100, 100);
    seed_formal_skill(&temp, "review", "Existing");
    let plugin = seed_plugin_skill(&repository, &temp, "review", "review", "Plugin");
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Imported");
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    assert_eq!(
        session.candidates[0].status,
        ora_contracts::SkillImportCandidateStatus::Conflict
    );
    assert_eq!(session.candidates[0].plugin_matches.len(), 1);
    write_manifest(&plugin, "SKILL.md", "review", "Changed");
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: session.candidates[0].candidate_id.clone(),
                decision: SkillImportDecision::Overwrite,
            }],
        })
        .unwrap();
    assert_eq!(
        wait_for_completion(&service, &session.session_id)
            .progress
            .results[0]
            .status,
        ora_contracts::SkillImportResultStatus::Overwritten
    );
}

#[test]
fn unreadable_local_package_stays_unreadable_when_plugin_has_same_name() {
    use ora_contracts::{SkillImportCandidateStatus, SkillImportResultStatus};

    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Existing review", 100, 100);
    seed_formal_skill(&temp, "review", "Existing review");
    let plugin_root = seed_plugin_skill(&repository, &temp, "review", "review", "Plugin review");
    let formal = temp.path().join("atoms").join("skills").join("review");
    fs::write(formal.join("keep.txt"), "still here").unwrap();
    let storage = FilesystemSkillStorage::new(temp.path().join("atoms").join("skills"));
    storage.make_unreadable("review");
    let source = temp.path().join("source");
    write_manifest(&source, "alpha/SKILL.md", "alpha", "Alpha");
    write_manifest(&source, "review/SKILL.md", "review", "Imported review");
    let (service, _) =
        test_service_with_storage(repository.clone(), &temp, storage, Duration::from_secs(30));

    let prepared = prepare_folder(&service, &source);
    let review = prepared
        .candidates
        .iter()
        .find(|candidate| candidate.name == "review")
        .unwrap();
    assert_eq!(review.status, SkillImportCandidateStatus::Unreadable);
    assert_eq!(
        review.error_code.as_deref(),
        Some("existing_package_unreadable")
    );
    assert!(review.existing_skill.is_none());
    assert_eq!(review.plugin_matches.len(), 1);

    // Plugin drift after preview must not reclassify the unreadable local candidate.
    write_manifest(&plugin_root, "SKILL.md", "review", "Changed plugin");
    service
        .commit(CommitSkillImportRequest {
            session_id: prepared.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &prepared.session_id);
    assert_eq!(completed.progress.total, 1);
    assert_eq!(completed.progress.processed, 1);
    let result_by_name = |name: &str| {
        completed
            .progress
            .results
            .iter()
            .find(|result| result.name == name)
            .unwrap()
    };
    let review_result = result_by_name("review");
    assert_eq!(review_result.status, SkillImportResultStatus::Failed);
    assert_eq!(
        review_result.error_code.as_deref(),
        Some("existing_package_unreadable")
    );
    assert_eq!(
        result_by_name("alpha").status,
        SkillImportResultStatus::Imported
    );
    assert_eq!(
        repository
            .find_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .description,
        "Existing review"
    );
    assert!(
        fs::read_to_string(formal.join("SKILL.md"))
            .unwrap()
            .contains("Existing review")
    );
    assert_eq!(
        fs::read_to_string(formal.join("keep.txt")).unwrap(),
        "still here"
    );
}

#[test]
fn plugin_import_choices_skip_or_create_local_copy_and_duplicate_renames_do_not_write() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    let source = temp.path().join("source");
    for name in [
        "copy",
        "skip",
        "rename-a",
        "rename-b",
        "rename-c",
        "rename-d",
        "set-drift",
    ] {
        seed_plugin_skill(&repository, &temp, name, name, "Existing");
        write_manifest(&source, &format!("{name}/SKILL.md"), name, "New");
    }
    write_manifest(&source, "ready-extra/SKILL.md", "ready-extra", "Ready");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    repository.push_skill("claimed", "taken", "Occupied", 1, 1);
    seed_plugin_skill(&repository, &temp, "extra", "set-drift", "Existing");
    let decisions = session
        .candidates
        .iter()
        .map(|candidate| {
            let decision = match candidate.name.as_str() {
                "copy" => SkillImportDecision::ImportLocal,
                "skip" | "set-drift" => SkillImportDecision::Skip,
                "rename-a" => SkillImportDecision::Rename {
                    new_name: "duplicate".to_string(),
                },
                "rename-b" => SkillImportDecision::Rename {
                    new_name: "DUPLICATE".to_string(),
                },
                "rename-c" => SkillImportDecision::Rename {
                    new_name: "TAKEN".to_string(),
                },
                "rename-d" | "ready-extra" => SkillImportDecision::Rename {
                    new_name: "free-target".to_string(),
                },
                name => panic!("unexpected candidate {name}"),
            };
            SkillImportConflictDecision {
                candidate_id: candidate.candidate_id.clone(),
                decision,
            }
        })
        .collect();
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions,
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    let results: std::collections::BTreeMap<_, _> = completed
        .progress
        .results
        .iter()
        .map(|result| (result.name.as_str(), result.status.clone()))
        .collect();
    use ora_contracts::SkillImportResultStatus::{Imported, Skipped, StaleConflict};
    assert_eq!(
        results,
        std::collections::BTreeMap::from([
            ("copy", Imported),
            ("free-target", Imported),
            ("ready-extra", Imported),
            ("skip", Skipped),
            ("rename-a", StaleConflict),
            ("rename-b", StaleConflict),
            ("rename-c", StaleConflict),
            ("set-drift", StaleConflict),
        ])
    );
    assert!(
        repository
            .find_skill_by_name(&Namespace::local(), "copy")
            .unwrap()
            .is_some()
    );
    assert!(
        repository
            .find_skill_by_name(&Namespace::local(), "skip")
            .unwrap()
            .is_none()
    );
    assert!(
        repository
            .find_skill_by_name(&Namespace::local(), "duplicate")
            .unwrap()
            .is_none()
    );
}

#[test]
fn renaming_a_skill_preserves_bom_manifest_body_bytes() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    seed_plugin_skill(&repository, &temp, "review", "review", "Plugin");
    let source = temp.path().join("source");
    fs::create_dir_all(&source).unwrap();
    let body = "第一行\r\n# Body\r\nท้าย\n";
    let original = format!("\u{feff}---\r\nname: review\r\ndescription: Example\r\n---\r\n{body}");
    fs::write(source.join("SKILL.md"), original.as_bytes()).unwrap();
    let (service, _) = test_service(repository, &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![SkillImportConflictDecision {
                candidate_id: session.candidates[0].candidate_id.clone(),
                decision: SkillImportDecision::Rename {
                    new_name: "review-new".into(),
                },
            }],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    let written = fs::read_to_string(temp.path().join("atoms/skills/review-new/SKILL.md")).unwrap();
    assert_eq!(
        written
            .split_once("---\n")
            .unwrap()
            .1
            .split_once("---\n")
            .unwrap()
            .1
            .as_bytes(),
        body.as_bytes()
    );
}

/// A plugin can claim a name during promotion, but an editor must wait for compensation.
#[test]
fn editor_saves_after_failed_restore_rolls_back() {
    use crate::skill::{SkillStorage, UpdateSkillHandler};
    use ora_contracts::{SkillImportResultStatus, UpdateSkillRequest};
    use std::sync::mpsc;

    let temp = TempDir::new().unwrap();
    let inner = FakeSkillRepository::new();
    inner.push_skill("existing", "restore", "Unavailable", 1, 1);
    let root = temp.path().join("atoms").join("skills");
    let formal = root.join("restore");
    write_file(&formal, "leftover.txt", "old files");
    let storage = FilesystemSkillStorage::new(root);
    let repository = PausableRepository::new(inner.clone());
    let source = temp.path().join("source");
    write_manifest(&source, "a/SKILL.md", "restore", "Imported");
    write_manifest(&source, "z/SKILL.md", "sibling", "Sibling");
    let service = SkillImportService::new(
        repository.clone(),
        storage.clone(),
        SequentialIdGenerator::default(),
        TestClock::new(100),
        NoopSkillImportProgressPublisher,
        SkillImportConfig {
            temp_root: temp.path().join("os-temp"),
            ..Default::default()
        },
    );
    let session = prepare_folder(&service, &source);
    repository.arm_persistence();
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    repository.wait_until_parked();
    let promoted = formal.join("SKILL.md").is_file();
    let mutation_owned = storage.mutation_lock().try_lock().is_err();

    let editor = UpdateSkillHandler::new(repository.clone(), storage, TestClock::new(200));
    let (started_tx, started_rx) = mpsc::channel();
    let (saved_tx, saved_rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let result = editor.handle(UpdateSkillRequest {
            skill_id: "existing".into(),
            name: "restore".into(),
            description: "Saved by user".into(),
            content: Some("User body".into()),
        });
        saved_tx.send(result).unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // The editor has been launched against the promoted package. It cannot acknowledge a
    // save while the import owns the mutation, even if it is descheduled before its lookup.
    let early_save = saved_rx.recv_timeout(Duration::from_millis(100));
    seed_plugin_skill(&inner, &temp, "winner", "restore", "Concurrent plugin");
    repository.release();
    assert!(promoted);
    assert!(mutation_owned);
    assert!(matches!(early_save, Err(mpsc::RecvTimeoutError::Timeout)));
    let saved = saved_rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    writer.join().unwrap();

    let completed = wait_for_completion(&service, &session.session_id);
    assert_eq!(
        completed
            .progress
            .results
            .iter()
            .map(|result| result.status.clone())
            .collect::<Vec<_>>(),
        vec![
            SkillImportResultStatus::StaleConflict,
            SkillImportResultStatus::Imported
        ]
    );
    let row = inner
        .find_skill(&SkillId::new("existing"))
        .unwrap()
        .unwrap();
    assert_eq!(row.description, "Saved by user");
    assert_eq!(row.audit_fields.updated_at, 200);
    assert_eq!(saved.skill.description, row.description);
    let manifest = fs::read_to_string(formal.join("SKILL.md")).unwrap();
    assert!(manifest.contains("description: Saved by user"));
    assert!(manifest.contains("User body"));
    assert_eq!(
        fs::read_to_string(formal.join("leftover.txt")).unwrap(),
        "old files"
    );
}

/// A deleted row owns no directory: a complete untracked package under its name is replaced, not
/// reported as a conflict, and the import still reuses the deleted identity.
#[test]
fn reimport_after_delete_replaces_an_untracked_complete_package() {
    let temp = TempDir::new().unwrap();
    let repository = FakeSkillRepository::new();
    repository.push_skill("skill-1", "review", "Reviews", 100, 100);
    repository
        .soft_delete_skill(&SkillId::new("skill-1"), 200)
        .unwrap();
    write_manifest(
        &temp.path().join("atoms/skills"),
        "review/SKILL.md",
        "review",
        "Untracked copy",
    );
    let source = temp.path().join("source");
    write_manifest(&source, "SKILL.md", "review", "Imported review");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);

    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    let completed = wait_for_completion(&service, &session.session_id);

    assert_eq!(
        completed.progress.results[0].status,
        ora_contracts::SkillImportResultStatus::Imported
    );
    assert_eq!(repository.snapshot()[0].id.to_string(), "skill-1");
}

/// Startup recovery restores the replaced directory only when the journal records no previous row
/// version, because it cannot see the deleted row.
#[test]
fn retired_restore_journals_the_replaced_directory_as_untracked() {
    use crate::SkillStorage as _;
    let temp = TempDir::new().unwrap();
    let inner = FakeSkillRepository::new();
    inner.push_skill("existing", "retired", "Existing local", 1, 1);
    inner
        .soft_delete_skill(&SkillId::new("existing"), 2)
        .unwrap();
    write_file(
        &temp.path().join("atoms/skills/retired"),
        "leftover.txt",
        "old files",
    );
    let repository = PausableRepository::new(inner);
    let source = temp.path().join("source");
    write_manifest(&source, "a/SKILL.md", "retired", "Imported");
    let (service, _) = test_service(repository.clone(), &temp, Duration::from_secs(30));
    let session = prepare_folder(&service, &source);
    repository.arm_persistence();
    service
        .commit(CommitSkillImportRequest {
            session_id: session.session_id.clone(),
            decisions: vec![],
        })
        .unwrap();
    repository.wait_until_parked();
    let journals = FilesystemSkillStorage::new(temp.path().join("atoms/skills"))
        .list_journals()
        .unwrap();
    repository.release();
    wait_for_completion(&service, &session.session_id);

    assert_eq!(
        journals
            .into_iter()
            .map(|journal| journal.op)
            .collect::<Vec<_>>(),
        vec![crate::JournalOp::Swap {
            previous_updated_at: None
        }]
    );
}
