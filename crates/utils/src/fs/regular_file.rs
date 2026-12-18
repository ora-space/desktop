use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::Path;

use super::refuse_final_link;

/// Reads at most the requested byte limit from a verified regular-file handle. Opening a FIFO
/// must never wait for another writer merely to discover that the inode is not a regular file.
pub fn read_regular_file_bounded(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    read_bounded(file, max_bytes)
}

/// Like [`read_regular_file_bounded`], but opens `path` without following a symbolic link or
/// reparse point at the final component: the opened handle itself must be a regular file, so a
/// link swapped in before the open is rejected instead of reading its target.
pub fn read_regular_file_bounded_no_follow(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    refuse_final_link(&mut options);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // `custom_flags` replaces earlier flags, so combine O_NOFOLLOW with O_NONBLOCK.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    read_bounded(file, max_bytes)
}

/// Reads at most `max_bytes` from `file`, probing one extra byte so an oversized file is rejected
/// without consuming more than `max_bytes + 1` bytes from a concurrently growing source.
fn read_bounded(file: std::fs::File, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds read limit",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_read_rejects_oversized_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("file");
        std::fs::write(&file, b"12345").unwrap();
        assert!(read_regular_file_bounded(&file, 4).is_err());
        assert_eq!(read_regular_file_bounded(&file, 5).unwrap(), b"12345");
    }

    #[test]
    fn bounded_no_follow_read_bounds_plain_files() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("file");
        std::fs::write(&file, b"12345").unwrap();
        assert!(read_regular_file_bounded_no_follow(&file, 4).is_err());
        assert_eq!(
            read_regular_file_bounded_no_follow(&file, 5).unwrap(),
            b"12345"
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounded_no_follow_read_refuses_a_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        std::fs::write(&target, b"12345").unwrap();
        let link = directory.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_regular_file_bounded_no_follow(&link, 16).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn bounded_read_refuses_fifo_without_a_writer() {
        let directory = tempfile::tempdir().unwrap();
        let fifo = directory.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(
            read_regular_file_bounded(&fifo, 128).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
