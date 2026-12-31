//! Acknowledging outcomes and removing output Ora no longer needs. Only acknowledged operations
//! are ever touched here.

use crate::helper::clock::now_ms;
use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::operations::report::as_acknowledged;
use crate::helper::operations::{Found, Operations, Record, is_unfinished};
use ora_remote_protocol::{
    AcknowledgeOperation, ErrorCode, OperationReport, OperationState, OperationSubject,
    RemoteError, RemoteProcesses, RemoveConnectionReply,
};
use std::fs;
use std::os::unix::fs::MetadataExt;

/// An operation whose record may be closed.
struct Candidate {
    record: Record,
    report: OperationReport,
    acknowledged_at_ms: u64,
}

impl Operations {
    /// Notes that Ora has saved an outcome.
    pub fn acknowledge(
        &self,
        request: &AcknowledgeOperation,
    ) -> Result<OperationReport, RemoteError> {
        let report = self.with(&request.operation, |found| match found {
            Found::Closed(closed) => Ok(closed.report.clone()),
            Found::Open(record) => {
                let report = self.report(record)?;
                if !matches!(report.state, OperationState::Finished { .. }) {
                    return Err(RemoteError::new(
                        ErrorCode::OperationUnfinished,
                        format!("operation {} has no outcome yet", request.operation),
                    ));
                }
                let _turn = self.connection.turn()?;
                self.connection.make_room(|| {
                    record
                        .acknowledge()
                        .map_err(|error| io_failure(record.directory.display(), &error))
                })?;
                Ok(as_acknowledged(report))
            }
        })?;
        fault::point("operation-acknowledged");
        // Whatever goes wrong here is tried again later and is no failure of the request.
        let _ = if self.has_space() {
            self.clean()
        } else {
            self.free_space().map(drop)
        };
        Ok(report)
    }

    /// Closes acknowledged operations that hold no output, and those whose output is too old or
    /// more than is kept, the oldest first.
    pub fn clean(&self) -> Result<(), RemoteError> {
        let limits = Limits::get();
        let now = now_ms();
        let mut kept_bytes = 0;
        for candidate in self.candidates()? {
            let age = now.saturating_sub(candidate.acknowledged_at_ms);
            let is_command = matches!(candidate.report.subject, OperationSubject::Command { .. });
            kept_bytes += used_bytes(&candidate.record);
            if !is_command
                || age >= limits.acknowledged_output_ms
                || kept_bytes > limits.acknowledged_output_bytes
            {
                self.close(&candidate.record, candidate.report)?;
            }
        }
        Ok(())
    }

    /// Refuses new work when the disk is nearly full even without any acknowledged output.
    pub fn ensure_space(&self) -> Result<(), RemoteError> {
        let directory = self.connection.directory();
        if self.has_space() || (self.free_space()? && self.has_space()) {
            return Ok(());
        }
        Err(RemoteError::new(
            ErrorCode::InsufficientSpace,
            format!(
                "too little space is left at {} to record another operation",
                directory.display()
            ),
        ))
    }

    fn has_space(&self) -> bool {
        rustix::fs::statvfs(self.connection.directory()).map_or(true, |disk| {
            disk.f_bavail.saturating_mul(disk.f_frsize) >= Limits::get().free_bytes
        })
    }

    /// Removes all acknowledged output and says whether there was any.
    pub fn free_space(&self) -> Result<bool, RemoteError> {
        let mut is_freed = false;
        for candidate in self.candidates()? {
            self.close(&candidate.record, candidate.report)?;
            is_freed = true;
        }
        self.connection.refill_reserve();
        Ok(is_freed)
    }

    /// Acknowledged operations without running processes, the latest acknowledged first.
    fn candidates(&self) -> Result<Vec<Candidate>, RemoteError> {
        let mut candidates = Vec::new();
        for (_, record) in self.records()? {
            // A damaged record stays, and does not keep others from being cleaned up.
            let Ok(Some(acknowledged)) = record.acknowledged() else {
                continue;
            };
            let Ok(report) = self.report(&record) else {
                continue;
            };
            if !is_unfinished(&report) {
                candidates.push(Candidate {
                    record,
                    report,
                    acknowledged_at_ms: acknowledged.at_ms,
                });
            }
        }
        candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.acknowledged_at_ms));
        Ok(candidates)
    }

    /// Removes everything recorded for this connection, unless something may still be running.
    pub fn remove(&self) -> Result<RemoveConnectionReply, RemoteError> {
        for (_, record) in self.records()? {
            self.examine(&record)?;
        }
        let turn = self.connection.turn()?;
        let mut operations = Vec::new();
        let mut unreadable = Vec::new();
        for (_, record) in self.records()? {
            match self.describe(&record) {
                Ok(report) if is_unfinished(&report) => operations.push(report),
                Ok(_) => {}
                Err(error) => {
                    // Nothing more can be learned from it, so it only must not be in use.
                    let operation = self.unreadable(&record, error)?;
                    if operation.processes != RemoteProcesses::None {
                        unreadable.push(operation);
                    }
                }
            }
        }
        if !(operations.is_empty() && unreadable.is_empty()) {
            return Ok(RemoveConnectionReply::StillRunning {
                operations,
                unreadable,
            });
        }
        self.connection.remove(turn)?;
        // Requests that wait for a command find out that there is none any more.
        self.wake();
        Ok(RemoveConnectionReply::Removed)
    }
}

/// Space the files of a record take on the disk.
fn used_bytes(record: &Record) -> u64 {
    let files = fs::read_dir(&record.directory).into_iter().flatten();
    files
        .flatten()
        .filter_map(|file| file.metadata().ok())
        .map(|metadata| metadata.blocks() * 512)
        .sum()
}
