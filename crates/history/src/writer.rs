use crate::assembler::AssembledRecord;
use crate::clock::{HistoryClock, format_timestamp};
use crate::error::HistoryError;
use crate::path::{history_path, pending_history_path};
use crate::record::{HistoryLine, HistoryRecord};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
mod update_handle;

/// Classifies the bytes after a history file's last newline so an append starts on a line of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileTail {
    /// The file is empty or ends with a newline, so an append already starts a record boundary.
    Aligned,
    /// The trailing segment decodes as a record and only lacks its terminating newline.
    MissingNewline,
    /// The trailing segment is an unfinished write the reader discards as a torn tail.
    Torn { boundary: u64 },
}

/// Appends settled records to one session's history file.
///
/// Exactly one writer may exist per file. Ora guarantees this structurally: the
/// session's runtime actor owns it, and that actor serializes every operation on
/// the session, so a load can never run while a prompt is appending.
///
/// Windows can spend most of a tool burst reopening the same file. Keep at most one
/// handle across consecutive updates, never across a turn boundary. Other platforms
/// retain the per-append lifecycle.
pub struct HistoryWriter<C: HistoryClock> {
    path: PathBuf,
    clock: C,
    /// Number of bytes of durable history in the file, excluding any torn tail left by an earlier
    /// crash. This is a line-boundary-exact cutoff a load can use to replay only what was written
    /// at a given moment, before later appends land.
    durable_bytes: AtomicU64,
    #[cfg(windows)]
    update_file: std::sync::Mutex<Option<File>>,
}

impl<C: HistoryClock> HistoryWriter<C> {
    /// Resolves where one session's history lives and records its durable length.
    ///
    /// A torn tail left by a crash is excluded from that length because the reader
    /// discards it. Nothing is created until there is something to write, so a
    /// session opened and never prompted leaves no empty directories behind.
    pub fn open(root: &Path, session_id: &str, clock: C) -> Result<Self, HistoryError> {
        let path = history_path(root, session_id)?;
        // A resumed session already has durable bytes; a fresh one starts at zero. A torn tail is
        // not durable, so the cutoff stays at the last complete line.
        let durable_bytes = match File::open(&path) {
            Ok(mut file) => {
                let file_len = file
                    .metadata()
                    .map_err(|source| HistoryError::Read {
                        path: path.clone(),
                        source,
                    })?
                    .len();
                match inspect_tail(&mut file, file_len).map_err(|source| HistoryError::Read {
                    path: path.clone(),
                    source,
                })? {
                    FileTail::Aligned | FileTail::MissingNewline => file_len,
                    FileTail::Torn { boundary } => boundary,
                }
            }
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => 0,
            Err(source) => return Err(HistoryError::Read { path, source }),
        };
        Ok(Self {
            path,
            clock,
            #[cfg(windows)]
            update_file: std::sync::Mutex::new(None),
            durable_bytes: AtomicU64::new(durable_bytes),
        })
    }

    /// Resolves where an unreadable session's history lives without opening it again.
    ///
    /// Used to restore a stopped recorder after reading the file already failed, so
    /// the original failure is not replaced by a second read error. The writer
    /// reports zero durable bytes and must not append until reopened through
    /// [`Self::open`].
    pub fn for_unreadable_history(
        root: &Path,
        session_id: &str,
        clock: C,
    ) -> Result<Self, HistoryError> {
        Ok(Self {
            path: history_path(root, session_id)?,
            clock,
            #[cfg(windows)]
            update_file: std::sync::Mutex::new(None),
            durable_bytes: AtomicU64::new(0),
        })
    }

    /// Returns the byte length of the durable history after every append so far, which always falls
    /// on a record boundary because appends repair any torn tail and write whole
    /// newline-terminated records.
    pub fn durable_bytes(&self) -> u64 {
        self.durable_bytes.load(Ordering::Relaxed)
    }

    /// Returns the file this writer appends to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one record at a caller-chosen position.
    pub fn append_record(&self, seq: u32, record: HistoryRecord) -> Result<(), HistoryError> {
        self.append(&[AssembledRecord { seq, record }]).map(drop)
    }

    /// Appends a batch of records in one open-write-flush cycle and returns the lines written.
    ///
    /// The batch is encoded fully before the file is touched, so a record that
    /// cannot be serialized fails without leaving a partial line behind. Writes
    /// are flushed but not synced: losing the last few records to a power cut is
    /// an acceptable trade for keeping a long turn's appends off the disk's
    /// latency path. The returned lines are exactly what the file now holds, so a
    /// caller that mirrors the history elsewhere never re-derives a timestamp.
    pub fn append(&self, records: &[AssembledRecord]) -> Result<Vec<HistoryLine>, HistoryError> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let at = format_timestamp(self.clock.now_local());
        let mut buffer = Vec::new();
        let mut lines = Vec::with_capacity(records.len());
        for record in records {
            let line = HistoryLine::new(at.clone(), record.seq, record.record.clone());
            serde_json::to_writer(&mut buffer, &line).map_err(HistoryError::Encode)?;
            buffer.push(b'\n');
            lines.push(line);
        }

        #[cfg(windows)]
        let updating = records
            .iter()
            .all(|r| matches!(r.record, HistoryRecord::Update { .. }));
        #[cfg(windows)]
        let (mut file, tail_inspectable) = self.open_update_file(updating)?;
        #[cfg(not(windows))]
        let (mut file, tail_inspectable) = self.open_for_append()?;
        let append_error = |source| HistoryError::Append {
            path: self.path.clone(),
            source,
        };
        let file_len = file.seek(SeekFrom::End(0)).map_err(append_error)?;
        // A crash can leave the previous line unterminated. Repair the tail first so this batch
        // starts on its own line instead of merging with bytes the reader would have discarded.
        // A write-only file cannot be inspected; appends still work there, matching the behaviour
        // before tail repair existed, and the reader cannot see that tail until read permission
        // returns anyway.
        let durable_before_batch = if tail_inspectable {
            match inspect_tail(&mut file, file_len).map_err(append_error)? {
                FileTail::Aligned => file_len,
                FileTail::MissingNewline => {
                    // The reader accepts a complete trailing record without its newline, so keep
                    // it and only terminate it. The cursor already sits at end of file.
                    file.write_all(b"\n").map_err(append_error)?;
                    file_len + 1
                }
                FileTail::Torn { boundary } => {
                    // The reader ignores a torn tail as an interrupted write; drop those bytes so
                    // the new record is never spliced onto them.
                    file.set_len(boundary).map_err(append_error)?;
                    file.seek(SeekFrom::End(0)).map_err(append_error)?;
                    boundary
                }
            }
        } else {
            file_len
        };
        file.write_all(&buffer).map_err(append_error)?;
        file.flush().map_err(append_error)?;
        // Only advance the cutoff once the bytes are actually on disk, so a load that observes the
        // cutoff never sees a record that is not yet durable.
        self.durable_bytes.store(
            durable_before_batch + buffer.len() as u64,
            Ordering::Relaxed,
        );
        #[cfg(windows)]
        if updating && tail_inspectable {
            self.update_file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(file);
        }
        Ok(lines)
    }

    /// Only the actor writes this file. Discard the handle on a changed path, a
    /// non-update record or any I/O failure. Never cache the append-only fallback.
    #[cfg(windows)]
    fn open_update_file(&self, updating: bool) -> Result<(File, bool), HistoryError> {
        let cached = self
            .update_file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(file) = cached
            && updating
            && update_handle::still_current(&file, &self.path)
        {
            return Ok((file, true));
        }
        self.open_for_append()
    }

    /// Opens the file for appending, creating its shard directories only if they are missing.
    ///
    /// Returns whether the handle can also read the tail for repair. The normal read-write
    /// handle can; a write-only history file (for example Unix mode `0o200`) denies that open,
    /// and falls back to an append-only handle so writes keep succeeding. On Unix opening a
    /// write-only file for read and write fails with `PermissionDenied`; opening it for append
    /// succeeds because writing is allowed.
    ///
    /// Trying first and recovering costs one syscall in the common case, where
    /// every append after the first finds the directory already there.
    fn open_for_append(&self) -> Result<(File, bool), HistoryError> {
        let mut options = OpenOptions::new();
        let options = options.create(true).read(true).write(true);
        match options.open(&self.path) {
            Ok(file) => Ok((file, true)),
            Err(source) if source.kind() == std::io::ErrorKind::PermissionDenied => {
                let mut append = OpenOptions::new();
                let append = append.create(true).append(true);
                append
                    .open(&self.path)
                    .map(|file| (file, false))
                    .map_err(|source| HistoryError::Open {
                        path: self.path.clone(),
                        source,
                    })
            }
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                let parent = self.path.parent().unwrap_or(Path::new("."));
                std::fs::create_dir_all(parent).map_err(|source| {
                    HistoryError::DirectoryCreate {
                        path: parent.to_path_buf(),
                        source,
                    }
                })?;
                options
                    .open(&self.path)
                    .map(|file| (file, true))
                    .map_err(|source| HistoryError::Open {
                        path: self.path.clone(),
                        source,
                    })
            }
            Err(source) => Err(HistoryError::Open {
                path: self.path.clone(),
                source,
            }),
        }
    }
}

/// Inspects the bytes after a history file's last newline and leaves the cursor at its end.
///
/// A final segment that decodes as a record is content the reader keeps, so it only needs its
/// newline restored; one that fails to decode is the torn tail the reader already tolerates and
/// must not bleed into the next record.
fn inspect_tail(file: &mut File, file_len: u64) -> Result<FileTail, std::io::Error> {
    const SCAN_CHUNK_BYTES: usize = 8 * 1024;
    if file_len == 0 {
        return Ok(FileTail::Aligned);
    }
    file.seek(SeekFrom::Start(file_len - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(FileTail::Aligned);
    }

    let mut chunk = vec![0u8; SCAN_CHUNK_BYTES];
    let mut boundary = 0;
    let mut end = file_len;
    while end > 0 {
        let start = end.saturating_sub(SCAN_CHUNK_BYTES as u64);
        let len = (end - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut chunk[..len])?;
        if let Some(index) = chunk[..len].iter().rposition(|byte| *byte == b'\n') {
            boundary = start + index as u64 + 1;
            break;
        }
        end = start;
    }

    file.seek(SeekFrom::Start(boundary))?;
    let mut tail = Vec::new();
    (&mut *file)
        .take(file_len - boundary)
        .read_to_end(&mut tail)?;
    if serde_json::from_slice::<HistoryLine>(&tail).is_ok() {
        Ok(FileTail::MissingNewline)
    } else {
        Ok(FileTail::Torn { boundary })
    }
}

/// Removes one session's history file and pending branch-snapshot marker.
///
/// Ora's soft delete is what a user experiences as deletion, so the history it
/// covers goes with it. A missing file is treated as already removed because the
/// caller's goal is the absence of the file, not the act of deleting it.
pub fn remove_session_history(root: &Path, session_id: &str) -> Result<(), HistoryError> {
    remove_file_if_present(&history_path(root, session_id)?)?;
    remove_file_if_present(&pending_history_path(root, session_id)?)?;
    Ok(())
}

/// Deletes one file if it exists, reporting whether a file was actually removed.
pub(crate) fn remove_file_if_present(path: &Path) -> Result<bool, HistoryError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(HistoryError::Remove {
            path: path.to_path_buf(),
            source,
        }),
    }
}
