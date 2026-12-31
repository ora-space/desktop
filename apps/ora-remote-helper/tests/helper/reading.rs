//! Reading files, looking up paths and listing directories.

use crate::harness::{Account, Helper, TestResult, read_from, remote};
use ora_remote_protocol::limits::{EDIT_MAX_BYTES, READ_MAX_BYTES, READ_MAX_LINES};
use ora_remote_protocol::{
    DirectoryEntry, DirectoryListing, EntryFilter, EntryKind, ErrorCode, FileSlice, FileStatus,
    LinkTarget, ListDirectory, NodeKind, ReadFile, ReadFrom, Sha256Digest, StatPaths, TextPosition,
};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

/// Reads a file slice by slice, checking that each continues exactly where the last one ended.
fn read_all(helper: &Helper, path: &Path) -> TestResult<(String, Vec<FileSlice>)> {
    let mut text = String::new();
    let mut slices: Vec<FileSlice> = Vec::new();
    let mut from = ReadFrom::Line(1);
    loop {
        let slice = helper.call(&read_from(path, from)?)?;
        assert_eq!(slice.start.byte, text.len() as u64);
        text.push_str(&slice.text);
        let next = slice.next;
        slices.push(slice);
        match next {
            Some(next) => from = ReadFrom::Position(next),
            None => return Ok((text, slices)),
        }
    }
}

#[test]
fn a_slice_names_its_place_and_the_digest_of_the_whole_file() -> TestResult {
    let account = Account::new()?;
    let path = account.project()?.join("file");
    let content = "one\ntwo\nthree\n";
    fs::write(&path, content)?;
    let helper = account.connect()?;
    let mut request = read_from(&path, ReadFrom::Line(2))?;
    request.max_lines = 1;
    let slice = helper.call(&request)?;
    assert_eq!(
        slice,
        FileSlice {
            real_path: remote(&path)?,
            text: "two\n".to_owned(),
            start: TextPosition { byte: 4, line: 2 },
            next: Some(TextPosition { byte: 8, line: 3 }),
            size: content.len() as u64,
            modified_at_ms: slice.modified_at_ms,
            sha256: Some(Sha256Digest::of(content.as_bytes())),
        }
    );

    let beyond = helper.call(&read_from(&path, ReadFrom::Line(9))?)?;
    assert_eq!(
        (beyond.text.as_str(), beyond.start, beyond.next),
        ("", TextPosition { byte: 14, line: 4 }, None)
    );
    Ok(())
}

#[test]
fn many_lines_and_very_long_lines_are_read_in_slices() -> TestResult {
    let account = Account::new()?;
    let helper = account.connect()?;
    let path = account.project()?.join("file");

    let many = "line\n".repeat(READ_MAX_LINES as usize * 2 + 1);
    fs::write(&path, &many)?;
    let (text, slices) = read_all(&helper, &path)?;
    assert_eq!((text == many, slices.len()), (true, 3));

    // Three-byte characters never line up with the byte limit, so a cut must move.
    let long = format!("short\n{}\nend", "€".repeat(READ_MAX_BYTES as usize));
    fs::write(&path, &long)?;
    let (text, slices) = read_all(&helper, &path)?;
    assert_eq!((text == long, slices.len()), (true, 5));
    assert_eq!(slices.last().map(|slice| slice.start.line), Some(2));
    Ok(())
}

/// A file above the size that can be edited is still readable to its end, without a digest.
#[test]
fn a_very_large_text_file_is_read_to_its_end() -> TestResult {
    let account = Account::new()?;
    let path = account.project()?.join("large");
    let line = format!("{}\n", "x".repeat(1023));
    let content = line.repeat(EDIT_MAX_BYTES as usize / 1024 + 1);
    fs::write(&path, &content)?;
    let helper = account.connect()?;
    let (text, slices) = read_all(&helper, &path)?;
    assert_eq!(text == content, true);
    assert!(slices.iter().all(|slice| slice.sha256.is_none()));

    let last = helper.call(&read_from(&path, ReadFrom::Line(10_241))?)?;
    assert_eq!((last.text, last.next), (line, None));
    let beyond = helper.call(&read_from(&path, ReadFrom::Line(20_000))?)?;
    assert_eq!(
        beyond.start,
        TextPosition {
            byte: content.len() as u64,
            line: 10_242
        }
    );
    let gone = ReadFrom::Position(TextPosition {
        byte: content.len() as u64 + 1,
        line: 10_242,
    });
    assert_eq!(
        helper.refusal(&read_from(&path, gone)?)?,
        ErrorCode::FileChanged
    );
    Ok(())
}

#[test]
fn what_is_not_a_text_file_is_refused_with_its_reason() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    fs::write(project.join("nul"), b"text\0")?;
    fs::write(project.join("latin1"), b"caf\xe9")?;
    let mut binary = vec![b'a'; EDIT_MAX_BYTES as usize + 1];
    binary[10] = 0;
    fs::write(project.join("large-binary"), binary)?;
    let made = std::process::Command::new("mkfifo")
        .arg(project.join("pipe"))
        .status()?;
    assert!(made.success());
    let helper = account.connect()?;
    let cases = [
        ("nul", ErrorCode::NotText),
        ("latin1", ErrorCode::NotText),
        ("large-binary", ErrorCode::NotText),
        ("pipe", ErrorCode::NotAFile),
        (".", ErrorCode::NotAFile),
        ("missing", ErrorCode::NotFound),
        ("nul/below", ErrorCode::NotADirectory),
    ];
    for (name, expected) in cases {
        let request = read_from(project.join(name), ReadFrom::Line(1))?;
        assert_eq!(helper.refusal(&request)?, expected, "{name}");
    }
    let no_room = ReadFile {
        max_lines: 0,
        ..read_from(project.join("nul"), ReadFrom::Line(1))?
    };
    assert_eq!(helper.refusal(&no_room)?, ErrorCode::InvalidRequest);
    Ok(())
}

#[test]
fn a_request_limited_to_a_directory_does_not_leave_it() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    fs::write(account.home()?.join("secret"), "secret")?;
    fs::write(project.join("inside"), "inside")?;
    symlink("../secret", project.join("escape"))?;
    symlink("inside", project.join("link"))?;
    let helper = account.connect()?;
    let read = |path: &Path| -> TestResult<ReadFile> {
        Ok(ReadFile {
            within: Some(remote(&project)?),
            ..read_from(path, ReadFrom::Line(1))?
        })
    };
    assert_eq!(helper.call(&read(&project.join("link"))?)?.text, "inside");
    for path in [project.join("escape"), project.join("../secret")] {
        assert_eq!(
            helper.refusal(&read(&path)?)?,
            ErrorCode::OutsideDirectory,
            "{path:?}"
        );
    }
    Ok(())
}

#[test]
fn several_paths_are_looked_up_independently() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    fs::write(project.join("file"), "12345")?;
    symlink("file", project.join("link"))?;
    let helper = account.connect()?;
    let reply = helper.call(&StatPaths {
        paths: vec![
            remote(project.join("link"))?,
            remote(project.join("missing"))?,
            remote(&project)?,
            remote("/dev/null")?,
        ],
        within: None,
    })?;
    let found: Vec<_> = reply
        .statuses
        .into_iter()
        .map(|status| match status {
            FileStatus::Found(metadata) => Ok((metadata.real_path, metadata.kind)),
            FileStatus::Failed(error) => Err(error.code),
        })
        .collect();
    assert_eq!(
        found,
        vec![
            Ok((remote(project.join("file"))?, NodeKind::File)),
            Err(ErrorCode::NotFound),
            Ok((remote(&project)?, NodeKind::Directory)),
            Ok((remote("/dev/null")?, NodeKind::Other)),
        ]
    );
    Ok(())
}

#[test]
fn a_listing_is_sorted_and_says_what_it_leaves_out() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    fs::write(project.join("b"), "12")?;
    fs::create_dir(project.join("a"))?;
    symlink("a", project.join("to-directory"))?;
    symlink("nowhere", project.join("to-nothing"))?;
    symlink("../", project.join("to-outside"))?;
    fs::write(
        project.join(std::ffi::OsString::from_vec(b"\xff".to_vec())),
        "",
    )?;
    let helper = account.connect()?;
    let request = ListDirectory {
        path: remote(&project)?,
        within: Some(remote(&project)?),
        name_prefix: String::new(),
        filter: EntryFilter::All,
        limit: 4,
    };
    let entry = |name: &str, kind| DirectoryEntry {
        name: name.to_owned(),
        kind,
    };
    assert_eq!(
        helper.call(&request)?,
        DirectoryListing {
            real_path: remote(&project)?,
            entries: vec![
                entry("a", EntryKind::Directory { accessible: true }),
                entry("b", EntryKind::File { size: 2 }),
                entry("to-directory", EntryKind::Link(LinkTarget::Directory)),
                entry("to-nothing", EntryKind::Link(LinkTarget::Broken)),
            ],
            beyond_limit: 1,
            unreadable_names: 1,
        }
    );
    let directories = helper.call(&ListDirectory {
        name_prefix: "to-".to_owned(),
        filter: EntryFilter::Directories,
        ..request
    })?;
    assert_eq!(
        directories.entries,
        vec![
            entry("to-directory", EntryKind::Link(LinkTarget::Directory)),
            entry("to-outside", EntryKind::Link(LinkTarget::Outside)),
        ]
    );
    Ok(())
}

/// A directory the account may not enter is listed as such and reported when it is opened.
#[test]
fn a_directory_without_access_is_marked() -> TestResult {
    let account = Account::new()?;
    let closed = account.project()?.join("closed");
    fs::create_dir(&closed)?;
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000))?;
    if fs::read_dir(&closed).is_ok() {
        // Permissions do not bind root, so there is nothing to observe.
        return Ok(());
    }
    let helper = account.connect()?;
    let list = |path: &Path| -> TestResult<ListDirectory> {
        Ok(ListDirectory {
            path: remote(path)?,
            within: None,
            name_prefix: String::new(),
            filter: EntryFilter::All,
            limit: 10,
        })
    };
    let listing = helper.call(&list(&account.project()?)?)?;
    let refused = helper.refusal(&list(&closed)?)?;
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        (listing.entries, refused),
        (
            vec![DirectoryEntry {
                name: "closed".to_owned(),
                kind: EntryKind::Directory { accessible: false },
            }],
            ErrorCode::PermissionDenied
        )
    );
    Ok(())
}
