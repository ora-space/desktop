//! Changing a file: the new content is written next to it, checked once more against what the
//! change was based on, and put in place in one step.

mod difference;
mod staging;

use crate::helper::error::{invalid, io_failure, remote_path};
use crate::helper::fault;
use crate::helper::files::target::{Target, resolve};
use crate::helper::files::text::{as_text, load_whole};
use crate::helper::files::{Opened, open};
use crate::helper::operations::{Record, StartedChange};
use ora_remote_protocol::limits::EDIT_MAX_BYTES;
use ora_remote_protocol::{
    EditFile, ErrorCode, ExpectedContent, RemoteError, RemotePath, Sha256Digest, WriteFile,
    WriteReceipt,
};
use rustix::fs::{Access, access};
use staging::{StagedFile, staged_path};
use std::fs;
use std::path::Path;

/// One edit or write, reduced to what they differ in.
pub struct Change<'a> {
    path: &'a RemotePath,
    project: &'a RemotePath,
    expected: Expected<'a>,
    /// Real path of the file that is meant.
    expected_path: Option<&'a RemotePath>,
    content: Content<'a>,
}

enum Expected<'a> {
    Absent,
    Digest(&'a Sha256Digest),
}

enum Content<'a> {
    /// Replace the only occurrence of `old`.
    Edit {
        old: &'a str,
        new: &'a str,
    },
    Whole(&'a str),
}

impl<'a> From<&'a EditFile> for Change<'a> {
    fn from(request: &'a EditFile) -> Self {
        Self {
            path: &request.path,
            project: &request.project,
            expected: Expected::Digest(&request.expected),
            expected_path: request.expected_path.as_ref(),
            content: Content::Edit {
                old: &request.old_text,
                new: &request.new_text,
            },
        }
    }
}

impl<'a> From<&'a WriteFile> for Change<'a> {
    fn from(request: &'a WriteFile) -> Self {
        Self {
            path: &request.path,
            project: &request.project,
            expected: match &request.expected {
                ExpectedContent::Absent => Expected::Absent,
                ExpectedContent::Digest(digest) => Expected::Digest(digest),
            },
            expected_path: request.expected_path.as_ref(),
            content: Content::Whole(&request.content),
        }
    }
}

impl Change<'_> {
    /// Refuses what is wrong in itself, whatever the server holds.
    pub fn validate(&self) -> Result<(), RemoteError> {
        let added = match self.content {
            Content::Edit { old: "", .. } => {
                return Err(invalid("the text to replace is empty"));
            }
            Content::Edit { old, new } if old == new => {
                return Err(invalid("the new text equals the old one"));
            }
            Content::Edit { new, .. } => new,
            Content::Whole(content) => content,
        };
        if added.contains('\0') {
            return Err(RemoteError::new(
                ErrorCode::NotText,
                "the new content holds a NUL character",
            ));
        }
        Ok(())
    }

    /// The complete new content for what the file holds now.
    fn apply(&self, current: Option<(&Opened, &str)>) -> Result<String, RemoteError> {
        let content = match (&self.content, current) {
            (Content::Whole(content), _) => (*content).to_owned(),
            (Content::Edit { old, new }, Some((opened, current))) => {
                let first = current.find(old).ok_or_else(|| {
                    opened.refuse(ErrorCode::TextNotFound, "does not contain the old text")
                })?;
                // Overlapping occurrences count too: which one is meant would be a guess.
                let behind = first + old.chars().next().map_or(1, char::len_utf8);
                if current[behind..].contains(old) {
                    return Err(opened.refuse(
                        ErrorCode::TextNotUnique,
                        "contains the old text more than once",
                    ));
                }
                let (before, rest) = current.split_at(first);
                format!("{before}{new}{}", &rest[old.len()..])
            }
            (Content::Edit { .. }, None) => return Err(self.vanished()),
        };
        if content.len() as u64 > EDIT_MAX_BYTES {
            return Err(RemoteError::new(
                ErrorCode::TooLarge,
                format!(
                    "{}: the new content is larger than {EDIT_MAX_BYTES} bytes",
                    self.path
                ),
            ));
        }
        Ok(content)
    }

    fn vanished(&self) -> RemoteError {
        RemoteError::new(
            ErrorCode::FileChanged,
            format!("{} no longer exists; read it again", self.path),
        )
    }
}

/// A change that only needs to be put in place. Dropping it removes its temporary file.
pub struct Staged {
    /// The path as it was given, which must still lead to the target.
    path: RemotePath,
    target: Target,
    file: StagedFile,
    /// What the file must still hold; `None` when it must not exist.
    before: Option<Sha256Digest>,
    receipt: WriteReceipt,
}

impl Staged {
    /// Checks the change against the file and writes the new content next to it.
    pub fn prepare(record: &Record, change: &Change<'_>) -> Result<Self, RemoteError> {
        let target = resolve(change.path)?;
        if let Some(expected) = change.expected_path
            && Path::new(expected.as_str()) != target.real_path
        {
            return Err(redirected(change.path));
        }
        let current = match (&change.expected, target.exists) {
            (Expected::Absent, true) => return Err(exists(&target.real_path)),
            (Expected::Digest(_), false) => return Err(change.vanished()),
            (Expected::Absent, false) => None,
            (Expected::Digest(expected), true) => Some(load_expected(&target, expected)?),
        };
        let (before, old_text) = match &current {
            None => (None, ""),
            Some((opened, content)) => (Some(Sha256Digest::of(content)), as_text(opened, content)?),
        };
        let new_text = change.apply(current.as_ref().map(|(opened, _)| (opened, old_text)))?;
        let staged = staged_path(&target.directory, record);
        record
            .set_staged(&staged)
            .map_err(|error| io_failure(record.directory.display(), &error))?;
        let file = StagedFile::create(
            staged,
            new_text.as_bytes(),
            current.as_ref().map(|(opened, _)| opened),
        )?;
        fault::point("change-staged");
        let outside_project = fs::canonicalize(change.project.as_str())
            .map_or(true, |project| !target.real_path.starts_with(project));
        let receipt = WriteReceipt {
            real_path: remote_path(&target.real_path)?,
            outside_project,
            created: !target.exists,
            sha256: Sha256Digest::of(new_text.as_bytes()),
            change: Some(difference::between(old_text, &new_text)),
        };
        Ok(Self {
            path: change.path.clone(),
            target,
            file,
            before,
            receipt,
        })
    }

    /// What tells afterwards whether the change was made.
    pub fn plan(&self) -> StartedChange {
        StartedChange {
            real_path: self.receipt.real_path.clone(),
            outside_project: self.receipt.outside_project,
            before: self.before.clone(),
            after: self.receipt.sha256.clone(),
        }
    }

    /// Checks the file once more and puts the new content in place. The caller holds the lock
    /// that keeps other changes of this connection away; an error means nothing was changed.
    pub fn replace(self) -> Result<WriteReceipt, RemoteError> {
        let real_path = &self.target.real_path;
        match &self.before {
            Some(expected) => {
                load_expected(&self.target, expected)?;
                self.expect_same_target()?;
                fault::point("change-checked");
                self.file.replace(real_path)?;
            }
            None => {
                self.expect_same_target()?;
                let created = create_directories(&self.target.missing)?;
                if let Err(error) = self.file.create_at(real_path) {
                    for directory in created.iter().rev() {
                        let _ = fs::remove_dir(directory);
                    }
                    return Err(match error.kind() {
                        std::io::ErrorKind::AlreadyExists => exists(real_path),
                        _ => io_failure(real_path.display(), &error),
                    });
                }
            }
        }
        fault::point("change-replaced");
        Ok(self.receipt)
    }

    /// Fails if a link on the way was changed since the change was prepared. Other content would
    /// be noticed anyway, but the same content may be in a file nobody has read.
    fn expect_same_target(&self) -> Result<(), RemoteError> {
        match resolve(&self.path) {
            Ok(target) if target.real_path == self.target.real_path => Ok(()),
            Err(error) if error.code != ErrorCode::NotFound => Err(error),
            Ok(_) | Err(_) => Err(redirected(&self.path)),
        }
    }
}

/// Digest of what is at the path now, to judge an interrupted change; `None` when nothing is.
/// A file that no change could have written is an error.
pub fn digest_of(path: &RemotePath) -> Result<Option<Sha256Digest>, RemoteError> {
    let opened = match open(path, None) {
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        opened => opened?,
    };
    let content = load_whole(&opened)?
        .ok_or_else(|| opened.refuse(ErrorCode::TooLarge, "is too large for this change"))?;
    Ok(Some(Sha256Digest::of(&content)))
}

/// Loads an existing file if it still is the one the change is based on and may be written.
fn load_expected(
    target: &Target,
    expected: &Sha256Digest,
) -> Result<(Opened, Vec<u8>), RemoteError> {
    let real_path = remote_path(&target.real_path)?;
    let changed = |opened: &Opened| {
        opened.refuse(
            ErrorCode::FileChanged,
            "changed since it was read; read it again",
        )
    };
    let opened = open(&real_path, None).map_err(|error| match error.code {
        ErrorCode::NotFound => RemoteError::new(ErrorCode::FileChanged, error.message),
        _ => error,
    })?;
    if opened.real_path != target.real_path {
        return Err(changed(&opened));
    }
    let content = load_whole(&opened)?.ok_or_else(|| {
        opened.refuse(
            ErrorCode::TooLarge,
            format!("is larger than {EDIT_MAX_BYTES} bytes; change it with a command"),
        )
    })?;
    as_text(&opened, &content)?;
    if Sha256Digest::of(&content) != *expected {
        return Err(changed(&opened));
    }
    // Replacing a file needs no write permission on it, so a protected file must be refused here.
    access(&opened.real_path, Access::WRITE_OK).map_err(|error| opened.failure(&error.into()))?;
    Ok((opened, content))
}

/// Creates the missing parents and returns the ones this call created.
fn create_directories(missing: &[std::path::PathBuf]) -> Result<Vec<&Path>, RemoteError> {
    let mut created = Vec::new();
    for directory in missing {
        match fs::create_dir(directory) {
            Ok(()) => created.push(directory.as_path()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                for directory in created.iter().rev() {
                    let _ = fs::remove_dir(directory);
                }
                return Err(io_failure(directory.display(), &error));
            }
        }
    }
    Ok(created)
}

fn redirected(path: &RemotePath) -> RemoteError {
    RemoteError::new(
        ErrorCode::FileChanged,
        format!("{path} leads to another file than the one that was read; read it again"),
    )
}

fn exists(path: &Path) -> RemoteError {
    RemoteError::new(
        ErrorCode::AlreadyExists,
        format!("{} exists already", path.display()),
    )
}
