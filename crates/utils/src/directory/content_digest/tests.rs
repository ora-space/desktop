use super::digest_directory_content;
#[cfg(unix)]
use crate::directory::DirectoryTreeError;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Digest of [`write_sample`], computed outside this crate from the documented rules.
///
/// Exported files carry digests between machines and versions, so a change here means existing
/// exports no longer match unchanged content.
const SAMPLE_DIGEST: &str =
    "sha256:7f55fa6458bcb75f7c7cd3eeca35af9de8de2edd179785925e545f0cb969fcb9";

/// Writes a package covering the rules two machines could disagree on.
fn write_sample(root: &Path) {
    for (relative, content) in [
        ("SKILL.md", &b"---\nname: review\n---\nFirst\nSecond\n"[..]),
        ("scripts/run.sh", b"echo hi\n"),
        ("references/\u{e9}tude.md", b"Caf\xc3\xa9\n"),
        ("assets/logo.bin", b"\x00\x01\r\n\xff"),
        ("empty.txt", b""),
    ] {
        write(root, relative, content);
    }
}

/// Writes one file, creating its parents.
fn write(root: &Path, relative: &str, content: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("file has a parent")).expect("create parents");
    fs::write(path, content).expect("write file");
}

/// Digests a fresh sample after `change` was applied to it.
fn digest_after(change: impl FnOnce(&Path)) -> String {
    let root = TempDir::new().expect("create package");
    write_sample(root.path());
    change(root.path());
    digest_directory_content(root.path())
        .expect("digest package")
        .to_string()
}

/// Pins the byte-level rules that every exported file depends on.
#[test]
fn matches_the_fixed_sample() {
    assert_eq!(digest_after(|_| {}), SAMPLE_DIGEST);
}

/// Differences added by checkouts, archives, and systems are not differences in content.
#[test]
fn ignores_what_machines_change_on_their_own() {
    let digest = digest_after(|root| {
        write(
            root,
            "SKILL.md",
            b"---\r\nname: review\r\n---\r\nFirst\r\nSecond\r\n",
        );
        fs::remove_file(root.join("references/\u{e9}tude.md")).expect("remove composed name");
        write(root, "references/e\u{301}tude.md", b"Caf\xc3\xa9\r\n");
        write(root, ".DS_Store", b"finder");
        write(root, "scripts/thumbs.db", b"explorer");
        write(root, "scripts/._run.sh", b"apple double");
        write(root, "__MACOSX/SKILL.md", b"archive metadata");
        fs::create_dir(root.join("empty")).expect("create empty directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(
                root.join("scripts/run.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .expect("make executable");
        }
    });
    assert_eq!(digest, SAMPLE_DIGEST);
}

/// Every file counts, not only the manifest, and binary bytes are never normalized.
#[test]
fn detects_changes_to_any_file() {
    let digests = [
        digest_after(|root| write(root, "SKILL.md", b"changed\n")),
        digest_after(|root| write(root, "scripts/run.sh", b"echo bye\n")),
        digest_after(|root| write(root, "scripts/extra.sh", b"")),
        digest_after(|root| write(root, "assets/logo.bin", b"\x00\x01\n\xff")),
        digest_after(|root| {
            fs::rename(root.join("empty.txt"), root.join("renamed.txt")).expect("rename file")
        }),
    ];
    for (index, digest) in digests.iter().enumerate() {
        assert_ne!(digest, SAMPLE_DIGEST, "change {index}");
    }
}

/// A link's target lies outside the package, so no digest could stand for its content.
#[cfg(unix)]
#[test]
fn refuses_links() {
    let root = TempDir::new().expect("create package");
    write_sample(root.path());
    std::os::unix::fs::symlink("/etc/hosts", root.path().join("link")).expect("create link");
    assert!(matches!(
        digest_directory_content(root.path()),
        Err(DirectoryTreeError::LinkRejected { .. })
    ));
}

/// Names that collapse into one path elsewhere have no portable order, so they get no digest.
///
/// Only Linux file systems reliably keep both names.
#[cfg(target_os = "linux")]
#[test]
fn refuses_names_that_differ_only_in_normalization() {
    let files = TempDir::new().expect("create package");
    write_sample(files.path());
    write(files.path(), "references/e\u{301}tude.md", b"other\n");
    // The files differ in name, so only their directories collide.
    let directories = TempDir::new().expect("create package");
    write(directories.path(), "\u{e9}/one.md", b"one\n");
    write(directories.path(), "e\u{301}/two.md", b"two\n");
    for root in [files, directories] {
        assert!(matches!(
            digest_directory_content(root.path()),
            Err(DirectoryTreeError::NonPortablePath { .. })
        ));
    }

    // A twin without content is ignored, as every directory without content is.
    let empty_twin = TempDir::new().expect("create package");
    write(empty_twin.path(), "\u{e9}/one.md", b"one\n");
    let expected = digest_directory_content(empty_twin.path()).expect("digest package");
    fs::create_dir(empty_twin.path().join("e\u{301}")).expect("create empty twin");
    write(empty_twin.path(), "e\u{301}/.DS_Store", b"system");
    assert_eq!(
        digest_directory_content(empty_twin.path()).expect("digest package"),
        expected
    );
}
