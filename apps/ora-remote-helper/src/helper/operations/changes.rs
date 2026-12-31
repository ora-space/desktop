//! Recorded edits and writes.

use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::files::{Change, Staged};
use crate::helper::operations::record::{Effect, Started};
use crate::helper::operations::{Operations, Record, Registration};
use ora_remote_protocol::{
    EditFile, ErrorCode, OperationId, OperationOutcome, OperationReport, OperationSubject,
    RemoteError, WriteFile,
};
use serde::Serialize;

impl Operations {
    pub fn edit_file(&self, request: &EditFile) -> Result<OperationReport, RemoteError> {
        let subject = OperationSubject::Edit {
            path: request.path.clone(),
        };
        self.change(&request.operation, subject, request, &Change::from(request))
    }

    pub fn write_file(&self, request: &WriteFile) -> Result<OperationReport, RemoteError> {
        let subject = OperationSubject::Write {
            path: request.path.clone(),
        };
        self.change(&request.operation, subject, request, &Change::from(request))
    }

    /// Registers and makes a change. The same request again only reports the first one.
    fn change(
        &self,
        operation: &OperationId,
        subject: OperationSubject,
        request: &impl Serialize,
        change: &Change<'_>,
    ) -> Result<OperationReport, RemoteError> {
        change.validate()?;
        let mut specification = self.specify(operation, subject, request)?;
        let record = match self.register(&mut specification)? {
            Registration::New(record) => record,
            Registration::Known(report) => return Ok(*report),
        };
        fault::point("change-registered");
        if let Err(error) = self.make_change(&record, change) {
            // If this cannot be recorded, the operation stays open and is settled later.
            let _ = record.finish(OperationOutcome::NotExecuted(error));
        }
        fault::point("change-finished");
        Ok(self.report_registered(specification, &record))
    }

    /// Makes a registered change; an error means that nothing was changed. Everything slow
    /// happens before the turn, and everything from the start to the outcome within it.
    fn make_change(&self, record: &Record, change: &Change<'_>) -> Result<(), RemoteError> {
        let staged = match Staged::prepare(record, change) {
            Err(error) if error.code == ErrorCode::InsufficientSpace && self.free_space()? => {
                Staged::prepare(record, change)
            }
            staged => staged,
        }?;
        let _turn = self.connection.turn()?;
        Started::now(Effect::Change(staged.plan()))
            .and_then(|started| record.start(&started))
            .map_err(|error| io_failure(record.directory.display(), &error))?;
        fault::point("change-started");
        let outcome = match staged.replace() {
            Ok(receipt) => OperationOutcome::Written(receipt),
            Err(error) => OperationOutcome::NotExecuted(error),
        };
        // Without a recorded outcome, the content of the file tells it.
        let _ = record.finish(outcome);
        Ok(())
    }
}
