//! File-system identity for existing directory handles, including followed aliases.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// A live directory handle and the identity reported by its file system. Keeping the handle open
/// prevents identity reuse while an in-process reservation still refers to the original object.
#[derive(Debug, Clone)]
pub struct PhysicalDirectory {
    identity: DirectoryId,
    _handle: Arc<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DirectoryId {
    volume: u64,
    file: [u8; 16],
}

impl PhysicalDirectory {
    /// Identity material for binding a user confirmation to the directory object.
    pub fn confirmation_identity(&self) -> (u64, [u8; 16]) {
        (self.identity.volume, self.identity.file)
    }

    /// Opens an existing directory, following aliases, and reads its physical identity.
    pub fn open(path: &Path) -> io::Result<Self> {
        let (handle, identity) = open_directory(path)?;
        if !handle.metadata()?.is_dir() {
            return Err(io::Error::other("expected an existing directory"));
        }
        Ok(Self {
            identity,
            _handle: Arc::new(handle),
        })
    }
}

impl PartialEq for PhysicalDirectory {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl Eq for PhysicalDirectory {}

/// Reads device and inode from the opened file rather than from the path spelling.
#[cfg(unix)]
fn open_directory(path: &Path) -> io::Result<(File, DirectoryId)> {
    use std::os::unix::fs::MetadataExt;

    // Linux O_PATH pins the object and supports fstat without requiring directory read access.
    // An ancestor may permit traversal while denying enumeration.
    #[cfg(target_os = "linux")]
    let file = File::from(rustix::fs::open(
        path,
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?);
    #[cfg(not(target_os = "linux"))]
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    Ok((
        file,
        DirectoryId {
            volume: metadata.dev(),
            file: u128::from(metadata.ino()).to_le_bytes(),
        },
    ))
}

/// Opens a directory with sharing enabled and obtains the full Win32 file ID (including ReFS).
#[cfg(windows)]
fn open_directory(path: &Path) -> io::Result<(File, DirectoryId)> {
    use std::fs::OpenOptions;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx,
    };

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: `file` keeps the handle alive and `info` provides the required writable buffer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful FileIdInfo query initialized the complete structure.
    let info = unsafe { info.assume_init() };
    Ok((
        file,
        DirectoryId {
            volume: info.VolumeSerialNumber,
            file: info.FileId.Identifier,
        },
    ))
}

#[cfg(not(any(unix, windows)))]
fn open_directory(_path: &Path) -> io::Result<(File, DirectoryId)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "directory identity unavailable",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An execute-only ancestor has a stable physical identity without read access.
    #[cfg(target_os = "linux")]
    #[test]
    fn physical_directory_identity_supports_search_only_ancestors() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir()?;
        let ancestor = temp.path().join("ancestor");
        let child = ancestor.join("child");
        std::fs::create_dir_all(&child)?;
        let original = PhysicalDirectory::open(&ancestor)?;
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o311))?;
        let read_open = File::open(&ancestor);
        let actual = PhysicalDirectory::open(&ancestor);
        let child_identity = PhysicalDirectory::open(&child);
        std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o700))?;
        if !rustix::process::geteuid().is_root() {
            assert_eq!(
                read_open.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        assert_eq!(original, actual?);
        assert_eq!(PhysicalDirectory::open(&child)?, child_identity?);
        Ok(())
    }

    /// Real directory identity is stable across spelling aliases and rejects replacements.
    #[test]
    fn physical_directory_identity_tracks_objects() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let original = temp.path().join("original");
        std::fs::create_dir(&original)?;
        let identity = PhysicalDirectory::open(&original)?;
        assert_eq!(identity, PhysicalDirectory::open(&original.join("."))?);
        assert_eq!(
            identity,
            PhysicalDirectory::open(&std::fs::canonicalize(&original)?)?
        );
        let moved = temp.path().join("moved");
        std::fs::rename(&original, &moved)?;
        std::fs::create_dir(&original)?;
        assert_eq!(identity, PhysicalDirectory::open(&moved)?);
        assert_ne!(identity, PhysicalDirectory::open(&original)?);
        let ordinary_file = temp.path().join("file");
        std::fs::write(&ordinary_file, b"content")?;
        assert!(PhysicalDirectory::open(&ordinary_file).is_err());
        Ok(())
    }

    /// Symlinks resolve to the target directory's file identity.
    #[cfg(unix)]
    #[test]
    fn physical_directory_identity_follows_symlinks() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("target");
        let alias = temp.path().join("alias");
        std::fs::create_dir(&target)?;
        std::os::unix::fs::symlink(&target, &alias)?;
        assert_eq!(
            PhysicalDirectory::open(&target)?,
            PhysicalDirectory::open(&alias)?
        );
        Ok(())
    }

    /// A Windows junction and alternate case resolve to the same physical directory object.
    #[cfg(windows)]
    #[test]
    fn physical_directory_identity_follows_junctions() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("Target");
        let alias = temp.path().join("junction");
        std::fs::create_dir(&target)?;
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(&target)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let original = PhysicalDirectory::open(&target)?;
        assert_eq!(original, PhysicalDirectory::open(&alias)?);
        assert_eq!(
            original,
            PhysicalDirectory::open(&temp.path().join("target"))?
        );
        std::fs::remove_dir(&alias)?;
        Ok(())
    }
}
