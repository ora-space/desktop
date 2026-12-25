//! The host side of the askpass channel: one per login attempt.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::wire::{MAX_MESSAGE_BYTES, Request, decode_request, frame};
use crate::secret::Secret;

/// Listens for the askpass programs one `ssh` process starts.
pub(crate) struct AskpassChannel {
    listener: platform::Listener,
    address: OsString,
    token: String,
}

/// A question whose program is still waiting. Dropping it leaves `ssh` without an answer until it is
/// ended.
pub(crate) struct PendingPrompt {
    stream: platform::Stream,
    pub(crate) prompt: String,
}

impl AskpassChannel {
    /// Opens a channel only the current user can reach. `directory` holds the Unix socket and
    /// must be private and short; Windows uses a named pipe and ignores it.
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        let (listener, address) = platform::listen(directory)?;
        Ok(Self {
            listener,
            address,
            token: Uuid::new_v4().simple().to_string(),
        })
    }

    pub(crate) fn address(&self) -> &OsStr {
        &self.address
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// Waits for the next genuine question; anything without this attempt's token is ignored.
    pub(crate) async fn next(&mut self) -> io::Result<PendingPrompt> {
        loop {
            let mut stream = self.listener.accept().await?;
            let request =
                tokio::time::timeout(std::time::Duration::from_secs(5), read_request(&mut stream))
                    .await;
            if let Ok(Ok(Some(request))) = request
                && request.token == self.token
            {
                return Ok(PendingPrompt {
                    stream,
                    prompt: request.prompt,
                });
            }
        }
    }
}

/// Reads one length-prefixed question.
async fn read_request(stream: &mut platform::Stream) -> io::Result<Option<Request>> {
    let length = stream.read_u32().await? as usize;
    if length > MAX_MESSAGE_BYTES {
        return Ok(None);
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await?;
    Ok(decode_request(&body))
}

impl PendingPrompt {
    /// Hands the answer to the waiting program.
    pub(crate) async fn answer(mut self, answer: &Secret) -> io::Result<()> {
        let body = Zeroizing::new([&[1], answer.expose().as_bytes()].concat());
        let message = Zeroizing::new(frame(&body));
        self.stream.write_all(&message).await?;
        self.stream.flush().await?;
        // Closing a Windows pipe discards what was not read yet, so wait for the program to
        // finish first; it closes its end right after printing the answer.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.stream.read(&mut [0; 1]),
        )
        .await;
        Ok(())
    }

    /// Resolves when the program went away without an answer, because `ssh` gave up on it.
    pub(crate) async fn withdrawn(&mut self) {
        let _ = self.stream.read(&mut [0; 1]).await;
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;

    use tokio::net::UnixListener;
    pub(super) use tokio::net::UnixStream as Stream;

    pub(super) struct Listener(UnixListener);

    /// Binds a socket inside the private directory, whose permissions keep other users away.
    pub(super) fn listen(directory: &Path) -> io::Result<(Listener, OsString)> {
        let path = directory.join("s");
        let listener = UnixListener::bind(&path)?;
        Ok((Listener(listener), path.into()))
    }

    impl Listener {
        /// Accepts the current user only, in case the directory's protection was lifted.
        pub(super) async fn accept(&mut self) -> io::Result<Stream> {
            loop {
                let (stream, _) = self.0.accept().await?;
                // SAFETY: geteuid has no preconditions and cannot fail.
                let user = unsafe { libc::geteuid() };
                if stream.peer_cred().is_ok_and(|peer| peer.uid() == user) {
                    return Ok(stream);
                }
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;

    pub(super) use tokio::net::windows::named_pipe::NamedPipeServer as Stream;
    use tokio::net::windows::named_pipe::ServerOptions;
    use uuid::Uuid;

    use crate::windows_security::OwnerOnly;

    pub(super) struct Listener {
        name: OsString,
        next: Stream,
    }

    /// Creates one pipe instance that only the current user, the system and administrators may
    /// open. The default access list would let every user read from it.
    fn instance(name: &OsString, options: &ServerOptions) -> io::Result<Stream> {
        let security = OwnerOnly::new()?;
        // SAFETY: the attributes point at a valid SECURITY_ATTRIBUTES that outlives the call.
        unsafe {
            options
                .create_with_security_attributes_raw(name, security.attributes().cast_mut().cast())
        }
    }

    /// Claims a random pipe name; an existing pipe of that name makes the claim fail.
    pub(super) fn listen(_directory: &Path) -> io::Result<(Listener, OsString)> {
        let name = OsString::from(format!(r"\\.\pipe\ora-askpass-{}", Uuid::new_v4().simple()));
        let next = instance(&name, ServerOptions::new().first_pipe_instance(true))?;
        let address = name.clone();
        Ok((Listener { name, next }, address))
    }

    impl Listener {
        /// Hands out the connected instance after creating its successor, so the question that
        /// may follow immediately finds a pipe to open.
        pub(super) async fn accept(&mut self) -> io::Result<Stream> {
            self.next.connect().await?;
            let successor = instance(&self.name, &ServerOptions::new())?;
            Ok(std::mem::replace(&mut self.next, successor))
        }
    }
}
