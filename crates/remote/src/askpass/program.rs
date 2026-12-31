//! Places the askpass program where `ssh` can start it and nobody else can replace it.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};
use thiserror::Error;

use super::wire::{ADDRESS_VARIABLE, SELF_TEST_ARGUMENT, TOKEN_VARIABLE};
use crate::private_dir::{PrivateDirectory, is_exclusive, remove_leftovers};

/// Marks the directories this module creates.
const DIRECTORY_PREFIX: &str = "ora-askpass-";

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

/// The program every login of this process shares. It is written when the first login needs it, so
/// that an Ora nobody uses SSH with writes and starts nothing, and removed with the last handle.
#[derive(Debug, Clone)]
pub struct AskpassProgram(Arc<Source>);

#[derive(Debug)]
struct Source {
    contents: &'static [u8],
    bases: Vec<PathBuf>,
    installed: Mutex<Option<Installed>>,
}

#[derive(Debug)]
struct Installed {
    path: PathBuf,
    digest: [u8; 32],
    directory: PrivateDirectory,
}

impl AskpassProgram {
    /// Remembers what to write and where: a new private directory below the first of `bases` that
    /// works.
    ///
    /// Ora carries the program inside itself and writes its own copy, so the copy does not depend
    /// on what an installer or packager did to files next to it, and the path can be chosen: the
    /// `ssh` that ships with Windows cannot start a program whose path is not plain ASCII, which a
    /// user name alone can cause.
    pub fn new(contents: &'static [u8], bases: Vec<PathBuf>) -> Self {
        Self(Arc::new(Source {
            contents,
            bases,
            installed: Mutex::default(),
        }))
    }

    /// Makes sure, before every start of `ssh`, that the program is there and still exactly what
    /// Ora wrote, and that nobody else can change it. One that was changed is not replaced, but a
    /// failure to write it is not final. Blocking; run it off the async workers.
    pub fn ready(&self) -> Result<PathBuf, AskpassError> {
        let mut installed = self
            .0
            .installed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let program = match &mut *installed {
            Some(program) => program,
            missing => missing.insert(install(self.0.contents, &self.0.bases)?),
        };
        let contents = std::fs::read(&program.path).map_err(|_| AskpassError::Missing)?;
        let unchanged = Sha256::digest(&contents)[..] == program.digest
            && is_exclusive(program.directory.path());
        if unchanged {
            Ok(program.path.clone())
        } else {
            Err(AskpassError::Changed)
        }
    }
}

fn install(contents: &[u8], bases: &[PathBuf]) -> Result<Installed, AskpassError> {
    if contents.is_empty() {
        return Err(AskpassError::NotIncluded);
    }
    let mut reasons = Vec::new();
    for base in bases {
        remove_leftovers(base, DIRECTORY_PREFIX);
        match install_below(contents, base) {
            Ok(installed) => return Ok(installed),
            Err(error) => reasons.push(format!("{}: {error}", base.display())),
        }
    }
    Err(AskpassError::NotInstalled(reasons.join("; ")))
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
        directory,
    })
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

/// Starts the program without a question. It takes the argument for one unless it is told where
/// to ask, so nothing of that may reach it from Ora's own environment.
fn self_test(path: &Path) -> io::Result<()> {
    let mut attempts_left = 20;
    loop {
        let started = Command::new(path)
            .arg(SELF_TEST_ARGUMENT)
            .env_remove(ADDRESS_VARIABLE)
            .env_remove(TOKEN_VARIABLE)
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
    fn close_to_others(directory: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
            .expect("permissions");
    }

    fn private_base() -> tempfile::TempDir {
        let base = tempfile::tempdir().expect("temporary directory");
        close_to_others(base.path());
        base
    }

    const PROGRAM: &[u8] = b"#!/bin/sh\nexit 0\n";

    fn entries(base: &std::path::Path) -> usize {
        std::fs::read_dir(base).expect("list base").count()
    }

    /// Nothing is written before a login needs it, and every login uses the same copy. A replaced
    /// or deleted program is reported as such and never handed to `ssh`.
    #[test]
    fn is_written_once_and_never_trusted_after_a_change() {
        let base = private_base();
        let bases = vec![base.path().join("missing"), base.path().to_owned()];
        let program = AskpassProgram::new(PROGRAM, bases);
        assert_eq!(entries(base.path()), 0);
        let path = program.ready().expect("install");
        assert_eq!(program.clone().ready(), Ok(path.clone()));
        assert_eq!(entries(base.path()), 1);
        std::fs::write(&path, b"#!/bin/sh\necho stolen\n").expect("replace");
        assert_eq!(program.ready(), Err(AskpassError::Changed));
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(program.ready(), Err(AskpassError::Missing));
        drop(program);
        assert_eq!(entries(base.path()), 0);
    }

    /// A program that cannot run, or that the build left out, is found before `ssh` starts. The
    /// next login tries again, because the reason may be gone.
    #[test]
    fn refuses_a_program_that_does_not_start() {
        let base = private_base();
        let later = base.path().join("later");
        let bases = vec![later.clone()];
        assert_eq!(
            AskpassProgram::new(b"", bases.clone()).ready(),
            Err(AskpassError::NotIncluded)
        );
        let program = AskpassProgram::new(PROGRAM, bases.clone());
        assert!(matches!(
            program.ready(),
            Err(AskpassError::NotInstalled(_))
        ));
        std::fs::create_dir(&later).expect("directory");
        close_to_others(&later);
        assert!(program.ready().is_ok());
        drop(program);
        assert!(matches!(
            AskpassProgram::new(b"#!/bin/sh\nexit 3\n", bases).ready(),
            Err(AskpassError::NotInstalled(_))
        ));
        assert_eq!(entries(&later), 0);
    }
}
