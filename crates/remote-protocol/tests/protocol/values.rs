use ora_remote_protocol::{
    CommandMode, InvalidTimeout, OperationId, PackageFile, PackageManifest, RemotePath,
    Sha256Digest, limits,
};
use ora_utils::path::StrictRelativePath;
use pretty_assertions::assert_eq;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Identities become directory names on the server, so nothing that could leave the directory or
/// hide in it is accepted, also not through decoding.
#[test]
fn identities_are_safe_file_names() {
    let accepted = ["op-1", "A_b", &"x".repeat(64)].map(|value| OperationId::new(value).is_ok());
    let refused = ["", ".", "..", "a/b", "a b", "a\n", "编号", &"x".repeat(65)].map(|value| {
        OperationId::new(value).is_err()
            && serde_json::from_value::<OperationId>(value.into()).is_err()
    });
    assert_eq!((accepted, refused), ([true; 3], [true; 8]));
}

/// Remote paths follow Linux rules on every host: a backslash is part of a name, and an absolute
/// argument replaces the base.
#[test]
fn remote_paths_follow_linux_rules() -> TestResult {
    let base = RemotePath::new("/data/app/")?;
    let joined =
        ["src/main.rs", "/etc/hosts", "a\\b", "../x"].map(|path| base.join(path).map(String::from));
    assert_eq!(
        joined,
        [
            Ok("/data/app/src/main.rs".to_owned()),
            Ok("/etc/hosts".to_owned()),
            Ok("/data/app/a\\b".to_owned()),
            Ok("/data/app/../x".to_owned()),
        ]
    );
    assert_eq!(
        ["", "data", "C:\\data", "/a\0b"].map(|path| RemotePath::new(path).is_err()),
        [true; 4]
    );
    Ok(())
}

/// Foreground commands always have a limit, and one above the maximum is refused rather than
/// silently shortened.
#[test]
fn foreground_timeouts_are_bounded_and_background_has_none() {
    let max = limits::FOREGROUND_MAX_TIMEOUT.as_secs();
    let timeouts = [None, Some(1), Some(max), Some(0), Some(max + 1)]
        .map(|timeout_secs| CommandMode::Foreground { timeout_secs }.timeout());
    assert_eq!(
        (timeouts, CommandMode::Background.timeout()),
        (
            [
                Ok(Some(limits::FOREGROUND_DEFAULT_TIMEOUT)),
                Ok(Some(std::time::Duration::from_secs(1))),
                Ok(Some(limits::FOREGROUND_MAX_TIMEOUT)),
                Err(InvalidTimeout),
                Err(InvalidTimeout),
            ],
            Ok(None)
        )
    );
}

fn file(path: &str, content: &str, executable: bool) -> TestResult<PackageFile> {
    Ok(PackageFile {
        path: StrictRelativePath::parse(path).map_err(|error| format!("{error:?}"))?,
        size: content.len() as u64,
        sha256: Sha256Digest::of(content.as_bytes()),
        executable,
    })
}

/// A package is named by its content: the order files were read in does not matter, while any
/// difference in a path, a byte or an executable bit does.
#[test]
fn a_package_digest_depends_on_content_only() -> TestResult {
    let digest = |files| TestResult::Ok(PackageManifest::new(files)?.digest());
    let original = digest(vec![
        file("SKILL.md", "a", false)?,
        file("run.sh", "b", true)?,
    ])?;
    let reordered = digest(vec![
        file("run.sh", "b", true)?,
        file("SKILL.md", "a", false)?,
    ])?;
    let changes = [
        digest(vec![
            file("SKILL.md", "a", false)?,
            file("run.sh", "b", false)?,
        ])?,
        digest(vec![
            file("SKILL.md", "a", false)?,
            file("run.sh", "c", true)?,
        ])?,
        digest(vec![
            file("SKILL.md", "a", false)?,
            file("go.sh", "b", true)?,
        ])?,
        digest(vec![file("SKILL.md", "a", false)?])?,
    ];
    assert_eq!(original, reordered);
    assert_eq!(changes.map(|changed| changed == original), [false; 4]);
    Ok(())
}

/// Files that cannot exist side by side are refused before anything is uploaded.
#[test]
fn manifests_describe_one_directory_tree() -> TestResult {
    let refused = [
        vec![],
        vec![file("a", "1", false)?, file("a", "2", false)?],
        vec![file("a", "1", false)?, file("a/b/c", "2", false)?],
    ]
    .map(|files| PackageManifest::new(files).is_err());
    assert_eq!(refused, [true; 3]);
    let encoded = serde_json::to_value(vec![file("a", "1", false)?, file("a", "1", false)?])?;
    assert!(serde_json::from_value::<PackageManifest>(encoded).is_err());
    Ok(())
}
