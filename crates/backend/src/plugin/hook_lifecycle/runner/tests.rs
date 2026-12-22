use super::{
    HookCommandFinished, HookCommandRunner, HookCommandSpec, MAX_HOOK_OUTPUT_BYTES,
    MAX_HOOK_REPORT_OUTPUT_BYTES, ProcessHookCommandRunner, bounded_text, collect, read_bounded,
    report_output,
};
use pretty_assertions::assert_eq;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

/// On Windows a descendant can keep both streams open after the Hook has exited. Dropping the
/// runtime must release pending output reads without waiting for that unrelated process to exit.
#[cfg(windows)]
#[test]
fn windows_inherited_output_does_not_keep_runtime_alive() {
    let root = TempDir::new().unwrap();
    let mut command = timeout_command(root.path());
    *command.args.last_mut().unwrap() = format!(
        "[Console]::Out.Write(('x' * {})); [Console]::Error.Write(('e' * {})); $p=Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 30' -NoNewWindow -PassThru; Set-Content -LiteralPath child-pid -Value $p.Id; exit 0",
        MAX_HOOK_OUTPUT_BYTES + 1,
        MAX_HOOK_OUTPUT_BYTES + 1
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(15),
            ProcessHookCommandRunner.run(&command),
        )
        .await
    });
    let pid = std::fs::read_to_string(root.path().join("child-pid"));
    let (sender, receiver) = std::sync::mpsc::channel();
    let shutdown = std::thread::spawn(move || {
        drop(runtime);
        sender.send(()).unwrap();
    });
    let stopped = receiver.recv_timeout(Duration::from_secs(3)).is_ok();
    // Terminate only the background child spawned by this fixture, after observing shutdown.
    if let Ok(pid) = pid.as_ref() {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", pid.trim(), "/F"])
            .output();
    }
    shutdown.join().unwrap();
    let result = outcome
        .expect("Hook must finish within the fixture deadline")
        .unwrap();
    assert!(pid.is_ok(), "Hook must start the inherited-pipe fixture");
    assert!(stopped, "runtime drop waited for inherited Windows pipes");
    assert!(matches!(
        result.finished,
        HookCommandFinished::Exited { code: Some(0) }
    ));
    assert_eq!(result.stderr.text, "e".repeat(MAX_HOOK_OUTPUT_BYTES));
    assert!(result.stderr.truncated);
}

/// Models a Windows pipe-read completion arriving after status notification, without depending
/// on a real scheduler race. The delayed output must be retained from the already-exited child.
#[cfg(any(unix, windows))]
#[tokio::test(start_paused = true)]
async fn delayed_stderr_after_exit_status_is_captured() {
    #[cfg(unix)]
    let status = std::process::ExitStatus::from_raw(7 << 8);
    #[cfg(windows)]
    let status = std::process::ExitStatus::from_raw(7);
    let (mut writer, reader) = tokio::io::duplex(4096);
    let delayed_output = async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        writer.write_all(b"late-stderr").await.unwrap();
    };
    let mut captured = Vec::new();
    let (result, ()) = tokio::join!(
        collect(
            std::future::ready(Ok(status)),
            tokio::io::empty(),
            reader,
            &mut captured
        ),
        delayed_output,
    );
    assert_eq!(result.unwrap().unwrap().code(), Some(7));
    assert_eq!(captured, b"late-stderr");
}

/// Filling a small duplex pipe proves the host has consumed diagnostic bytes before the clock
/// advances, independent of the scheduling of real process-read completion notifications.
#[tokio::test(start_paused = true)]
async fn timeout_preserves_output_already_consumed_by_host() {
    let (mut writer, reader) = tokio::io::duplex(1024);
    let trigger = async move {
        writer.write_all(&vec![b'e'; 8192]).await.unwrap();
        tokio::time::advance(super::HOOK_COMMAND_TIMEOUT + Duration::from_secs(1)).await;
        drop(writer);
    };
    let mut captured = Vec::new();
    let (result, ()) = tokio::join!(
        collect(
            std::future::pending(),
            tokio::io::empty(),
            reader,
            &mut captured
        ),
        trigger,
    );
    assert!(result.unwrap().is_none());
    let report = report_output(&bounded_text(&captured, MAX_HOOK_OUTPUT_BYTES));
    assert_eq!(report.text, "e".repeat(MAX_HOOK_REPORT_OUTPUT_BYTES));
    assert!(report.truncated);
}

/// The pipe remains open until EOF, even after the captured prefix reached its capacity.
#[tokio::test]
async fn bounded_capture_drains_overflow_without_losing_the_prefix() {
    let (mut writer, reader) = tokio::io::duplex(4096);
    let mut bytes = vec![b'y'; MAX_HOOK_OUTPUT_BYTES * 2];
    bytes[..MAX_HOOK_OUTPUT_BYTES].fill(b'x');
    let mut capture = Vec::new();
    let write = async move { writer.write_all(&bytes).await.unwrap() };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (read, ()) = tokio::join!(read_bounded(reader, &mut capture), write);
        read.unwrap();
    })
    .await
    .expect("overflow must drain without closing the writer");
    assert_eq!(capture.len(), MAX_HOOK_OUTPUT_BYTES + 1);
    let output = bounded_text(&capture, MAX_HOOK_OUTPUT_BYTES);
    assert_eq!(output.text, "x".repeat(MAX_HOOK_OUTPUT_BYTES));
    assert!(output.truncated);
}

/// The direct child's exit determines the outcome even if a descendant inherited its pipes.
#[cfg(unix)]
#[tokio::test]
async fn exiting_hook_does_not_wait_for_inherited_pipes() {
    let root = TempDir::new().unwrap();
    let command = HookCommandSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".into(),
            format!(
                "head -c {} /dev/zero; printf normal-stderr >&2; sleep 20 & printf '%s' \"$!\" > child-pid; exit 0",
                MAX_HOOK_OUTPUT_BYTES + 1
            ),
        ],
        working_directory: root.path().to_path_buf(),
    };
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        ProcessHookCommandRunner.run(&command),
    )
    .await;
    // A background child is only a fixture for the inherited pipe, so end its own bounded sleep.
    if let Ok(pid) = std::fs::read_to_string(root.path().join("child-pid")) {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid])
            .output();
    }
    let result = result
        .expect("a descendant holding output pipes must not delay completed Hook")
        .unwrap();
    assert!(matches!(
        result.finished,
        HookCommandFinished::Exited { code: Some(0) }
    ));
    assert_eq!(result.stderr.text, "normal-stderr");
    assert!(!result.stderr.truncated);
}

/// Starts a platform-native command which emits diagnostic stderr before signalling readiness.
#[cfg(unix)]
fn timeout_command(root: &Path) -> HookCommandSpec {
    HookCommandSpec {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".into(),
            "printf '%05000d' 0 >&2; printf ready > hook-ready; exec sleep 300".into(),
        ],
        working_directory: root.to_path_buf(),
    }
}

/// A short-lived Hook's ordinary non-zero exit still returns its diagnostic on either host.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn real_exit_preserves_stderr_and_exit_code() {
    let root = TempDir::new().unwrap();
    let mut command = timeout_command(root.path());
    *command.args.last_mut().unwrap() = if cfg!(windows) {
        "[Console]::Error.Write('normal-stderr'); exit 7".into()
    } else {
        "printf normal-stderr >&2; exit 7".into()
    };
    for _ in 0..3 {
        let result = ProcessHookCommandRunner.run(&command).await.unwrap();
        assert!(matches!(
            result.finished,
            HookCommandFinished::Exited { code: Some(7) }
        ));
        assert_eq!(result.stderr.text, "normal-stderr");
        assert!(!result.stderr.truncated);
    }
}

/// Starts a platform-native command which emits diagnostic stderr before signalling readiness.
#[cfg(windows)]
fn timeout_command(root: &Path) -> HookCommandSpec {
    let system_root = PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"));
    HookCommandSpec {
        program: system_root.join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe"),
        args: vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), "[Console]::Error.Write(('0' * 5000)); Set-Content -LiteralPath hook-ready -Value ready; Start-Sleep -Seconds 300".into()],
        working_directory: root.to_path_buf(),
    }
}

/// A real timeout preserves the emitted diagnostic and reports it with the same display cap.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn real_timeout_preserves_captured_stderr() {
    let root = TempDir::new().unwrap();
    let command = timeout_command(root.path());
    let ready = root.path().join("hook-ready");
    let advance = async {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !ready.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child must emit its diagnostic before the deadline is advanced");
        tokio::time::pause();
        tokio::time::advance(super::HOOK_COMMAND_TIMEOUT + Duration::from_secs(1)).await;
        tokio::time::resume();
    };
    let (result, ()) = tokio::join!(ProcessHookCommandRunner.run(&command), advance);
    let result = result.unwrap();
    assert!(matches!(result.finished, HookCommandFinished::TimedOut));
    assert_eq!(result.stderr.text, "0".repeat(5000));
    assert!(!result.stderr.truncated);
    let report = report_output(&result.stderr);
    assert_eq!(report.text, "0".repeat(MAX_HOOK_REPORT_OUTPUT_BYTES));
    assert!(report.truncated);
}

/// The timeout must terminate descendants, even when the direct child would also be killed on
/// drop. Probe the descendant separately before advancing the real runner's deadline.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn real_timeout_terminates_hook_descendant() {
    let root = TempDir::new().unwrap();
    let mut command = timeout_command(root.path());
    *command.args.last_mut().unwrap() = if cfg!(windows) {
        "$p=Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 300' -NoNewWindow -PassThru; Set-Content -LiteralPath child-pid -Value $p.Id; Start-Sleep -Seconds 300".into()
    } else {
        "sleep 300 & printf '%s' \"$!\" > child-pid; wait".into()
    };
    let marker = root.path().join("child-pid");
    let advance = async {
        let pid = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(text) = std::fs::read_to_string(&marker)
                    && let Ok(pid) = text.trim().parse::<u32>()
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Hook must start its descendant before timing out");
        assert!(descendant_is_running(&command, pid));
        tokio::time::pause();
        tokio::time::advance(super::HOOK_COMMAND_TIMEOUT + Duration::from_secs(1)).await;
        tokio::time::resume();
        pid
    };
    let (result, pid) = tokio::join!(ProcessHookCommandRunner.run(&command), advance);
    let terminated = tokio::time::timeout(Duration::from_secs(5), async {
        while descendant_is_running(&command, pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_ok();
    if !terminated {
        // Clean up only the remaining descendant created by this fixture before failing.
        #[cfg(unix)]
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .output();
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .output();
    }
    assert!(terminated, "Hook timeout did not terminate its descendant");
    assert!(matches!(
        result.unwrap().finished,
        HookCommandFinished::TimedOut
    ));
}

#[cfg(unix)]
fn descendant_is_running(_: &HookCommandSpec, pid: u32) -> bool {
    let result = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "stat="])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "process liveness probe failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let processes = String::from_utf8(result.stdout).expect("invalid process listing");
    processes.lines().any(|line| {
        let mut columns = line.split_whitespace();
        if columns.next().and_then(|value| value.parse::<u32>().ok()) != Some(pid) {
            return false;
        }
        // An orphan may remain as a zombie until its new parent reaps it.
        let state = columns.next().expect("missing process state");
        !state.starts_with(['Z', 'X'])
    })
}

#[cfg(windows)]
fn descendant_is_running(command: &HookCommandSpec, pid: u32) -> bool {
    let result = std::process::Command::new(&command.program)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$ErrorActionPreference = 'Stop'; $processes = Get-Process; if ($processes.Id -contains {pid}) {{ exit 0 }}; exit 2"
            ),
        ])
        .output()
        .unwrap();
    match result.status.code() {
        Some(0) => true,
        Some(2) => false,
        _ => panic!(
            "process liveness probe failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        ),
    }
}
