//! Real Deno processes verify both environment delivery paths without printing credential values.

use crate::{
    AgentDataDirAccess, ChildProcessEnvironmentProvider, DenoPermission, DenoPluginRuntimeLauncher,
    PLUGIN_DATA_DIR_ENV, PluginLaunchRequest, PluginProcessHost, PluginRuntime,
    PluginRuntimeLauncher, PluginRuntimeTimeouts, ReadScope,
};
use ora_plugin_runtime::HostRequestHandler;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone)]
struct Snapshot;

impl ChildProcessEnvironmentProvider for Snapshot {
    /// Returns the same fixture snapshot regardless of workspace.
    fn environment(&self, _id: &str, _cwd: &Path) -> Result<BTreeMap<String, String>, String> {
        Ok(self.plugin_environment("fixture"))
    }
    /// A synthetic value only; scripts record a boolean receipt rather than this value.
    fn plugin_environment(&self, _id: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("ORA_SKILL_FIXTURE".into(), "test-only-value".into())])
    }
    /// No secrets in the fixture snapshot.
    fn secret_values(&self, _id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Agent launcher inheritance reaches directly spawned children; non-Agent launchers receive none.
#[tokio::test]
async fn real_agent_and_direct_child_share_environment_without_non_agent_injection() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    for agent in [true, false] {
        let script = root.path().join("main.js");
        let source = format!(
            r#"
if (Deno.env.get("ora_skill_inherited") !== undefined) Deno.exit(9);
const present = Deno.env.get("ORA_SKILL_FIXTURE") === "test-only-value";
const child = await new Deno.Command(Deno.execPath(), {{args:["eval", 'Deno.exit(Deno.env.get("ORA_SKILL_FIXTURE") === "test-only-value" ? 0 : 1)'], stdout:"null", stderr:"null"}}).output();
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods:[present ? "present" : "absent", child.success ? "child_present" : "child_absent"],emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#
        );
        std::fs::write(&script, source).unwrap();
        let launcher = DenoPluginRuntimeLauncher::with_environment_provider(
            PluginRuntimeTimeouts::default(),
            Snapshot,
        );
        let launched = launcher
            .launch(
                PluginLaunchRequest {
                    plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
                    deno_path: PathBuf::from("deno"),
                    entrypoint: script,
                    package_root: root.path().to_path_buf(),
                    data_dir: root.path().to_path_buf(),
                    // Instrumented non-Agent fixture can inspect its own environment, but must receive no injection.
                    permissions: vec![
                        DenoPermission::AllowRead(crate::ReadScope::Everything),
                        DenoPermission::AllowEnv,
                        DenoPermission::AllowRun,
                    ],
                    allow_childprocess: agent,
                    agent_data_dir_access: AgentDataDirAccess::Disabled,
                    generation_mark: None,
                },
                ora_plugin_runtime::PluginLogSetup {
                    root: root.path().join("logs"),
                    directory: root.path().join("logs/official/fixture"),
                    host_session_id: "test".into(),
                    generation: if agent { 1 } else { 2 },
                    level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                    redactions: tokio::sync::watch::channel(
                        ora_plugin_runtime::Redactions::default(),
                    )
                    .1,
                },
            )
            .await
            .unwrap();
        let expected = if agent {
            vec!["present", "child_present"]
        } else {
            vec!["absent", "child_absent"]
        };
        pretty_assertions::assert_eq!(
            launched.runtime.registration().methods,
            expected
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::HashSet<_>>()
        );
        launched.runtime.stop().await.unwrap();
    }
}

/// Seeds only a subprocess environment, avoiding global environment mutation in parallel tests.
#[test]
fn agent_launch_removes_inherited_lowercase_skill_variables() {
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "environment_tests::real_agent_and_direct_child_share_environment_without_non_agent_injection", "--nocapture"])
        .env("ora_skill_inherited", "untrusted-parent")
        .output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}

/// Host spawn supplies the same snapshot both with an explicit workspace and without cwd.
#[tokio::test]
async fn real_host_child_receives_snapshot_with_or_without_cwd() {
    let root = tempfile::tempdir().unwrap();
    let host = PluginProcessHost::with_environment_provider(
        "official/fixture",
        root.path().to_path_buf(),
        ora_process::TokioProcessSpawner::new(),
        Snapshot,
    );
    for with_cwd in [true, false] {
        let receipt = root.path().join(format!("host-{with_cwd}.txt"));
        let script = format!(
            "Deno.writeTextFileSync({}, Deno.env.get('ORA_SKILL_FIXTURE') === 'test-only-value' ? 'ok' : 'missing')",
            serde_json::to_string(&receipt).unwrap()
        );
        let mut request = serde_json::json!({"command":"deno","args":["eval",script],
            "env":{"ora_sKiLl_FIXTURE":"forged","ORA_SKILL_FIXTURE":"forged"}});
        if with_cwd {
            request["cwd"] = serde_json::json!(root.path());
        }
        host.handle(crate::CHILDPROCESS_SPAWN_METHOD, request)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while !receipt.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        pretty_assertions::assert_eq!(std::fs::read_to_string(receipt).unwrap(), "ok");
    }
    host.kill_all().await.expect("host children stopped");
}

/// Provider that deliberately attempts to supply conflicting `ORA_PLUGIN_DATA_DIR` entries so
/// tests can verify the host-owned directory always wins.
#[derive(Clone)]
struct ConflictingDataDirProvider;

impl ChildProcessEnvironmentProvider for ConflictingDataDirProvider {
    fn environment(&self, _id: &str, _cwd: &Path) -> Result<BTreeMap<String, String>, String> {
        Ok(self.plugin_environment("fixture"))
    }

    fn plugin_environment(&self, _id: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            (PLUGIN_DATA_DIR_ENV.into(), "/forged/provider/path".into()),
            (
                "ora_plugin_data_dir".into(),
                "/forged/lowercase/path".into(),
            ),
        ])
    }

    fn secret_values(&self, _id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Real Desktop Agent launch injects `ORA_PLUGIN_DATA_DIR` (overriding any provider entry and
/// carrying no Windows verbatim prefix), permits writes inside that directory, and denies writes
/// outside it with `PermissionDenied`.
#[tokio::test]
async fn real_agent_receives_ora_plugin_data_dir_and_scoped_write_permission() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("plugins/data/official/fixture");
    let outside_dir = root.path().join("outside");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();
    let expected_data_dir = ora_utils::path::canonicalize(&data_dir).unwrap();
    let expected_data_dir_str = expected_data_dir.to_str().unwrap().to_string();
    let outside_file = ora_utils::path::canonicalize(&outside_dir)
        .unwrap()
        .join("escape.txt");
    let outside_source = ora_utils::path::canonicalize(&outside_dir)
        .unwrap()
        .join("credentials.json");
    std::fs::write(&outside_source, r#"{"token":"x"}"#).unwrap();

    let script = root.path().join("agent-data-dir.js");
    let source = format!(
        r#"
const expectedDir = {expected_dir};
const outsideFile = {outside_file};
const outsideSource = {outside_source};
const actualDir = Deno.env.get("ORA_PLUGIN_DATA_DIR");
const envMatches = actualDir === expectedDir;
const hasNoVerbatimPrefix = typeof actualDir === "string" && !actualDir.startsWith("\\\\?\\");
let insideOk = false;
try {{
  const subdir = actualDir + "/managed-cac";
  Deno.mkdirSync(subdir, {{ recursive: true }});
  Deno.writeTextFileSync(subdir + "/settings.json", "ok");
  insideOk = true;
}} catch (_) {{}}
let outsideDenied = false;
try {{
  Deno.writeTextFileSync(outsideFile, "nope");
}} catch (err) {{
  outsideDenied = err instanceof Deno.errors.NotCapable || err?.name === "NotCapable" || err?.name === "PermissionDenied";
}}
let outsideLinkDenied = false;
try {{
  Deno.linkSync(outsideSource, actualDir + "/linked-credentials.json");
}} catch (err) {{
  outsideLinkDenied = err instanceof Deno.errors.NotCapable || err?.name === "NotCapable" || err?.name === "PermissionDenied";
}}
const methods = [
  envMatches ? "env_matches" : "env_mismatch:" + String(actualDir),
  hasNoVerbatimPrefix ? "no_verbatim" : "verbatim",
  insideOk ? "inside_ok" : "inside_failed",
  outsideDenied ? "outside_denied" : "outside_allowed",
  outsideLinkDenied ? "outside_link_denied" : "outside_link_allowed",
];
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods,emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#,
        expected_dir = serde_json::to_string(&expected_data_dir_str).unwrap(),
        outside_file = serde_json::to_string(outside_file.to_str().unwrap()).unwrap(),
        outside_source = serde_json::to_string(outside_source.to_str().unwrap()).unwrap(),
    );
    std::fs::write(&script, source).unwrap();

    let launcher = DenoPluginRuntimeLauncher::with_environment_provider(
        PluginRuntimeTimeouts::default(),
        ConflictingDataDirProvider,
    );
    let launched = launcher
        .launch(
            PluginLaunchRequest {
                plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
                deno_path: PathBuf::from("deno"),
                entrypoint: script,
                package_root: root.path().to_path_buf(),
                data_dir: data_dir.clone(),
                permissions: vec![
                    DenoPermission::AllowRun,
                    DenoPermission::AllowRead(ReadScope::Everything),
                    DenoPermission::AllowEnv,
                    DenoPermission::AllowNet,
                    DenoPermission::AllowWrite(data_dir.clone()),
                ],
                allow_childprocess: true,
                agent_data_dir_access: AgentDataDirAccess::AllowWrite,
                generation_mark: None,
            },
            ora_plugin_runtime::PluginLogSetup {
                root: root.path().join("logs"),
                directory: root.path().join("logs/official/fixture"),
                host_session_id: "test".into(),
                generation: 1,
                level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                redactions: tokio::sync::watch::channel(ora_plugin_runtime::Redactions::default())
                    .1,
            },
        )
        .await
        .unwrap();

    pretty_assertions::assert_eq!(
        launched.runtime.registration().methods,
        [
            "env_matches",
            "no_verbatim",
            "inside_ok",
            "outside_denied",
            "outside_link_denied",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<std::collections::HashSet<_>>(),
    );
    pretty_assertions::assert_eq!(
        (
            std::fs::read_to_string(data_dir.join("managed-cac/settings.json")).unwrap(),
            outside_file.exists(),
            data_dir.join("linked-credentials.json").exists(),
        ),
        ("ok".to_string(), false, false),
    );
    launched.runtime.stop().await.unwrap();
}

/// Real Deno processes for Node (`AgentDataDirAccess::Disabled`) and non-Agent plugins
/// (`allow_childprocess: false`) do not receive `ORA_PLUGIN_DATA_DIR` and cannot write to
/// `data_dir`.
#[tokio::test]
async fn real_disabled_agent_and_non_agent_do_not_receive_data_dir_or_write_access() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("plugins/data/official/fixture");
    std::fs::create_dir_all(&data_dir).unwrap();
    let target_file = ora_utils::path::canonicalize(&data_dir)
        .unwrap()
        .join("blocked.txt");

    let cases = [
        (true, AgentDataDirAccess::Disabled, 1u64),
        (false, AgentDataDirAccess::AllowWrite, 2u64),
    ];
    for (allow_childprocess, access, generation) in cases {
        let script = root.path().join(format!("no-data-dir-{generation}.js"));
        let source = format!(
            r#"
const targetFile = {target_file};
const envAbsent = !Object.keys(Deno.env.toObject()).some(
  (key) => key.toUpperCase() === "ORA_PLUGIN_DATA_DIR",
);
let writeDenied = false;
try {{
  Deno.writeTextFileSync(targetFile, "nope");
}} catch (err) {{
  writeDenied = err instanceof Deno.errors.NotCapable || err?.name === "NotCapable" || err?.name === "PermissionDenied";
}}
const methods = [
  envAbsent ? "env_absent" : "env_present",
  writeDenied ? "write_denied" : "write_allowed",
];
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods,emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#,
            target_file = serde_json::to_string(target_file.to_str().unwrap()).unwrap(),
        );
        std::fs::write(&script, source).unwrap();

        let launcher = DenoPluginRuntimeLauncher::with_environment_provider(
            PluginRuntimeTimeouts::default(),
            ConflictingDataDirProvider,
        );
        let launched = launcher
            .launch(
                PluginLaunchRequest {
                    plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
                    deno_path: PathBuf::from("deno"),
                    entrypoint: script,
                    package_root: root.path().to_path_buf(),
                    data_dir: data_dir.clone(),
                    permissions: vec![
                        DenoPermission::AllowRead(ReadScope::Everything),
                        DenoPermission::AllowEnv,
                    ],
                    allow_childprocess,
                    agent_data_dir_access: access,
                    generation_mark: None,
                },
                ora_plugin_runtime::PluginLogSetup {
                    root: root.path().join("logs"),
                    directory: root.path().join("logs/official/fixture"),
                    host_session_id: "test".into(),
                    generation,
                    level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                    redactions: tokio::sync::watch::channel(
                        ora_plugin_runtime::Redactions::default(),
                    )
                    .1,
                },
            )
            .await
            .unwrap();

        pretty_assertions::assert_eq!(
            launched.runtime.registration().methods,
            ["env_absent", "write_denied"]
                .into_iter()
                .map(str::to_string)
                .collect::<std::collections::HashSet<_>>(),
        );
        pretty_assertions::assert_eq!(target_file.exists(), false);
        launched.runtime.stop().await.unwrap();
    }
}

/// Seeds parent-process `ORA_PLUGIN_DATA_DIR` variables in a child test binary to verify disabled
/// (Node) and non-Agent launches exclude inherited `ORA_PLUGIN_DATA_DIR` without mutating global
/// test process state.
#[test]
fn disabled_and_non_agent_launches_exclude_inherited_ora_plugin_data_dir() {
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "environment_tests::real_disabled_agent_and_non_agent_do_not_receive_data_dir_or_write_access",
            "--nocapture",
        ])
        .env(PLUGIN_DATA_DIR_ENV, "/forged/inherited/data-dir")
        .env("ora_plugin_data_dir", "/forged/inherited/lowercase-dir")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}

/// When the plugin data root goes through a symlink, `ORA_PLUGIN_DATA_DIR` is derived from the
/// same canonical directory as `--allow-write`, so writing directly via the env var succeeds.
#[cfg(unix)]
#[tokio::test]
async fn real_agent_writes_through_ora_plugin_data_dir_when_data_root_is_symlinked() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    let real_data_dir = root.path().join("real-storage/official/fixture");
    std::fs::create_dir_all(&real_data_dir).unwrap();
    let symlink_parent = root.path().join("plugins/data/official");
    std::fs::create_dir_all(&symlink_parent).unwrap();
    let symlink_data_dir = symlink_parent.join("fixture");
    std::os::unix::fs::symlink(&real_data_dir, &symlink_data_dir).unwrap();
    let expected_canonical = ora_utils::path::canonicalize(&real_data_dir).unwrap();
    let expected_canonical_str = expected_canonical.to_str().unwrap().to_string();

    let script = root.path().join("symlink-agent.js");
    let source = format!(
        r#"
const expectedDir = {expected_dir};
const actualDir = Deno.env.get("ORA_PLUGIN_DATA_DIR");
const envMatchesCanonical = actualDir === expectedDir;
let writeViaEnvOk = false;
try {{
  Deno.writeTextFileSync(actualDir + "/from-symlink-root.txt", "ok");
  writeViaEnvOk = true;
}} catch (_) {{}}
const methods = [
  envMatchesCanonical ? "canonical_match" : "canonical_mismatch:" + String(actualDir),
  writeViaEnvOk ? "write_ok" : "write_failed",
];
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods,emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#,
        expected_dir = serde_json::to_string(&expected_canonical_str).unwrap(),
    );
    std::fs::write(&script, source).unwrap();

    let launcher = DenoPluginRuntimeLauncher::new(PluginRuntimeTimeouts::default());
    let launched = launcher
        .launch(
            PluginLaunchRequest {
                plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
                deno_path: PathBuf::from("deno"),
                entrypoint: script,
                package_root: root.path().to_path_buf(),
                data_dir: symlink_data_dir.clone(),
                permissions: vec![
                    DenoPermission::AllowRun,
                    DenoPermission::AllowRead(ReadScope::Everything),
                    DenoPermission::AllowEnv,
                    DenoPermission::AllowNet,
                    DenoPermission::AllowWrite(symlink_data_dir),
                ],
                allow_childprocess: true,
                agent_data_dir_access: AgentDataDirAccess::AllowWrite,
                generation_mark: None,
            },
            ora_plugin_runtime::PluginLogSetup {
                root: root.path().join("logs"),
                directory: root.path().join("logs/official/fixture"),
                host_session_id: "test".into(),
                generation: 1,
                level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                redactions: tokio::sync::watch::channel(ora_plugin_runtime::Redactions::default())
                    .1,
            },
        )
        .await
        .unwrap();

    pretty_assertions::assert_eq!(
        launched.runtime.registration().methods,
        ["canonical_match", "write_ok"]
            .into_iter()
            .map(str::to_string)
            .collect::<std::collections::HashSet<_>>(),
    );
    pretty_assertions::assert_eq!(
        std::fs::read_to_string(real_data_dir.join("from-symlink-root.txt")).unwrap(),
        "ok",
    );
    launched.runtime.stop().await.unwrap();
}

/// When the data directory path contains a comma, `--allow-write` escapes the comma (`,,`) so
/// Desktop Agent plugins can still start and write inside `ORA_PLUGIN_DATA_DIR`, while writes to
/// the pre-comma prefix directory and any outside directory are still denied.
#[tokio::test]
async fn real_agent_writes_into_comma_data_dir_and_denies_split_prefix_and_outside() {
    ora_logging::initialize_test_clock();
    let root = tempfile::tempdir().unwrap();
    let comma_data_dir = root.path().join("home,comma/plugins/data/official/fixture");
    let split_prefix_dir = root.path().join("home");
    let outside_dir = root.path().join("outside");
    std::fs::create_dir_all(&comma_data_dir).unwrap();
    std::fs::create_dir_all(&split_prefix_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    let expected_data_dir = ora_utils::path::canonicalize(&comma_data_dir).unwrap();
    let expected_data_dir_str = expected_data_dir.to_str().unwrap().to_string();
    let split_prefix_file = ora_utils::path::canonicalize(&split_prefix_dir)
        .unwrap()
        .join("prefix-leak.txt");
    let outside_file = ora_utils::path::canonicalize(&outside_dir)
        .unwrap()
        .join("outside-leak.txt");

    let script = root.path().join("comma-agent.js");
    let source = format!(
        r#"
const expectedDir = {expected_dir};
const splitPrefixFile = {split_prefix_file};
const outsideFile = {outside_file};
const actualDir = Deno.env.get("ORA_PLUGIN_DATA_DIR");
const envMatches = actualDir === expectedDir;
let insideOk = false;
try {{
  Deno.writeTextFileSync(actualDir + "/comma-ok.txt", "ok");
  insideOk = true;
}} catch (_) {{}}
let prefixDenied = false;
try {{
  Deno.writeTextFileSync(splitPrefixFile, "nope");
}} catch (err) {{
  prefixDenied = err instanceof Deno.errors.NotCapable || err?.name === "NotCapable" || err?.name === "PermissionDenied";
}}
let outsideDenied = false;
try {{
  Deno.writeTextFileSync(outsideFile, "nope");
}} catch (err) {{
  outsideDenied = err instanceof Deno.errors.NotCapable || err?.name === "NotCapable" || err?.name === "PermissionDenied";
}}
const methods = [
  envMatches ? "env_matches" : "env_mismatch:" + String(actualDir),
  insideOk ? "inside_ok" : "inside_failed",
  prefixDenied ? "prefix_denied" : "prefix_allowed",
  outsideDenied ? "outside_denied" : "outside_allowed",
];
const payload = new TextEncoder().encode(JSON.stringify({{jsonrpc:"2.0",method:"ora/register",params:{{methods,emits:[]}}}}));
const frame = new Uint8Array(payload.length + 5);
new DataView(frame.buffer).setUint32(0, payload.length + 1); frame[4] = 1; frame.set(payload,5);
Deno.stdout.writeSync(frame);
setInterval(() => {{}}, 1000);
"#,
        expected_dir = serde_json::to_string(&expected_data_dir_str).unwrap(),
        split_prefix_file = serde_json::to_string(split_prefix_file.to_str().unwrap()).unwrap(),
        outside_file = serde_json::to_string(outside_file.to_str().unwrap()).unwrap(),
    );
    std::fs::write(&script, source).unwrap();

    let launcher = DenoPluginRuntimeLauncher::new(PluginRuntimeTimeouts::default());
    let launched = launcher
        .launch(
            PluginLaunchRequest {
                plugin_id: ora_domain::PluginId::parse("official/fixture").unwrap(),
                deno_path: PathBuf::from("deno"),
                entrypoint: script,
                package_root: root.path().to_path_buf(),
                data_dir: comma_data_dir.clone(),
                permissions: vec![
                    DenoPermission::AllowRun,
                    DenoPermission::AllowRead(ReadScope::Everything),
                    DenoPermission::AllowEnv,
                    DenoPermission::AllowNet,
                    DenoPermission::AllowWrite(comma_data_dir.clone()),
                ],
                allow_childprocess: true,
                agent_data_dir_access: AgentDataDirAccess::AllowWrite,
                generation_mark: None,
            },
            ora_plugin_runtime::PluginLogSetup {
                root: root.path().join("logs"),
                directory: root.path().join("logs/official/fixture"),
                host_session_id: "test".into(),
                generation: 1,
                level: tokio::sync::watch::channel(ora_logging::LogLevel::Info).1,
                redactions: tokio::sync::watch::channel(ora_plugin_runtime::Redactions::default())
                    .1,
            },
        )
        .await
        .unwrap();

    pretty_assertions::assert_eq!(
        launched.runtime.registration().methods,
        [
            "env_matches",
            "inside_ok",
            "prefix_denied",
            "outside_denied"
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<std::collections::HashSet<_>>(),
    );
    pretty_assertions::assert_eq!(
        (
            std::fs::read_to_string(comma_data_dir.join("comma-ok.txt")).unwrap(),
            split_prefix_file.exists(),
            outside_file.exists(),
        ),
        ("ok".to_string(), false, false),
    );
    launched.runtime.stop().await.unwrap();
}
