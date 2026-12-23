//! One attempt to connect: the login and, inside it, the preparation of the server.

use std::time::Duration;

use ora_remote_protocol::{Hello, SUPPORTED_PROTOCOLS};
use thiserror::Error;
use tokio::io::BufReader;

use super::Timing;
use crate::failure::LoginFailure;
use crate::helper_package::HelperPackages;
use crate::link::{Activity, HelperLink, Stream, Watched};
use crate::login::{Answers, SshClient, SshProcess, SshSession};
use crate::prepare::{Allowance, Halt, Mark, PreparationFailure, install, shake_hands};
use crate::sign_in::{
    ConnectionRecords, CredentialNotice, Introduction, Keeper, Profile, RecordError, sign_in,
};

/// Exit status with which `ssh` reports its own problems; any other comes from the server.
const SSH_ERROR: i32 = 255;
/// How long the exit of `ssh` may lag behind the end of its output.
const EXIT_LAG: Duration = Duration::from_secs(3);

/// Why a connection could not be made.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ConnectFailure {
    #[error(transparent)]
    Login(#[from] LoginFailure),
    /// The login succeeded; the server could not be prepared.
    #[error(transparent)]
    Preparation(#[from] PreparationFailure),
}

impl ConnectFailure {
    /// Whether trying again later can help without anybody changing anything.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Login(failure) => failure.is_network(),
            Self::Preparation(failure) => failure.is_temporary(),
        }
    }
}

/// A finished attempt whose consequences are stored.
pub(super) struct Attempt {
    /// The address leads to the connection's machine and is stored.
    pub(super) identified: bool,
    /// The remembered password was sent, and the server neither accepted nor refused it.
    pub(super) is_unjudged: bool,
    pub(super) notice: Option<CredentialNotice>,
    pub(super) outcome: Result<HelperLink, ConnectFailure>,
}

impl Attempt {
    pub(super) fn failed(failure: impl Into<ConnectFailure>) -> Self {
        Self {
            identified: false,
            is_unjudged: false,
            notice: None,
            outcome: Err(failure.into()),
        }
    }

    /// Whether the server let the account in, whatever happened afterwards.
    pub(super) fn has_logged_in(&self) -> bool {
        matches!(self.outcome, Ok(_) | Err(ConnectFailure::Preparation(_)))
    }
}

pub(super) fn not_stored(error: &RecordError) -> LoginFailure {
    LoginFailure::Internal {
        detail: error.to_string(),
    }
}

/// Logs in and prepares the server in the same login. `logged_in` runs between the two.
pub(super) async fn attempt<R: ConnectionRecords, A: Answers>(
    client: &SshClient,
    packages: &HelperPackages,
    timing: Timing,
    keeper: &Keeper<R>,
    profile: &Profile,
    answers: &A,
    logged_in: impl FnOnce(),
) -> Attempt {
    let mark = Mark::random();
    let signed_in = sign_in(client, keeper, profile, &mark.command(), answers).await;
    let outcome = match signed_in.outcome {
        Err(failure) => Err(failure.into()),
        Ok(session) => {
            logged_in();
            prepare(session, packages, timing, keeper, &mark).await
        }
    };
    Attempt {
        identified: signed_in.identified,
        is_unjudged: signed_in.is_unjudged,
        notice: signed_in.notice,
        outcome,
    }
}

/// Turns a fresh login into a working stream.
async fn prepare<R: ConnectionRecords>(
    session: SshSession,
    packages: &HelperPackages,
    timing: Timing,
    keeper: &Keeper<R>,
    mark: &Mark,
) -> Result<HelperLink, ConnectFailure> {
    let introduction = keeper
        .run(R::introduction)
        .await
        .and_then(|introduction| introduction)
        .map_err(|error| not_stored(&error))?;
    let activity = Activity::default();
    let SshSession {
        process,
        stdin: mut input,
        stdout,
    } = session;
    let mut output = BufReader::new(Watched {
        inner: stdout,
        activity: activity.clone(),
    });
    let mut allowance = Allowance::new(timing.preparation);
    let prepared = async {
        let login_output = install(&mut output, &mut input, mark, packages, &mut allowance).await?;
        let hello = introduce(introduction);
        shake_hands(&mut output, &mut input, &hello, &mut allowance)
            .await
            .map(|ready| (ready, login_output))
    }
    .await;
    let (ready, login_output) = match prepared {
        Ok(prepared) => prepared,
        Err(halt) => {
            let failure = explain(halt, &process).await;
            // Also ends a script or helper that is still running.
            let _ = process.kill().await;
            return Err(failure.into());
        }
    };
    let taken_over = ready.clone();
    keeper
        .run(move |records| records.opened(&taken_over))
        .await
        .and_then(|stored| stored)
        .map_err(|error| not_stored(&error))?;
    let stream = Stream {
        output,
        input,
        activity,
    };
    let (link, driver) = HelperLink::new(ready, login_output, stream, timing.heartbeat());
    tokio::spawn(async move {
        driver.await;
        let _ = process.kill().await;
    });
    Ok(link)
}

fn introduce(introduction: Introduction) -> Hello {
    Hello {
        protocol: SUPPORTED_PROTOCOLS,
        computer: introduction.computer,
        connection: introduction.connection,
        known_epoch: introduction.known_epoch,
    }
}

/// Decides from the exit of `ssh` whether the network failed or something on the server ended.
async fn explain(halt: Halt, process: &SshProcess) -> PreparationFailure {
    if let Halt::Failed(failure) = halt {
        return failure;
    }
    let status = tokio::time::timeout(EXIT_LAG, process.wait()).await;
    let detail = process.messages().last().cloned().unwrap_or_default();
    let ended_on_server = matches!(
        &status,
        Ok(Ok(status)) if status.code().is_some_and(|code| code != SSH_ERROR)
    );
    match halt {
        Halt::EndedInLoginScript { output } if ended_on_server => {
            PreparationFailure::LoginScriptEnded { output }
        }
        Halt::EndedAfterwards if ended_on_server => PreparationFailure::HelperFailed { detail },
        _ => PreparationFailure::Interrupted { detail },
    }
}
