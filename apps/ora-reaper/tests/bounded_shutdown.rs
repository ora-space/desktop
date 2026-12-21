#![cfg(target_os = "linux")]
//! Exercise the host's bounded shutdown with a real paused sidecar and its live process group.

use ora_process::{ProcessSpawner, ProcessSpec, TokioProcessSpawner};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const HOST_DATA: &str = "ORA_TEST_BOUNDED_SHUTDOWN_DATA";

/// Stops the real reaper before host exit, then proves the prior generation remains discoverable
/// after host exit and is released only once the sidecar is resumed and its target is stopped.
#[tokio::test]
async fn host_exits_while_old_reaper_still_owns_cleanup() {
    if let Some(data) = std::env::var_os(HOST_DATA) {
        run_host(Path::new(&data)).await;
        return;
    }

    let data = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("bounded-shutdown-{}", std::process::id()));
    fs::create_dir_all(&data).unwrap();
    let wrapper = data.join("reaper.sh");
    fs::write(
        &wrapper,
        // A stopped process group that becomes orphaned on host exit receives SIGHUP/SIGCONT.
        // Put the fault-injected sidecar in an already independent session so the test controls
        // exactly when cleanup may resume, even after the host process is gone.
        "#!/bin/sh\nsetsid --fork --wait sh -c 'echo $$ > \"$ORA_TEST_REAPER_PID\"; exec \"$ORA_TEST_REAPER\"'\nstatus=$?\nprintf '%s' \"$status\" > \"$ORA_TEST_REAPER_STATUS.tmp\"\nmv \"$ORA_TEST_REAPER_STATUS.tmp\" \"$ORA_TEST_REAPER_STATUS\"\nexit \"$status\"\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "host_exits_while_old_reaper_still_owns_cleanup",
            "--nocapture",
        ])
        .env(HOST_DATA, &data)
        .env("ORA_TEST_REAPER", env!("CARGO_BIN_EXE_ora-reaper"))
        .env("ORA_TEST_REAPER_PID", data.join("reaper-pid"))
        .env("ORA_TEST_REAPER_STATUS", data.join("reaper-status"))
        .spawn()
        .unwrap();

    let ready = wait_until(|| fs::read_to_string(data.join("target-pid")).ok());
    let target: libc::pid_t = ready.trim().parse().unwrap();
    let reaper: libc::pid_t = fs::read_to_string(data.join("reaper-pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The cleanup guard always lets the sidecar finish, even if a later assertion fails.
    let resume = ResumeReaper(reaper);
    signal(reaper, libc::SIGSTOP).unwrap();
    fs::write(data.join("exit"), b"exit").unwrap();
    let status = wait_until(|| host.try_wait().unwrap());
    assert!(status.success());
    assert!(process_is_live(target));
    let previous = ora_process::previous_reaper_generations(&data).unwrap();
    assert_eq!(previous.len(), 1);

    drop(resume);
    wait_until(|| {
        ora_process::previous_reaper_generations(&data)
            .unwrap()
            .is_empty()
            .then_some(())
    });
    assert!(!process_is_live(target));
    assert_eq!(
        wait_until(|| fs::read_to_string(data.join("reaper-status")).ok()),
        "0"
    );
    fs::remove_dir_all(data).unwrap();
}

/// Runs the parent side of the real process protocol in its own process-global reaper session.
async fn run_host(data: &Path) {
    ora_process::initialize_reaper_with_generation(data.join("reaper.sh"), data).unwrap();
    let _target = TokioProcessSpawner::new()
        .spawn(
            ProcessSpec::new("sh")
                .args(["-c", "sleep 30 & child=$!; printf '%s' \"$child\" > \"$PID_FILE.tmp\"; mv \"$PID_FILE.tmp\" \"$PID_FILE\"; wait \"$child\""])
                .env("PID_FILE", data.join("script-child-pid")),
        )
        .unwrap();
    // Publish the descendant PID only after the reaper acknowledges process registration.
    let child_pid_file = data.join("script-child-pid");
    wait_until(|| child_pid_file.exists().then_some(()));
    fs::rename(child_pid_file, data.join("target-pid")).unwrap();
    wait_until(|| data.join("exit").exists().then_some(()));
    let started = Instant::now();
    let error = ora_process::shutdown_reaper_within(Duration::from_millis(200)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(3));
    // Match Desktop's real shutdown boundary, including closing all inherited IPC handles.
    std::process::exit(0);
}

/// Resumes a paused real reaper even if a test assertion unwinds.
struct ResumeReaper(libc::pid_t);

impl Drop for ResumeReaper {
    fn drop(&mut self) {
        let _ = signal(self.0, libc::SIGCONT);
    }
}

/// Delivers a process-specific signal without disturbing other test processes.
fn signal(pid: libc::pid_t, signal: i32) -> io::Result<()> {
    // SAFETY: kill only reads its integer arguments; PID comes from the spawned test sidecar.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A zombie has exited and cannot continue touching the workspace.
fn process_is_live(pid: libc::pid_t) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(')')
                .map(|(_, fields)| fields.trim_start().starts_with('Z'))
        })
        .is_some_and(|zombie| !zombie)
}

/// Bound every process synchronization point so a regression fails instead of hanging CI.
fn wait_until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "process synchronization timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
