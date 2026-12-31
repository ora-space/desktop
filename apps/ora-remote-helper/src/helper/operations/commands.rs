//! Starting, waiting for and stopping commands.

use crate::helper::command::launch::{Launch, has_valid_command, has_valid_environment, launch};
use crate::helper::command::shell::Environment;
use crate::helper::error::{invalid, io_failure};
use crate::helper::fault;
use crate::helper::operations::output::{self, Name};
use crate::helper::operations::record::{Effect, Started};
use crate::helper::operations::report::mark_scope;
use crate::helper::operations::{Described, Found, Operations, Record, Registration};
use crate::helper::processes::signal;
use crate::helper::stop::Cancellation;
use ora_remote_protocol::limits::{OUTPUT_CHUNK_MAX_BYTES, WAIT_MAX};
use ora_remote_protocol::{
    CommandProgress, ErrorCode, OperationOutcome, OperationReport, OperationState,
    OperationSubject, OutputChunk, ProcessRef, RemoteError, RemoteProcesses, StartCommand,
    StopCommand, StopReply, WaitCommand,
};
use rustix::process::Signal;
use std::io;
use std::time::{Duration, Instant};

/// Pause while the end of processes is awaited that no supervisor reports.
const STOP_INTERVAL: Duration = Duration::from_millis(100);

impl Operations {
    /// Registers and starts a command. The same request again only reports the first one.
    pub fn start_command(&self, request: &StartCommand) -> Result<OperationReport, RemoteError> {
        request
            .mode
            .timeout()
            .map_err(|error| invalid(error.to_string()))?;
        if !has_valid_command(request) {
            return Err(invalid("the command is empty or holds a NUL character"));
        }
        if !has_valid_environment(request) {
            return Err(invalid("a variable has no valid name or value"));
        }
        let subject = OperationSubject::Command {
            command: request.command.clone(),
            directory: request.directory.clone(),
            mode: request.mode,
        };
        let mut specification = self.specify(&request.operation, subject, request)?;
        // Asked for before the turn, because login scripts may take long.
        let environment = self.environment();
        fault::point("command-specified");
        let record = match self.register(&mut specification)? {
            Registration::New(record) => record,
            Registration::Known(report) => return Ok(*report),
        };
        fault::point("command-registered");
        if let Err(error) = self.launch(&record, environment, request) {
            // A supervisor that gave up may have recorded a better reason, which then stays. If
            // this cannot be recorded, the operation stays open and is settled later.
            let _ = record.finish(OperationOutcome::NotExecuted(error));
            let _ = record.set_over();
        }
        fault::point("command-launched");
        self.follow(&request.operation, &record);
        Ok(self.report_registered(specification, &record))
    }

    /// Marks a command as started and hands it to a supervisor, in one turn. An error means that
    /// it did not run and never will.
    fn launch(
        &self,
        record: &Record,
        environment: &Environment,
        request: &StartCommand,
    ) -> Result<(), RemoteError> {
        let _turn = self.connection.turn()?;
        let failed = |error: io::Error| io_failure(record.directory.display(), &error);
        if record.is_stop_requested().map_err(failed)? {
            return Err(RemoteError::new(
                ErrorCode::Stopped,
                "stopped before the command was started",
            ));
        }
        let mark = self.mark(&request.operation);
        Started::now(Effect::Command { mark: mark.clone() })
            .and_then(|started| record.start(&started))
            .map_err(failed)?;
        fault::point("command-started");
        match launch(&record.directory, &mark, environment, request).map_err(failed)? {
            Launch::Supervised => Ok(()),
            Launch::Failed => Err(RemoteError::new(
                ErrorCode::Io,
                "the supervisor ended before the command was started",
            )),
        }
    }

    /// Waits for the result of a command and returns output meanwhile.
    pub fn wait_command(
        &self,
        request: &WaitCommand,
        cancellation: &Cancellation,
    ) -> Result<CommandProgress, RemoteError> {
        let deadline = Instant::now() + Duration::from_millis(request.wait_ms).min(WAIT_MAX);
        self.with(&request.operation, |found| {
            let record = match found {
                Found::Open(record) => record,
                Found::Closed(closed) => {
                    return Ok(CommandProgress {
                        report: expect_command(closed.report.clone())?,
                        stdout: OutputChunk::Removed,
                        stderr: OutputChunk::Removed,
                    });
                }
            };
            let report = loop {
                let seen = self.watch.changes();
                let report = expect_command(self.report(record)?)?;
                if matches!(report.state, OperationState::Finished { .. })
                    || Instant::now() >= deadline
                {
                    break report;
                }
                self.watch.wait(seen, deadline);
                cancellation.check()?;
            };
            let max_bytes = request.max_bytes.min(OUTPUT_CHUNK_MAX_BYTES);
            let read = |name, from| {
                let base = record.output(name);
                output::read(&base, from, max_bytes)
                    .map_err(|error| io_failure(base.display(), &error))
            };
            let progress = CommandProgress {
                stdout: read(Name::Stdout, request.stdout)?,
                stderr: read(Name::Stderr, request.stderr)?,
                report,
            };
            // Output that was removed meanwhile must not pass for none.
            record.specification()?;
            Ok(progress)
        })
    }

    /// Ends a command or what it left behind, and waits for it.
    pub fn stop_command(&self, request: &StopCommand) -> Result<StopReply, RemoteError> {
        let deadline = Instant::now() + Duration::from_millis(request.wait_ms).min(WAIT_MAX);
        self.with(&request.operation, |found| match found {
            Found::Open(record) => self.stop_recorded(record, request, deadline),
            Found::Closed(closed) => {
                let report = expect_command(closed.report.clone())?;
                Ok(StopReply::Known(Box::new(report)))
            }
        })
    }

    fn stop_recorded(
        &self,
        record: &Record,
        request: &StopCommand,
        deadline: Instant,
    ) -> Result<StopReply, RemoteError> {
        let is_readable = match self.examine(record)? {
            Described::Known(report) => expect_command(*report).map(|_| true)?,
            Described::Unreadable(_) => false,
        };
        {
            // In a turn, so that the command is either seen as stopped before it starts or
            // already has a supervisor that can be told.
            let _turn = self.connection.turn()?;
            if !record.is_over()
                && let Err(error) = record.request_stop()
                // Such a record may not take the note either. The processes can be told anyway.
                && is_readable
            {
                return Err(io_failure(record.directory.display(), &error));
            }
        }
        loop {
            let seen = self.watch.changes();
            self.stop_processes(record, &request.also)?;
            let described = self.examine(record)?;
            if !described.is_unfinished() || Instant::now() >= deadline {
                return Ok(described.into());
            }
            let is_announced = match &described {
                Described::Known(report) => {
                    !matches!(report.processes, RemoteProcesses::Unsupervised(_))
                }
                Described::Unreadable(_) => false,
            };
            let next = if is_announced {
                deadline
            } else {
                Instant::now() + STOP_INTERVAL
            };
            self.watch.wait(seen, deadline.min(next));
        }
    }

    /// Tells the supervisor to stop its command. Without one, ends what certainly belongs to the
    /// command and what the user picked from the rest.
    fn stop_processes(&self, record: &Record, also: &[ProcessRef]) -> Result<(), RemoteError> {
        let failed = |error: io::Error| io_failure("/proc", &error);
        let Some(started) = self.start_of(record)? else {
            return Ok(());
        };
        if record.is_over() {
            return Ok(());
        }
        if record.has_supervisor().map_err(failed)? {
            return match record.living_supervisor().map_err(failed)? {
                Some(supervisor) => signal(supervisor, Signal::USR1).map_err(failed),
                None => Ok(()),
            };
        }
        if let Some(scope) = mark_scope(&started).map_err(failed)? {
            scope.kill().map_err(failed)?;
        }
        // Only what is still listed for this command: the list the user chose from may be old.
        let processes = match self.examine(record)? {
            Described::Known(report) => report.processes,
            Described::Unreadable(operation) => operation.processes,
        };
        if let RemoteProcesses::Unsupervised(listed) = processes {
            for process in listed
                .iter()
                .filter(|listed| also.contains(&listed.process))
            {
                signal(process.process, Signal::KILL).map_err(failed)?;
            }
        }
        Ok(())
    }
}

/// Refuses to treat a write like a command.
fn expect_command(report: OperationReport) -> Result<OperationReport, RemoteError> {
    match report.subject {
        OperationSubject::Command { .. } => Ok(report),
        _ => Err(invalid(format!(
            "operation {} is not a command",
            report.operation
        ))),
    }
}
