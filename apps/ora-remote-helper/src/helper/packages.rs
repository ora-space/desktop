//! Directories uploaded by content and shared by every connection of the account.
//!
//! `skills/<name>-<digits>` holds a complete package, and `skills/<name>-<digits>.loaded` its whole
//! digest. The modification time of that file says when the package was last asked for.
//! `skills/.staging/<upload>` collects an upload.

mod copy;
mod directory;

use crate::helper::cleaning::has_running_commands;
use crate::helper::error::{invalid, io_failure, remote_path};
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::locks::wait_for;
use crate::helper::private_directory::create;
use ora_remote_protocol::limits::UPLOAD_CHUNK_MAX_BYTES;
use ora_remote_protocol::{
    Empty, ErrorCode, OpenPackage, OpenPackageReply, PackageManifest, PackageReady, RemoteError,
    Sha256Digest, UploadChunk, UploadId,
};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

const DIRECTORY: &str = "skills";
const STAGING: &str = ".staging";
const MARKER: &str = ".loaded";
/// Verifying a package of the usual size takes well under a second.
const LOCK_PATIENCE: Duration = Duration::from_secs(10);

/// The account's packages, and the uploads of this stream.
pub struct Packages {
    directory: PathBuf,
    uploads: Mutex<Uploads>,
}

#[derive(Default)]
struct Uploads {
    started: u64,
    open: HashMap<UploadId, Upload>,
}

struct Upload {
    name: String,
    manifest: PackageManifest,
    directory: PathBuf,
    /// Bytes received so far, per file of the manifest.
    received: Vec<u64>,
}

impl Packages {
    pub fn new(private_directory: &Path) -> Self {
        Self {
            directory: private_directory.join(DIRECTORY),
            uploads: Mutex::default(),
        }
    }

    /// Offers the complete copy, or starts an upload when there is none or it was modified.
    pub fn open(&self, package: OpenPackage) -> Result<OpenPackageReply, RemoteError> {
        let OpenPackage { name, manifest } = package;
        let digest = manifest.digest();
        let staging = self.directory.join(STAGING);
        create(&staging).map_err(|error| io_failure(staging.display(), &error))?;
        {
            let _lock = self.lock()?;
            let place = directory::of(&self.directory, &name, &digest);
            let directory = self.directory.join(&place);
            if copy::is_intact(&directory, &manifest) {
                self.mark_loaded(&place, &digest)?;
                return Ok(OpenPackageReply::Ready(PackageReady {
                    directory: remote_path(&directory)?,
                }));
            }
        }
        let mut uploads = self.uploads.lock().unwrap_or_else(PoisonError::into_inner);
        uploads.started += 1;
        // The process number keeps uploads of helpers running at the same time apart, the time
        // those of earlier ones.
        let started_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let id = UploadId::new(format!(
            "{started_at:x}-{}-{}",
            std::process::id(),
            uploads.started
        ))
        .map_err(|error| invalid(error.to_string()))?;
        let directory = staging.join(id.as_str());
        copy::lay_out(&directory, &manifest)
            .map_err(|error| io_failure(directory.display(), &error))?;
        let received = vec![0; manifest.files().len()];
        uploads.open.insert(
            id.clone(),
            Upload {
                name,
                manifest,
                directory,
                received,
            },
        );
        Ok(OpenPackageReply::Upload(id))
    }

    /// Appends one piece of a file.
    pub fn receive(&self, chunk: &UploadChunk) -> Result<Empty, RemoteError> {
        let mut uploads = self.uploads.lock().unwrap_or_else(PoisonError::into_inner);
        let upload = uploads
            .open
            .get_mut(&chunk.upload)
            .ok_or_else(|| unknown(&chunk.upload))?;
        let index = chunk.file as usize;
        let (Some(file), Some(received)) = (
            upload.manifest.files().get(index),
            upload.received.get_mut(index),
        ) else {
            return Err(invalid(format!("the package has no file {index}")));
        };
        let data = &chunk.data.0;
        if data.len() > UPLOAD_CHUNK_MAX_BYTES || chunk.offset != *received {
            return Err(invalid(format!(
                "{}: expected at most {UPLOAD_CHUNK_MAX_BYTES} bytes at offset {received}",
                file.path
            )));
        }
        if *received + data.len() as u64 > file.size {
            return Err(RemoteError::new(
                ErrorCode::ContentMismatch,
                format!("{} is longer than announced", file.path),
            ));
        }
        let path = file.path.to_path(&upload.directory);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut target| target.write_all(data))
            .map_err(|error| io_failure(path.display(), &error))?;
        *received += data.len() as u64;
        Ok(Empty {})
    }

    /// Checks the upload and makes it usable. It is over either way.
    pub fn commit(&self, id: &UploadId) -> Result<PackageReady, RemoteError> {
        let upload = {
            let mut uploads = self.uploads.lock().unwrap_or_else(PoisonError::into_inner);
            uploads.open.remove(id).ok_or_else(|| unknown(id))?
        };
        let ready = self.install(&upload);
        if ready.is_err() {
            // Without this the pieces would stay until old uploads are cleaned up.
            let _ = fs::remove_dir_all(&upload.directory);
        }
        ready
    }

    fn install(&self, upload: &Upload) -> Result<PackageReady, RemoteError> {
        if !copy::is_intact(&upload.directory, &upload.manifest) {
            return Err(RemoteError::new(
                ErrorCode::ContentMismatch,
                "the uploaded files do not match the manifest",
            ));
        }
        let digest = upload.manifest.digest();
        let _lock = self.lock()?;
        let place = directory::of(&self.directory, &upload.name, &digest);
        let directory = self.directory.join(&place);
        let failed = |error: io::Error| io_failure(directory.display(), &error);
        self.mark_loaded(&place, &digest)?;
        if copy::is_intact(&directory, &upload.manifest) {
            // Another connection was faster. Programs may already use its copy.
            fs::remove_dir_all(&upload.directory).map_err(failed)?;
        } else {
            if fs::symlink_metadata(&directory).is_ok() {
                let modified = upload.directory.with_extension("replaced");
                fs::rename(&directory, &modified).map_err(failed)?;
                // What cannot be removed now is removed with old uploads.
                let _ = fs::remove_dir_all(&modified);
            }
            fault::point("package-verified");
            fs::rename(&upload.directory, &directory).map_err(failed)?;
        }
        Ok(PackageReady {
            directory: remote_path(&directory)?,
        })
    }

    /// Removes copies nobody loaded for a long time, and uploads that were given up. While any
    /// command of the account runs, all copies stay: it may use the files of one.
    pub fn remove_unused(&self, private_directory: &Path) {
        let limits = Limits::get();
        let names = |directory: &Path| {
            let entries = fs::read_dir(directory).into_iter().flatten().flatten();
            entries.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        for upload in names(&self.directory.join(STAGING)) {
            if is_older(&upload, limits.unused_upload_ms) {
                let _ = fs::remove_dir_all(&upload);
            }
        }
        for place in directory::stored(&self.directory) {
            let directory = self.directory.join(&place);
            let marker = self.directory.join(directory::marker(&place));
            if !is_older(&marker, limits.unused_package_ms)
                || has_running_commands(private_directory)
            {
                continue;
            }
            fault::point("package-unused");
            // Loading takes the same lock, so whoever is first decides.
            let Ok(_lock) = self.lock() else { return };
            if is_older(&marker, limits.unused_package_ms) {
                let removed = self
                    .directory
                    .join(STAGING)
                    .join(format!("unused-{}", std::process::id()));
                let is_gone = fs::symlink_metadata(&directory).is_err();
                // The marker stays with a directory that cannot be moved, for the next time.
                if is_gone || fs::rename(&directory, &removed).is_ok() {
                    let _ = fs::remove_file(&marker);
                    let _ = fs::remove_dir_all(&removed);
                }
            }
        }
    }

    /// Records whose the directory is and that it was used, so that it is not cleaned up.
    fn mark_loaded(&self, place: &str, digest: &Sha256Digest) -> Result<(), RemoteError> {
        let path = self.directory.join(directory::marker(place));
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .and_then(|mut marker| {
                // The same digest every time, so nobody ever reads another one meanwhile.
                marker.write_all(digest.as_str().as_bytes())?;
                marker.set_modified(SystemTime::now())
            })
            .map_err(|error| io_failure(path.display(), &error))
    }

    /// Keeps helpers of other connections from replacing or removing copies meanwhile.
    fn lock(&self) -> Result<ora_utils::fs::ExclusiveFileLock, RemoteError> {
        wait_for(&self.directory.join("lock"), LOCK_PATIENCE)
    }
}

/// Whether something exists and was not modified for the given time.
fn is_older(path: &Path, limit_ms: u64) -> bool {
    fs::symlink_metadata(path)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| {
            let age = SystemTime::now().duration_since(modified);
            age.is_ok_and(|age| age.as_millis() >= u128::from(limit_ms))
        })
}

fn unknown(id: &UploadId) -> RemoteError {
    RemoteError::new(ErrorCode::UploadNotFound, format!("no open upload {id}"))
}
