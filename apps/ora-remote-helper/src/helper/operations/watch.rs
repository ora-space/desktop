//! Noticing what supervisors write, without asking again and again. The files are the truth; this
//! only says when it is worth looking.

use crate::helper::operations::{Described, GUARD, Operations, Record};
use ora_remote_protocol::{
    EndedCommand, Notification, OperationId, OperationState, RemoteProcesses,
};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often to look when the server has no watches left to give.
const FALLBACK_INTERVAL: Duration = Duration::from_secs(1);
/// The kernel reports a closed file just before it releases the lock on it.
const RELEASE_PATIENCE: Duration = Duration::from_millis(200);

/// The followed commands, and a counter for everything that happened to them.
pub struct Watch {
    inotify: Option<OwnedFd>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    changes: u64,
    followed: HashMap<OperationId, Followed>,
}

struct Followed {
    descriptor: Option<i32>,
    /// What Ora was told already.
    told: Told,
}

/// The two moments Ora is told about.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Told {
    Nothing,
    Ended,
    /// Nothing of the command is left.
    Over,
}

impl Watch {
    pub fn new() -> Self {
        Self {
            inotify: inotify::init(CreateFlags::CLOEXEC).ok(),
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Current count of changes; take it before looking at a record.
    pub fn changes(&self) -> u64 {
        self.state().changes
    }

    /// Waits until something changed after `seen`, or the deadline.
    pub fn wait(&self, seen: u64, deadline: Instant) {
        let mut state = self.state();
        while state.changes == seen {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Wakes everybody who waits, to look again.
    pub fn wake(&self) {
        self.state().changes += 1;
        self.changed.notify_all();
    }
}

impl Operations {
    /// Watches a command until Ora was told that nothing of it is left.
    pub fn follow(&self, id: &OperationId, record: &Record) {
        let descriptor = self.watch.inotify.as_ref().and_then(|inotify| {
            let interesting = WatchFlags::MOVED_TO | WatchFlags::CREATE | WatchFlags::CLOSE_WRITE;
            inotify::add_watch(inotify, &record.directory, interesting).ok()
        });
        self.watch.state().followed.insert(
            id.clone(),
            Followed {
                descriptor,
                told: Told::Nothing,
            },
        );
        // It may have ended before it was watched.
        self.tell(id);
    }

    /// Waits for changes and passes them on, for as long as the helper runs.
    pub fn watch_commands(&self) {
        let mut buffer = [MaybeUninit::uninit(); 4096];
        let mut events = self
            .watch
            .inotify
            .as_ref()
            .map(|inotify| inotify::Reader::new(inotify, &mut buffer));
        loop {
            let event = events.as_mut().map(inotify::Reader::next);
            let (descriptor, guard_closed) = match &event {
                Some(Ok(event)) => (
                    Some(event.wd()),
                    event.events().contains(ReadFlags::CLOSE_WRITE)
                        && event
                            .file_name()
                            .is_some_and(|name| name.to_bytes() == GUARD.as_bytes()),
                ),
                Some(Err(rustix::io::Errno::INTR)) => continue,
                Some(Err(_)) | None => {
                    std::thread::sleep(FALLBACK_INTERVAL);
                    (None, false)
                }
            };
            let ids: Vec<OperationId> = {
                let state = self.watch.state();
                let concerned = |followed: &Followed| {
                    // Without a descriptor nothing is reported about it, so any event will do.
                    descriptor.is_none()
                        || followed.descriptor.is_none()
                        || followed.descriptor == descriptor
                };
                state
                    .followed
                    .iter()
                    .filter(|(_, followed)| concerned(followed))
                    .map(|(id, _)| id.clone())
                    .collect()
            };
            for id in ids {
                if guard_closed {
                    self.wait_for_release(&id);
                }
                self.tell(&id);
            }
            self.watch.wake();
        }
    }

    /// Waits for the moment between the end of a supervisor and the release of its lock to pass.
    fn wait_for_release(&self, id: &OperationId) {
        let deadline = Instant::now() + RELEASE_PATIENCE;
        while let Ok(Some(record)) = Record::find(&self.connection.operations(), id)
            && record.is_supervised().unwrap_or(false)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Tells Ora once that a command ended, and once that nothing of it is left. Failures are
    /// left to queries, which also report them.
    fn tell(&self, id: &OperationId) {
        let Ok(Described::Known(report)) = self.look_up(id) else {
            return;
        };
        let reached = match (&report.state, &report.processes) {
            (OperationState::Finished { .. }, RemoteProcesses::None) => Told::Over,
            (OperationState::Finished { .. }, _) => Told::Ended,
            _ => return,
        };
        {
            let mut state = self.watch.state();
            let Some(followed) = state.followed.get_mut(id) else {
                return;
            };
            if followed.told >= reached {
                return;
            }
            followed.told = reached;
            if reached == Told::Over
                && let Some(followed) = state.followed.remove(id)
                && let (Some(inotify), Some(descriptor)) =
                    (&self.watch.inotify, followed.descriptor)
            {
                let _ = inotify::remove_watch(inotify, descriptor);
            }
        }
        self.outbox
            .notify(Notification::CommandEnded(Box::new(EndedCommand {
                report: *report,
            })));
    }
}
