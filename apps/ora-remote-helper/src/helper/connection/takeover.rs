//! Becoming the one helper that may act on a connection.

use crate::helper::clock::boot_id;
use crate::helper::connection::{
    CLOSED, CONNECTIONS, Connection, HOLDER, LOCK, ONLINE_LOCK, OPERATIONS, STAMP, Stamp, reserve,
};
use crate::helper::durable::{Persist, read_json, replace_json};
use crate::helper::error::{invalid, io_failure};
use crate::helper::fault;
use crate::helper::limits::Limits;
use crate::helper::locks::wait_for;
use crate::helper::outbox::Outbox;
use crate::helper::private_directory::create;
use crate::helper::processes::{identify, signal};
use ora_remote_protocol::{
    Epoch, ErrorCode, Hello, Notification, ProcessRef, RecordId, RemoteError,
};
use ora_utils::fs::ExclusiveFileLock;
use rustix::process::Signal;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// The helper that serves a connection, or did last.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Holder {
    process: ProcessRef,
    boot: String,
    /// The program it runs, which says what version the connection uses.
    pub program: PathBuf,
}

pub enum Takeover {
    Done(Connection),
    /// The lock or the previous helper was not released in time.
    Busy,
}

/// Switches to a new epoch, ends the previous helper and waits until it is gone.
///
/// The lock is held all the time. Whoever comes later waits for it, and then ends this helper.
pub fn take_over(
    private_directory: &Path,
    hello: &Hello,
    outbox: &Outbox,
) -> Result<Takeover, RemoteError> {
    let directory = private_directory
        .join(CONNECTIONS)
        .join(hello.computer.as_str())
        .join(hello.connection.as_str());
    let failed = |error: io::Error| io_failure(directory.display(), &error);
    let mut waiting = Waiting {
        outbox,
        deadline: Instant::now() + Limits::get().takeover(),
        is_announced: false,
    };
    let lock = loop {
        create_directory(&directory).map_err(failed)?;
        match waiting.wait_for(&directory.join(LOCK)) {
            // Another connection's helper may remove an unused directory at any of these steps.
            Ok(Some(lock)) if !lock.is_in_place().map_err(failed)? => {}
            Err(_) if !directory.exists() => {}
            Ok(Some(lock)) => break lock,
            Ok(None) => return Ok(Takeover::Busy),
            Err(error) => return Err(error),
        }
    };

    // Only now, so that both are certainly created in the same directory.
    create(&directory.join(OPERATIONS)).map_err(failed)?;
    create(&directory.join(CLOSED)).map_err(failed)?;
    // On a full disk this is what lets the login succeed, which is needed to make room. It is set
    // aside again once the record is in use.
    reserve::release(&directory);
    let recorded: Option<Stamp> = match read_json(&directory.join(STAMP)) {
        // A damaged file proves nothing any more. A new identity says exactly that.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
        recorded => recorded.map_err(failed)?,
    };
    let previous_epoch = recorded
        .as_ref()
        .map_or(Epoch::default(), |stamp| stamp.epoch);
    let epoch = previous_epoch
        .max(hello.known_epoch)
        .value()
        .checked_add(1)
        .map(Epoch::new)
        .ok_or_else(|| invalid("the epoch cannot grow any further"))?;
    let id = match recorded {
        Some(stamp) if stamp.epoch >= hello.known_epoch => stamp.id,
        // Ora has seen a later epoch, so the record went back to an older state. The new epoch
        // hides that from the next login; the new identity does not, even if this reply is lost.
        Some(_) | None => new_identity().map_err(failed)?,
    };
    let stamp = Stamp { id, epoch };
    replace_json(&directory.join(STAMP), &stamp, Persist::Now).map_err(failed)?;
    fault::point("takeover-stamped");

    // The previous helper can no longer begin anything. Ending it before its name is replaced
    // makes sure that it is found again should this helper be interrupted here.
    let holder = this_helper().map_err(failed)?;
    let previous: Option<Holder> = read_json(&directory.join(HOLDER)).unwrap_or_default();
    if let Some(previous) = previous
        && previous.boot == holder.boot
        // An earlier attempt on the same stream came this far.
        && previous.process != holder.process
    {
        signal(previous.process, Signal::KILL).map_err(failed)?;
    }
    replace_json(&directory.join(HOLDER), &holder, Persist::Eventually).map_err(failed)?;
    let Some(online) = waiting.wait_for(&directory.join(ONLINE_LOCK))? else {
        return Ok(Takeover::Busy);
    };
    let connection = Connection {
        directory,
        stamp,
        previous_epoch,
        turn: Mutex::new(()),
        is_removed: AtomicBool::new(false),
        _online: online,
    };
    connection.mark_online()?;
    drop(lock);
    Ok(Takeover::Done(connection))
}

/// Creates the directory of a connection. A few attempts make sure that this works even if
/// another connection's helper is just removing an unused one.
fn create_directory(connection: &Path) -> io::Result<()> {
    const ATTEMPTS: u32 = 10;
    let mut attempt = 1;
    loop {
        match create(connection) {
            Err(error)
                if attempt < ATTEMPTS
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::AlreadyExists
                    ) =>
            {
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// Waits for several locks within one time limit, and tells Ora when there is a wait at all.
struct Waiting<'a> {
    outbox: &'a Outbox,
    deadline: Instant,
    is_announced: bool,
}

impl Waiting<'_> {
    /// Takes the lock; `None` when it is still held at the deadline.
    fn wait_for(&mut self, path: &Path) -> Result<Option<ExclusiveFileLock>, RemoteError> {
        let is_busy = |error: &RemoteError| error.code == ErrorCode::LockBusy;
        match wait_for(path, Duration::ZERO) {
            Err(error) if is_busy(&error) => {}
            result => return result.map(Some),
        }
        if !self.is_announced {
            self.outbox.notify(Notification::WaitingForTakeover);
            self.is_announced = true;
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        match wait_for(path, left) {
            Err(error) if is_busy(&error) => Ok(None),
            result => result.map(Some),
        }
    }
}

fn this_helper() -> io::Result<Holder> {
    Ok(Holder {
        process: identify(std::process::id())
            .ok_or_else(|| io::Error::other("cannot read this process in /proc"))?,
        boot: boot_id()?,
        program: std::env::current_exe()?,
    })
}

/// A random identity, which no other record ever has.
fn new_identity() -> io::Result<RecordId> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    RecordId::new(text).map_err(io::Error::other)
}
