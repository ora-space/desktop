//! Places the askpass program where `ssh` can start it and nobody else can replace it.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use thiserror::Error;

use super::wire::SELF_TEST_ARGUMENT;
use crate::private_dir::{PrivateDirectory, is_exclusive};

/// Marks the directories this module creates.
const DIRECTORY_PREFIX: &str = "ora-askpass-";
/// Locked for as long as the process that created the directory runs.
const IN_USE_FILE: &str = "in-use";

/// The askpass program could not be prepared or no longer is what Ora wrote. Never a statement
/// about a fingerprint or a password.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum AskpassError {
    #[error("this build of Ora contains no askpass program")]
    NotIncluded,
    #[error("no suitable place for the askpass program: {0}")]
    NotInstalled(String),
    #[error("the askpass program is missing")]
    Missing,
    #[error("the askpass program was changed by something other than Ora")]
    Changed,
}

/// The installed program, shared by every login of this process and removed with it.
#[derive(Debug, Clone)]
pub struct AskpassProgram(Result<Arc<Installed>, AskpassError>);

#[derive(Debug)]
struct Installed {
    path: PathBuf,
    digest: [u8; 32],
    /// Tells other processes that the directory is in use. Released before the directory goes.
    _in_use: File,
    directory: PrivateDirectory,
}

impl AskpassProgram {
    /// Writes `contents` into a new private directory below the first of `bases` that works.
    ///
    /// Ora carries the program inside itself and writes its own copy, so the copy does not depend
    /// on what an installer or packager did to files next to it, and the path can be chosen: the
    /// `ssh` that ships with Windows cannot start a program whose path is not plain ASCII, which a
    /// user name alone can cause. Blocking; run it off the async workers.
    pub fn install(contents: &[u8], bases: &[PathBuf]) -> Result<Self, AskpassError> {
        if contents.is_empty() {
            return Err(AskpassError::NotIncluded);
        }
        let mut reasons = Vec::new();
        for base in bases {
            remove_leftovers(base);
            match install_below(contents, base) {
                Ok(installed) => return Ok(Self(Ok(Arc::new(installed)))),
                Err(error) => reasons.push(format!("{}: {error}", base.display())),
            }
        }
        Err(AskpassError::NotInstalled(reasons.join("; ")))
    }

    /// Stands for a program that could not be installed: every login fails with the reason, while
    /// the saved connections stay visible.
    pub fn unavailable(reason: AskpassError) -> Self {
        Self(Err(reason))
    }

    /// Checks, before every start of `ssh`, that the program is still exactly what Ora wrote and
    /// that nobody else can change it. Blocking.
    pub fn verify(&self) -> Result<&Path, AskpassError> {
        let installed = self.0.as_ref().map_err(Clone::clone)?;
        let contents = std::fs::read(&installed.path).map_err(|_| AskpassError::Missing)?;
        let unchanged = Sha256::digest(&contents)[..] == installed.digest
            && is_exclusive(installed.directory.path());
        if unchanged {
            Ok(&installed.path)
        } else {
            Err(AskpassError::Changed)
        }
    }
}

/// Whether the `ssh` of this platform can start a program below `base`.
fn is_startable_path(base: &Path) -> bool {
    !cfg!(windows) || base.to_str().is_some_and(str::is_ascii)
}

/// Writes and starts the program once, which rules out places mounted without permission to
/// execute before a login depends on them.
fn install_below(contents: &[u8], base: &Path) -> io::Result<Installed> {
    if !is_startable_path(base) {
        return Err(io::Error::other("ssh cannot start programs from this path"));
    }
    let directory = PrivateDirectory::create(base, DIRECTORY_PREFIX)?;
    if !is_exclusive(directory.path()) {
        return Err(io::Error::other("other users can change this directory"));
    }
    let in_use = File::create_new(directory.path().join(IN_USE_FILE))?;
    in_use.try_lock()?;
    let path = directory.path().join(if cfg!(windows) {
        "ora-askpass.exe"
    } else {
        "ora-askpass"
    });
    write_executable(&path, contents)?;
    self_test(&path)?;
    Ok(Installed {
        path,
        digest: Sha256::digest(contents).into(),
        _in_use: in_use,
        directory,
    })
}

/// Removes the directories of processes that ended without cleaning up. Best effort: they only
/// take space.
fn remove_leftovers(base: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let is_ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(DIRECTORY_PREFIX))
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && is_exclusive(&entry.path());
        if !is_ours {
            continue;
        }
        // A directory without the file is just being created by another process.
        let Ok(in_use) = File::open(entry.path().join(IN_USE_FILE)) else {
            continue;
        };
        if in_use.try_lock().is_ok() {
            drop(in_use);
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Creates the file with its final permissions.
fn write_executable(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write as _;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Starts the program without a question.
fn self_test(path: &Path) -> io::Result<()> {
    let mut attempts_left = 20;
    loop {
        let started = Command::new(path)
            .arg(SELF_TEST_ARGUMENT)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match started {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => return Err(io::Error::other(format!("it exited with {status}"))),
            // Another thread may have forked while the file was open for writing; its child holds
            // the handle until it executes something, which takes a moment.
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts_left > 0 =>
            {
                attempts_left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{AskpassError, AskpassProgram};

    /// The default permissions follow the umask, which may let the group write.
    fn private_base() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let base = tempfile::tempdir().expect("temporary directory");
        std::fs::set_permissions(base.path(), std::fs::Permissions::from_mode(0o700))
            .expect("permissions");
        base
    }

    const PROGRAM: &[u8] = b"#!/bin/sh\nexit 0\n";

    /// A replaced or deleted program is reported as such and never handed to `ssh`.
    #[test]
    fn notices_replacement_and_removal() {
        let base = private_base();
        let bases = [base.path().join("missing"), base.path().to_owned()];
        let program = AskpassProgram::install(PROGRAM, &bases).expect("install");
        let path = program.verify().expect("unchanged").to_owned();
        std::fs::write(&path, b"#!/bin/sh\necho stolen\n").expect("replace");
        assert_eq!(program.verify().err(), Some(AskpassError::Changed));
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(program.verify().err(), Some(AskpassError::Missing));
        drop(program);
        assert_eq!(
            std::fs::read_dir(base.path()).expect("list base").count(),
            0
        );
    }

    /// What a crashed Ora left is removed; what a running one uses is not.
    #[test]
    fn cleans_up_after_a_crash() {
        let base = private_base();
        let bases = [base.path().to_owned()];
        let running = AskpassProgram::install(PROGRAM, &bases).expect("install");
        let crashed = crate::private_dir::PrivateDirectory::create(base.path(), "ora-askpass-")
            .expect("directory");
        std::fs::write(crashed.path().join(super::IN_USE_FILE), b"").expect("file");
        let unrelated = base.path().join("ora-askpass-notes");
        std::fs::write(&unrelated, b"").expect("file");
        let next = AskpassProgram::install(PROGRAM, &bases).expect("install");
        assert!(!crashed.path().exists());
        assert!(unrelated.exists() && running.verify().is_ok() && next.verify().is_ok());
    }

    /// A program that cannot run, or that the build left out, is found before any login.
    #[test]
    fn refuses_a_program_that_does_not_start() {
        let base = private_base();
        let bases = [base.path().to_owned()];
        assert_eq!(
            AskpassProgram::install(b"", &bases).err(),
            Some(AskpassError::NotIncluded)
        );
        assert!(matches!(
            AskpassProgram::install(b"#!/bin/sh\nexit 3\n", &bases),
            Err(AskpassError::NotInstalled(_))
        ));
        assert_eq!(
            std::fs::read_dir(base.path()).expect("list base").count(),
            0
        );
    }
}
