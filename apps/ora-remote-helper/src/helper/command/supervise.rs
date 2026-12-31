//! Setting up a supervisor. Its command runs only after the starting helper has been told that
//! the supervisor holds its guard, so a helper that takes over never sees a command that is about
//! to run without one.

use crate::helper::command::signals::Signals;
use crate::helper::command::supervision::Supervision;
use crate::helper::error::io_failure;
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::locks::wait_for;
use crate::helper::operations::output::{Name, Writer};
use crate::helper::operations::{GUARD, Record};
use crate::helper::processes::identify;
use ora_remote_protocol::{ErrorCode, OperationOutcome, RemoteError};
use rustix::process::{getpid, set_child_subreaper, setsid};
use std::error::Error;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

/// A helper that only looks at the guard holds it for a moment.
const GUARD_PATIENCE: Duration = Duration::from_secs(3);

/// Runs the command of one operation and stays until nothing of it is left.
pub fn supervise(directory: PathBuf) -> Result<(), Box<dyn Error>> {
    let signals = Signals::take_over()?;
    let record = Record { directory };
    // The Linux session is shared with the command and helps to find its processes should this
    // one be killed. It also keeps the end of the login's terminal session away.
    setsid()?;
    std::env::set_current_dir("/")?;
    let _guard = wait_for(&record.path(GUARD), GUARD_PATIENCE)?;
    let supervision = match prepare(&record, signals) {
        Ok(supervision) => supervision,
        Err(error) => {
            record.finish(OperationOutcome::NotExecuted(error))?;
            return Ok(());
        }
    };
    fault::point("supervisor-guarded");
    if announce().is_err() {
        // Whoever takes over may already have judged this operation; the first outcome stays.
        record.finish(OperationOutcome::NotExecuted(RemoteError::new(
            ErrorCode::Io,
            "the helper ended before the command was started",
        )))?;
        return Ok(());
    }
    fault::point("supervisor-announced");
    supervision.run()?;
    Ok(())
}

/// Does everything that can fail before the command exists.
fn prepare(record: &Record, signals: Signals) -> Result<Supervision, RemoteError> {
    let failed = |error: io::Error| io_failure(record.directory.display(), &error);
    set_child_subreaper(Some(getpid())).map_err(|error| failed(error.into()))?;
    let specification = record.specification()?;
    let side = Limits::get().output_side_bytes;
    let create = |name| Writer::create(&record.output(name), side).map_err(failed);
    let outputs = [create(Name::Stdout)?, create(Name::Stderr)?];
    let identity = identify(std::process::id())
        .ok_or_else(|| failed(io::Error::other("cannot read this process in /proc")))?;
    record.set_supervisor(identity).map_err(failed)?;
    Supervision::new(record.clone(), specification, signals, outputs)
}

/// Tells the starting helper that the guard is held, then lets go of the pipe to it.
fn announce() -> io::Result<()> {
    let mut stdout = io::stdout();
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    let nowhere = OpenOptions::new().write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdout(&nowhere)?;
    Ok(())
}
