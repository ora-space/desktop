//! Editing and writing files without overwriting what somebody else did.

use crate::harness::{Account, Helper, TestResult, eventually, operation, remote};
use ora_remote_protocol::limits::EDIT_MAX_BYTES;
use ora_remote_protocol::{
    EditFile, ErrorCode, ExpectedContent, OperationOutcome, OperationReport, OperationState,
    Sha256Digest, TextChange, WriteFile, WriteReceipt,
};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub fn edit(id: &str, path: &Path, project: &Path, texts: (&str, &str)) -> TestResult<EditFile> {
    Ok(EditFile {
        operation: operation(id)?,
        path: remote(path)?,
        project: remote(project)?,
        expected: Sha256Digest::of(&fs::read(path)?),
        expected_path: None,
        old_text: texts.0.to_owned(),
        new_text: texts.1.to_owned(),
    })
}

pub fn create(id: &str, path: &Path, project: &Path, content: &str) -> TestResult<WriteFile> {
    Ok(WriteFile {
        operation: operation(id)?,
        path: remote(path)?,
        project: remote(project)?,
        expected: ExpectedContent::Absent,
        expected_path: None,
        content: content.to_owned(),
    })
}

/// The receipt of a change that worked, or the reason why nothing was changed.
fn outcome(report: OperationReport) -> TestResult<Result<WriteReceipt, ErrorCode>> {
    match report.state {
        OperationState::Finished {
            outcome: OperationOutcome::Written(receipt),
            ..
        } => Ok(Ok(receipt)),
        OperationState::Finished {
            outcome: OperationOutcome::NotExecuted(error),
            ..
        } => Ok(Err(error.code)),
        other => Err(format!("unexpected state: {other:?}").into()),
    }
}

/// Names in a directory, to prove that no temporary file stays.
pub fn names(directory: &Path) -> TestResult<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(directory)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

#[test]
fn an_edit_replaces_the_text_and_keeps_the_rest_of_the_file() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("script");
    fs::write(&path, "one\ntwo\nthree\n")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
    let helper = account.connect()?;
    let report = helper.call(&edit("edit", &path, &project, ("two", "2"))?)?;
    assert_eq!(
        outcome(report)?,
        Ok(WriteReceipt {
            real_path: remote(&path)?,
            outside_project: false,
            created: false,
            sha256: Sha256Digest::of(b"one\n2\nthree\n"),
            change: Some(TextChange {
                first_line: 2,
                removed: "two\n".to_owned(),
                added: "2\n".to_owned(),
                shortened: false,
            }),
        })
    );
    assert_eq!(fs::read_to_string(&path)?, "one\n2\nthree\n");
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o750);
    assert_eq!(names(&project)?, ["script"]);
    Ok(())
}

#[test]
fn an_edit_that_does_not_fit_changes_nothing() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    let content = "aaa bb bb\n";
    fs::write(&path, content)?;
    let helper = account.connect()?;
    let mut stale = edit("stale", &path, &project, ("aaa", "x"))?;
    stale.expected = Sha256Digest::of(b"earlier");
    let cases = [
        (stale, ErrorCode::FileChanged),
        (
            edit("missing", &path, &project, ("cc", "x"))?,
            ErrorCode::TextNotFound,
        ),
        (
            edit("twice", &path, &project, ("bb", "x"))?,
            ErrorCode::TextNotUnique,
        ),
        // The two occurrences of "aa" overlap.
        (
            edit("overlap", &path, &project, ("aa", "x"))?,
            ErrorCode::TextNotUnique,
        ),
    ];
    for (request, expected) in cases {
        assert_eq!(outcome(helper.call(&request)?)?, Err(expected));
    }
    assert_eq!(
        helper.refusal(&edit("empty", &path, &project, ("", "x"))?)?,
        ErrorCode::InvalidRequest
    );
    assert_eq!(fs::read_to_string(&path)?, content);
    assert_eq!(names(&project)?, ["file"]);
    Ok(())
}

#[test]
fn binary_and_oversized_files_are_refused_for_every_change() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let binary = project.join("binary");
    fs::write(&binary, b"old\0")?;
    let large = project.join("large");
    fs::write(&large, vec![b'a'; EDIT_MAX_BYTES as usize + 1])?;
    let small = project.join("small");
    fs::write(&small, "old")?;
    let helper = account.connect()?;
    let too_much = "a".repeat(EDIT_MAX_BYTES as usize + 1);
    let overwrite = |id: &str, path: &Path, content: &str| -> TestResult<WriteFile> {
        Ok(WriteFile {
            expected: ExpectedContent::Digest(Sha256Digest::of(&fs::read(path)?)),
            ..create(id, path, &project, content)?
        })
    };
    assert_eq!(
        outcome(helper.call(&edit("1", &binary, &project, ("old", "new"))?)?)?,
        Err(ErrorCode::NotText)
    );
    assert_eq!(
        outcome(helper.call(&overwrite("2", &binary, "new")?)?)?,
        Err(ErrorCode::NotText)
    );
    assert_eq!(
        outcome(helper.call(&edit("3", &large, &project, ("b", "new"))?)?)?,
        Err(ErrorCode::TooLarge)
    );
    assert_eq!(
        outcome(helper.call(&overwrite("4", &large, "new")?)?)?,
        Err(ErrorCode::TooLarge)
    );
    assert_eq!(
        outcome(helper.call(&edit("5", &small, &project, ("old", &too_much))?)?)?,
        Err(ErrorCode::TooLarge)
    );
    assert_eq!(
        outcome(helper.call(&overwrite("6", &small, &too_much)?)?)?,
        Err(ErrorCode::TooLarge)
    );
    assert_eq!(
        helper.refusal(&overwrite("7", &small, "a\0b")?)?,
        ErrorCode::NotText
    );
    // At the limit itself both sides work.
    let limit = &too_much[1..];
    assert!(outcome(helper.call(&overwrite("8", &small, limit)?)?)?.is_ok());
    assert!(outcome(helper.call(&overwrite("9", &small, "end")?)?)?.is_ok());
    assert_eq!(fs::read_to_string(&small)?, "end");
    Ok(())
}

#[test]
fn a_new_file_gets_its_directories_and_never_replaces_another() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("a/b/new");
    let helper = account.connect()?;
    let receipt = outcome(helper.call(&create("new", &path, &project, "content")?)?)?;
    assert_eq!(
        receipt.map(|receipt| (receipt.created, receipt.real_path)),
        Ok((true, remote(&path)?))
    );
    assert_eq!(names(&project.join("a/b"))?, ["new"]);
    assert_eq!(names(&project)?, ["a"]);
    assert_eq!(
        outcome(helper.call(&create("again", &path, &project, "other")?)?)?,
        Err(ErrorCode::AlreadyExists)
    );
    assert_eq!(fs::read_to_string(&path)?, "content");

    symlink("nowhere", project.join("dangling"))?;
    let dangling = create("link", &project.join("dangling"), &project, "x")?;
    assert_eq!(outcome(helper.call(&dangling)?)?, Err(ErrorCode::NotFound));
    let mut below_file = create("below", &path.join("x"), &project, "x")?;
    below_file.path = remote(path.join("x"))?;
    assert_eq!(
        outcome(helper.call(&below_file)?)?,
        Err(ErrorCode::NotADirectory)
    );
    Ok(())
}

/// The real place counts, not the spelling: links are followed and stay links.
#[test]
fn a_change_outside_the_project_is_marked() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let neighbour = account.home()?.join("neighbour");
    fs::write(&neighbour, "old")?;
    symlink("../neighbour", project.join("link"))?;
    let helper = account.connect()?;
    let through_link = edit("link", &project.join("link"), &project, ("old", "new"))?;
    let inside = create("inside", &project.join("../project/in"), &project, "x")?;
    let real = |receipt: WriteReceipt| (receipt.real_path, receipt.outside_project);
    assert_eq!(
        outcome(helper.call(&through_link)?)?.map(real),
        Ok((remote(&neighbour)?, true))
    );
    assert_eq!(
        outcome(helper.call(&inside)?)?.map(real),
        Ok((remote(project.join("in"))?, false))
    );
    assert!(fs::symlink_metadata(project.join("link"))?.is_symlink());
    assert_eq!(fs::read_to_string(&neighbour)?, "new");
    Ok(())
}

#[test]
fn a_write_protected_file_is_not_replaced() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("protected");
    fs::write(&path, "old")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
    if fs::OpenOptions::new().append(true).open(&path).is_ok() {
        // Permissions do not bind root.
        return Ok(());
    }
    let helper = account.connect()?;
    assert_eq!(
        outcome(helper.call(&edit("edit", &path, &project, ("old", "new"))?)?)?,
        Err(ErrorCode::PermissionDenied)
    );
    assert_eq!(fs::read_to_string(&path)?, "old");
    Ok(())
}

/// Starts a helper that stops after it wrote its temporary file and before it replaces anything.
fn paused_before_replacing(account: &Account, marker: &Path) -> TestResult<Helper> {
    let fault = format!("change-staged:pause:{}", marker.display());
    account.connect_with(&[("ORA_REMOTE_HELPER_FAULT", &fault)])
}

/// Two sessions sharing the connection based their edits on the same content. Both have passed
/// the first check; the later one must notice the earlier one.
#[test]
fn of_two_simultaneous_edits_only_one_is_applied() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let path = project.join("file");
    fs::write(&path, "a b\n")?;
    let marker = account.outside("paused");
    let helper = paused_before_replacing(&account, &marker)?;
    let first = helper.send(&edit("first", &path, &project, ("a", "A"))?)?;
    let second = helper.send(&edit("second", &path, &project, ("b", "B"))?)?;
    let staged = || names(&project).is_ok_and(|names| names.len() == 3);
    eventually("both edits to be staged", staged)?;
    // Either edit may write the marker again after it was removed, so it is removed until both end.
    let ended = AtomicBool::new(false);
    let (first, second) = std::thread::scope(|scope| -> TestResult<_> {
        scope.spawn(|| {
            while !ended.load(Ordering::Relaxed) {
                let _ = fs::remove_file(&marker);
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let first = helper.reply::<EditFile>(first);
        let second = helper.reply::<EditFile>(second);
        ended.store(true, Ordering::Relaxed);
        Ok((first??, second??))
    })?;
    let outcomes = [outcome(first)?.err(), outcome(second)?.err()];
    let content = fs::read_to_string(&path)?;
    let expected = if outcomes[0].is_none() {
        ([None, Some(ErrorCode::FileChanged)], "A b\n")
    } else {
        ([Some(ErrorCode::FileChanged), None], "a B\n")
    };
    assert_eq!((outcomes, content.as_str()), expected);
    assert_eq!(names(&project)?, ["file"]);
    Ok(())
}

/// Another program acts between the first check and the replacement.
#[test]
fn a_foreign_change_during_the_operation_is_kept() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let edited = project.join("edited");
    fs::write(&edited, "old")?;
    let created = project.join("created");
    let marker = account.outside("paused");
    let helper = paused_before_replacing(&account, &marker)?;

    let request = helper.send(&edit("edit", &edited, &project, ("old", "new"))?)?;
    eventually("the edit to pause", || marker.exists())?;
    fs::write(&edited, "foreign")?;
    fs::remove_file(&marker)?;
    let report = helper.reply::<EditFile>(request)??;
    assert_eq!(outcome(report)?, Err(ErrorCode::FileChanged));
    assert_eq!(fs::read_to_string(&edited)?, "foreign");

    let request = helper.send(&create("create", &created, &project, "new")?)?;
    eventually("the write to pause", || marker.exists())?;
    fs::write(&created, "foreign")?;
    fs::remove_file(&marker)?;
    let report = helper.reply::<WriteFile>(request)??;
    assert_eq!(outcome(report)?, Err(ErrorCode::AlreadyExists));
    assert_eq!(fs::read_to_string(&created)?, "foreign");
    assert_eq!(names(&project)?, ["created", "edited"]);
    Ok(())
}

/// Lets a link lead somewhere else.
fn redirect(link: &Path, target: &str) -> TestResult {
    fs::remove_file(link)?;
    Ok(symlink(target, link)?)
}

/// Two files with the same content are still two files, and only one of them was read.
#[test]
fn a_link_to_a_file_with_the_same_content_is_not_followed() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let (read, other, link) = (project.join("a"), project.join("b"), project.join("link"));
    fs::write(&read, "same\n")?;
    fs::write(&other, "same\n")?;
    symlink("a", &link)?;
    let changes = |suffix: &str| -> TestResult<(EditFile, WriteFile)> {
        let expected_path = Some(remote(&read)?);
        Ok((
            EditFile {
                expected_path: expected_path.clone(),
                ..edit(&format!("edit-{suffix}"), &link, &project, ("same", "new"))?
            },
            WriteFile {
                expected: ExpectedContent::Digest(Sha256Digest::of(b"same\n")),
                expected_path,
                ..create(&format!("write-{suffix}"), &link, &project, "new\n")?
            },
        ))
    };

    // Before the change is prepared.
    let helper = account.connect()?;
    redirect(&link, "b")?;
    let (edited, written) = changes("before")?;
    for report in [helper.call(&edited)?, helper.call(&written)?] {
        assert_eq!(outcome(report)?, Err(ErrorCode::FileChanged));
    }
    drop(helper);

    // After the new content was written next to the file, before it is put in place.
    let marker = account.outside("staged");
    let fault = format!("change-staged:pause:{}", marker.display());
    let helper = account.connect_with(&[("ORA_REMOTE_HELPER_FAULT", &fault)])?;
    let (edited, written) = changes("between")?;
    for is_edit in [true, false] {
        redirect(&link, "a")?;
        let id = if is_edit {
            helper.send(&edited)?
        } else {
            helper.send(&written)?
        };
        eventually("the new content to be staged", || marker.exists())?;
        redirect(&link, "b")?;
        fs::remove_file(&marker)?;
        let report = if is_edit {
            helper.reply::<EditFile>(id)??
        } else {
            helper.reply::<WriteFile>(id)??
        };
        assert_eq!(outcome(report)?, Err(ErrorCode::FileChanged));
    }
    drop(helper);
    for file in [&read, &other] {
        assert_eq!(fs::read_to_string(file)?, "same\n");
    }
    assert_eq!(names(&project)?, ["a", "b", "link"]);

    // An Ora that does not name the file gets what it always got, and a file is found by any path.
    let helper = account.connect()?;
    let unnamed = edit("unnamed", &link, &project, ("same", "new"))?;
    let receipt = outcome(helper.call(&unnamed)?)?;
    assert_eq!(receipt.map(|it| it.real_path), Ok(remote(&other)?));
    redirect(&link, "a")?;
    let (edited, _) = changes("after")?;
    let receipt = outcome(helper.call(&edited)?)?;
    assert_eq!(receipt.map(|it| it.real_path), Ok(remote(&read)?));
    Ok(())
}
