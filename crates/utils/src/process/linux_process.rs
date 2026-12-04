use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Child;

/// Session membership observed through a pinned proc directory; names need not be UTF-8.
#[derive(Debug)]
pub struct LinuxProcessStat {
    pub pid: u32,
    pub session: u32,
    pub start_ticks: u64,
    /// The parent at observation time; init or a subreaper once the original parent exited.
    pub(super) parent: u32,
    /// The one-letter `stat` state, where `Z` and `X` mean the process has already exited.
    pub(super) state: u8,
    pub(super) directory: File,
}

struct StatFields {
    pid: u32,
    parent: u32,
    state: u8,
    session: u32,
    start_ticks: u64,
}

/// Signals accepted by the stable process handle, never by a remembered numeric PID.
#[derive(Clone, Copy)]
pub enum ProcessSignal {
    Terminate,
    Kill,
    /// Freezes the process so it can neither fork nor exit until it is killed or continued.
    Stop,
    /// Lets a frozen process run again.
    Continue,
}

/// A kernel handle keeps signal delivery tied to the original process after PID reuse.
pub struct LinuxPidFd(OwnedFd);

impl LinuxPidFd {
    /// Pins an exclusively owned child that the caller has not reaped.
    /// No other thread or signal handler may reap that child concurrently.
    pub fn for_child(child: &Child) -> io::Result<Self> {
        Self::open(child.id())
    }

    /// Verifies a procfs observation around acquisition using a pinned proc directory.
    pub fn from_observation(expected: &LinuxProcessStat) -> io::Result<Self> {
        let before = read_stat(&expected.directory)?;
        if (before.pid, before.start_ticks) != (expected.pid, expected.start_ticks) {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        let handle = Self::open(expected.pid)?;
        // An exited/reused process cannot be substituted by reopening its numeric path here.
        let after = read_stat(&expected.directory)?;
        if (after.pid, after.start_ticks) != (expected.pid, expected.start_ticks) {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        Ok(handle)
    }

    /// Opens only a positive individual PID; flags never select groups or threads.
    fn open(pid: u32) -> io::Result<Self> {
        let pid = i32::try_from(pid).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        if pid <= 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        // SAFETY: pidfd_open takes scalar arguments and returns a fresh owned descriptor.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0_u32) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful syscall's descriptor is transferred exactly once.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd as i32) }))
    }

    /// A readable/hung-up pidfd proves exit even when another parent has not reaped the zombie.
    pub fn has_exited(&self) -> io::Result<bool> {
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll receives one live descriptor and a valid writable record.
        if unsafe {
            libc::poll(&mut poll, /*nfds*/ 1, /*timeout*/ 0)
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        if poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("invalid pidfd observation"));
        }
        Ok(poll.revents & (libc::POLLIN | libc::POLLHUP) != 0)
    }

    /// Delivers only to the pinned process; an already exited target is an idempotent success.
    pub fn signal(&self, signal: ProcessSignal) -> io::Result<()> {
        let signal = match signal {
            ProcessSignal::Terminate => libc::SIGTERM,
            ProcessSignal::Kill => libc::SIGKILL,
            ProcessSignal::Stop => libc::SIGSTOP,
            ProcessSignal::Continue => libc::SIGCONT,
        };
        // SAFETY: the descriptor is live, and a null siginfo asks the kernel to construct it.
        if unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0_u32,
            )
        } < 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Pins one proc directory so callers can compare observations around stable handle acquisition.
pub fn linux_process(pid: u32) -> io::Result<LinuxProcessStat> {
    let directory = File::open(std::path::Path::new("/proc").join(pid.to_string()))?;
    observe(directory)
}

/// Enumerates visible processes; permission and parse failures are errors, never empty evidence.
pub fn linux_process_snapshot() -> io::Result<impl Iterator<Item = io::Result<LinuxProcessStat>>> {
    Ok(std::fs::read_dir("/proc")?.filter_map(|entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())?;
        let observation = File::open(entry.path()).and_then(observe);
        match observation {
            Ok(stat) => Some(Ok(stat)),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                None
            }
            Err(error) => Some(Err(error)),
        }
    }))
}

/// Reads the stat of a freshly pinned proc directory into an observation that keeps the pin.
fn observe(directory: File) -> io::Result<LinuxProcessStat> {
    let stat = read_stat(&directory)?;
    Ok(LinuxProcessStat {
        pid: stat.pid,
        session: stat.session,
        start_ticks: stat.start_ticks,
        parent: stat.parent,
        state: stat.state,
        directory,
    })
}

/// Reads at most `limit` bytes of one file of a pinned proc directory, so a reused PID can never
/// redirect the read to another process. The flag reports whether the file was longer.
pub(super) fn read_pinned(
    directory: &File,
    name: &std::ffi::CStr,
    limit: usize,
) -> io::Result<(Vec<u8>, bool)> {
    // SAFETY: the directory and the NUL-terminated filename remain live throughout openat.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor, now owned by File.
    let file = unsafe { File::from_raw_fd(fd) };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Ok((bytes, truncated))
}

/// Reads through the pinned proc directory so PID reuse cannot redirect an identity recheck.
fn read_stat(directory: &File) -> io::Result<StatFields> {
    let (bytes, truncated) = read_pinned(directory, c"stat", /*limit*/ 16384)?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid proc stat");
    if truncated {
        return Err(invalid());
    }
    let begin = bytes
        .iter()
        .position(|byte| *byte == b'(')
        .ok_or_else(invalid)?;
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid)?;
    let pid = std::str::from_utf8(&bytes[..begin])
        .map_err(|_| invalid())?
        .trim()
        .parse()
        .map_err(|_| invalid())?;
    let fields: Vec<_> = std::str::from_utf8(&bytes[end + 1..])
        .map_err(|_| invalid())?
        .split_whitespace()
        .collect();
    if fields.len() < 20 {
        return Err(invalid());
    }
    Ok(StatFields {
        pid,
        state: *fields[0].as_bytes().first().ok_or_else(invalid)?,
        parent: fields[1].parse().map_err(|_| invalid())?,
        session: fields[3].parse().map_err(|_| invalid())?,
        start_ticks: fields[19].parse().map_err(|_| invalid())?,
    })
}

/// Whether this process holds `capability` (a Linux capability number such as 19,
/// `CAP_SYS_PTRACE`) in its effective set.
pub fn linux_has_effective_capability(capability: u32) -> io::Result<bool> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid CapEff line"))?;
    Ok(capability < 64 && mask & (1 << capability) != 0)
}
