//! What is kept of an operation once Ora has its outcome and the output is removed: one small
//! file, so that the id is never taken for one that was not executed.

use crate::helper::durable::{Persist, create_json, read_json};
use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::operations::record::unreadable;
use crate::helper::operations::{Operations, Record};
use ora_remote_protocol::{OperationId, OperationReport, RemoteError, Sha256Digest};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The final state of an operation.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Closed {
    /// See [`Specification::request`](crate::helper::operations::Specification::request).
    pub request: Sha256Digest,
    pub report: OperationReport,
}

impl Operations {
    /// Reads what is kept of a closed operation.
    pub fn closed(&self, id: &OperationId) -> Result<Option<Box<Closed>>, RemoteError> {
        let path = self.closed_path(id);
        read_json(&path)
            .map(|closed| closed.map(Box::new))
            .map_err(|error| unreadable(&path, &error))
    }

    /// Replaces a record by what is kept of it. The report is final and acknowledged, and none
    /// of its processes is left.
    pub fn close(&self, record: &Record, report: OperationReport) -> Result<(), RemoteError> {
        let failed = |error: io::Error| io_failure(record.directory.display(), &error);
        let closed_path = self.closed_path(&report.operation);
        let removed = record
            .directory
            .with_file_name(format!(".{}", report.operation));
        let closed = Closed {
            request: record.specification()?.request,
            report,
        };
        {
            let _turn = self.connection.turn()?;
            self.connection.make_room(|| {
                match create_json(&closed_path, &closed, Persist::Now) {
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
                    result => result.map_err(failed),
                }
            })?;
            fault::point("operation-closed");
            // Readers see either everything or nothing of the record.
            fs::rename(&record.directory, &removed).map_err(failed)?;
        }
        remove(&removed).map_err(failed)
    }

    /// Removes what interrupted registrations and removals left behind.
    pub fn remove_leftovers(&self) -> Result<(), RemoteError> {
        let directory = self.connection.operations();
        let failed = |error: io::Error| io_failure(directory.display(), &error);
        for entry in fs::read_dir(&directory).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_closed = OperationId::new(name.clone())
                .is_ok_and(|id| fs::exists(self.closed_path(&id)).unwrap_or(false));
            if name.starts_with('.') || is_closed {
                // What cannot be removed only takes space.
                let _ = remove(&entry.path());
            }
        }
        Ok(())
    }

    fn closed_path(&self, id: &OperationId) -> PathBuf {
        self.connection.closed().join(format!("{id}.json"))
    }
}

fn remove(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
