//! Deciding, once and for good, how an interrupted operation ended.

use crate::helper::error::io_failure;
use crate::helper::files::digest_of;
use crate::helper::operations::record::Effect;
use crate::helper::operations::{Operations, Record, StartedChange};
use ora_remote_protocol::{ErrorCode, OperationOutcome, RemoteError, WriteReceipt};
use std::fs;

/// How far an operation came whose outcome nobody will record any more.
enum Interruption {
    BeforeStart,
    Change(StartedChange),
    /// The supervisor is gone, or never came to be.
    Command,
}

impl Operations {
    /// Records the outcome of an operation that was interrupted. Others are left alone.
    pub fn settle(&self, record: &Record) -> Result<(), RemoteError> {
        if self.interruption(record)?.is_none() {
            return Ok(());
        }
        // Something that is just being started or replaced looks the same, but only while it has
        // the turn.
        let _turn = self.connection.turn()?;
        let Some(interruption) = self.interruption(record)? else {
            return Ok(());
        };
        let outcome = match &interruption {
            Interruption::BeforeStart => OperationOutcome::NotExecuted(RemoteError::new(
                ErrorCode::Superseded,
                "the login ended before the operation was started",
            )),
            Interruption::Change(change) => judge(change),
            Interruption::Command => OperationOutcome::Unknown {
                detail: "the supervisor ended without recording an outcome; the command may have \
                         run in part"
                    .to_owned(),
            },
        };
        if !matches!(interruption, Interruption::Command)
            // Without this name the temporary file stays, which harms nobody.
            && let Ok(Some(staged)) = record.staged()
        {
            // Nobody is left who could still use the new content.
            let _ = fs::remove_file(staged);
        }
        record
            .finish(outcome)
            .map_err(|error| io_failure(record.directory.display(), &error))
    }

    /// Tells whether an operation was interrupted; `None` when it is finished or still going on.
    fn interruption(&self, record: &Record) -> Result<Option<Interruption>, RemoteError> {
        let Some(started) = record.started()? else {
            let is_ours = record.specification()?.epoch == self.connection.epoch();
            let is_open = !is_ours && record.finished()?.is_none();
            return Ok(is_open.then_some(Interruption::BeforeStart));
        };
        // In this order: a supervisor records the outcome before it lets go of its guard.
        let interruption = match started.effect {
            Effect::Change(change) => Interruption::Change(change),
            Effect::Command { .. } if record.is_supervised()? => return Ok(None),
            Effect::Command { .. } => Interruption::Command,
        };
        Ok(record.finished()?.is_none().then_some(interruption))
    }
}

/// Tells from the file whether a started change was made. This is safe because nobody can make
/// it any more: what the file holds is what the report says, whoever wrote it.
fn judge(change: &StartedChange) -> OperationOutcome {
    let unknown = |detail: String| OperationOutcome::Unknown { detail };
    match digest_of(&change.real_path) {
        Ok(found) if found == change.before => OperationOutcome::NotExecuted(RemoteError::new(
            ErrorCode::Superseded,
            "interrupted before the file was changed",
        )),
        Ok(Some(found)) if found == change.after => OperationOutcome::Written(WriteReceipt {
            real_path: change.real_path.clone(),
            outside_project: change.outside_project,
            created: change.before.is_none(),
            sha256: found,
            change: None,
        }),
        Ok(_) => unknown(format!(
            "interrupted while {} was being changed; it now holds something else",
            change.real_path
        )),
        Err(error) => unknown(format!(
            "interrupted while a file was being changed, and it cannot be checked: {error}"
        )),
    }
}
