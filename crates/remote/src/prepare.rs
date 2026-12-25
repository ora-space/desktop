//! Brings the helper onto the server and starts it, inside the login that is already open.

mod handshake;

use std::time::Duration;

use ora_remote_protocol::{HELPER_BINARY_NAME, HELPER_VERSIONS_DIRECTORY, PRIVATE_DIRECTORY};
use thiserror::Error;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _,
};
use tokio::time::Instant;

pub(crate) use handshake::{HELLO_ID, shake_hands};

use crate::helper_package::HelperPackages;

/// Longest line read from the server at once; login scripts may print without ending a line.
const LONGEST_LINE: u64 = 16 * 1024;
/// How much output of the login scripts is kept for diagnosis.
const KEPT_OUTPUT: usize = 8 * 1024;
/// Piece of the helper that has to leave within [`STALLED_UPLOAD`].
const UPLOAD_PIECE: usize = 64 * 1024;
/// How long an upload may stand still. The whole upload has no limit: slow lines are legitimate.
const STALLED_UPLOAD: Duration = Duration::from_secs(60);

/// The part of the preparation a failure belongs to, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PreparationStep {
    /// Finding out which system the server runs.
    System,
    /// Uploading, checking and starting the helper.
    Helper,
}

/// Why the server's private directory could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageProblem {
    NoSpace,
    NotPermitted,
    Other,
}

/// Why a server Ora is logged in to cannot be used. None of these says anything about the
/// password, the key or the server's identity.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum PreparationFailure {
    #[error("Ora has no helper for {system} on {architecture}")]
    UnsupportedSystem {
        system: String,
        architecture: String,
    },
    /// A login script waits for something or runs for too long.
    #[error("the login scripts of the account did not finish")]
    LoginScriptStuck { output: String },
    #[error("a login script of the account ended the login")]
    LoginScriptEnded { output: String },
    #[error("the server lacks the program {name}")]
    ToolMissing { name: String },
    #[error("Ora's directory on the server cannot be used: {detail}")]
    Storage {
        problem: StorageProblem,
        detail: String,
    },
    #[error("the uploaded helper arrived damaged")]
    Damaged,
    #[error("the server does not run programs from Ora's directory: {detail}")]
    NotExecutable { detail: String },
    #[error("the server cannot lock files in Ora's directory: {detail}")]
    LockFailed { detail: String },
    #[error("the helper does not speak a protocol this Ora knows")]
    Incompatible,
    #[error("the helper could not start: {detail}")]
    HelperFailed { detail: String },
    #[error("the helper was not ready in time")]
    TimedOut,
    /// The network failed on the way. It passes.
    #[error("the connection ended while the server was being prepared: {detail}")]
    Interrupted { detail: String },
    /// The helper of the previous login has not let go yet. It passes.
    #[error("the helper of the previous login is still active")]
    TakeoverBusy,
}

impl PreparationFailure {
    /// The step to mark as failed in a connection test.
    pub fn step(&self) -> PreparationStep {
        match self {
            Self::UnsupportedSystem { .. }
            | Self::LoginScriptStuck { .. }
            | Self::LoginScriptEnded { .. } => PreparationStep::System,
            Self::ToolMissing { .. }
            | Self::Storage { .. }
            | Self::Damaged
            | Self::NotExecutable { .. }
            | Self::LockFailed { .. }
            | Self::Incompatible
            | Self::HelperFailed { .. }
            | Self::TimedOut
            | Self::Interrupted { .. }
            | Self::TakeoverBusy => PreparationStep::Helper,
        }
    }

    /// Whether the same attempt can succeed later without anybody changing anything.
    pub fn is_temporary(&self) -> bool {
        matches!(self, Self::Interrupted { .. } | Self::TakeoverBusy)
    }
}

/// Why the exchange with the server stopped. The end of the stream alone does not tell a broken
/// network from a program that ended; the exit of `ssh` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Halt {
    Failed(PreparationFailure),
    /// The stream ended before the server's shell reached Ora's script.
    EndedInLoginScript {
        output: String,
    },
    EndedAfterwards,
}

impl From<PreparationFailure> for Halt {
    fn from(failure: PreparationFailure) -> Self {
        Self::Failed(failure)
    }
}

/// The time the preparation may still take. Uploading is not counted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Allowance {
    left: Duration,
}

impl Allowance {
    pub(crate) fn new(limit: Duration) -> Self {
        Self { left: limit }
    }

    /// Runs one step and takes its time off; `None` when the time is used up.
    async fn spend<T>(&mut self, step: impl Future<Output = T>) -> Option<T> {
        let started = Instant::now();
        let result = tokio::time::timeout(self.left, step).await.ok();
        self.left = self.left.saturating_sub(started.elapsed());
        result
    }

    fn at_least(&mut self, time: Duration) {
        self.left = self.left.max(time);
    }
}

/// The mark that tells the script's lines from everything the login scripts print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mark(String);

impl Mark {
    pub(crate) fn random() -> Self {
        Self(format!("ora{}", uuid::Uuid::new_v4().simple()))
    }

    /// The command that runs the script under any login shell.
    pub(crate) fn command(&self) -> String {
        let script = include_str!("prepare/bootstrap.sh")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect::<Vec<_>>()
            .join(" ")
            .replace("@MARK@", &self.0)
            .replace("@PRIVATE@", PRIVATE_DIRECTORY)
            .replace("@VERSIONS@", HELPER_VERSIONS_DIRECTORY)
            .replace("@HELPER@", HELPER_BINARY_NAME);
        format!("exec sh -c '{script}'")
    }

    /// The words of a line written by the script.
    fn words<'a>(&self, line: &'a str) -> Option<&'a str> {
        line.strip_prefix(self.0.as_str())?.strip_prefix(' ')
    }
}

/// Follows the script until it is about to become the helper. Returns what the login scripts
/// printed; the next byte of `output` belongs to the helper.
pub(crate) async fn install(
    output: &mut (impl AsyncBufRead + Unpin),
    input: &mut (impl AsyncWrite + Unpin),
    mark: &Mark,
    packages: &HelperPackages,
    allowance: &mut Allowance,
) -> Result<String, Halt> {
    let mut noise = String::new();
    let system = match allowance.spend(next_words(output, mark, &mut noise)).await {
        Some(Some(words)) => words,
        Some(None) => return Err(Halt::EndedInLoginScript { output: noise }),
        None => return Err(PreparationFailure::LoginScriptStuck { output: noise }.into()),
    };
    let mut words = system.split(' ');
    let (_, system, architecture) = (
        words.next(),
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    let Some(package) = packages.for_system(system, architecture) else {
        return Err(PreparationFailure::UnsupportedSystem {
            system: system.to_owned(),
            architecture: architecture.to_owned(),
        }
        .into());
    };
    let wanted = format!(
        "{} {} {}\n",
        package.directory(),
        package.digest(),
        package.program().len()
    );
    // A failed write means the script ended, and its last line says why.
    let _ = input.write_all(wanted.as_bytes()).await;
    let _ = input.flush().await;
    let mut words = allowance
        .spend(next_words(output, mark, &mut noise))
        .await
        .ok_or(PreparationFailure::TimedOut)?
        .ok_or(Halt::EndedAfterwards)?;
    if words == "upload" {
        let answer = next_words(output, mark, &mut noise);
        tokio::pin!(answer);
        // Listening meanwhile matters: a full disk ends the script before everything is sent.
        let early = tokio::select! {
            biased;
            answer = &mut answer => Some(answer),
            sent = send_program(input, package.program()) => {
                sent?;
                None
            }
        };
        let answer = match early {
            Some(answer) => answer,
            None => allowance
                .spend(answer)
                .await
                .ok_or(PreparationFailure::TimedOut)?,
        };
        words = answer.ok_or(Halt::EndedAfterwards)?;
    }
    if words == "ready" {
        Ok(noise)
    } else {
        Err(refusal(&words).into())
    }
}

/// Sends the program. A closed stream is not an error here: the script's answer explains it.
async fn send_program(
    input: &mut (impl AsyncWrite + Unpin),
    program: &[u8],
) -> Result<(), PreparationFailure> {
    let stalled = |_| PreparationFailure::Interrupted {
        detail: "the upload stood still".to_owned(),
    };
    for piece in program.chunks(UPLOAD_PIECE) {
        if tokio::time::timeout(STALLED_UPLOAD, input.write_all(piece))
            .await
            .map_err(stalled)?
            .is_err()
        {
            return Ok(());
        }
    }
    let _ = tokio::time::timeout(STALLED_UPLOAD, input.flush())
        .await
        .map_err(stalled)?;
    Ok(())
}

/// Reads up to the next line of the script and collects everything else. `None` at the end of the
/// stream.
async fn next_words(
    output: &mut (impl AsyncBufRead + Unpin),
    mark: &Mark,
    noise: &mut String,
) -> Option<String> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut *output)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut line)
            .await;
        if !matches!(read, Ok(length) if length > 0) {
            return None;
        }
        let text = String::from_utf8_lossy(&line);
        if let Some(words) = mark.words(text.trim_end()) {
            return Some(words.to_owned());
        }
        if !text.trim().is_empty() && noise.len() + text.len() <= KEPT_OUTPUT {
            noise.push_str(&text);
        }
    }
}

/// Explains a `fail` line of the script.
fn refusal(words: &str) -> PreparationFailure {
    let rest = words.strip_prefix("fail ").unwrap_or(words);
    let (kind, detail) = rest.split_once(' ').unwrap_or((rest, ""));
    let detail = detail.trim().to_owned();
    match kind {
        "tool" => PreparationFailure::ToolMissing { name: detail },
        "damaged" => PreparationFailure::Damaged,
        "execute" => PreparationFailure::NotExecutable { detail },
        "storage" => PreparationFailure::Storage {
            problem: storage_problem(&detail),
            detail,
        },
        _ => PreparationFailure::HelperFailed {
            detail: words.to_owned(),
        },
    }
}

/// Reads the reason from an untranslated system message.
fn storage_problem(detail: &str) -> StorageProblem {
    let says = |text: &str| detail.contains(text);
    if says("No space left") || says("quota exceeded") {
        StorageProblem::NoSpace
    } else if says("ermission denied") || says("not permitted") || says("Read-only") {
        StorageProblem::NotPermitted
    } else {
        StorageProblem::Other
    }
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
