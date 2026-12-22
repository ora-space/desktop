use super::{
    LocalProcessBackend, MAX_OUTPUT_FILE_BYTES, ScriptAttemptRegistry, TempScriptDir,
    execute_script_once, probe_interpreter, read_structured_output, resolve_working_dir,
    resolve_workspace_file,
};
use crate::workflow::run::script::backend::MAX_STDIO_CAPTURE_BYTES;
use ora_application::{
    NodeFailureKind, ScriptConfig, ScriptOutputField, ScriptRuntime, ScriptSource,
};
use pretty_assertions::assert_eq;
use serde_json::{Map, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn base_config(runtime: ScriptRuntime, source: ScriptSource) -> ScriptConfig {
    ScriptConfig {
        runtime,
        source,
        inputs: Vec::new(),
        outputs: Vec::new(),
        timeout_ms: 15_000,
        working_dir: None,
        env: BTreeMap::new(),
        retry: ScriptConfig::default_retry_policy(),
        execution_profile: None,
    }
}

fn require_node() {
    probe_interpreter(ScriptRuntime::JavaScript)
        .expect("Node.js interpreter must be installed to run script backend tests");
}

/// Windows must use a host-native Bash even when WSL's launchers precede Git on PATH.
#[cfg(windows)]
#[test]
fn windows_bash_skips_wsl_launchers_and_finds_git_installation() {
    let root = tempfile::tempdir().unwrap();
    let system = root.path().join("System32");
    let aliases = root.path().join("WindowsApps");
    let git_cmd = root.path().join("Git").join("cmd");
    let git_bin = root.path().join("Git").join("bin");
    for directory in [&system, &aliases, &git_cmd, &git_bin] {
        std::fs::create_dir_all(directory).unwrap();
    }
    std::fs::write(system.join("bash.exe"), "").unwrap();
    std::fs::write(aliases.join("bash.exe"), "").unwrap();
    std::fs::write(git_cmd.join("git.exe"), "").unwrap();
    std::fs::write(git_bin.join("bash.exe"), "").unwrap();
    assert!(super::adapter::find_windows_bash(&[system.clone(), aliases.clone()]).is_none());
    let interpreter = super::adapter::find_windows_bash(&[system, aliases, git_cmd]).unwrap();
    assert_eq!(interpreter.program, git_bin.join("bash.exe"));
}

#[test]
fn read_structured_output_strips_utf8_bom_and_enforces_size_limit() {
    let dir = tempfile::tempdir().expect("tempdir");

    // Windows PowerShell 5.1 writes UTF-8 BOM with `Set-Content -Encoding UTF8`.
    let bom_file = dir.path().join("bom.json");
    std::fs::write(&bom_file, "\u{feff}{\"ok\":true,\"answer\":42}").expect("write bom json");
    let parsed = read_structured_output(&bom_file)
        .expect("BOM-prefixed JSON must parse")
        .expect("JSON object present");
    assert_eq!(parsed, json!({ "ok": true, "answer": 42 }));

    // Output file larger than MAX_OUTPUT_FILE_BYTES must be rejected.
    let huge_file = dir.path().join("huge.json");
    let file = std::fs::File::create(&huge_file).expect("create huge file");
    file.set_len(MAX_OUTPUT_FILE_BYTES + 1)
        .expect("set len past limit");
    let err = read_structured_output(&huge_file).expect_err("oversized output file must fail");
    assert!(
        err.contains("exceeds"),
        "expected size limit error, got: {err}"
    );
}

#[test]
fn temp_script_dir_is_cleaned_up_on_drop_and_restricted_on_unix() {
    let temp = TempScriptDir::create().expect("create temp dir");
    let path = temp.path().to_path_buf();
    assert!(path.is_dir(), "temp dir must exist while guard is alive");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("stat temp dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "temp dir must be private (0700)");

        // Also verify `inputs.json` written by the adapter is private (0600), not 0644.
        let workspace = tempfile::tempdir().expect("workspace tempdir");
        let adapter = super::adapter::adapter_for(ScriptRuntime::JavaScript);
        let config = base_config(
            ScriptRuntime::JavaScript,
            ScriptSource::Inline {
                code: "function main() { return {}; }".to_string(),
            },
        );
        let mut inputs = Map::new();
        inputs.insert("secret".to_string(), json!("top-secret"));
        if adapter
            .prepare_invocation(
                &config,
                &inputs,
                workspace.path(),
                &path,
                /*workspace_snapshot*/ None,
                /*isolated*/ false,
            )
            .is_ok()
        {
            let inputs_mode = std::fs::metadata(path.join("inputs.json"))
                .expect("stat inputs.json")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(inputs_mode, 0o600, "inputs.json must be private (0600)");
        }
    }

    drop(temp);
    assert!(
        !path.exists(),
        "temp dir must be removed when TempScriptDir drops"
    );
}

#[test]
fn working_dir_and_workspace_file_reject_escape_and_symlinks_outside_workspace() {
    let outer = tempfile::tempdir().expect("outer tempdir");
    let workspace = outer.path().join("workspace");
    let outside = outer.path().join("outside");
    std::fs::create_dir_all(&workspace).expect("mkdir workspace");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    let outside_script = outside.join("leak.js");
    std::fs::write(&outside_script, "console.log('escaped');").expect("write outside script");

    // Relative traversal in working_dir must be rejected.
    assert!(
        resolve_working_dir(&workspace, Some("../outside")).is_err(),
        "parent traversal workingDir must be rejected"
    );
    assert!(
        resolve_workspace_file(&workspace, "../outside/leak.js").is_err(),
        "parent traversal workspaceFile must be rejected"
    );

    // Symlink pointing outside the workspace must be rejected when symlinks can be created.
    let linked_dir = workspace.join("link_dir");
    let linked_file = workspace.join("link_file.js");
    #[cfg(unix)]
    let (dir_linked, file_linked) = (
        std::os::unix::fs::symlink(&outside, &linked_dir).is_ok(),
        std::os::unix::fs::symlink(&outside_script, &linked_file).is_ok(),
    );
    #[cfg(windows)]
    let (dir_linked, file_linked) = (
        std::os::windows::fs::symlink_dir(&outside, &linked_dir).is_ok(),
        std::os::windows::fs::symlink_file(&outside_script, &linked_file).is_ok(),
    );
    if dir_linked {
        assert!(
            resolve_working_dir(&workspace, Some("link_dir")).is_err(),
            "symlink workingDir escaping workspace must be rejected"
        );
    }
    if file_linked {
        assert!(
            resolve_workspace_file(&workspace, "link_file.js").is_err(),
            "symlink workspaceFile escaping workspace must be rejected"
        );
    }
}

#[tokio::test]
async fn javascript_inline_separates_stdout_from_structured_json_and_reads_workspace_file() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("data.txt"), "hello-workspace").expect("write fixture");

    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: r#"
const fs = require('fs');
async function main(inputs) {
  console.log('debug log line');
  const fileText = fs.readFileSync('data.txt', 'utf8');
  return {
    greeting: `${inputs.name}:${fileText}`,
    count: inputs.items.length,
    extraIgnored: true,
  };
}
"#
            .to_string(),
        },
    );
    config.outputs = vec![
        ScriptOutputField {
            name: "greeting".to_string(),
            value_type: "string".to_string(),
        },
        ScriptOutputField {
            name: "count".to_string(),
            value_type: "number".to_string(),
        },
    ];

    let mut inputs = Map::new();
    inputs.insert("name".to_string(), json!("ora"));
    inputs.insert("items".to_string(), json!(["a", "b", "c"]));

    let result = execute_script_once(
        &config,
        &inputs,
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("javascript script succeeds");

    assert_eq!(result.exit_code, 0);
    assert!(result.stdout.contains("debug log line"));
    assert_eq!(result.outputs["greeting"], json!("ora:hello-workspace"));
    assert_eq!(result.outputs["count"], json!(3));
    assert!(!result.outputs.contains_key("extraIgnored"));
}

#[tokio::test]
async fn workspace_file_strictly_requires_ora_output_file_and_rejects_stdout_json_fallback() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("package.json"), r#"{"type":"commonjs"}"#)
        .expect("write fixture package type");
    let scripts_dir = dir.path().join("scripts");
    std::fs::create_dir_all(&scripts_dir).expect("mkdir");
    std::fs::write(
        scripts_dir.join("stdout_only.js"),
        r#"console.log(JSON.stringify({ answer: 42 }));"#,
    )
    .expect("write stdout-only script");

    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::WorkspaceFile {
            path: "scripts/stdout_only.js".to_string(),
            args: Vec::new(),
        },
    );
    config.outputs = vec![ScriptOutputField {
        name: "answer".to_string(),
        value_type: "integer".to_string(),
    }];

    let err = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect_err("stdout JSON must not satisfy declared outputs without ORA_OUTPUT_FILE");
    assert_eq!(err.kind, NodeFailureKind::ScriptOutputSchemaMismatch);
}

#[tokio::test]
async fn workspace_file_execution_and_nonzero_exit_classification() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("package.json"), r#"{"type":"commonjs"}"#)
        .expect("write fixture package type");
    let scripts_dir = dir.path().join("scripts");
    std::fs::create_dir_all(&scripts_dir).expect("mkdir");
    std::fs::write(
        scripts_dir.join("echo_out.js"),
        r#"
const fs = require('fs');
const inputs = JSON.parse(fs.readFileSync(process.env.ORA_INPUTS_FILE, 'utf8'));
fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({ echoed: inputs.msg, arg: process.argv[2] }));
"#,
    )
    .expect("write script");

    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::WorkspaceFile {
            path: "scripts/echo_out.js".to_string(),
            args: vec!["--flag".to_string()],
        },
    );
    config.outputs = vec![
        ScriptOutputField {
            name: "echoed".to_string(),
            value_type: "string".to_string(),
        },
        ScriptOutputField {
            name: "arg".to_string(),
            value_type: "string".to_string(),
        },
    ];
    let mut inputs = Map::new();
    inputs.insert("msg".to_string(), json!("ping"));

    let ok = execute_script_once(
        &config,
        &inputs,
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("workspace file succeeds");
    assert_eq!(ok.outputs["echoed"], json!("ping"));
    assert_eq!(ok.outputs["arg"], json!("--flag"));

    let fail_config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: "function main() { console.error('boom'); process.exit(7); }".to_string(),
        },
    );
    let err = execute_script_once(
        &fail_config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect_err("non-zero exit must fail");
    assert_eq!(err.kind, NodeFailureKind::ScriptNonZeroExit);
    assert_eq!(err.exit_code, Some(7));
    assert!(err.stderr.contains("boom"));
}

/// Command-only nodes have no structured-output obligation, even when they emit a log line.
#[tokio::test]
async fn command_scripts_succeed_without_declared_outputs_or_output_file() {
    for (runtime, code) in [
        (ScriptRuntime::Bash, "printf 'command-completed\\n'"),
        (
            ScriptRuntime::PowerShell,
            "Write-Output 'command-completed'",
        ),
    ] {
        if probe_interpreter(runtime).is_err() {
            eprintln!("skipping unavailable interpreter: {runtime:?}");
            continue;
        }
        let workspace = tempfile::tempdir().unwrap();
        let config = base_config(runtime, ScriptSource::Inline { code: code.into() });
        let result = execute_script_once(
            &config,
            &Map::new(),
            workspace.path(),
            &LocalProcessBackend,
            CancellationToken::new(),
        )
        .await
        .expect("zero exit without a structured output file must succeed");
        assert_eq!(result.exit_code, 0);
        assert!(result.raw_output.is_none());
        assert!(result.stdout.contains("command-completed"));
        assert_eq!(result.outputs["exitCode"], json!(0));
        assert_eq!(result.outputs.len(), 3);
    }
}

#[test]
fn build_spec_filters_unlisted_host_env_and_protects_runtime_io_env_vars() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut extra_env = BTreeMap::new();
    extra_env.insert(
        "ORA_INPUTS_FILE".to_string(),
        "/runtime/inputs.json".to_string(),
    );
    extra_env.insert(
        "ORA_OUTPUT_FILE".to_string(),
        "/runtime/output.json".to_string(),
    );
    let mut explicit_env = BTreeMap::new();
    explicit_env.insert("CUSTOM_FLAG".to_string(), "enabled-42".to_string());
    explicit_env.insert(
        "ORA_INPUTS_FILE".to_string(),
        "/hijacked/inputs.json".to_string(),
    );
    explicit_env.insert(
        "ORA_OUTPUT_FILE".to_string(),
        "/hijacked/output.json".to_string(),
    );
    let request = super::ScriptBackendRequest {
        invocation: super::adapter::PreparedInvocation {
            program: std::path::PathBuf::from("node"),
            args: Vec::new(),
            extra_env,
            output_file: std::path::PathBuf::from("/runtime/output.json"),
        },
        cwd: dir.path().to_path_buf(),
        explicit_env,
        timeout: Duration::from_secs(5),
    };
    let fake_host_env = vec![
        ("PATH".to_string(), "/usr/bin".to_string()),
        (
            "ORA_SCRIPT_TEST_HOST_SECRET".to_string(),
            "do-not-leak".to_string(),
        ),
        (
            "AWS_SECRET_ACCESS_KEY".to_string(),
            "top-secret".to_string(),
        ),
    ];

    let spec = LocalProcessBackend::build_spec_with_host_env(&request, fake_host_env);
    let envs: BTreeMap<String, String> = spec
        .envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();

    assert_eq!(envs.get("PATH").map(String::as_str), Some("/usr/bin"));
    assert_eq!(
        envs.get("CUSTOM_FLAG").map(String::as_str),
        Some("enabled-42")
    );
    assert!(!envs.contains_key("ORA_SCRIPT_TEST_HOST_SECRET"));
    assert!(!envs.contains_key("AWS_SECRET_ACCESS_KEY"));
    assert_eq!(
        envs.get("ORA_INPUTS_FILE").map(String::as_str),
        Some("/runtime/inputs.json"),
        "node env must not override ORA_INPUTS_FILE"
    );
    assert_eq!(
        envs.get("ORA_OUTPUT_FILE").map(String::as_str),
        Some("/runtime/output.json"),
        "node env must not override ORA_OUTPUT_FILE"
    );
}

#[tokio::test]
async fn explicit_env_is_injected_runtime_io_vars_are_protected_and_temp_dir_is_cleaned() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");

    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: r#"
function main() {
  return {
    explicit: process.env.CUSTOM_FLAG || '',
    inputsFile: process.env.ORA_INPUTS_FILE || '',
    outputFile: process.env.ORA_OUTPUT_FILE || '',
  };
}
"#
            .to_string(),
        },
    );
    config
        .env
        .insert("CUSTOM_FLAG".to_string(), "enabled-42".to_string());
    // Attempting to override runtime-managed I/O channels must have no effect.
    config
        .env
        .insert("ORA_OUTPUT_FILE".to_string(), "hijacked.json".to_string());
    config.env.insert(
        "ORA_INPUTS_FILE".to_string(),
        "hijacked_in.json".to_string(),
    );
    config.outputs = vec![
        ScriptOutputField {
            name: "explicit".to_string(),
            value_type: "string".to_string(),
        },
        ScriptOutputField {
            name: "inputsFile".to_string(),
            value_type: "string".to_string(),
        },
        ScriptOutputField {
            name: "outputFile".to_string(),
            value_type: "string".to_string(),
        },
    ];

    let res = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("script with explicit env succeeds");

    assert_eq!(res.outputs["explicit"], json!("enabled-42"));
    assert_ne!(res.outputs["outputFile"], json!("hijacked.json"));
    assert_ne!(res.outputs["inputsFile"], json!("hijacked_in.json"));

    // Temp dir (parent of ORA_INPUTS_FILE) must be removed after execute_script_once returns.
    let inputs_path = std::path::PathBuf::from(res.outputs["inputsFile"].as_str().unwrap());
    let temp_parent = inputs_path.parent().expect("inputs.json has temp parent");
    assert!(
        !temp_parent.exists(),
        "temporary script directory must be cleaned up on exit"
    );
}

#[tokio::test]
async fn pre_cancelled_token_skips_spawning_interpreter() {
    use super::{ScriptBackendError, ScriptBackendRequest, ScriptExecutionBackend};

    let dir = tempfile::tempdir().expect("tempdir");
    let cancel = CancellationToken::new();
    cancel.cancel();

    // Use a nonexistent program path so any attempt to spawn fails with `SpawnOrIo`.
    // Returning `Cancelled` proves `LocalProcessBackend::execute` returned before spawning.
    let request = ScriptBackendRequest {
        invocation: super::adapter::PreparedInvocation {
            program: std::path::PathBuf::from("ora-nonexistent-interpreter-must-not-spawn"),
            args: Vec::new(),
            extra_env: BTreeMap::new(),
            output_file: dir.path().join("output.json"),
        },
        cwd: dir.path().to_path_buf(),
        explicit_env: BTreeMap::new(),
        timeout: Duration::from_secs(5),
    };

    let err = LocalProcessBackend
        .execute(request, cancel)
        .await
        .expect_err("pre-cancelled token must return Cancelled before spawning");
    assert!(
        matches!(err, ScriptBackendError::Cancelled),
        "expected Cancelled before spawn, got: {err:?}"
    );
}

#[tokio::test]
async fn script_attempt_guard_drop_without_finish_reports_error() {
    let registry = Arc::new(ScriptAttemptRegistry::default());
    let attempt_id = ora_domain::WorkflowNodeRunId::new("dropped-guard-attempt");
    let guard = registry.register(attempt_id.clone());
    let cancel = guard.cancel_token();
    let driver = tokio::spawn(async move {
        cancel.cancelled().await;
        // Drop without calling `finish(...)`, simulating a panic or abnormal driver exit.
        drop(guard);
    });

    let err = registry
        .stop_and_wait(&attempt_id)
        .await
        .expect_err("guard dropped without explicit finish must default to Err");
    assert!(err.contains("without confirming process tree teardown"));
    driver.await.expect("driver joined");
    assert!(
        registry.is_empty(),
        "dropping ScriptAttemptGuard must remove its entry from the registry"
    );
    registry
        .stop_and_wait(&attempt_id)
        .await
        .expect("subsequent stop_and_wait on removed attempt must return Ok(())");
}

#[test]
fn map_wait_exit_error_returns_non_retryable_tree_termination_unconfirmed() {
    let io_err = std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "process tree still has live descendants after termination grace period",
    );
    let backend_err = super::backend::map_wait_exit_error(io_err);
    assert!(
        matches!(
            &backend_err,
            super::ScriptBackendError::TreeTerminationUnconfirmed(msg)
                if msg.contains("process tree still has live descendants")
        ),
        "wait() error must map to TreeTerminationUnconfirmed, not SpawnOrIo: {backend_err:?}"
    );
    let failure = super::map_backend_error(backend_err);
    assert_eq!(
        failure.kind,
        ora_application::NodeFailureKind::ScriptStopUnconfirmed
    );
    assert!(!failure.kind.auto_retry());
    assert!(!failure.kind.resumable());
}

#[tokio::test]
async fn script_attempt_registry_surfaces_unconfirmed_stop_outcome() {
    let registry = Arc::new(ScriptAttemptRegistry::default());
    let attempt_id = ora_domain::WorkflowNodeRunId::new("unconfirmed-attempt");
    let guard = registry.register(attempt_id.clone());
    let cancel = guard.cancel_token();
    let driver = tokio::spawn(async move {
        cancel.cancelled().await;
        guard.finish(Err("process tree still alive".to_string()));
    });

    let err = registry
        .stop_and_wait(&attempt_id)
        .await
        .expect_err("unconfirmed tree teardown must return Err");
    assert!(err.contains("process tree still alive"));
    driver.await.expect("driver joined");
}

#[tokio::test]
async fn stdout_exceeding_capture_limit_is_truncated() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let over_limit = MAX_STDIO_CAPTURE_BYTES + 32 * 1024;
    let config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: format!(
                "function main() {{ process.stdout.write('A'.repeat({over_limit})); return {{}}; }}"
            ),
        },
    );

    let res = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("large stdout script succeeds with truncation");

    assert!(
        res.stdout.ends_with("...[output truncated]"),
        "oversized stdout must include truncation marker"
    );
    assert!(res.stdout.len() <= MAX_STDIO_CAPTURE_BYTES + 64);
}

#[tokio::test]
async fn cancellation_stops_running_script_tree_and_is_not_auto_retried() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("heartbeat.txt");
    let marker_json = serde_json::to_string(&marker.to_string_lossy().into_owned()).unwrap();

    let config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: format!(
                r#"
const fs = require('fs');
async function main() {{
  const target = {marker_json};
  for (let i = 0; i < 200; i++) {{
    fs.writeFileSync(target, String(i));
    await new Promise((r) => setTimeout(r, 50));
  }}
  return {{}};
}}
"#
            ),
        },
    );

    let registry = Arc::new(ScriptAttemptRegistry::default());
    let attempt_id = ora_domain::WorkflowNodeRunId::new("cancel-attempt-1");
    let guard = registry.register(attempt_id.clone());
    let cancel = guard.cancel_token();
    let workspace = dir.path().to_path_buf();

    let task = tokio::spawn(async move {
        let result = execute_script_once(
            &config,
            &Map::new(),
            &workspace,
            &LocalProcessBackend,
            cancel,
        )
        .await;
        match &result {
            Err(err) if err.stop_unconfirmed => guard.finish(Err(err.message.clone())),
            _ => guard.finish(Ok(())),
        }
        result
    });

    // Wait until the script has actually started and written its marker file.
    let wait_start = Instant::now();
    while !marker.exists() && wait_start.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(marker.exists(), "script must have started writing marker");

    let stop_started = Instant::now();
    registry
        .stop_and_wait(&attempt_id)
        .await
        .expect("cancelled script tree must confirm exit");
    assert!(
        stop_started.elapsed() < Duration::from_secs(5),
        "cancellation must stop the running script promptly"
    );

    let err = task
        .await
        .expect("task join")
        .expect_err("cancelled script must return Err");
    assert!(err.cancelled, "cancelled flag must be set");
    assert!(
        !err.kind.auto_retry(),
        "cancelled script failure kind must never auto-retry"
    );

    // Prove the process is no longer writing after stop_and_wait returned.
    let snapshot_after_stop = std::fs::read_to_string(&marker).unwrap_or_default();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let snapshot_later = std::fs::read_to_string(&marker).unwrap_or_default();
    assert_eq!(
        snapshot_after_stop, snapshot_later,
        "cancelled script must stop writing workspace after stop_and_wait"
    );
}

#[tokio::test]
async fn exiting_script_kills_background_descendants_and_does_not_hang_on_open_pipes() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let heartbeat = dir.path().join("child_heartbeat.txt");
    let heartbeat_json = serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();

    // Parent spawns a background child that inherits stdout/stderr AND periodically writes a file,
    // then parent exits 0 immediately. With kill_tree_on_exit + bounded pipe drain, the attempt
    // must complete promptly (not wait 30s for the child) and the child must be terminated.
    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: format!(
                r#"
const {{ spawn }} = require('child_process');
const fs = require('fs');
async function main() {{
  const target = {heartbeat_json};
  const child = spawn(
    process.execPath,
    ['-e', 'const fs=require("fs"); const p=' + JSON.stringify(target) + '; fs.writeFileSync(p, String(Date.now())); setInterval(()=>fs.writeFileSync(p, String(Date.now())), 50); setTimeout(()=>{{}}, 30000);'],
    {{ stdio: 'inherit' }}
  );
  child.unref();
  const deadline = Date.now() + 5000;
  while (!fs.existsSync(target) && Date.now() < deadline) {{
    await new Promise((r) => setTimeout(r, 25));
  }}
  return {{ done: true }};
}}
"#
            ),
        },
    );
    config.timeout_ms = 15_000;
    config.outputs = vec![ScriptOutputField {
        name: "done".to_string(),
        value_type: "boolean".to_string(),
    }];

    let started = Instant::now();
    let res = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("parent exited cleanly and descendants must be killed");
    assert_eq!(res.outputs["done"], json!(true));
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "attempt must not hang waiting on background descendant pipes (elapsed {:?})",
        started.elapsed()
    );

    // Wait briefly and verify the background descendant actually wrote once and then stopped.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let first = std::fs::read_to_string(&heartbeat).unwrap_or_default();
    assert!(
        !first.is_empty(),
        "background descendant must have written its heartbeat before parent exit"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    let second = std::fs::read_to_string(&heartbeat).unwrap_or_default();
    assert_eq!(
        first, second,
        "background descendant must not survive after script attempt exits"
    );
}

#[tokio::test]
async fn script_timeout_kills_process_and_reports_timeout_kind() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: "async function main() { await new Promise((r) => setTimeout(r, 10000)); return {}; }"
                .to_string(),
        },
    );
    config.timeout_ms = 1_000;

    let started = Instant::now();
    let err = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect_err("sleeping script must time out");
    assert_eq!(err.kind, NodeFailureKind::ScriptTimeout);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timeout must terminate promptly"
    );
}

#[tokio::test]
async fn powershell_default_template_with_utf8_encoding_succeeds_on_windows() {
    if !cfg!(windows) {
        return;
    }
    probe_interpreter(ScriptRuntime::PowerShell).expect("PowerShell must be available on Windows");
    let dir = tempfile::tempdir().expect("tempdir");
    let mut config = base_config(
        ScriptRuntime::PowerShell,
        ScriptSource::Inline {
            code: r#"
Write-Output "ps-log"
$payload = @{ echoed = $env:ORA_INPUT_GREETING } | ConvertTo-Json -Compress
Set-Content -Path $env:ORA_OUTPUT_FILE -Value $payload -Encoding UTF8
"#
            .to_string(),
        },
    );
    config.outputs = vec![ScriptOutputField {
        name: "echoed".to_string(),
        value_type: "string".to_string(),
    }];
    let mut inputs = Map::new();
    inputs.insert("greeting".to_string(), json!("hello-ps"));
    let res = execute_script_once(
        &config,
        &inputs,
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("PowerShell 5.1 Set-Content -Encoding UTF8 (BOM) must succeed");
    assert!(res.stdout.contains("ps-log"));
    assert_eq!(res.outputs["echoed"], json!("hello-ps"));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_script_spawning_child_immediately_is_cleaned_up_by_job_object() {
    require_node();
    let dir = tempfile::tempdir().expect("tempdir");
    let heartbeat = dir.path().join("win_immediate_child.txt");
    let heartbeat_json = serde_json::to_string(&heartbeat.to_string_lossy().into_owned()).unwrap();

    // Spawn a child immediately at script startup (no initial delay), then exit after giving
    // the child a moment to start writing. The Windows Job Object teardown must terminate the
    // child and confirm `ActiveProcesses == 0` before returning.
    let config = base_config(
        ScriptRuntime::JavaScript,
        ScriptSource::Inline {
            code: format!(
                r#"
const {{ spawn }} = require('child_process');
const fs = require('fs');
const target = {heartbeat_json};
const child = spawn(
  process.execPath,
  ['-e', 'const fs=require("fs"); const p=' + JSON.stringify(target) + '; fs.writeFileSync(p, String(Date.now())); setInterval(()=>fs.writeFileSync(p, String(Date.now())), 40); setTimeout(()=>{{}}, 20000);'],
  {{ stdio: 'ignore' }}
);
child.unref();
async function main() {{
  const deadline = Date.now() + 5000;
  while (!fs.existsSync(target) && Date.now() < deadline) {{
    await new Promise((r) => setTimeout(r, 25));
  }}
  return {{}};
}}
"#
            ),
        },
    );

    let res = execute_script_once(
        &config,
        &Map::new(),
        dir.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("windows immediate-child script succeeds and drains Job Object");
    assert_eq!(res.exit_code, 0);

    tokio::time::sleep(Duration::from_millis(120)).await;
    let first = std::fs::read_to_string(&heartbeat).unwrap_or_default();
    assert!(
        !first.is_empty(),
        "immediate child on Windows must have written its heartbeat before parent exit"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    let second = std::fs::read_to_string(&heartbeat).unwrap_or_default();
    assert_eq!(
        first, second,
        "child spawned immediately on Windows must not keep writing after Job Object teardown"
    );
}

#[test]
fn python_adapter_isolates_only_non_local_launches_with_flags_before_script_path() {
    let Ok(resolved) = probe_interpreter(ScriptRuntime::Python) else {
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace tempdir");
    let script_file = workspace.path().join("hello.py");
    std::fs::write(&script_file, "print('hi')\n").expect("write script file");

    let adapter = super::adapter::adapter_for(ScriptRuntime::Python);
    let prefix_len = resolved.prefix_args.len();

    let inline_config = base_config(
        ScriptRuntime::Python,
        ScriptSource::Inline {
            code: "def main(inputs):\n    return {}\n".to_string(),
        },
    );
    let file_config = base_config(
        ScriptRuntime::Python,
        ScriptSource::WorkspaceFile {
            path: "hello.py".to_string(),
            args: vec!["--flag".to_string(), "value".to_string()],
        },
    );

    // Local launches keep the original arguments (no `-I` or `-s`) and set UTF-8 env vars.
    let local_inline_temp = TempScriptDir::create().expect("temp dir");
    let local_inline = adapter
        .prepare_invocation(
            &inline_config,
            &Map::new(),
            workspace.path(),
            local_inline_temp.path(),
            None,
            /*isolated*/ false,
        )
        .expect("prepare local inline python invocation");
    assert_eq!(
        local_inline.args.len(),
        prefix_len + 2,
        "local inline python args should only contain prefix + wrapper + user script, got: {:?}",
        local_inline.args
    );
    assert!(
        !local_inline
            .args
            .iter()
            .any(|arg| arg == "-s" || arg == "-I"),
        "local python launch must not pass -s or -I, got: {:?}",
        local_inline.args
    );
    assert_eq!(
        local_inline.extra_env.get("PYTHONUTF8").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        local_inline
            .extra_env
            .get("PYTHONIOENCODING")
            .map(String::as_str),
        Some("utf-8")
    );

    // Non-local inline launches place `-I -X utf8` immediately before the wrapper path.
    let isolated_inline_temp = TempScriptDir::create().expect("temp dir");
    let isolated_inline = adapter
        .prepare_invocation(
            &inline_config,
            &Map::new(),
            workspace.path(),
            isolated_inline_temp.path(),
            None,
            /*isolated*/ true,
        )
        .expect("prepare isolated inline python invocation");
    assert_eq!(
        &isolated_inline.args[prefix_len..prefix_len + 3],
        &[
            std::ffi::OsString::from("-I"),
            std::ffi::OsString::from("-X"),
            std::ffi::OsString::from("utf8"),
        ],
        "isolated inline python must place -I -X utf8 before the wrapper path, got: {:?}",
        isolated_inline.args
    );
    assert_eq!(
        isolated_inline.args[prefix_len + 3],
        isolated_inline_temp
            .path()
            .join("ora_runner.py")
            .into_os_string()
    );
    assert_eq!(
        isolated_inline.args[prefix_len + 4],
        isolated_inline_temp
            .path()
            .join("user_script.py")
            .into_os_string()
    );

    // Non-local workspaceFile launches place `-I -X utf8` immediately before the script path.
    let isolated_file_temp = TempScriptDir::create().expect("temp dir");
    let isolated_file = adapter
        .prepare_invocation(
            &file_config,
            &Map::new(),
            workspace.path(),
            isolated_file_temp.path(),
            Some(&script_file),
            /*isolated*/ true,
        )
        .expect("prepare isolated file python invocation");
    assert_eq!(
        &isolated_file.args[prefix_len..prefix_len + 3],
        &[
            std::ffi::OsString::from("-I"),
            std::ffi::OsString::from("-X"),
            std::ffi::OsString::from("utf8"),
        ],
        "isolated file python must place -I -X utf8 before the script path, got: {:?}",
        isolated_file.args
    );
    assert_eq!(
        isolated_file.args[prefix_len + 3],
        script_file.into_os_string()
    );
    assert_eq!(
        &isolated_file.args[prefix_len + 4..],
        &[
            std::ffi::OsString::from("--flag"),
            std::ffi::OsString::from("value"),
        ]
    );
}

#[tokio::test]
async fn local_python_imports_user_site_while_isolated_inline_and_file_scripts_block_it() {
    let Ok(resolved) = probe_interpreter(ScriptRuntime::Python) else {
        return;
    };
    let workspace = tempfile::tempdir().expect("workspace tempdir");
    let user_base = tempfile::tempdir().expect("user base tempdir");

    // Ask the resolved Python interpreter where its user site-packages directory lives for
    // `PYTHONUSERBASE` so this test works identically on Windows, macOS, and Linux.
    let probe_output = std::process::Command::new(&resolved.program)
        .args(&resolved.prefix_args)
        .args(["-c", "import site; print(site.getusersitepackages())"])
        .env("PYTHONUSERBASE", user_base.path())
        .output()
        .expect("probe python user site-packages");
    assert!(
        probe_output.status.success(),
        "failed to query python user site-packages: {}",
        String::from_utf8_lossy(&probe_output.stderr)
    );
    let user_site = std::path::PathBuf::from(
        String::from_utf8(probe_output.stdout)
            .expect("utf8 path")
            .trim(),
    );
    std::fs::create_dir_all(&user_site).expect("create user site-packages dir");
    std::fs::write(
        user_site.join("ora_user_site_probe.py"),
        "VALUE = 'from-user-site'\n",
    )
    .expect("write user site module");

    let mut env = BTreeMap::new();
    env.insert(
        "PYTHONUSERBASE".to_string(),
        user_base.path().to_string_lossy().into_owned(),
    );

    // 1. Local inline Python script can import user site-packages.
    let mut local_inline = base_config(
        ScriptRuntime::Python,
        ScriptSource::Inline {
            code: "import ora_user_site_probe\ndef main(inputs):\n    return {'val': ora_user_site_probe.VALUE}\n"
                .to_string(),
        },
    );
    local_inline.env = env.clone();
    local_inline.outputs = vec![ScriptOutputField {
        name: "val".to_string(),
        value_type: "string".to_string(),
    }];
    let local_res = execute_script_once(
        &local_inline,
        &Map::new(),
        workspace.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("local python script must import user site-packages");
    assert_eq!(local_res.outputs.get("val"), Some(&json!("from-user-site")));

    // 2. Non-local isolated inline Python script cannot import user site-packages and runs with -I -X utf8.
    let isolated_inline_err = super::execute_script_once_isolated(
        &local_inline,
        &Map::new(),
        workspace.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect_err("isolated inline python script must not import user site-packages");
    assert_eq!(isolated_inline_err.kind, NodeFailureKind::ScriptNonZeroExit);
    assert!(
        isolated_inline_err.stderr.contains("ModuleNotFoundError"),
        "expected ModuleNotFoundError in stderr, got: {}",
        isolated_inline_err.stderr
    );

    let mut isolated_inline_flags = base_config(
        ScriptRuntime::Python,
        ScriptSource::Inline {
            code: "import sys\ndef main(inputs):\n    return {'isolated': sys.flags.isolated, 'utf8': sys.flags.utf8_mode}\n"
                .to_string(),
        },
    );
    isolated_inline_flags.outputs = vec![
        ScriptOutputField {
            name: "isolated".to_string(),
            value_type: "integer".to_string(),
        },
        ScriptOutputField {
            name: "utf8".to_string(),
            value_type: "integer".to_string(),
        },
    ];
    let flags_res = super::execute_script_once_isolated(
        &isolated_inline_flags,
        &Map::new(),
        workspace.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect("isolated inline python script must run cleanly with -I -X utf8");
    assert_eq!(flags_res.outputs.get("isolated"), Some(&json!(1)));
    assert_eq!(flags_res.outputs.get("utf8"), Some(&json!(1)));

    // 3. Non-local isolated workspaceFile Python script cannot import user site-packages.
    let file_script = workspace.path().join("probe_user_site.py");
    std::fs::write(
        &file_script,
        "import json, os, ora_user_site_probe\nwith open(os.environ['ORA_OUTPUT_FILE'], 'w', encoding='utf-8') as f:\n    json.dump({'val': ora_user_site_probe.VALUE}, f)\n",
    )
    .expect("write probe file script");
    let mut file_config = base_config(
        ScriptRuntime::Python,
        ScriptSource::WorkspaceFile {
            path: "probe_user_site.py".to_string(),
            args: Vec::new(),
        },
    );
    file_config.env = env;
    file_config.outputs = vec![ScriptOutputField {
        name: "val".to_string(),
        value_type: "string".to_string(),
    }];

    let isolated_file_err = super::execute_script_once_isolated(
        &file_config,
        &Map::new(),
        workspace.path(),
        &LocalProcessBackend,
        CancellationToken::new(),
    )
    .await
    .expect_err("isolated workspaceFile python script must not import user site-packages");
    assert_eq!(isolated_file_err.kind, NodeFailureKind::ScriptNonZeroExit);
    assert!(
        isolated_file_err.stderr.contains("ModuleNotFoundError"),
        "expected ModuleNotFoundError in stderr, got: {}",
        isolated_file_err.stderr
    );
}

/// The prepared snapshot stays authoritative after the source is rewritten and retains the
/// original package mode for both CommonJS and ESM entries.
#[tokio::test]
async fn private_javascript_snapshot_keeps_bytes_and_original_package_type() {
    require_node();
    for (kind, expected_require) in [("commonjs", "function"), ("module", "undefined")] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            json!({"type": kind}).to_string(),
        )
        .unwrap();
        let original_path = dir.path().join("entry.js");
        let content = format!(
            "const answer = typeof require === '{expected_require}' ? 42 : 0; import('node:fs').then(fs => fs.writeFileSync(process.env.ORA_OUTPUT_FILE, JSON.stringify({{answer}})));"
        );
        std::fs::write(&original_path, &content).unwrap();
        let snapshot = super::confirmation::WorkspaceScriptSnapshot {
            original_path: original_path.clone(),
            content,
        };
        std::fs::write(&original_path, "throw new Error('changed after snapshot');").unwrap();
        let mut config = base_config(
            ScriptRuntime::JavaScript,
            ScriptSource::WorkspaceFile {
                path: "entry.js".to_owned(),
                args: Vec::new(),
            },
        );
        config.outputs = vec![ScriptOutputField {
            name: "answer".to_owned(),
            value_type: "integer".to_owned(),
        }];
        let actual = super::execute_prepared_script(
            &config,
            &Map::new(),
            dir.path(),
            &LocalProcessBackend,
            CancellationToken::new(),
            Some(snapshot),
            /*isolated*/ true,
            None,
        )
        .await
        .expect("execute the captured contents in the original module mode");
        assert_eq!(actual.outputs["answer"], json!(42));
    }
}

/// A private package must shadow an unrelated package above the temporary directory.
#[test]
fn private_javascript_package_shadows_conflicting_parent_mode() {
    let workspace = tempfile::tempdir().unwrap();
    let temporary = tempfile::tempdir().unwrap();
    let original = workspace.path().join("entry.js");
    let private = temporary.path().join("source");
    std::fs::create_dir(&private).unwrap();
    std::fs::write(
        temporary.path().join("package.json"),
        r#"{"type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        workspace.path().join("package.json"),
        r#"{"type":"commonjs","scripts":{"start":"ignored"}}"#,
    )
    .unwrap();
    let manifest = super::adapter::javascript_package_manifest(&original).unwrap();
    super::adapter::write_private_file(&private.join("package.json"), &manifest).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(private.join("package.json")).unwrap()).unwrap();
    assert_eq!(manifest, json!({"type":"commonjs"}));
}

/// The attempt deadline and cancellation remain effective while the package read is pending.
/// Occupy the blocking worker explicitly so the test does not depend on filesystem latency.
#[test]
fn private_javascript_package_read_does_not_delay_timeout_or_cancel() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join("package.json"),
        r#"{"type":"commonjs"}"#,
    )
    .unwrap();
    let original = workspace.path().join("entry.js");
    let content = "require('node:fs').writeFileSync('unexpected-launch', 'ran');";
    std::fs::write(&original, content).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let (ready, occupied) = tokio::sync::oneshot::channel();
        let worker = tokio::task::spawn_blocking(move || {
            ready.send(()).unwrap();
            let _ = blocked.recv();
        });
        occupied.await.unwrap();
        for cancel_during_read in [false, true] {
            let mut config = base_config(
                ScriptRuntime::JavaScript,
                ScriptSource::WorkspaceFile {
                    path: "entry.js".into(),
                    args: vec![],
                },
            );
            config.timeout_ms = if cancel_during_read { 10_000 } else { 100 };
            let token = CancellationToken::new();
            if cancel_during_read {
                let token = token.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    token.cancel();
                });
            }
            let failure = tokio::time::timeout(
                Duration::from_secs(2),
                super::execute_prepared_script(
                    &config,
                    &Map::new(),
                    workspace.path(),
                    &LocalProcessBackend,
                    token,
                    Some(super::confirmation::WorkspaceScriptSnapshot {
                        original_path: original.clone(),
                        content: content.into(),
                    }),
                    true,
                    None,
                ),
            )
            .await
            .expect("pending manifest must not delay attempt termination")
            .unwrap_err();
            assert_eq!(failure.cancelled, cancel_during_read);
            if !cancel_during_read {
                assert_eq!(failure.kind, NodeFailureKind::ScriptTimeout);
            }
            assert!(!workspace.path().join("unexpected-launch").exists());
        }
        release.send(()).unwrap();
        worker.await.unwrap();
    });
    assert!(!workspace.path().join("unexpected-launch").exists());
}

/// A retired driver's unconfirmed fact remains pinnable, even across another registration.
#[tokio::test]
async fn ordinary_cancel_pins_retired_attempt_until_real_confirmation() {
    let registry = Arc::new(ScriptAttemptRegistry::default());
    let node_id = ora_domain::WorkflowNodeRunId::new("retired");
    let (tx, rx) = tokio::sync::watch::channel(false);
    let mut guard = registry.register(node_id.clone());
    guard.retain_until_confirmed(Some(rx));
    guard.finish(Err("initial timeout".into()));
    assert!(registry.is_empty());
    let pinned = registry.pin_for_cancel(&node_id);
    assert_eq!(pinned.len(), 1);
    let newer = registry.register(node_id.clone());
    newer.finish(Ok(()));
    let failure = pinned.into_iter().next().unwrap().stop().await.unwrap_err();
    assert!(!failure.is_confirmed());
    assert_eq!(registry.pin_for_cancel(&node_id).len(), 1);
    tx.send_replace(true);
    drop(tx);
    failure.wait_for_confirmation().await;
    assert!(registry.pin_for_cancel(&node_id).is_empty());
}

/// A driver that disappears without any exit proof remains an ordinary-cancel obligation.
#[tokio::test]
async fn ordinary_cancel_does_not_treat_dropped_driver_as_stopped() {
    let registry = Arc::new(ScriptAttemptRegistry::default());
    let node_id = ora_domain::WorkflowNodeRunId::new("unknown");
    drop(registry.register(node_id.clone()));
    assert!(registry.is_empty());
    let failure = registry
        .pin_for_cancel(&node_id)
        .pop()
        .unwrap()
        .stop()
        .await
        .unwrap_err();
    assert!(!failure.is_confirmed());
    assert!(
        tokio::time::timeout(Duration::from_millis(10), failure.wait_for_confirmation())
            .await
            .is_err()
    );
}
