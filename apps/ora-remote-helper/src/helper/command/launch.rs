//! Starting the supervisor of a command.

use crate::helper::command::shell::Environment;
use crate::helper::command::{MARK, SUPERVISE};
use ora_remote_protocol::StartCommand;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// Time for a supervisor to take its guard. It only needs a few file operations.
const PATIENCE: Duration = Duration::from_secs(5);

/// Whether the supervisor took over the command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Launch {
    /// It holds its guard and runs the command.
    Supervised,
    /// It ended before, and will never run the command.
    Failed,
}

/// Starts the supervisor and waits until it holds its guard. An error means that no supervisor
/// exists. The caller holds the connection's turn meanwhile.
pub fn launch(
    directory: &Path,
    environment: &Environment,
    request: &StartCommand,
) -> io::Result<Launch> {
    // The file of this program may have been replaced by an upload; this name still leads to it.
    let mut supervisor = Command::new("/proc/self/exe")
        .arg(SUPERVISE)
        .arg(directory)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .envs(&request.environment)
        .env(MARK, request.operation.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = supervisor.stdout.take();
    let is_ready = output.is_some_and(|output| wait_until_ready(output, &mut supervisor));
    // Somebody has to take note of its end, or it would stay a zombie as long as this helper.
    std::thread::spawn(move || supervisor.wait());
    Ok(if is_ready {
        Launch::Supervised
    } else {
        Launch::Failed
    })
}

/// Waits for the byte the supervisor sends before it runs the command. A supervisor that takes
/// too long is killed, after which the pipe tells for certain whether it got that far.
fn wait_until_ready(mut output: ChildStdout, supervisor: &mut Child) -> bool {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut wait = [PollFd::new(&output, PollFlags::IN)];
        let arrived = Timespec::try_from(left)
            .map_err(io::Error::other)
            .and_then(|left| poll(&mut wait, Some(&left)).map_err(io::Error::from));
        match arrived {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Ok(count) if count > 0 => break,
            _ => {
                let _ = supervisor.kill();
                break;
            }
        }
    }
    matches!(output.read(&mut [0]), Ok(1))
}

/// Refuses variables that cannot be passed to a program.
pub fn has_valid_environment(request: &StartCommand) -> bool {
    request.environment.iter().all(|(name, value)| {
        !name.is_empty() && !name.contains(['=', '\0']) && !value.contains('\0')
    })
}

/// Whether the text can be an argument of a program.
pub fn has_valid_command(request: &StartCommand) -> bool {
    !request.command.contains('\0') && !request.command.trim().is_empty()
}
