//! Streaming ZIP creation for exporting files that other writers may still be appending to.
//!
//! The archive is assembled in a temporary file next to the destination and renamed over it only
//! after every entry is written and synced, so the destination holds either the previous file or
//! a complete archive. Each source file is opened without following links, must be a regular file
//! below a caller-named root, and is copied through a fixed-size buffer up to the length it had
//! when the copy began.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use tempfile::NamedTempFile;
use thiserror::Error;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::fs::refuse_final_link;

/// Size of the buffer every copy goes through, so memory use does not grow with file size.
const COPY_BUFFER_BYTES: usize = 64 * 1024;

/// How much of a growing source file belongs in its entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryTail {
    /// Everything up to the length the file had when the copy began.
    AsIs,
    /// Only up to the last newline inside that length, dropping a half-written final line.
    WholeLines,
}

/// Describes one entry that was written completely.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AddedEntry {
    /// Uncompressed bytes written into the entry.
    pub bytes: u64,
    /// Whether [`EntryTail::WholeLines`] dropped bytes from the end of the source.
    pub truncated: bool,
}

/// Reports why a source could not be added.
#[derive(Debug, Error)]
pub enum AddEntryError {
    /// The source was unusable before its entry started, so the archive is untouched and the
    /// caller may skip it and continue.
    #[error("source is unavailable: {0}")]
    Unavailable(io::Error),
    /// A failure after the entry started. The partly written entry cannot be removed from a
    /// streamed archive, so the writer refuses everything further and the export must fail.
    #[error("archive entry could not be completed: {0}")]
    Failed(io::Error),
}

/// Reports a failure that ends the whole export.
#[derive(Debug, Error)]
pub enum ZipExportError {
    #[error("archive file could not be written: {0}")]
    Io(#[from] io::Error),
    #[error("archive entry could not be written: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("archive entry name was rejected: {0}")]
    InvalidEntryName(String),
    #[error("an earlier entry failed after it had started, so the archive cannot be finished")]
    Poisoned,
}

impl ZipExportError {
    /// Returns the underlying I/O error when this failure came from filesystem or ZIP I/O.
    pub fn io_error(&self) -> Option<&io::Error> {
        match self {
            Self::Io(error) => Some(error),
            Self::Zip(zip::result::ZipError::Io(error)) => Some(error),
            _ => None,
        }
    }
}

const FINISHED: &str = "the archive was already finished";

/// Builds one ZIP archive and publishes it atomically.
///
/// Dropping the writer without calling [`ZipExport::finish`] deletes the temporary file and
/// leaves the destination as it was.
pub struct ZipExport {
    destination: std::path::PathBuf,
    temporary: Option<NamedTempFile>,
    writer: Option<zip::ZipWriter<BufWriter<File>>>,
    poisoned: bool,
}

impl ZipExport {
    /// Starts an archive that will replace `destination` when finished.
    ///
    /// The temporary file is created in the destination's directory so the final rename never
    /// crosses a filesystem, and its name cannot collide with the destination.
    pub fn create(destination: &Path) -> Result<Self, ZipExportError> {
        let parent = destination
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temporary = NamedTempFile::new_in(parent)?;
        let file = temporary.as_file().try_clone()?;
        Ok(Self {
            destination: destination.to_path_buf(),
            temporary: Some(temporary),
            writer: Some(zip::ZipWriter::new(BufWriter::new(file))),
            poisoned: false,
        })
    }

    /// Copies `source` into the archive as `entry`.
    ///
    /// `source` must be a regular file below `root`, reached without crossing a symbolic link,
    /// junction or other reparse point below `root` (`root` itself may be a link); anything else is [`AddEntryError::Unavailable`] and
    /// nothing is written. Once the entry has started, a read error or a file that ends before
    /// the length recorded at the start is [`AddEntryError::Failed`] and poisons the writer.
    pub fn add_file(
        &mut self,
        entry: &str,
        root: &Path,
        source: &Path,
        tail: EntryTail,
    ) -> Result<AddedEntry, AddEntryError> {
        if self.poisoned {
            return Err(AddEntryError::Failed(io::Error::other(
                "the archive already failed",
            )));
        }
        validate_entry_name(entry)
            .map_err(|error| AddEntryError::Unavailable(io::Error::other(error.to_string())))?;
        let mut file =
            open_regular_file_within(root, source).map_err(AddEntryError::Unavailable)?;
        let snapshot = file.metadata().map_err(AddEntryError::Unavailable)?.len();
        let copy_len = match tail {
            EntryTail::AsIs => snapshot,
            EntryTail::WholeLines => {
                whole_line_length(&mut file, snapshot).map_err(AddEntryError::Unavailable)?
            }
        };

        // Everything above can still be skipped; from here on the archive holds a partial entry
        // if anything fails.
        match self.write_entry(entry, &mut file, copy_len) {
            Ok(()) => Ok(AddedEntry {
                bytes: copy_len,
                truncated: copy_len < snapshot,
            }),
            Err(error) => {
                self.poisoned = true;
                Err(AddEntryError::Failed(error))
            }
        }
    }

    /// Streams the first `copy_len` bytes of `file` into a new entry, failing if it ends sooner.
    fn write_entry(&mut self, entry: &str, file: &mut File, copy_len: u64) -> io::Result<()> {
        let writer = self.writer_mut().map_err(io::Error::other)?;
        write_entry_to(writer, entry, file, copy_len)
    }

    /// The open writer; it only goes away inside [`ZipExport::finish`], which consumes `self`.
    fn writer_mut(&mut self) -> Result<&mut zip::ZipWriter<BufWriter<File>>, ZipExportError> {
        self.writer
            .as_mut()
            .ok_or_else(|| ZipExportError::Io(io::Error::other(FINISHED)))
    }

    /// Adds an in-memory entry, such as a manifest, and returns its size.
    pub fn add_bytes(&mut self, entry: &str, bytes: &[u8]) -> Result<u64, ZipExportError> {
        if self.poisoned {
            return Err(ZipExportError::Poisoned);
        }
        validate_entry_name(entry)?;
        let writer = self.writer_mut()?;
        let outcome = writer
            .start_file(entry, entry_options())
            .map_err(ZipExportError::from)
            .and_then(|()| writer.write_all(bytes).map_err(ZipExportError::from));
        if outcome.is_err() {
            self.poisoned = true;
        }
        outcome.map(|()| bytes.len() as u64)
    }

    /// Writes the central directory, syncs the file and renames it over the destination.
    pub fn finish(self) -> Result<(), ZipExportError> {
        self.finish_checked(|| Ok(()))
    }

    /// Like [`finish`](Self::finish), but runs `before_publish` once the archive is complete and
    /// right before it replaces the destination; an error leaves the destination untouched and
    /// removes the temporary file.
    ///
    /// The caller validated the destination long before the archive was written, and a directory
    /// can be re-pointed in between; checking again at the last moment narrows that window.
    pub fn finish_checked(
        mut self,
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), ZipExportError> {
        if self.poisoned {
            return Err(ZipExportError::Poisoned);
        }
        let (Some(writer), Some(temporary)) = (self.writer.take(), self.temporary.take()) else {
            return Err(ZipExportError::Io(io::Error::other(FINISHED)));
        };
        let mut buffered = writer.finish()?;
        buffered.flush()?;
        drop(buffered);
        temporary.as_file().sync_all()?;
        before_publish()?;
        temporary
            .persist(&self.destination)
            .map_err(|error| ZipExportError::Io(error.error))?;
        Ok(())
    }
}

/// Starts a new entry on `writer` and streams `copy_len` bytes from `source` into it.
fn write_entry_to<W: Write + Seek>(
    writer: &mut zip::ZipWriter<W>,
    entry: &str,
    source: &mut impl Read,
    copy_len: u64,
) -> io::Result<()> {
    writer
        .start_file(entry, entry_options())
        .map_err(zip_error_to_io)?;
    if copy_exact(source, writer, copy_len)? < copy_len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the source ended before the length recorded when the copy began",
        ));
    }
    Ok(())
}

/// Preserves the underlying `io::Error` (its `ErrorKind` and raw OS code) when a ZIP operation
/// fails due to I/O, such as running out of disk space while flushing the previous entry.
fn zip_error_to_io(error: zip::result::ZipError) -> io::Error {
    match error {
        zip::result::ZipError::Io(io_error) => io_error,
        other => io::Error::other(other),
    }
}

/// Entry options shared by every entry: deflate, with ZIP64 headers so a file or archive past
/// 4 GiB stays valid even though its size is unknown when the entry starts.
fn entry_options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true)
}

/// Accepts only forward-slash relative names with no empty, `.` or `..` segments.
fn validate_entry_name(entry: &str) -> Result<(), ZipExportError> {
    let valid = !entry.is_empty()
        && !entry.starts_with('/')
        && !entry.contains('\\')
        && entry
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..");
    if valid {
        Ok(())
    } else {
        Err(ZipExportError::InvalidEntryName(entry.to_owned()))
    }
}

/// Copies exactly `length` bytes unless the source ends first, returning the bytes copied.
fn copy_exact(source: &mut impl Read, sink: &mut impl Write, length: u64) -> io::Result<u64> {
    let mut buffer = vec![0_u8; COPY_BUFFER_BYTES];
    let mut remaining = length;
    while remaining > 0 {
        let wanted =
            usize::try_from(remaining.min(COPY_BUFFER_BYTES as u64)).unwrap_or(COPY_BUFFER_BYTES);
        let read = source.read(&mut buffer[..wanted])?;
        if read == 0 {
            break;
        }
        sink.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    Ok(length - remaining)
}

/// Returns the length of the prefix of `file[..length]` that ends at its last newline, or zero
/// when it holds none.
fn whole_line_length(file: &mut File, length: u64) -> io::Result<u64> {
    let mut buffer = vec![0_u8; COPY_BUFFER_BYTES];
    let mut end = length;
    while end > 0 {
        let start = end.saturating_sub(COPY_BUFFER_BYTES as u64);
        let chunk_len = usize::try_from(end - start).unwrap_or(COPY_BUFFER_BYTES);
        let chunk = &mut buffer[..chunk_len];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(chunk)?;
        if let Some(position) = chunk.iter().rposition(|byte| *byte == b'\n') {
            file.seek(SeekFrom::Start(0))?;
            return Ok(start + position as u64 + 1);
        }
        end = start;
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(0)
}

/// Opens `source` for reading only if it is a regular file below `root` and no component between
/// them is a symbolic link, junction or other reparse point.
///
/// `root` is the trusted base and may itself be a link; every directory below it, down to the
/// file, must not be, so a log directory swapped for a link to somewhere else is refused rather
/// than packaged under an Ora name.
///
/// The path is checked component by component, the final component is opened without following
/// links, the opened handle must be a regular file, and the path must still resolve to the same
/// place afterwards so a swap between the check and the open is noticed.
fn open_regular_file_within(root: &Path, source: &Path) -> io::Result<File> {
    let relative = refuse_links_below(root, source)?;
    let mut options = OpenOptions::new();
    options.read(true);
    refuse_final_link(&mut options);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Non-blocking so a FIFO without a writer fails the type check below instead of hanging
        // the open (and with it the export); a regular file is unaffected.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(source)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the source is not a regular file",
        ));
    }
    if source.canonicalize()? != root.canonicalize()?.join(relative) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the source path changed while it was being opened",
        ));
    }
    Ok(file)
}

/// Checks that `path` lies below `root` and that no component between them is a symbolic link,
/// junction or other reparse point, returning `path` relative to `root`.
///
/// `root` is the trusted base and may itself be a link. Directories are checked the same way as
/// files, so a caller can vet a directory before listing it.
pub fn refuse_links_below<'a>(root: &Path, path: &'a Path) -> io::Result<&'a Path> {
    let relative = path.strip_prefix(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the source is outside its root",
        )
    })?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the source path is not a plain relative path",
            ));
        };
        current.push(segment);
        if is_link_or_reparse_point(&fs::symlink_metadata(&current)?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the source path crosses a link",
            ));
        }
    }
    Ok(relative)
}

/// Reports whether `metadata` describes a symbolic link or, on Windows, any reparse point.
fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

#[cfg(test)]
#[path = "zip_export_tests.rs"]
mod tests;
