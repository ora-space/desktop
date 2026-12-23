//! A skill's own directory as it goes to a server.
//!
//! Whether a skill can be offered at all is decided from its directory alone, without reading the
//! files, so that lists of skills stay cheap.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use ora_remote_protocol::{PackageFile, PackageManifest, Sha256Digest};
use ora_utils::fs::read_regular_file_bounded_no_follow;
use ora_utils::path::{StrictRelativePath, canonicalize};
use thiserror::Error;

/// Most files of one skill, the same as for importing one.
const MAX_FILES: usize = 1000;
/// Most directories of one skill, each counted as often as links lead to it. A few links that lead
/// to the same places multiply, so without files to count the search would hardly end.
const MAX_DIRECTORIES: usize = MAX_FILES;
/// Most bytes of one skill. At about 0.5 MiB per second it still arrives within one call.
const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// The file every skill has. Its text is what the agent reads first.
const INSTRUCTIONS: &str = "SKILL.md";

/// Why Ora does not offer a skill for projects on a server.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Unsuited {
    /// Following the link would send a file that has nothing to do with the skill, and leaving it
    /// out would break the skill.
    #[error("{0} is a link that leads outside the skill's directory")]
    OutsideLink(String),
    /// A broken or circular link, a device, or a name that other systems cannot hold.
    #[error("{0} cannot be copied to a server")]
    UnusableFile(String),
    #[error("it has more than {MAX_FILES} files or directories")]
    TooManyFiles,
    #[error("it is larger than {} MiB", MAX_BYTES / 1024 / 1024)]
    TooLarge,
    /// The settings may hold secrets and stay on this computer.
    #[error("its plugin has settings, which are not sent to servers")]
    NeedsConfiguration,
}

/// Why a skill's directory cannot be used now.
#[derive(Debug, Error)]
pub enum DirectoryError {
    #[error(transparent)]
    Unsuited(#[from] Unsuited),
    #[error("{path}: {source}")]
    Unreadable {
        path: String,
        #[source]
        source: io::Error,
    },
}

/// The files of a skill that can be offered.
#[derive(Debug)]
pub struct SkillDirectory {
    /// Without links.
    root: PathBuf,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    path: StrictRelativePath,
    /// Where the content is, after following links.
    source: PathBuf,
    is_marked_executable: bool,
}

/// Everything of a skill, read at one moment. The agent gets the instructions from the same bytes
/// that go to the server.
#[derive(Clone, PartialEq, Eq)]
pub struct SkillPackage {
    pub name: String,
    manifest: PackageManifest,
    /// In the order of the manifest.
    contents: Vec<Vec<u8>>,
    instructions: String,
}

impl std::fmt::Debug for SkillPackage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SkillPackage")
            .field("name", &self.name)
            .field("digest", &self.manifest.digest())
            .finish_non_exhaustive()
    }
}

/// Whether the file system records that a file is a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgramMarks {
    Recorded,
    /// Scripts are recognized by their first line instead.
    Missing,
}

const PROGRAM_MARKS: ProgramMarks = if cfg!(windows) {
    ProgramMarks::Missing
} else {
    ProgramMarks::Recorded
};

impl SkillDirectory {
    /// Lists the files, or says why the skill cannot be offered.
    pub fn examine(directory: &Path) -> Result<Self, DirectoryError> {
        let root = canonicalize(directory).map_err(unreadable(directory))?;
        let mut survey = Survey {
            root,
            directories: 0,
            entered: Vec::new(),
            entries: Vec::new(),
            bytes: 0,
        };
        survey.directory(&survey.root.clone(), "")?;
        Ok(Self {
            root: survey.root,
            entries: survey.entries,
        })
    }

    /// Reads the content of all files.
    pub fn read(self, name: String) -> Result<SkillPackage, DirectoryError> {
        self.read_with(name, PROGRAM_MARKS)
    }

    fn read_with(self, name: String, marks: ProgramMarks) -> Result<SkillPackage, DirectoryError> {
        let mut files = Vec::with_capacity(self.entries.len());
        let mut remaining = MAX_BYTES;
        for entry in self.entries {
            let content = read_file(&self.root, &entry.source, remaining)?;
            remaining -= content.len() as u64;
            let executable = match marks {
                ProgramMarks::Recorded => entry.is_marked_executable,
                ProgramMarks::Missing => content.starts_with(b"#!"),
            };
            let file = PackageFile {
                path: entry.path,
                size: content.len() as u64,
                sha256: Sha256Digest::of(&content),
                executable,
            };
            files.push((file, content));
        }
        // The manifest sorts its files in the same way.
        files.sort_by(|(left, _), (right, _)| left.cmp(right));
        let (files, contents): (Vec<_>, Vec<_>) = files.into_iter().unzip();
        let instructions = files
            .iter()
            .position(|file| file.path.as_str() == INSTRUCTIONS)
            .and_then(|index| String::from_utf8(contents[index].clone()).ok())
            .ok_or_else(|| {
                let missing = io::Error::new(io::ErrorKind::InvalidData, "it is not a text file");
                unreadable(Path::new(INSTRUCTIONS))(missing)
            })?;
        let manifest = PackageManifest::new(files).map_err(|error| {
            unreadable(Path::new(&name))(io::Error::new(io::ErrorKind::InvalidData, error))
        })?;
        Ok(SkillPackage {
            name,
            manifest,
            contents,
            instructions,
        })
    }
}

impl SkillPackage {
    pub fn manifest(&self) -> &PackageManifest {
        &self.manifest
    }

    /// The content of each file of the manifest.
    pub fn contents(&self) -> impl Iterator<Item = &[u8]> {
        self.contents.iter().map(Vec::as_slice)
    }

    pub(crate) fn instructions(&self) -> &str {
        &self.instructions
    }
}

/// Reads a file that was examined before, and may have been replaced since.
///
/// A link or a device in its place is not opened, and a file that has grown is not read further than
/// the limit. A directory above it may have become a link as well, so the place is looked up again.
/// A program that changes it back at the right moment is not noticed. It could read the same files.
///
/// Files with several hard links are read like any other: no name of such a file is the original, and
/// package managers use them for ordinary content.
fn read_file(root: &Path, source: &Path, limit: u64) -> Result<Vec<u8>, DirectoryError> {
    let content = usize::try_from(limit)
        .map_err(io::Error::other)
        .and_then(|limit| read_regular_file_bounded_no_follow(source, limit))
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData => Unsuited::TooLarge.into(),
            _ => unreadable(source)(error),
        })?;
    if !canonicalize(source)
        .map_err(unreadable(source))?
        .starts_with(root)
    {
        let moved = io::Error::other("it was replaced while the skill was read");
        return Err(unreadable(source)(moved));
    }
    Ok(content)
}

fn unreadable(path: &Path) -> impl FnOnce(io::Error) -> DirectoryError {
    let path = path.display().to_string();
    move |source| DirectoryError::Unreadable { path, source }
}

struct Survey {
    root: PathBuf,
    directories: usize,
    /// The directories above the present one, after following links. Meeting one of them again
    /// means that a link leads in a circle.
    entered: Vec<PathBuf>,
    entries: Vec<Entry>,
    bytes: u64,
}

impl Survey {
    /// `real` is the directory without links, `prefix` its place in the skill.
    fn directory(&mut self, real: &Path, prefix: &str) -> Result<(), DirectoryError> {
        self.directories += 1;
        if self.directories > MAX_DIRECTORIES {
            return Err(Unsuited::TooManyFiles.into());
        }
        self.entered.push(real.to_owned());
        for child in fs::read_dir(real).map_err(unreadable(real))? {
            let child = child.map_err(unreadable(real))?;
            let unusable = |name: &str| Unsuited::UnusableFile(format!("{prefix}{name}"));
            let name = child.file_name();
            // A backslash would separate directories on the way to the server.
            let name = name
                .to_str()
                .filter(|name| !name.contains('\\'))
                .ok_or_else(|| unusable(&name.to_string_lossy()))?;
            let place = format!("{prefix}{name}");
            let (source, metadata) = self.follow(&child.path(), &place)?;
            if metadata.is_dir() {
                if self.entered.contains(&source) {
                    return Err(unusable(name).into());
                }
                self.directory(&source, &format!("{place}/"))?;
            } else if metadata.is_file() {
                self.file(source, &metadata, &place)?;
            } else {
                return Err(unusable(name).into());
            }
        }
        self.entered.pop();
        Ok(())
    }

    /// Resolves a link and refuses it if it leaves the skill.
    fn follow(&self, path: &Path, place: &str) -> Result<(PathBuf, Metadata), DirectoryError> {
        let metadata = fs::symlink_metadata(path).map_err(unreadable(path))?;
        if !metadata.is_symlink() {
            return Ok((path.to_owned(), metadata));
        }
        let target = match canonicalize(path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(unreadable(path)(error));
            }
            // It leads nowhere, or in a circle of links.
            Err(_) => return Err(Unsuited::UnusableFile(place.to_owned()).into()),
        };
        if !target.starts_with(&self.root) {
            return Err(Unsuited::OutsideLink(place.to_owned()).into());
        }
        let metadata = fs::symlink_metadata(&target).map_err(unreadable(&target))?;
        Ok((target, metadata))
    }

    fn file(
        &mut self,
        source: PathBuf,
        metadata: &Metadata,
        place: &str,
    ) -> Result<(), DirectoryError> {
        let path = StrictRelativePath::parse(place)
            .map_err(|_| Unsuited::UnusableFile(place.to_owned()))?;
        self.entries.push(Entry {
            path,
            source,
            is_marked_executable: is_marked_executable(metadata),
        });
        self.bytes += metadata.len();
        if self.entries.len() > MAX_FILES {
            return Err(Unsuited::TooManyFiles.into());
        }
        if self.bytes > MAX_BYTES {
            return Err(Unsuited::TooLarge.into());
        }
        Ok(())
    }
}

#[cfg(unix)]
fn is_marked_executable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_marked_executable(_metadata: &Metadata) -> bool {
    false
}

#[cfg(test)]
#[path = "package_tests.rs"]
mod tests;
