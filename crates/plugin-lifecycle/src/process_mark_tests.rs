//! Real Deno processes show that a marked generation carries the host's `ORA_PLUGIN_PROCESS` on
//! both process paths whatever else supplies the name, and that its detached processes end with
//! the generation.
//!
//! Evidence for specs/test-cases/node/agent-runtime/agent-background-process-reclaim.md
//! "A Plugin Generation End Reclaims Every Process Still Carrying Its Mark".

use crate::process_mark::{PLUGIN_PROCESS_ENV, generation_value, inherited_value};
use crate::{
    AgentDataDirAccess, ChildProcessEnvironmentProvider, DenoPermission, DenoPluginRuntimeLauncher,
    PluginLaunchRequest, PluginProcessHost, PluginRuntime, PluginRuntimeLauncher,
    PluginRuntimeTimeouts,
};
use ora_plugin_runtime::HostRequestHandler;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A provider that tries to supply its own generation mark under two spellings.
#[derive(Clone)]
struct ForgedMark;

impl ChildProcessEnvironmentProvider for ForgedMark {
    fn environment(&self, _id: &str, _cwd: &Path) -> Result<BTreeMap<String, String>, String> {
        Ok(self.plugin_environment("fixture"))
    }

    fn plugin_environment(&self, _id: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            (PLUGIN_PROCESS_ENV.into(), "forged-provider".into()),
            ("ora_plugin_process".into(), "forged-lowercase".into()),
        ])
    }

    fn secret_values(&self, _id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// The log setup of one fixture generation.
fn log_setup(root: &Path) -> ora_plugin_runtime::PluginLogSetup {
    ora_plugin_runtime::PluginLogSetup {
        root: root.join("logs"),
        directory: root.join("logs/official/fixture"),
        host_session_id: "test".into(),
        generation: 1,
        level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
        redactions: tokio::sync::watch::channel(ora_plugin_runtime::Redactions::default()).1,
    }
}

/// The plugin process and a child it starts directly both carry the host's value, not the
/// provider's, and on Linux a detached `setsid` job of the generation ends after it stops.
#[tokio::test]
async fn a_marked_generation_carries_the_host_value_and_its_detached_jobs_end_with_it() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    let token = format!("process-mark-test-{}", std::process::id());
    let expected = generation_value(&token, inherited_value().as_deref());
    let pid_file = root.path().join("detached.pid");
    let script = root.path().join("main.js");
    let source = format!(
        r#"
const expected = {expected};
const own = Deno.env.get("ORA_PLUGIN_PROCESS") === expected;
const child = await new Deno.Command(Deno.execPath(), {{args:["eval", `Deno.exit(Deno.env.get("ORA_PLUGIN_PROCESS") === ${{JSON.stringify(expected)}} ? 0 : 1)`], stdout:"null", stderr:"null"}}).output();
let detached = "none";
if (Deno.build.os === "linux") {{
  const job = new Deno.Command("setsid", {{args:["sleep", "60"], stdin:"null", stdout:"null", stderr:"null"}}).spawn();
  job.unref();
  Deno.writeTextFileSync({pid_file}, String(job.pid));
  detached = "started";
}}
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods:[own ? "own_marked" : "own_unmarked", child.success ? "child_marked" : "child_unmarked", detached],emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#,
        expected = serde_json::to_string(&expected).unwrap(),
        pid_file = serde_json::to_string(&pid_file).unwrap(),
    );
    std::fs::write(&script, source).unwrap();
    let launched = DenoPluginRuntimeLauncher::with_environment_provider(
        PluginRuntimeTimeouts::default(),
        ForgedMark,
    )
    .launch(
        PluginLaunchRequest {
            plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
            deno_path: PathBuf::from("deno"),
            entrypoint: script,
            package_root: root.path().to_path_buf(),
            data_dir: root.path().to_path_buf(),
            permissions: vec![
                DenoPermission::AllowRead(crate::ReadScope::Everything),
                DenoPermission::AllowWrite(root.path().to_path_buf()),
                DenoPermission::AllowEnv,
                DenoPermission::AllowRun,
            ],
            allow_childprocess: true,
            agent_data_dir_access: AgentDataDirAccess::Disabled,
            generation_mark: Some(token.clone()),
        },
        log_setup(root.path()),
    )
    .await
    .unwrap();
    let detached = if cfg!(target_os = "linux") {
        "started"
    } else {
        "none"
    };
    pretty_assertions::assert_eq!(
        launched.runtime.registration().methods,
        ["own_marked", "child_marked", detached]
            .into_iter()
            .map(str::to_string)
            .collect::<HashSet<_>>()
    );
    #[cfg(target_os = "linux")]
    let job = {
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let observed = ora_utils::process::linux_process(pid).unwrap();
        ora_utils::process::LinuxPidFd::from_observation(&observed).unwrap()
    };
    launched.runtime.stop().await.unwrap();
    // The stop waits for the generation's reclaim, so the job has been killed by now; it is only
    // reaped once its new parent notices, which polling the pidfd does not depend on.
    #[cfg(target_os = "linux")]
    {
        let began = std::time::Instant::now();
        while !job.has_exited().unwrap() {
            assert!(
                began.elapsed() < Duration::from_secs(5),
                "detached job survived"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// A host-spawned child of a marked generation receives the host's value, never the plugin's
/// or the provider's.
#[tokio::test]
async fn a_host_child_of_a_marked_generation_carries_only_the_host_value() {
    let root = tempfile::tempdir().unwrap();
    let host = PluginProcessHost::with_environment_provider(
        "official/fixture",
        root.path().to_path_buf(),
        ora_process::TokioProcessSpawner::new(),
        ForgedMark,
    );
    host.mark_generation("outer:host-value".to_string());
    let receipt = root.path().join("host.txt");
    let script = format!(
        "Deno.writeTextFileSync({}, JSON.stringify([Deno.env.get('ORA_PLUGIN_PROCESS') ?? null, Deno.env.get('ora_plugin_process') ?? null]))",
        serde_json::to_string(&receipt).unwrap()
    );
    let request = serde_json::json!({"command":"deno","args":["eval",script],
        "env":{"ORA_PLUGIN_PROCESS":"forged-plugin","ora_plugin_process":"forged-plugin-lowercase"}});
    host.handle(crate::CHILDPROCESS_SPAWN_METHOD, request)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while std::fs::read_to_string(&receipt).map_or(true, |text| text.is_empty()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let expected = if cfg!(windows) {
        // Windows names variables without case, so one entry answers both spellings.
        r#"["outer:host-value","outer:host-value"]"#
    } else {
        r#"["outer:host-value",null]"#
    };
    pretty_assertions::assert_eq!(std::fs::read_to_string(receipt).unwrap(), expected);
    host.kill_all().await.expect("host children stopped");
}

/// A session reclaim ends the processes that carry both this generation's token and this provider
/// session's id, and leaves another session's, another generation's and an unmarked one running;
/// an id that cannot be a whole token reclaims nothing.
///
/// Evidence for specs/test-cases/node/agent-runtime/agent-background-process-reclaim.md
/// "A Session Stop Reclaims Only Its Own Session's Background Processes".
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_session_reclaim_ends_only_its_own_session_on_its_own_generation() {
    use crate::{SessionProcesses, reclaim_session_processes, session_process_clock};
    const SESSION_ENV: &str = "ORA_LIFECYCLE_TEST_SESSION";
    let token = format!("session-reclaim-{}", std::process::id());
    let started = session_process_clock().unwrap();
    let spawn = |generation: &str, session: Option<&str>| {
        let mut command = std::process::Command::new("/bin/sleep");
        command.arg("60").env(PLUGIN_PROCESS_ENV, generation);
        if let Some(session) = session {
            command.env(SESSION_ENV, session);
        }
        command.spawn().unwrap()
    };
    let mut children = [
        spawn(&token, Some("ses_a")),
        spawn(&format!("outer:{token}"), Some("ses_a")),
        spawn(&token, Some("ses_b")),
        spawn("another-generation", Some("ses_a")),
        spawn(&token, None),
    ];
    let processes = |provider_session_id| SessionProcesses {
        plugin_id: "official/fixture".to_string(),
        generation_mark: token.clone(),
        session_mark_env: SESSION_ENV.to_string(),
        provider_session_id: str::to_string(provider_session_id),
        registration_started: started,
    };
    reclaim_session_processes(processes("ses:invalid")).await;
    let untouched = children
        .iter_mut()
        .all(|child| child.try_wait().unwrap().is_none());
    reclaim_session_processes(processes("ses_a")).await;
    let began = std::time::Instant::now();
    while children[..2]
        .iter_mut()
        .any(|child| child.try_wait().unwrap().is_none())
    {
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "own session survived"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let survivors: Vec<bool> = children[2..]
        .iter_mut()
        .map(|child| child.try_wait().unwrap().is_none())
        .collect();
    for child in &mut children {
        let _ = child.kill();
        let _ = child.wait();
    }
    pretty_assertions::assert_eq!((untouched, survivors), (true, vec![true, true, true]));
}
