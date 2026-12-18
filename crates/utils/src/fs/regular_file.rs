use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::Path;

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
