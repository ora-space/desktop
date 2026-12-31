//! Finding, describing and signalling processes without ever hitting an unrelated one.

use ora_remote_protocol::{ProcessEvidence, ProcessRef, RemoteProcess};
use ora_utils::process::{LinuxProcessStat, linux_process, linux_process_snapshot};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, Signal, getuid, kill_process, pidfd_open, pidfd_send_signal,
};
use std::collections::HashMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Longest command line shown of a process.
const MAX_COMMAND_LINE_CHARACTERS: usize = 300;

/// Names a running process; `None` when it is gone.
pub fn identify(pid: u32) -> Option<ProcessRef> {
    linux_process(pid).ok().map(|stat| reference(&stat))
}

fn reference(stat: &LinuxProcessStat) -> ProcessRef {
    ProcessRef {
        pid: stat.pid,
        start_ticks: stat.start_ticks,
    }
}

/// Every process that can be read. One that cannot must not hide all the others.
fn snapshot() -> io::Result<Vec<LinuxProcessStat>> {
    Ok(linux_process_snapshot()?.flatten().collect())
}

/// Whether the process still runs. A zombie has ended; only its parent has not noticed.
fn is_running(stat: &LinuxProcessStat) -> bool {
    stat.state != b'Z'
}

/// Everything below `root`, without `root` itself.
pub fn descendants(root: u32) -> io::Result<Vec<ProcessRef>> {
    let snapshot = snapshot()?;
    let mut children: HashMap<u32, Vec<&LinuxProcessStat>> = HashMap::new();
    for stat in &snapshot {
        children.entry(stat.parent).or_default().push(stat);
    }
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        // Removing the entry also ends the loop if numbers were reused during the pass.
        for child in children.remove(&parent).unwrap_or_default() {
            parents.push(child.pid);
            if is_running(child) {
                found.push(reference(child));
            }
        }
    }
    found.sort_by_key(|process| (process.start_ticks, process.pid));
    Ok(found)
}

/// Processes of this account in one Linux session that started at or after `since_ticks`.
pub fn in_session(session: u32, since_ticks: u64) -> io::Result<Vec<ProcessRef>> {
    let own = getuid().as_raw();
    Ok(snapshot()?
        .iter()
        .filter(|stat| {
            is_running(stat)
                && stat.session == session
                && stat.start_ticks >= since_ticks
                && std::fs::metadata(format!("/proc/{}", stat.pid))
                    .is_ok_and(|metadata| metadata.uid() == own)
        })
        .map(reference)
        .collect())
}

/// How a file is recognized among those a process has open.
enum OpenFile {
    Identity(u64, u64),
    /// Its directory cannot be entered, but the kernel still tells the names of open files.
    Name(PathBuf),
}

impl OpenFile {
    /// `None` when there is no such file.
    fn at(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::metadata(path) {
            Ok(file) => Ok(Some(Self::Identity(file.dev(), file.ino()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => match (path.parent(), path.file_name()) {
                (Some(directory), Some(name)) => {
                    let directory = std::fs::canonicalize(directory)?;
                    Ok(Some(Self::Name(directory.join(name))))
                }
                _ => Err(error),
            },
        }
    }

    /// Whether an entry of `/proc/<pid>/fd` leads to it.
    fn is(&self, entry: &Path) -> bool {
        match self {
            Self::Identity(device, inode) => std::fs::metadata(entry)
                .is_ok_and(|open| (open.dev(), open.ino()) == (*device, *inode)),
            Self::Name(name) => std::fs::read_link(entry).is_ok_and(|open| open == *name),
        }
    }
}

/// The process that runs this program in `role`, leads its own session and has the file open.
/// Supervisors do, each with the lock file of its own operation; a child between its creation and
/// its own program has the file open too, but does not lead the session.
pub fn session_leader_with(role: &str, file: &Path) -> io::Result<Option<ProcessRef>> {
    let Some(file) = OpenFile::at(file)? else {
        return Ok(None);
    };
    let has_role = |pid: u32| {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|line| line.split(|byte| *byte == 0).nth(1) == Some(role.as_bytes()))
    };
    let has_file_open = |pid: u32| {
        let open = std::fs::read_dir(format!("/proc/{pid}/fd"));
        open.into_iter()
            .flatten()
            .flatten()
            .any(|open| file.is(&open.path()))
    };
    Ok(snapshot()?
        .iter()
        .filter(|stat| stat.session == stat.pid && is_running(stat))
        .filter(|stat| has_role(stat.pid) && has_file_open(stat.pid))
        .map(reference)
        // The number may have been given to another process while it was looked at.
        .find(|process| identify(process.pid) == Some(*process)))
}

/// Adds what a user needs to recognize a process.
pub fn describe(process: ProcessRef, evidence: ProcessEvidence) -> RemoteProcess {
    let read = |name: &str| {
        std::fs::read(format!("/proc/{}/{name}", process.pid))
            .map(|content| String::from_utf8_lossy(&content).into_owned())
            .unwrap_or_default()
    };
    let arguments = read("cmdline").replace('\0', " ");
    let command_line = if arguments.trim().is_empty() {
        format!("[{}]", read("comm").trim())
    } else {
        arguments.trim().to_owned()
    };
    RemoteProcess {
        process,
        command_line: command_line
            .chars()
            .take(MAX_COMMAND_LINE_CHARACTERS)
            .collect(),
        evidence,
    }
}

/// Signals exactly the named process. A process that is gone, or one the account may not signal,
/// is not an error: what still runs is always looked up again.
pub fn signal(process: ProcessRef, signal: Signal) -> io::Result<()> {
    let Some(pid) = i32::try_from(process.pid).ok().and_then(Pid::from_raw) else {
        return Ok(());
    };
    let sent = match pidfd_open(pid, PidfdFlags::empty()) {
        // The number is checked behind the descriptor, which pins whatever has it now.
        Ok(handle) if identify(process.pid) == Some(process) => pidfd_send_signal(handle, signal),
        // Kernels before 5.3: the check and the signal are as close together as they can be.
        Err(Errno::NOSYS | Errno::PERM) if identify(process.pid) == Some(process) => {
            kill_process(pid, signal)
        }
        Ok(_) | Err(Errno::NOSYS | Errno::PERM | Errno::SRCH) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    match sent {
        Ok(()) | Err(Errno::SRCH | Errno::PERM) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
