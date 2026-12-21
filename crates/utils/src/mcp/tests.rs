//! Component tests for the domain-free MCP probe client.
//!
//! stdio fixtures respawn this very test binary as the fake server so the success/failure matrix
//! needs no external interpreter; HTTP fixtures use a raw loopback TCP listener.

mod bounds;

use super::{
    MAX_STDERR_BYTES, ProbeError, ProbeOperation, ProbePhase, ProbeTransport, probe,
    probe_with_diagnostics,
};
use pretty_assertions::assert_eq;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

/// Selects the fake-server behavior when this test binary is respawned as a child process.
const FAKE_SERVER_ENV: &str = "ORA_UTILS_MCP_FAKE_SERVER";

/// Names the file where the launcher records the PID of its silent stderr holder.
const DESCENDANT_PID_FILE_ENV: &str = "ORA_UTILS_MCP_DESCENDANT_PID_FILE";

/// Spawns this test binary as a fake MCP stdio server in the given mode.
///
/// The harness noise the child prints (`running 1 test`, …) is not JSON, and the probe reader
/// skips non-JSON lines, so protocol frames are the only payloads ever accepted.
fn fake_server_transport(mode: &str) -> ProbeTransport {
    ProbeTransport::Stdio {
        command: std::env::current_exe().expect("test binary path"),
        args: vec![
            "--exact".to_string(),
            "mcp::tests::fake_mcp_stdio_server".to_string(),
            "--nocapture".to_string(),
        ],
        env: vec![(FAKE_SERVER_ENV.to_string(), mode.to_string())],
        cwd: None,
    }
}

/// Fake MCP stdio server entry point; without the env flag it is a no-op passing test.
#[test]
fn fake_mcp_stdio_server() {
    let Ok(mode) = std::env::var(FAKE_SERVER_ENV) else {
        return;
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let read_message = || -> Option<serde_json::Value> {
        let mut line = String::new();
        let read = stdin.lock().read_line(&mut line).expect("read stdin");
        if read == 0 {
            return None;
        }
        Some(serde_json::from_str(line.trim()).expect("request json"))
    };
    let mut write_message = |message: serde_json::Value| {
        writeln!(stdout, "{message}").expect("write stdout");
        stdout.flush().expect("flush stdout");
    };
    match mode.as_str() {
        "oversized-line" | "oversized-noise" | "oversized-tools" => {
            let request = read_message().expect("initialize");
            if mode == "oversized-tools" {
                write_message(serde_json::json!({"id": request["id"], "result": {}}));
                read_message().expect("initialized");
                read_message().expect("tools/list");
            }
            let block = if mode == "oversized-noise" {
                vec![b'\n'; 4096]
            } else {
                vec![b'x'; 4096]
            };
            for _ in 0..=super::protocol::MAX_RESPONSE_BYTES / block.len() {
                if stdout
                    .write_all(&block)
                    .and_then(|_| stdout.flush())
                    .is_err()
                {
                    break;
                }
            }
        }
        "exit" => std::process::exit(0),
        "stderr-exit-1" => {
            eprintln!("CODEHUB_TOKEN is required; refusing to start stdio MCP server");
            let _ = std::io::stderr().flush();
            std::process::exit(1);
        }
        "close-stdout-linger" => {
            let _ = read_message();
            close_stdout();
            std::thread::sleep(Duration::from_millis(300));
            std::process::exit(0);
        }
        "close-stdout-hang" => {
            let _ = read_message();
            close_stdout();
            std::thread::sleep(Duration::from_secs(10));
            std::process::exit(0);
        }
        "stderr-descendant-linger" => {
            // Wait for initialize before spawning the descendant: the probe finishes Windows Job
            // Object enrollment synchronously before writing that request, so the descendant is
            // created after enrollment instead of racing a fixed sleep.
            let request = read_message().expect("initialize");
            assert_eq!(request["method"], "initialize");
            close_stdin();
            close_stdout();
            let descendant =
                std::process::Command::new(std::env::current_exe().expect("test binary path"))
                    .args([
                        "--exact",
                        "mcp::tests::fake_mcp_stdio_server",
                        "--nocapture",
                    ])
                    .env(FAKE_SERVER_ENV, "stderr-holder-silent")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::inherit())
                    .spawn()
                    .expect("spawn silent stderr descendant");
            if let Ok(path) = std::env::var(DESCENDANT_PID_FILE_ENV) {
                std::fs::write(path, descendant.id().to_string()).expect("record descendant pid");
            }
            // Exit without answering initialize; the inherited stderr write end stays open.
            std::process::exit(1);
        }
        "stderr-holder-silent" => {
            // Hold the inherited stderr write end without reading or writing anything for longer
            // than every leak-check round so an unreclaimed descendant stays observable.
            std::thread::sleep(Duration::from_secs(15));
        }
        #[cfg(windows)]
        "windows-stderr-leak-runner" => {
            run_windows_stderr_leak_check();
        }
        "stderr-flood-hang" => {
            let line = format!("{}\n", "E".repeat(1023));
            let mut stderr = std::io::stderr().lock();
            // Emit > 64 KiB to exceed both OS pipe buffers and the 8 KiB tail cap.
            for _ in 0..96 {
                if stderr.write_all(line.as_bytes()).is_err() {
                    break;
                }
            }
            let _ = writeln!(stderr, "STDERR_FLOOD_TAIL_MARKER");
            let _ = stderr.flush();
            drop(stderr);
            while read_message().is_some() {}
        }
        "hang" => {
            // Read forever without answering; the probe's hard timeout must kill this process.
            while read_message().is_some() {}
        }
        "wrong-id" => {
            let request = read_message().expect("initialize");
            assert_eq!(request["method"], "initialize");
            write_message(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 99,
                "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
            }));
        }
        "ok" | "tools-error" | "slow-exit" => {
            let request = read_message().expect("initialize");
            assert_eq!(request["method"], "initialize");
            write_message(serde_json::json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "serverInfo": { "name": "fake", "version": "0" }
                }
            }));
            let notification = read_message().expect("initialized");
            assert_eq!(notification["method"], "notifications/initialized");
            let request = read_message().expect("tools/list");
            assert_eq!(request["method"], "tools/list");
            if mode == "tools-error" {
                write_message(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "error": { "code": -32000, "message": "tools unavailable" }
                }));
            } else {
                write_message(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": { "tools": [] }
                }));
            }
            // Stay alive until the probe closes stdin so clean teardown is exercised; the slow
            // variant then lingers, which only a probe that waits for the child can outlast.
            while read_message().is_some() {}
            if mode == "slow-exit" {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        other => panic!("unknown fake server mode {other}"),
    }
}

#[tokio::test]
async fn stdio_probe_succeeds_for_well_behaved_server() {
    let result = probe(fake_server_transport("ok"), Duration::from_secs(15)).await;
    assert_eq!(result, Ok(()));
}

/// A probe returns only after the child has exited, which is what makes reclamation certain.
#[tokio::test]
async fn stdio_probe_waits_for_child_exit_after_a_handshake() {
    let started = Instant::now();
    let result = probe(fake_server_transport("slow-exit"), Duration::from_secs(15)).await;
    assert_eq!(result, Ok(()));
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "probe returned before the child exited: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn stdio_probe_maps_missing_binary_to_spawn_failed() {
    let result = probe(
        ProbeTransport::Stdio {
            command: PathBuf::from("definitely-not-an-mcp-binary-xyz"),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        },
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(result, Err(ProbeError::SpawnFailed));
}

#[tokio::test]
async fn stdio_probe_maps_early_exit_to_exited_prematurely() {
    let result = probe(fake_server_transport("exit"), Duration::from_secs(15)).await;
    assert_eq!(result, Err(ProbeError::ExitedPrematurely));
}

#[tokio::test]
async fn stdio_probe_maps_wrong_id_answer_to_handshake_failed() {
    let result = probe(fake_server_transport("wrong-id"), Duration::from_secs(15)).await;
    assert_eq!(result, Err(ProbeError::HandshakeFailed));
}

#[tokio::test]
async fn stdio_probe_maps_tools_list_error_to_tools_unavailable() {
    let result = probe(
        fake_server_transport("tools-error"),
        Duration::from_secs(15),
    )
    .await;
    assert_eq!(result, Err(ProbeError::ToolsUnavailable));
}

/// A hung server must hit the hard timeout, and the kill + reap must not outlive it: the probe
/// returning promptly after the deadline is the observable proof no orphan is left running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_probe_maps_hang_to_timeout_and_reaps_promptly() {
    let started = Instant::now();
    let result = probe(fake_server_transport("hang"), Duration::from_millis(300)).await;
    assert_eq!(result, Err(ProbeError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "timeout probe must kill and reap instead of lingering: {:?}",
        started.elapsed()
    );
}

/// Closes this test child's OS stdin handle/fd so a later spawn does not inherit it.
fn close_stdin() {
    #[cfg(unix)]
    unsafe {
        libc::close(0);
    }
    #[cfg(windows)]
    unsafe {
        const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
        unsafe extern "system" {
            fn GetStdHandle(n_std_handle: u32) -> *mut core::ffi::c_void;
            fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        }
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        if !handle.is_null() {
            CloseHandle(handle);
        }
    }
}

/// Closes this test child's OS stdout handle/fd while keeping the process alive.
fn close_stdout() {
    let _ = std::io::stdout().flush();
    #[cfg(unix)]
    unsafe {
        libc::close(1);
    }
    #[cfg(windows)]
    unsafe {
        const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
        unsafe extern "system" {
            fn GetStdHandle(n_std_handle: u32) -> *mut core::ffi::c_void;
            fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        }
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if !handle.is_null() {
            CloseHandle(handle);
        }
    }
}

/// Early exit with stderr preserves exit code, phase/operation, and the stderr message.
#[tokio::test]
async fn stdio_probe_diagnostics_capture_stderr_and_exit_code_on_early_exit() {
    let failure = probe_with_diagnostics(
        fake_server_transport("stderr-exit-1"),
        Duration::from_secs(15),
    )
    .await
    .expect_err("early exit must fail");
    assert_eq!(failure.error, ProbeError::ExitedPrematurely);
    let diagnostics = failure
        .diagnostics
        .expect("stdio failure carries diagnostics");
    assert_eq!(diagnostics.phase, Some(ProbePhase::Initialize));
    assert!(
        matches!(
            diagnostics.operation,
            Some(ProbeOperation::Write | ProbeOperation::Flush | ProbeOperation::Eof)
        ),
        "unexpected operation: {:?}",
        diagnostics.operation
    );
    assert_eq!(diagnostics.exit_code, Some(1));
    assert_eq!(diagnostics.killed_by_host, Some(false));
    // `try_wait()` is strictly non-blocking at the failure boundary. On Windows and Linux kernels,
    // `exit(1)` closes the child's stdout handle before signaling the process handle, so
    // `process_exited` may legitimately be `false` at the instant of EOF while `reclaim_child`
    // immediately reaps `exit_code = 1` with `killed_by_host = false`.
    assert!(diagnostics.process_exited.is_some());
    let tail = diagnostics
        .stderr_tail
        .as_deref()
        .expect("stderr tail must be captured");
    assert!(
        tail.contains("CODEHUB_TOKEN is required; refusing to start stdio MCP server"),
        "missing expected stderr line: {tail}"
    );
    #[cfg(windows)]
    assert_eq!(diagnostics.exit_code_hex().as_deref(), Some("0x00000001"));
}

/// Closing stdout while the child stays alive records `process_exited = false` and still reaps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_probe_diagnostics_distinguish_closed_stdout_from_exited_process() {
    // Clean reclamation path: child lingers 300ms after closing stdout, well within the timeout.
    let failure = probe_with_diagnostics(
        fake_server_transport("close-stdout-linger"),
        Duration::from_secs(5),
    )
    .await
    .expect_err("closed stdout must fail");
    assert_eq!(failure.error, ProbeError::ExitedPrematurely);
    let diagnostics = failure
        .diagnostics
        .expect("stdio failure carries diagnostics");
    assert_eq!(diagnostics.phase, Some(ProbePhase::Initialize));
    assert_eq!(diagnostics.operation, Some(ProbeOperation::Eof));
    assert_eq!(
        diagnostics.io_error_kind,
        Some(std::io::ErrorKind::UnexpectedEof)
    );
    assert_eq!(diagnostics.process_exited, Some(false));
    assert_eq!(diagnostics.killed_by_host, Some(false));
    assert_eq!(diagnostics.exit_code, Some(0));

    // Host kill escalation path: child stays alive past the overall deadline after closing stdout.
    let killed_failure = probe_with_diagnostics(
        fake_server_transport("close-stdout-hang"),
        Duration::from_millis(250),
    )
    .await
    .expect_err("hung child after closed stdout must fail");
    assert_eq!(killed_failure.error, ProbeError::ExitedPrematurely);
    let killed_diagnostics = killed_failure
        .diagnostics
        .expect("stdio failure carries diagnostics");
    assert_eq!(killed_diagnostics.process_exited, Some(false));
    assert_eq!(killed_diagnostics.killed_by_host, Some(true));
}

/// Flooding stderr beyond 64 KiB never deadlocks the probe and retains only a bounded tail.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_probe_diagnostics_bound_flooding_stderr_without_deadlock() {
    let started = Instant::now();
    let failure = probe_with_diagnostics(
        fake_server_transport("stderr-flood-hang"),
        Duration::from_millis(800),
    )
    .await
    .expect_err("silent server flooding stderr must time out");
    assert_eq!(failure.error, ProbeError::Timeout);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "stderr flood must not deadlock probe teardown: {:?}",
        started.elapsed()
    );
    let diagnostics = failure
        .diagnostics
        .expect("stdio timeout carries diagnostics");
    assert_eq!(diagnostics.phase, Some(ProbePhase::Initialize));
    assert_eq!(diagnostics.operation, Some(ProbeOperation::Timeout));
    assert_eq!(
        diagnostics.io_error_kind,
        Some(std::io::ErrorKind::TimedOut)
    );
    assert_eq!(diagnostics.killed_by_host, Some(true));
    assert!(diagnostics.stderr_truncated);
    let tail = diagnostics
        .stderr_tail
        .as_deref()
        .expect("bounded stderr tail must be retained");
    assert!(
        tail.len() <= MAX_STDERR_BYTES,
        "stderr tail exceeded bound: {} > {MAX_STDERR_BYTES}",
        tail.len()
    );
    assert!(
        tail.contains("STDERR_FLOOD_TAIL_MARKER"),
        "ring buffer must retain the trailing marker: len={}",
        tail.len()
    );
}

/// On Windows, repeated probes with a silent descendant holding stderr must not accumulate
/// blocking reader threads or pipe handles, and must still reclaim the descendant process tree.
#[cfg(windows)]
#[test]
fn stdio_probe_releases_windows_stderr_reader_and_handles_for_silent_descendants() {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary path"))
        .args([
            "--exact",
            "mcp::tests::fake_mcp_stdio_server",
            "--nocapture",
        ])
        .env(FAKE_SERVER_ENV, "windows-stderr-leak-runner")
        .output()
        .expect("run leak-check child process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "leak-check runner failed: status={}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("WINDOWS_STDERR_LEAK_WARMUP_AND_CHECK_OK"),
        "leak-check marker missing\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

/// Runs repeated descendant-holding probes in a dedicated process so thread and handle counts
/// are not disturbed by other tests running in parallel in the main test binary.
#[cfg(windows)]
fn run_windows_stderr_leak_check() {
    const ROUNDS: usize = 6;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    runtime.block_on(async {
        // Warm up the runtime blocking pool so the baseline includes its idle stderr reader
        // thread; with the fix every later probe reuses it instead of adding a stuck thread.
        let warmup = probe_with_diagnostics(
            fake_server_transport("stderr-descendant-linger"),
            Duration::from_secs(5),
        )
        .await
        .expect_err("launcher exit with silent stderr descendant must fail");
        assert_eq!(warmup.error, ProbeError::ExitedPrematurely);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let before = ProbeResourceCounts::capture();

        for round in 0..ROUNDS {
            let pid_dir = tempfile::tempdir().expect("tempdir");
            let pid_path = pid_dir.path().join("descendant.pid");
            let ProbeTransport::Stdio {
                command,
                args,
                mut env,
                cwd,
            } = fake_server_transport("stderr-descendant-linger")
            else {
                unreachable!("fake server transport is stdio");
            };
            env.push((
                DESCENDANT_PID_FILE_ENV.to_string(),
                pid_path.to_string_lossy().into_owned(),
            ));
            let failure = probe_with_diagnostics(
                ProbeTransport::Stdio {
                    command,
                    args,
                    env,
                    cwd,
                },
                Duration::from_secs(5),
            )
            .await
            .expect_err("silent stderr descendant must keep the probe failing as before");
            assert_eq!(failure.error, ProbeError::ExitedPrematurely);
            let diagnostics = failure.diagnostics.expect("stdio diagnostics");
            assert_eq!(diagnostics.phase, Some(ProbePhase::Initialize));
            assert_eq!(diagnostics.exit_code, Some(1));
            assert_eq!(diagnostics.killed_by_host, Some(false));
            assert!(diagnostics.process_exited.is_some());

            let pid: u32 = std::fs::read_to_string(&pid_path)
                .expect("launcher must record descendant pid")
                .trim()
                .parse()
                .expect("descendant pid");
            let deadline = Instant::now() + Duration::from_secs(2);
            while process_alive(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                !process_alive(pid),
                "round {round}: silent stderr descendant {pid} survived probe teardown"
            );
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
        let after = ProbeResourceCounts::capture();
        println!(
            "WINDOWS_STDERR_LEAK_COUNTS before_threads={} after_threads={} before_handles={} after_handles={}",
            before.threads, after.threads, before.handles, after.handles
        );
        assert!(
            after.threads <= before.threads + 1,
            "blocking stderr reader threads grew across {ROUNDS} probes: before={} after={}",
            before.threads,
            after.threads
        );
        assert!(
            after.handles <= before.handles + 1,
            "probe pipe handles grew across {ROUNDS} probes: before={} after={}",
            before.handles,
            after.handles
        );
        println!("WINDOWS_STDERR_LEAK_WARMUP_AND_CHECK_OK");
    });
}

/// Thread and handle counts of the current process used by the Windows leak-check runner.
#[cfg(windows)]
struct ProbeResourceCounts {
    threads: u32,
    handles: u32,
}

#[cfg(windows)]
impl ProbeResourceCounts {
    /// Captures the current process's OS thread and handle counts.
    fn capture() -> Self {
        Self {
            threads: count_own_threads(),
            handles: count_own_handles(),
        }
    }
}

/// Counts every OS thread owned by the current process via a ToolHelp snapshot.
#[cfg(windows)]
fn count_own_threads() -> u32 {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    assert!(
        !snapshot.is_null() && snapshot != INVALID_HANDLE_VALUE,
        "CreateToolhelp32Snapshot failed: {}",
        std::io::Error::last_os_error()
    );
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut count = 0u32;
    let mut ok = unsafe { Thread32First(snapshot, &mut entry) };
    while ok != 0 {
        if entry.th32OwnerProcessID == own_pid {
            count += 1;
        }
        ok = unsafe { Thread32Next(snapshot, &mut entry) };
    }
    let _ = unsafe { CloseHandle(snapshot) };
    count
}

/// Counts open kernel handles in the current process.
#[cfg(windows)]
fn count_own_handles() -> u32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

    let mut count = 0u32;
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert!(
        ok != 0,
        "GetProcessHandleCount failed: {}",
        std::io::Error::last_os_error()
    );
    count
}

/// Reports whether `pid` still names a running process.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut exit_code = 0u32;
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    let _ = unsafe { CloseHandle(handle) };
    ok != 0 && exit_code == STILL_ACTIVE as u32
}

/// Spawn failures record the spawn phase and OS error kind without leaving stderr diagnostics.
#[tokio::test]
async fn stdio_probe_diagnostics_record_spawn_error_kind() {
    let failure = probe_with_diagnostics(
        ProbeTransport::Stdio {
            command: PathBuf::from("definitely-not-an-mcp-binary-xyz"),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        },
        Duration::from_secs(2),
    )
    .await
    .expect_err("missing binary must fail");
    assert_eq!(failure.error, ProbeError::SpawnFailed);
    let diagnostics = failure
        .diagnostics
        .expect("spawn failure carries diagnostics");
    assert_eq!(diagnostics.phase, Some(ProbePhase::Spawn));
    assert_eq!(diagnostics.operation, Some(ProbeOperation::Spawn));
    assert!(diagnostics.io_error_kind.is_some());
    assert!(diagnostics.stderr_tail.is_none());
}

/// HTTP probes keep their exact error classification and never attach stdio diagnostics.
#[tokio::test]
async fn http_probe_with_diagnostics_keeps_classification_without_response_text() {
    let (url, _bodies, server) = serve_responses(vec![RawResponse::empty("401 Unauthorized")]);
    let failure = probe_with_diagnostics(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(3),
    )
    .await
    .expect_err("401 must fail");
    assert_eq!(failure.error, ProbeError::HttpUnauthorized);
    assert!(failure.diagnostics.is_none());
    server.join().expect("server thread");
}

/// One raw HTTP request read from a fresh connection: request line, headers, then the body.
struct RawRequest {
    body: String,
}

/// One canned response the fixture serves for the next connection.
struct RawResponse {
    status: &'static str,
    content_type: &'static str,
    body: String,
    session_id: Option<&'static str>,
}

impl RawResponse {
    fn json(body: serde_json::Value) -> Self {
        Self {
            status: "200 OK",
            content_type: "application/json",
            body: body.to_string(),
            session_id: Some("session-1"),
        }
    }

    fn sse(payload: serde_json::Value) -> Self {
        Self {
            status: "200 OK",
            content_type: "text/event-stream",
            body: format!("event: message\ndata: {payload}\n\n"),
            session_id: Some("session-1"),
        }
    }

    fn empty(status: &'static str) -> Self {
        Self {
            status,
            content_type: "text/plain",
            body: String::new(),
            session_id: None,
        }
    }
}

/// Runs a loopback HTTP server that answers one request per queued response, calling `inspect`
/// with each received body. Returns the endpoint URL plus the received bodies on join.
fn serve_responses(
    responses: Vec<RawResponse>,
) -> (Url, mpsc::Receiver<String>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (body_tx, body_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        for response in responses {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let request = match read_request(stream.try_clone().expect("clone stream")) {
                Some(request) => request,
                None => return,
            };
            let _ = body_tx.send(request.body);
            let mut stream = stream;
            let mut head = format!(
                "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                response.status,
                response.content_type,
                response.body.len()
            );
            if let Some(session_id) = response.session_id {
                head.push_str(&format!("Mcp-Session-Id: {session_id}\r\n"));
            }
            head.push_str("\r\n");
            if stream
                .write_all(head.as_bytes())
                .and_then(|_| stream.write_all(response.body.as_bytes()))
                .is_err()
            {
                return;
            }
        }
    });
    (
        Url::parse(&format!("http://{addr}/mcp")).expect("url"),
        body_rx,
        handle,
    )
}

/// Reads one HTTP request with a Content-Length body; returns None on protocol surprise.
fn read_request(stream: std::net::TcpStream) -> Option<RawRequest> {
    let mut reader = BufReader::new(stream);
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).ok()?;
    Some(RawRequest {
        body: String::from_utf8(body).ok()?,
    })
}

fn initialize_ok() -> RawResponse {
    RawResponse::json(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "serverInfo": { "name": "http-fake", "version": "0" }
        }
    }))
}

fn tools_ok() -> RawResponse {
    RawResponse::json(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": { "tools": [] }
    }))
}

/// A complete JSON handshake, the notification ack, and the session teardown DELETE.
#[tokio::test]
async fn http_probe_succeeds_for_json_responses() {
    let (url, bodies, server) = serve_responses(vec![
        initialize_ok(),
        RawResponse::empty("202 Accepted"),
        tools_ok(),
        RawResponse::empty("200 OK"),
    ]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(result, Ok(()));
    server.join().expect("server thread");
    let bodies: Vec<String> = [bodies.recv(), bodies.recv(), bodies.recv()]
        .into_iter()
        .map(|body| body.expect("request body"))
        .collect();
    assert!(bodies[0].contains("\"initialize\""), "{}", bodies[0]);
    assert!(
        bodies[1].contains("notifications/initialized"),
        "{}",
        bodies[1]
    );
    assert!(bodies[2].contains("\"tools/list\""), "{}", bodies[2]);
}

/// Streamable HTTP servers may answer with an SSE frame instead of a bare JSON body.
#[tokio::test]
async fn http_probe_accepts_sse_framed_responses() {
    let (url, _bodies, server) = serve_responses(vec![
        RawResponse::sse(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
        })),
        RawResponse::empty("202 Accepted"),
        RawResponse::sse(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "tools": [] }
        })),
        RawResponse::empty("200 OK"),
    ]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(result, Ok(()));
    server.join().expect("server thread");
}

#[tokio::test]
async fn http_probe_maps_unauthorized() {
    let (url, _bodies, server) = serve_responses(vec![RawResponse::empty("401 Unauthorized")]);
    let result = probe(
        ProbeTransport::Http {
            url,
            // Deliberately secret-looking: the failure classification must never carry it back.
            headers: vec![("Authorization".into(), "Bearer secret-key".into())],
        },
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(result, Err(ProbeError::HttpUnauthorized));
    server.join().expect("server thread");
}

#[tokio::test]
async fn http_probe_maps_forbidden_to_unauthorized() {
    let (url, _bodies, server) = serve_responses(vec![RawResponse::empty("403 Forbidden")]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(result, Err(ProbeError::HttpUnauthorized));
    server.join().expect("server thread");
}

#[tokio::test]
async fn http_probe_maps_server_error() {
    let (url, _bodies, server) =
        serve_responses(vec![RawResponse::empty("503 Service Unavailable")]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(result, Err(ProbeError::HttpServerError));
    server.join().expect("server thread");
}

/// A 200 with a non-MCP body is a handshake failure: the endpoint answered but is not MCP.
#[tokio::test]
async fn http_probe_maps_non_mcp_body_to_handshake_failed() {
    let (url, _bodies, server) = serve_responses(vec![RawResponse {
        status: "200 OK",
        content_type: "text/html",
        body: "<html>not an mcp server</html>".to_string(),
        session_id: None,
    }]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(3),
    )
    .await;
    assert_eq!(result, Err(ProbeError::HandshakeFailed));
    server.join().expect("server thread");
}

/// A JSON-RPC error on tools/list after a good initialize means the tools surface failed.
#[tokio::test]
async fn http_probe_maps_tools_list_error_to_tools_unavailable() {
    let (url, _bodies, server) = serve_responses(vec![
        initialize_ok(),
        RawResponse::empty("202 Accepted"),
        RawResponse::json(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": { "code": -32000, "message": "tools unavailable" }
        })),
    ]);
    let result = probe(
        ProbeTransport::Http {
            url,
            headers: Vec::new(),
        },
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(result, Err(ProbeError::ToolsUnavailable));
    server.join().expect("server thread");
}

#[tokio::test]
async fn http_probe_maps_unreachable() {
    // A peer that accepts and immediately closes cannot complete any HTTP exchange. This is a
    // deterministic stand-in for a refused or reset connection, which behaves differently across
    // host firewalls (some silently drop instead of refusing).
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        // Exactly one connection is attempted before the client gives up.
        if let Ok((stream, _)) = listener.accept() {
            drop(stream);
        }
    });
    let result = probe(
        ProbeTransport::Http {
            url: Url::parse(&format!("http://{addr}/mcp")).expect("url"),
            headers: Vec::new(),
        },
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(result, Err(ProbeError::HttpUnreachable));
    server.join().expect("server thread");
}

/// A peer that accepts but never answers must hit the hard timeout, not a per-request one.
#[tokio::test]
async fn http_probe_maps_silent_peer_to_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        // The peer only needs to accept and stay silent. Reading the request can wait forever
        // after the probe cancels, so bound the accept instead of relying on a blocking join.
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    thread::sleep(Duration::from_secs(2));
                    drop(stream);
                    break;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("silent peer accept failed or timed out: {error}"),
            }
        }
    });
    let started = Instant::now();
    let result = probe(
        ProbeTransport::Http {
            url: Url::parse(&format!("http://{addr}/mcp")).expect("url"),
            headers: Vec::new(),
        },
        Duration::from_millis(300),
    )
    .await;
    assert_eq!(result, Err(ProbeError::Timeout));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "hard timeout must bound the whole handshake: {:?}",
        started.elapsed()
    );
    server.join().expect("server thread");
}
