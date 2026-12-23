//! Starting, waiting for and stopping commands.

use crate::helper::clock::{boot_id, now_ms};
use crate::helper::command::launch::{Launch, has_valid_command, has_valid_environment, launch};
use crate::helper::command::shell::Environment;
use crate::helper::error::{invalid, io_failure};
use crate::helper::fault;
use crate::helper::operations::output::{self, Name};
use crate::helper::operations::report::mark_scope;
use crate::helper::operations::{Operations, Record, Specification, Started};
use crate::helper::processes::signal;
use crate::helper::stop::Cancellation;
use ora_remote_protocol::limits::{OUTPUT_CHUNK_MAX_BYTES, WAIT_MAX};
use ora_remote_protocol::{
    CommandProgress, ErrorCode, OperationId, OperationOutcome, OperationReport, OperationState,
    OperationSubject, ProcessRef, RemoteError, RemoteProcesses, Sha256Digest, StartCommand,
    StopCommand, WaitCommand,
};
use ora_utils::process::linux_boot_ticks;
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
        let content = serde_json::to_vec(request).map_err(|error| invalid(error.to_string()))?;
        let specification = Specification {
            operation: request.operation.clone(),
            subject: OperationSubject::Command {
                command: request.command.clone(),
                directory: request.directory.clone(),
                mode: request.mode,
            },
            request: Sha256Digest::of(&content),
            epoch: self.connection.epoch(),
            registered_at_ms: now_ms(),
        };
        // Asked for before the turn, because login scripts may take long.
        let environment = self.environment();
        let (record, is_new) = self.register(&specification)?;
        if is_new {
            fault::point("command-registered");
            self.launch(&record, environment, request)?;
            self.follow(&request.operation, &record);
        }
        self.report(&record)
    }

    /// Registers an operation, or finds the one registered by the same request before.
    fn register(&self, specification: &Specification) -> Result<(Record, bool), RemoteError> {
        let operations = self.connection.operations();
        let _turn = self.connection.turn()?;
        if let Some(record) = Record::find(&operations, &specification.operation)? {
            if record.specification()?.request != specification.request {
                return Err(RemoteError::new(
                    ErrorCode::OperationConflict,
                    format!(
                        "operation {} was registered with other content",
                        specification.operation
                    ),
                ));
            }
            return Ok((record, false));
        }
        let record = Record::register(&operations, specification)
            .map_err(|error| io_failure(operations.display(), &error))?;
        Ok((record, true))
    }

    /// Marks a command as started and hands it to a supervisor, in one turn.
    fn launch(
        &self,
        record: &Record,
        environment: &Environment,
        request: &StartCommand,
    ) -> Result<(), RemoteError> {
        let _turn = self.connection.turn()?;
        let failed = |error: io::Error| io_failure(record.directory.display(), &error);
        let refused = if record.is_stop_requested() {
            Some(RemoteError::new(
                ErrorCode::Stopped,
                "stopped before the command was started",
            ))
        } else {
            let started = linux_boot_ticks().and_then(|ticks| {
                Ok(Started {
                    at_ms: now_ms(),
                    boot: boot_id()?,
                    ticks,
                })
            });
            let started = started.and_then(|started| record.start(&started));
            fault::point("command-started");
            match started.and_then(|()| launch(&record.directory, environment, request)) {
                Ok(Launch::Supervised) => None,
                Ok(Launch::Failed) => Some(RemoteError::new(
                    ErrorCode::Io,
                    "the supervisor ended before the command was started",
                )),
                Err(error) => Some(failed(error)),
            }
        };
        fault::point("command-launched");
        match refused {
            // A supervisor that gave up may have recorded a better reason, which then stays.
            Some(error) => record
                .finish(OperationOutcome::NotExecuted(error))
                .and_then(|()| record.set_over())
                .map_err(failed),
            None => Ok(()),
        }
    }

    /// Waits for the result of a command and returns output meanwhile.
    pub fn wait_command(
        &self,
        request: &WaitCommand,
        cancellation: &Cancellation,
    ) -> Result<CommandProgress, RemoteError> {
        let record = self.expect_command(&request.operation)?;
        let deadline = Instant::now() + Duration::from_millis(request.wait_ms).min(WAIT_MAX);
        let report = loop {
            let seen = self.watch.changes();
            let report = self.report(&record)?;
            if matches!(report.state, OperationState::Finished { .. }) || Instant::now() >= deadline
            {
                break report;
            }
            self.watch.wait(seen, deadline);
            cancellation.check()?;
        };
        let max_bytes = request.max_bytes.min(OUTPUT_CHUNK_MAX_BYTES);
        let read = |name, from| {
            let base = record.output(name);
            output::read(&base, from, max_bytes).map_err(|error| io_failure(base.display(), &error))
        };
        Ok(CommandProgress {
            report,
            stdout: read(Name::Stdout, request.stdout)?,
            stderr: read(Name::Stderr, request.stderr)?,
        })
    }

    /// Ends a command or what it left behind, and waits for it.
    pub fn stop_command(&self, request: &StopCommand) -> Result<OperationReport, RemoteError> {
        let record = self.expect_command(&request.operation)?;
        let deadline = Instant::now() + Duration::from_millis(request.wait_ms).min(WAIT_MAX);
        {
            // In a turn, so that the command is either seen as stopped before it starts or
            // already has a supervisor that can be told.
            let _turn = self.connection.turn()?;
            if !record.is_over() {
                record
                    .request_stop()
                    .map_err(|error| io_failure(record.directory.display(), &error))?;
            }
        }
        loop {
            let seen = self.watch.changes();
            self.stop_processes(&record, &request.also)?;
            let report = self.report(&record)?;
            let is_done = matches!(report.state, OperationState::Finished { .. })
                && report.processes == RemoteProcesses::None;
            if is_done || Instant::now() >= deadline {
                return Ok(report);
            }
            let next = match report.processes {
                RemoteProcesses::Unsupervised(_) => Instant::now() + STOP_INTERVAL,
                _ => deadline,
            };
            self.watch.wait(seen, deadline.min(next));
        }
    }

    /// Tells the supervisor to stop its command. Without one, ends what certainly belongs to the
    /// command and what the user picked from the rest.
    fn stop_processes(&self, record: &Record, also: &[ProcessRef]) -> Result<(), RemoteError> {
        let failed = |error: io::Error| io_failure("/proc", &error);
        let Some(started) = record.started()? else {
            return Ok(());
        };
        if record.is_over() {
            return Ok(());
        }
        if record.is_supervised()? {
            return match record.supervisor()? {
                Some(supervisor) => signal(supervisor, Signal::USR1).map_err(failed),
                None => Ok(()),
            };
        }
        if let Some(scope) = mark_scope(record, &started).map_err(failed)? {
            scope.kill().map_err(failed)?;
        }
        // Only what is still listed for this command: the list the user chose from may be old.
        if let RemoteProcesses::Unsupervised(listed) = self.report(record)?.processes {
            for process in listed
                .iter()
                .filter(|listed| also.contains(&listed.process))
            {
                signal(process.process, Signal::KILL).map_err(failed)?;
            }
        }
        Ok(())
    }

    /// The record of a command.
    fn expect_command(&self, id: &OperationId) -> Result<Record, RemoteError> {
        let record = self.expect(id)?;
        match record.specification()?.subject {
            OperationSubject::Command { .. } => Ok(record),
            _ => Err(invalid(format!("operation {id} is not a command"))),
        }
    }
}
