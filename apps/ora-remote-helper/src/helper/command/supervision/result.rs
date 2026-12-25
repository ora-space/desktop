//! Recording the outcome even when the disk became full while the command ran.

use crate::helper::clock::now_ms;
use crate::helper::durable::{rename_new, sync_directory};
use crate::helper::fault;
use crate::helper::operations::{Finished, Record};
use ora_remote_protocol::OperationOutcome;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::Duration;

/// More than an outcome of a command that ran ever takes.
const RESERVED_BYTES: usize = 4096;
/// Attempts to record the outcome, and the pause between them. The supervisor cannot do more than
/// that: without a record, the outcome is reported as unknown.
const ATTEMPTS: u32 = 10;
const PAUSE: Duration = Duration::from_millis(500);

/// Space on the disk that is taken before the command starts.
pub struct ReservedResult {
    file: File,
    path: PathBuf,
    result: PathBuf,
}

impl ReservedResult {
    pub fn reserve(record: &Record) -> io::Result<Self> {
        let result = record.result_path();
        let path = result.with_extension("reserved");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        // Not zeros, which some file systems would not store.
        file.write_all_at(&[b' '; RESERVED_BYTES], 0)?;
        file.sync_all()?;
        Ok(Self { file, path, result })
    }

    /// Records the outcome unless there is one already.
    pub fn record(&self, outcome: OperationOutcome) -> io::Result<()> {
        let finished = Finished {
            at_ms: now_ms(),
            outcome,
        };
        let content = serde_json::to_vec(&finished)?;
        let mut attempt = 1;
        loop {
            match self.write(&content) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(()),
                Err(_) if attempt < ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(PAUSE);
                }
                result => return result,
            }
        }
    }

    fn write(&self, content: &[u8]) -> io::Result<()> {
        fault::fail("result-write")?;
        self.file.write_all_at(content, 0)?;
        self.file.set_len(content.len() as u64)?;
        self.file.sync_all()?;
        rename_new(&self.path, &self.result)?;
        self.result.parent().map_or(Ok(()), sync_directory)
    }
}
