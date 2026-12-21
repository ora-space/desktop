//! Best-effort Windows Job Object containment for one stdio probe child.
//!
//! Tokio reads child stderr through a blocking thread on Windows. When a launcher process exits
//! but a descendant still holds the inherited stderr write end, that thread stays parked in
//! `ReadFile` and keeps the pipe handle alive until the descendant exits. Enrolling the probe
//! child in a kill-on-close Job Object lets teardown terminate the whole probe tree, closing
//! inherited stderr write ends so the reader returns and releases its thread and handle.

use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// Job Object owning every process spawned by one stdio probe after its child was enrolled.
pub(super) struct ProbeProcessJob {
    handle: HANDLE,
}

// SAFETY: The job handle is owned exclusively by this value and only touched through synchronous
// Win32 calls, so moving it across await points inside the probe future is safe.
unsafe impl Send for ProbeProcessJob {}

impl ProbeProcessJob {
    /// Creates a kill-on-close job and enrolls the freshly spawned child process in it.
    ///
    /// Descendants created after enrollment inherit job membership; the job sets no breakaway
    /// flags, so a process can escape only by being spawned before its parent was assigned.
    pub(super) fn assign_child(child_pid: u32) -> io::Result<Self> {
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            let error = io::Error::last_os_error();
            let _ = unsafe { CloseHandle(job) };
            return Err(error);
        }

        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, child_pid) };
        if process.is_null() {
            let error = io::Error::last_os_error();
            let _ = unsafe { CloseHandle(job) };
            return Err(error);
        }

        let assigned = unsafe { AssignProcessToJobObject(job, process) };
        let assign_error = if assigned == 0 {
            Some(io::Error::last_os_error())
        } else {
            None
        };
        let _ = unsafe { CloseHandle(process) };
        if let Some(error) = assign_error {
            let _ = unsafe { CloseHandle(job) };
            return Err(error);
        }

        Ok(Self { handle: job })
    }

    /// Requests termination of every process still in the probe's job.
    ///
    /// Direct-child exit code and `killed_by_host` diagnostics are collected before this runs; it
    /// only reclaims lingering descendants holding inherited pipes.
    pub(super) fn terminate(&self) -> io::Result<()> {
        let ok = unsafe { TerminateJobObject(self.handle, 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for ProbeProcessJob {
    fn drop(&mut self) {
        // The probe never hands ownership of its job to another worker; closing the last handle
        // also terminates any member that survived an earlier failed terminate request.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}
