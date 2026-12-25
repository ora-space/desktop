//! Uploading a directory by content. A package becomes usable only when it is complete, and an
//! interrupted upload is simply started again. This is not a recorded operation: it only writes
//! Ora's own directory and repeating it has no further effect.

use crate::{Bytes, RemotePath, Sha256Digest, UploadId};
use ora_utils::path::StrictRelativePath;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One file of a package.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct PackageFile {
    pub path: StrictRelativePath,
    pub size: u64,
    pub sha256: Sha256Digest,
    pub executable: bool,
}

/// The files of a manifest do not form one directory tree.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("a package must have files, each at its own path, none of them inside another")]
pub struct InvalidManifest;

/// Every file of a package, sorted by path. Two directories with equal content have equal
/// manifests wherever they were read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "Vec<PackageFile>", into = "Vec<PackageFile>")]
pub struct PackageManifest(Vec<PackageFile>);

impl PackageManifest {
    /// Sorts the files and refuses paths that could not exist side by side.
    pub fn new(mut files: Vec<PackageFile>) -> Result<Self, InvalidManifest> {
        files.sort();
        let mut paths = std::collections::BTreeSet::new();
        for file in &files {
            if !paths.insert(file.path.as_str()) {
                return Err(InvalidManifest);
            }
        }
        let nested = files.iter().any(|file| {
            file.path
                .as_str()
                .match_indices('/')
                .any(|(end, _)| paths.contains(&file.path.as_str()[..end]))
        });
        if files.is_empty() || nested {
            return Err(InvalidManifest);
        }
        Ok(Self(files))
    }

    pub fn files(&self) -> &[PackageFile] {
        &self.0
    }

    /// Names the package by its content.
    pub fn digest(&self) -> Sha256Digest {
        let mut canonical = String::new();
        for file in &self.0 {
            let mode = if file.executable { 'x' } else { '-' };
            // Paths cannot contain control characters, so a line cannot be forged.
            canonical.push_str(&format!(
                "{} {mode} {} {}\n",
                file.sha256.as_str(),
                file.size,
                file.path.as_str()
            ));
        }
        Sha256Digest::of(canonical.as_bytes())
    }
}

impl TryFrom<Vec<PackageFile>> for PackageManifest {
    type Error = InvalidManifest;

    fn try_from(files: Vec<PackageFile>) -> Result<Self, Self::Error> {
        Self::new(files)
    }
}

impl From<PackageManifest> for Vec<PackageFile> {
    fn from(manifest: PackageManifest) -> Self {
        manifest.0
    }
}

/// Asks for a package and records that it was used. A complete, unmodified copy on the server is
/// used as it is; files that programs added next to it do not count as a modification.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OpenPackage {
    /// What the package is called, which makes its directory recognizable. It says nothing about
    /// the content, and a helper that does not know it yet does without.
    #[serde(default)]
    pub name: String,
    pub manifest: PackageManifest,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenPackageReply {
    Ready(PackageReady),
    /// Send every file with [`UploadChunk`], then [`CommitPackage`].
    Upload(UploadId),
}

/// The package is complete at `directory`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackageReady {
    pub directory: RemotePath,
}

/// A piece of one file, at most [`UPLOAD_CHUNK_MAX_BYTES`](crate::limits::UPLOAD_CHUNK_MAX_BYTES).
/// The pieces of a file are sent in order; empty files need none.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UploadChunk {
    pub upload: UploadId,
    /// Index into the manifest's files.
    pub file: u32,
    pub offset: u64,
    pub data: Bytes,
}

/// Verifies every file and makes the package usable in one step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CommitPackage {
    pub upload: UploadId,
}
