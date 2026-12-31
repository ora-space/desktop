//! The life of one command: its output, its time limits, its end, and the processes it leaves
//! behind. One thread waits for events; nothing is polled while the command is idle.

mod ending;
mod result;

use crate::helper::clock::Moment;
use crate::helper::command::shell;
use crate::helper::command::signals::{Received, Signals};
use crate::helper::connection::LAST_ONLINE;
use crate::helper::durable::read_json;
use crate::helper::error::{invalid, io_failure};
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::operations::output::Writer;
use crate::helper::operations::{Record, Specification};
use ending::Ending;
use ora_remote_protocol::{EndStatus, OperationOutcome, OperationSubject, RemoteError, StopReason};
use result::ReservedResult;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitOptions, wait};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Most output taken before other events get their turn.
const OUTPUT_TURN_BYTES: usize = 64 * 1024;
/// Most output taken after the command's own process ended, before its result is recorded. A pipe
/// holds less than this, so it covers everything printed until then.
const FINAL_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// A server that ends a login signals the command and its supervisor one after the other. When
/// the command was killed by a signal, its result waits this long for the supervisor's own.
const ATTRIBUTION: Duration = Duration::from_millis(300);

/// Everything the supervisor knows about its command.
pub struct Supervision {
    record: Record,
    specification: Specification,
    signals: Signals,
    outputs: [Output; 2],
    result: ReservedResult,
    /// The command's own process; `None` before it is started.
    main: Option<Pid>,
    /// Set when the command's own process ended, until the outcome is recorded.
    ended: Option<Ended>,
    is_recorded: bool,
    ending: Option<Ending>,
    timeout: Option<Instant>,
    /// When to look again whether the connection was used.
    unused: Instant,
}

/// How the command's own process ended, and when that is recorded at the latest.
struct Ended {
    status: EndStatus,
    /// Why it was being ended at that moment.
    reason: Option<StopReason>,
    record_at: Instant,
}

/// One output stream; the pipe is gone once every process closed it.
struct Output {
    pipe: Option<OwnedFd>,
    writer: Writer,
}

impl Supervision {
    pub fn new(
        record: Record,
        specification: Specification,
        signals: Signals,
        writers: [Writer; 2],
    ) -> Result<Self, RemoteError> {
        let result = ReservedResult::reserve(&record)
            .map_err(|error| io_failure(record.directory.display(), &error))?;
        Ok(Self {
            unused: Instant::now() + Limits::get().unused_command(),
            record,
            specification,
            signals,
            outputs: writers.map(|writer| Output { pipe: None, writer }),
            result,
            main: None,
            ended: None,
            is_recorded: false,
            ending: None,
            timeout: None,
        })
    }

    /// Runs the command and returns when none of its processes is left.
    pub fn run(mut self) -> io::Result<()> {
        if let Err(error) = self.start() {
            let _ = self.record.set_over();
            return self.result.record(OperationOutcome::NotExecuted(error));
        }
        fault::point("command-running");
        // A stop requested before this process could be signalled is found here.
        if self.record.is_stop_requested().unwrap_or(false) {
            self.end(StopReason::Requested);
        }
        let mut received = Received::default();
        loop {
            // The server's signal is looked at first: the command may have got it earlier, and
            // must not be taken for one that ended by itself.
            if received.server {
                self.end(StopReason::Server);
            }
            let children_left = self.reap()?;
            // The helper only signals to have the command stopped. It cannot leave its note in a
            // directory that nobody can read, and that must not keep the command running.
            if received.look && self.record.is_stop_requested().unwrap_or(true) {
                self.end(StopReason::Requested);
            }
            let now = Instant::now();
            if self.timeout.is_some_and(|timeout| now >= timeout) {
                self.timeout = None;
                self.end(StopReason::TimedOut);
            }
            if now >= self.unused {
                self.check_unused();
            }
            if !children_left {
                // Without this mark a helper finds out by looking for processes.
                let _ = self.record.set_over();
            }
            let is_due = |ended: &Ended| ended.record_at <= now || self.ending.is_some();
            if !self.is_recorded && self.ended.as_ref().is_some_and(is_due) {
                self.record_end();
            }
            if !children_left && self.is_recorded {
                return Ok(());
            }
            if let Some(ending) = &mut self.ending {
                ending.proceed(now)?;
            }
            received = self.wait_for_event()?;
        }
    }

    /// Starts the command's own process.
    fn start(&mut self) -> Result<(), RemoteError> {
        let OperationSubject::Command {
            command,
            directory,
            mode,
        } = &self.specification.subject
        else {
            return Err(invalid("the operation is not a command"));
        };
        let timeout = mode.timeout().map_err(|error| invalid(error.to_string()))?;
        // Checked apart, because a failed start does not say whether the shell or this is missing.
        std::fs::read_dir(directory.as_str())
            .map(drop)
            .or_else(|error| match error.kind() {
                // Entering a directory does not need the right to list it.
                io::ErrorKind::PermissionDenied => Ok(()),
                _ => Err(error),
            })
            .map_err(|error| io_failure(directory, &error))?;
        let shell = shell::for_commands();
        let mut process = Command::new(&shell);
        process
            .arg("-c")
            .arg(command)
            .current_dir(directory.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A command that signals its own process group must not hit the supervisor.
            .process_group(0);
        Signals::restore_in(&mut process);
        let failed = |error: io::Error| {
            io_failure(
                format!("starting {} in {directory}", shell.display()),
                &error,
            )
        };
        let mut child = process.spawn().map_err(failed)?;
        self.main = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
        let pipes = [
            child.stdout.take().map(OwnedFd::from),
            child.stderr.take().map(OwnedFd::from),
        ];
        for (output, pipe) in self.outputs.iter_mut().zip(pipes) {
            if let Some(pipe) = &pipe {
                // Without this a pipe could only be emptied by waiting for more. It cannot fail
                // for a pipe, and the command does run by now.
                let _ = rustix::io::ioctl_fionbio(pipe, true);
            }
            output.pipe = pipe;
        }
        self.timeout = timeout.map(|timeout| Instant::now() + timeout);
        Ok(())
    }

    /// Takes note of ended processes and says whether any is left. Everything the command started
    /// is a child of this process by the time its own parent ended.
    fn reap(&mut self) -> io::Result<bool> {
        loop {
            match wait(WaitOptions::NOHANG) {
                Ok(Some((pid, status))) if Some(pid) == self.main => {
                    let status = match (status.exit_status(), status.terminating_signal()) {
                        (Some(code), _) => EndStatus::Code(code),
                        (None, Some(signal)) => EndStatus::Signal(signal),
                        // Stopped or continued, which is not asked for.
                        (None, None) => continue,
                    };
                    let wait = if may_be_the_server(status) {
                        ATTRIBUTION
                    } else {
                        Duration::ZERO
                    };
                    // The limit does not apply to what the command left behind, and a time that
                    // has passed would keep this process from sleeping.
                    self.timeout = None;
                    self.ended = Some(Ended {
                        status,
                        reason: self.ending.as_ref().map(|ending| ending.reason),
                        record_at: Instant::now() + wait,
                    });
                }
                Ok(Some(_)) => {}
                Ok(None) => return Ok(true),
                Err(Errno::CHILD) => return Ok(false),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Begins to end everything that still runs. The first reason stays, unless the server is in
    /// a hurry.
    fn end(&mut self, reason: StopReason) {
        let limits = Limits::get();
        match (&mut self.ending, reason) {
            (None, StopReason::Server) => {
                self.ending = Some(Ending::begin(reason, limits.server_termination()));
            }
            (None, _) => self.ending = Some(Ending::begin(reason, limits.termination())),
            (Some(ending), StopReason::Server) => ending.hurry(limits.server_termination()),
            (Some(_), _) => {}
        }
    }

    /// Ends the command if nobody logged in for the allowed time, or looks again when that time
    /// would be over.
    fn check_unused(&mut self) {
        let allowed = Limits::get().unused_command();
        let connection = self
            .record
            .directory
            .parent()
            .and_then(|path| path.parent());
        let last_online: Option<Moment> = connection
            .and_then(|connection| read_json(&connection.join(LAST_ONLINE)).ok())
            .flatten();
        // Without a readable time the age counts from now, since ending a command is not undone.
        let age = last_online
            .and_then(|last_online| last_online.age().ok())
            .unwrap_or_default();
        if age >= allowed {
            self.end(StopReason::ConnectionUnused);
        }
        let left = allowed.saturating_sub(age);
        self.unused = Instant::now() + if left.is_zero() { allowed } else { left };
    }

    /// Records the outcome of the command together with everything it printed until now. When
    /// that fails for good, its processes are still looked after and the outcome stays unknown.
    fn record_end(&mut self) {
        let Some(Ended { status, reason, .. }) = self.ended else {
            return;
        };
        for output in &mut self.outputs {
            output.take(FINAL_OUTPUT_BYTES);
        }
        let ending = self.ending.as_ref().map(|ending| ending.reason);
        let by_server = ending == Some(StopReason::Server) && may_be_the_server(status);
        let outcome = match reason.or(by_server.then_some(StopReason::Server)) {
            Some(reason) => OperationOutcome::Stopped { reason, status },
            None => OperationOutcome::Exited(status),
        };
        fault::point("command-ended");
        if let Err(error) = self.result.record(outcome) {
            eprintln!("ora-remote-helper: cannot record the outcome: {error}");
        }
        self.is_recorded = true;
    }

    /// Sleeps until something happens or is due, and stores output meanwhile.
    fn wait_for_event(&mut self) -> io::Result<Received> {
        let ending = self.ending.as_ref().map(|ending| ending.next_step);
        let recording = self
            .ended
            .as_ref()
            .filter(|_| !self.is_recorded)
            .map(|ended| ended.record_at);
        let due = [Some(self.unused), self.timeout, ending, recording]
            .into_iter()
            .flatten()
            .min();
        let left = due.map(|due| due.saturating_duration_since(Instant::now()));
        let left = left
            .map(Timespec::try_from)
            .transpose()
            .map_err(io::Error::other)?;
        let mut events = vec![PollFd::new(&self.signals, PollFlags::IN)];
        let pipes = self
            .outputs
            .iter()
            .filter_map(|output| output.pipe.as_ref());
        events.extend(pipes.map(|pipe| PollFd::from_borrowed_fd(pipe.as_fd(), PollFlags::IN)));
        match poll(&mut events, left.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        for output in &mut self.outputs {
            output.take(OUTPUT_TURN_BYTES);
        }
        self.signals.take()
    }
}

/// Whether the command ended the way processes end when a server closes a login. Shells report the
/// signal that ended their last program as 128 plus its number.
fn may_be_the_server(status: EndStatus) -> bool {
    let signals = [Signal::HUP, Signal::TERM, Signal::KILL].map(Signal::as_raw);
    match status {
        EndStatus::Signal(signal) => signals.contains(&signal),
        EndStatus::Code(code) => signals.contains(&(code - 128)),
    }
}

impl Output {
    /// Stores what is in the pipe, up to about `limit` bytes.
    fn take(&mut self, limit: usize) {
        let mut buffer = [0; OUTPUT_TURN_BYTES];
        let mut taken = 0;
        while let Some(pipe) = &self.pipe
            && taken < limit
        {
            match rustix::io::read(pipe, &mut buffer) {
                Ok(count) if count > 0 => {
                    self.writer.push(&buffer[..count]);
                    taken += count;
                }
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return,
                // Every writer closed it, or it cannot be read any more.
                Ok(_) | Err(_) => self.pipe = None,
            }
        }
    }
}
