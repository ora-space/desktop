//! Avoid reopening for write on every Windows update, without trusting a pathname,
//! timestamp or length as evidence that a cached handle still names the current file.

use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;

/// FILE_ID_INFO combines a volume serial number with a 128-bit file identifier.
#[repr(C)]
#[derive(Default, PartialEq)]
struct FileId {
    volume: u64,
    identifier: [u8; 16],
}

/// Validate through a metadata-only open. An unsupported filesystem, a missing
/// path or a read-only file goes back through the normal write-open path.
pub(super) fn still_current(file: &File, path: &Path) -> bool {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    let Ok(current) = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(path)
    else {
        return false;
    };
    current
        .metadata()
        .is_ok_and(|m| m.is_file() && !m.permissions().readonly())
        && identity(file).is_some_and(|id| identity(&current) == Some(id))
}

/// Stable Rust does not expose the Windows file index on Metadata.
fn identity(file: &File) -> Option<FileId> {
    const FILE_ID_INFO: i32 = 18;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            buffer: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    let mut id = FileId::default();
    // SAFETY: file keeps the handle alive and FILE_ID_INFO writes exactly the
    // repr(C) structure supplied here. The synchronous call retains no pointer.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO,
            std::ptr::from_mut(&mut id).cast(),
            size_of::<FileId>() as u32,
        )
    };
    (ok != 0 && id.identifier != [0; 16]).then_some(id)
}
