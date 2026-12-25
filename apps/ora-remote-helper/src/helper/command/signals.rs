//! Receiving signals as data, so that the supervisor handles one event after the other.

use std::fs::File;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

/// What a signal means to a supervisor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Received {
    /// A process of the command ended.
    pub child: bool,
    /// Something in the operation's directory wants attention.
    pub look: bool,
    /// The server ends its processes, at a logout or when it shuts down.
    pub server: bool,
}

/// The signals a supervisor handles; they no longer interrupt or end it.
pub struct Signals(File);

const HANDLED: [libc::c_int; 5] = [
    libc::SIGCHLD,
    libc::SIGUSR1,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGINT,
];

impl Signals {
    /// Takes over the handled signals. Must run before anybody can know this process, and before
    /// other threads exist.
    pub fn take_over() -> io::Result<Self> {
        let mut set = MaybeUninit::uninit();
        // SAFETY: `sigemptyset` initializes the set before the other calls use it, and all of
        // them only read or write the given valid set.
        let descriptor = unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            for signal in HANDLED {
                libc::sigaddset(set.as_mut_ptr(), signal);
            }
            if libc::sigprocmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
            libc::signalfd(-1, set.as_ptr(), libc::SFD_CLOEXEC | libc::SFD_NONBLOCK)
        };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above returned a new descriptor that nothing else owns.
        Ok(Self(File::from(unsafe {
            OwnedFd::from_raw_fd(descriptor)
        })))
    }

    /// Takes every signal that arrived.
    pub fn take(&mut self) -> io::Result<Received> {
        const RECORD: usize = size_of::<libc::signalfd_siginfo>();
        let mut received = Received::default();
        let mut records = [0; RECORD * 16];
        loop {
            let count = match self.0.read(&mut records) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(received),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            for record in records[..count].chunks_exact(RECORD) {
                // The number is the first field of the record.
                let number = record
                    .first_chunk()
                    .map(|number| u32::from_ne_bytes(*number));
                match number.and_then(|number| i32::try_from(number).ok()) {
                    Some(libc::SIGCHLD) => received.child = true,
                    Some(libc::SIGUSR1) => received.look = true,
                    _ => received.server = true,
                }
            }
        }
    }

    /// Lets a program that is about to be started receive its signals normally again.
    pub fn restore_in(command: &mut Command) {
        // SAFETY: between fork and exec the closure only calls functions that are safe there, on
        // memory of its own.
        unsafe {
            command.pre_exec(|| {
                let mut set = MaybeUninit::uninit();
                libc::sigemptyset(set.as_mut_ptr());
                if libc::sigprocmask(libc::SIG_SETMASK, set.as_ptr(), std::ptr::null_mut()) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

impl AsFd for Signals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
