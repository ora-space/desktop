//! Asking another program something without ever waiting for it for long.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process_group};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// An answer longer than this is not one.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// Runs a program until `complete` accepts what it printed or it closed its output, and returns
/// the output. The program and what it started in its process group are ended in any case.
pub fn ask(
    command: &mut Command,
    patience: Duration,
    complete: impl Fn(&[u8]) -> bool,
) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + patience;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no output to read"));
    let answer = output.and_then(|output| {
        let mut answer = Vec::new();
        let mut buffer = [0; 16 * 1024];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let left = Timespec::try_from(left).map_err(io::Error::other)?;
            let mut wait = [PollFd::new(&output, PollFlags::IN)];
            match poll(&mut wait, Some(&left)) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
            let count = rustix::io::read(&output, &mut buffer)?;
            answer.extend_from_slice(&buffer[..count]);
            if count == 0 || complete(&answer) {
                return Ok(answer);
            }
            if answer.len() > MAX_ANSWER_BYTES {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    });
    if let Some(group) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(group, Signal::KILL);
    }
    child.wait()?;
    answer
}
