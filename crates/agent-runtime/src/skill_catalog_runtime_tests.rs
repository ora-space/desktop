//! End-to-end runtime tests for Skill catalog delivery, deltas, resets, and ACP setup fields.
//!
//! Exercises the real `AgentRuntimeManager`, `RuntimeActor`, `SessionRecorder`, `AcpPeer`, and
//! `PluginRuntime` protocol boundary to satisfy obligations in:
//! - `specs/test-cases/desktop/core/agent/session/skill/catalog-delivery.md`
//! - `specs/test-cases/desktop/core/agent/session/skill/session-setup-and-hosts.md`

use super::{PipeProcess, PipeSpawner};
use crate::host::{
    AgentAttach, AgentPluginAttachment, AgentRuntimeHost, SessionSetup, SkillCatalogEntry,
    SkillCatalogSnapshot, SkillCatalogSource, WorkspaceDirectory,
};
use crate::session_setup::{AgentSessionMcpCapabilities, SessionMcpRevision, SessionMcpSnapshot};
use crate::test_host::{NeverFails, RecordedEvents};
use crate::{
    AgentRuntimeManager, AgentRuntimeSetup, MemorySessionStore, RuntimeError,
    SKILL_DIRECTORIES_META_KEY,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, MessageId, SessionUpdate, StopReason, TextContent,
};
use ora_contracts::{
    BranchSessionRequest, EmptyErrorParams, LoadSessionEvent, LoadSessionRequest,
    PromptSessionEvent, PromptSessionRequest, PublicError, SelectedSkill, StartSessionRequest,
    StopSessionRequest,
};
use ora_domain::{
    AgentRef, PluginId, PromptInactivityPolicy, SessionHostCapabilities, SessionMcpSelection,
    WorkspaceId,
};
use ora_plugin_lifecycle::{
    ConnectionError, InboundNotification, PluginGenerationKey, RedactionRegistry,
};
use ora_plugin_protocol::{read_message, write_message};
use ora_plugin_runtime::{
    NoHostRequests, PluginLogSetup, PluginRuntime, PluginRuntimeConfig, Redactions,
};
use ora_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};

#[path = "skill_catalog_runtime_tests/discovery_lifecycle.rs"]
mod discovery_lifecycle;
#[path = "skill_catalog_runtime_tests/host_tools.rs"]
mod host_tools;

const PLUGIN_ID: &str = "official/skill-test.agent";

#[derive(Clone, Default)]
struct DynamicSkillCatalog {
    entries: Arc<Mutex<Vec<SkillCatalogEntry>>>,
    unreadable_paths: Arc<Mutex<BTreeSet<PathBuf>>>,
    roots: Arc<Mutex<Vec<PathBuf>>>,
    fail_reads: Arc<AtomicBool>,
    revision: Arc<AtomicU64>,
}

impl DynamicSkillCatalog {
    fn set_entries(&self, entries: Vec<SkillCatalogEntry>) {
        *self.entries.lock().unwrap() = entries;
    }

    fn set_unreadable_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        *self.unreadable_paths.lock().unwrap() = paths.into_iter().collect();
    }

    fn set_roots(&self, roots: Vec<PathBuf>) {
        *self.roots.lock().unwrap() = roots;
    }

    fn set_fail_reads(&self, fail: bool) {
        self.fail_reads.store(fail, Ordering::Release);
    }

    /// Records one committed change to the Skills.
    fn advance(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }
}

impl SkillCatalogSource for DynamicSkillCatalog {
    fn skill_catalog(
        &self,
        _workspace_id: &WorkspaceId,
    ) -> Result<SkillCatalogSnapshot, RuntimeError> {
        if self.fail_reads.load(Ordering::Acquire) {
            return Err(RuntimeError::internal(
                "synthetic skill catalog read failure",
                std::io::Error::other("disk unavailable"),
            ));
        }
        Ok(SkillCatalogSnapshot {
            entries: self.entries.lock().unwrap().clone(),
            unreadable_paths: self.unreadable_paths.lock().unwrap().clone(),
        })
    }

    fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn extra_read_roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap().clone()
    }
}

#[derive(Clone, Default)]
struct ControllableMcpSetup {
    selection: SessionMcpSelection,
    generation: Arc<AtomicU64>,
    fail_next_refresh: Arc<AtomicBool>,
}

impl ControllableMcpSetup {
    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn fail_next(&self) {
        self.fail_next_refresh.store(true, Ordering::Release);
    }
}

impl SessionSetup for ControllableMcpSetup {
    fn with_selection(&self, selection: SessionMcpSelection) -> Self {
        Self {
            selection,
            generation: Arc::clone(&self.generation),
            fail_next_refresh: Arc::clone(&self.fail_next_refresh),
        }
    }

    fn selection(&self) -> &SessionMcpSelection {
        &self.selection
    }

    fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError> {
        Ok(SessionMcpRevision::for_generation(
            self.generation.load(Ordering::Acquire),
            Vec::new(),
        ))
    }

    fn resolve_mcp(
        &self,
        _cwd: &Path,
        _capabilities: AgentSessionMcpCapabilities,
    ) -> Result<SessionMcpSnapshot, RuntimeError> {
        if self.fail_next_refresh.swap(false, Ordering::AcqRel) {
            return Err(RuntimeError::mcp_retry_required());
        }
        Ok(SessionMcpSnapshot::new(
            Vec::new(),
            self.desired_mcp_revision()?,
            Vec::new(),
        ))
    }

    fn observe_mcp_health(&self, _session_id: &ora_domain::SessionId, _cwd: &Path) {}

    fn plugin_id_for_agent(&self, _agent_ref: &AgentRef) -> Option<PluginId> {
        PluginId::parse(PLUGIN_ID).ok()
    }
}

struct SkillTestHost;

impl AgentRuntimeHost for SkillTestHost {
    type Store = MemorySessionStore;
    type Attach = MockAgentAttach;
    type Setup = ControllableMcpSetup;
    type Skills = DynamicSkillCatalog;
    type Events = RecordedEvents;
    type Directory = FixedDir;
    type Tools = crate::NoHostTools;
}

struct FixedDir(PathBuf);

impl WorkspaceDirectory for FixedDir {
    fn workspace_cwd(&self, _workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        Ok(self.0.clone())
    }
}

/// What a test changes about, and learns from, how the mock plugin answers.
#[derive(Default)]
struct PluginControls {
    /// Answers the next `agent/discover` with an error.
    fail_next_discovery: AtomicBool,
    /// Keeps the next `session/prompt` open until the sender fires.
    prompt_hold: Mutex<Option<oneshot::Receiver<()>>>,
    /// Every `agent/start` and `agent/stop` received, in order.
    lifecycle: Mutex<Vec<String>>,
    /// Leaves HTTP MCP servers out of what the agent says it supports.
    without_http_mcp: AtomicBool,
}

#[derive(Default)]
struct MockAgentAttach {
    attachment: Mutex<Option<AgentPluginAttachment>>,
    runtime: Mutex<Option<PluginRuntime>>,
    controls: Arc<PluginControls>,
}

impl MockAgentAttach {
    #[allow(clippy::too_many_arguments)]
    async fn install(
        &self,
        root: &Path,
        provider_prefix: &'static str,
        additional_directories_supported: bool,
        legacy_effect_resources: bool,
        recorded_frames: Arc<Mutex<Vec<Value>>>,
        fail_next_prompt: Arc<AtomicBool>,
        next_prompt_updates: Arc<Mutex<Vec<Value>>>,
        next_load_updates: Arc<Mutex<Vec<Value>>>,
    ) {
        let entrypoint = root.join("agent.ts");
        std::fs::write(&entrypoint, "").unwrap();
        let (stdin, reader) = tokio::io::duplex(/*max_buf_size*/ 65536);
        let (writer, stdout) = tokio::io::duplex(/*max_buf_size*/ 65536);
        let (exited, _) = watch::channel(false);
        let spawner = PipeSpawner(Mutex::new(Some(PipeProcess {
            stdin: Some(stdin),
            stdout: Some(stdout),
            exited: exited.clone(),
        })));
        tokio::spawn(serve_skill_plugin(
            reader,
            writer,
            exited,
            provider_prefix,
            additional_directories_supported,
            legacy_effect_resources,
            recorded_frames,
            fail_next_prompt,
            next_prompt_updates,
            next_load_updates,
            self.controls.clone(),
        ));
        let (_level, level) = watch::channel(ora_logging::LogLevel::Info);
        let (_redactions, redactions) = watch::channel(Redactions::default());
        let (runtime, mut notifications) = PluginRuntime::launch(
            &spawner,
            PluginRuntimeConfig {
                plugin_id: PLUGIN_ID.to_string(),
                deno_path: root.join("unused-deno"),
                entrypoint,
                permissions: Vec::new(),
                cwd: None,
                environment: BTreeMap::new(),
                ready_timeout: Duration::from_secs(5),
                call_timeout: Duration::from_secs(5),
                shutdown_timeout: Duration::from_secs(1),
            },
            NoHostRequests,
            PluginLogSetup {
                root: root.join("logs"),
                directory: root.join("logs").join("gen1"),
                host_session_id: "skill-test".to_string(),
                generation: 1,
                level,
                redactions,
            },
        )
        .await
        .unwrap();
        let (sender, receiver) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(notification) = notifications.recv().await {
                if sender
                    .send(InboundNotification {
                        plugin_id: PluginId::parse(PLUGIN_ID).unwrap(),
                        generation: PluginGenerationKey(1),
                        method: notification.method,
                        params: notification.params,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        *self.runtime.lock().unwrap() = Some(runtime.clone());
        *self.attachment.lock().unwrap() = Some(AgentPluginAttachment {
            runtime,
            notifications: receiver,
        });
    }
}

impl AgentAttach for MockAgentAttach {
    type StopError = NeverFails;

    fn installed_agent_plugins(&self) -> Vec<PluginId> {
        vec![PluginId::parse(PLUGIN_ID).unwrap()]
    }

    fn is_installed(&self, plugin_id: &PluginId) -> bool {
        plugin_id.canonical() == PLUGIN_ID
    }

    async fn attach_agent(
        &self,
        _plugin_id: &PluginId,
    ) -> Result<AgentPluginAttachment, ConnectionError> {
        self.attachment
            .lock()
            .unwrap()
            .take()
            .ok_or(ConnectionError::NoProcess)
    }

    async fn stop_plugin(&self, _plugin_id: &PluginId) -> Result<(), NeverFails> {
        let runtime = self.runtime.lock().unwrap().take();
        if let Some(runtime) = runtime {
            runtime.shutdown_and_wait().await;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_skill_plugin(
    mut reader: DuplexStream,
    mut writer: DuplexStream,
    exited: watch::Sender<bool>,
    provider_prefix: &'static str,
    additional_directories_supported: bool,
    legacy_effect_resources: bool,
    recorded_frames: Arc<Mutex<Vec<Value>>>,
    fail_next_prompt: Arc<AtomicBool>,
    next_prompt_updates: Arc<Mutex<Vec<Value>>>,
    next_load_updates: Arc<Mutex<Vec<Value>>>,
    controls: Arc<PluginControls>,
) {
    let mut register = json!({
        "jsonrpc": "2.0",
        "method": "ora/register",
        "params": {
            "methods": ["agent/start", "agent/stop", "agent/list_models", "agent/discover"],
            "emits": ["agent/acp"]
        }
    });
    if legacy_effect_resources {
        register["params"]["methods"] = json!([
            "agent/start",
            "agent/stop",
            "agent/list_models",
            "effect/coordinate",
            "effect/reactivate",
            "effect/verify_ready"
        ]);
        register["params"]["effectResources"] = json!([{
            "workspaceRelativePath": ".claude/skills",
            "materializationFormat": "ora/skill-directory.v1",
            "coordination": "quiesce_before_mutation"
        }]);
    }
    write_message(&mut writer, &register).await.unwrap();

    let mut sessions = 0_u32;
    while let Ok(Some(envelope)) = read_message(&mut reader).await {
        let method = envelope["method"].as_str().unwrap_or("");
        if method.starts_with("effect/") {
            panic!("host must never invoke effect/* methods: {envelope:?}");
        }
        if matches!(method, "agent/start" | "agent/stop") {
            controls.lifecycle.lock().unwrap().push(method.to_string());
        }
        let response = match method {
            "ora/shutdown" => break,
            "agent/start" => json!({
                "jsonrpc": "2.0",
                "id": envelope["id"],
                "result": {"protocol": "acp", "acpVersion": 1}
            }),
            "agent/stop" => json!({"jsonrpc": "2.0", "id": envelope["id"], "result": {}}),
            "agent/discover" => {
                // Kept beside the ACP frames so a test can compare it with the setup they carry.
                let request = json!({"method": method, "params": envelope["params"]});
                recorded_frames.lock().unwrap().push(request);
                if controls.fail_next_discovery.swap(false, Ordering::AcqRel) {
                    let error = json!({"code": -32603, "message": "synthetic discovery failure"});
                    json!({"jsonrpc": "2.0", "id": envelope["id"], "error": error})
                } else {
                    let result = json!({"models": [], "commands": []});
                    json!({"jsonrpc": "2.0", "id": envelope["id"], "result": result})
                }
            }
            "agent/acp" => {
                let frame = &envelope["params"];
                recorded_frames.lock().unwrap().push(frame.clone());
                let acp_method = frame["method"].as_str().unwrap_or("");
                match acp_method {
                    "initialize" => {
                        let session_caps = if additional_directories_supported {
                            json!({"additionalDirectories": {}})
                        } else {
                            json!({})
                        };
                        json!({
                            "jsonrpc": "2.0",
                            "method": "agent/acp",
                            "params": {
                                "jsonrpc": "2.0",
                                "id": frame["id"],
                                "result": {
                                    "protocolVersion": 1,
                                    "agentCapabilities": {
                                        "loadSession": true,
                                        "mcpCapabilities": {
                                            "http": !controls.without_http_mcp.load(Ordering::Acquire)
                                        },
                                        "sessionCapabilities": session_caps
                                    }
                                }
                            }
                        })
                    }
                    "session/new" => {
                        sessions += 1;
                        json!({
                            "jsonrpc": "2.0",
                            "method": "agent/acp",
                            "params": {
                                "jsonrpc": "2.0",
                                "id": frame["id"],
                                "result": {"sessionId": format!("provider-{provider_prefix}-{sessions}")}
                            }
                        })
                    }
                    "session/load" => {
                        let sid = frame["params"]["sessionId"].as_str().unwrap();
                        let replay_updates: Vec<Value> = {
                            let mut queued = next_load_updates.lock().unwrap();
                            std::mem::take(&mut *queued)
                        };
                        for update in replay_updates {
                            write_message(
                                &mut writer,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "method": "agent/acp",
                                    "params": {
                                        "jsonrpc": "2.0",
                                        "method": "session/update",
                                        "params": {
                                            "sessionId": sid,
                                            "update": update
                                        }
                                    }
                                }),
                            )
                            .await
                            .unwrap();
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "method": "agent/acp",
                            "params": {
                                "jsonrpc": "2.0",
                                "id": frame["id"],
                                "result": {}
                            }
                        })
                    }
                    "session/prompt" => {
                        let hold = controls.prompt_hold.lock().unwrap().take();
                        if let Some(release) = hold {
                            release.await.unwrap();
                        }
                        if fail_next_prompt.swap(false, Ordering::AcqRel) {
                            json!({
                                "jsonrpc": "2.0",
                                "method": "agent/acp",
                                "params": {
                                    "jsonrpc": "2.0",
                                    "id": frame["id"],
                                    "error": {"code": -32603, "message": "synthetic prompt failure"}
                                }
                            })
                        } else {
                            let sid = frame["params"]["sessionId"].as_str().unwrap();
                            let extra_updates: Vec<Value> = {
                                let mut queued = next_prompt_updates.lock().unwrap();
                                std::mem::take(&mut *queued)
                            };
                            for update in extra_updates {
                                write_message(
                                    &mut writer,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "method": "agent/acp",
                                        "params": {
                                            "jsonrpc": "2.0",
                                            "method": "session/update",
                                            "params": {
                                                "sessionId": sid,
                                                "update": update
                                            }
                                        }
                                    }),
                                )
                                .await
                                .unwrap();
                            }
                            write_message(
                                &mut writer,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "method": "agent/acp",
                                    "params": {
                                        "jsonrpc": "2.0",
                                        "method": "session/update",
                                        "params": {
                                            "sessionId": sid,
                                            "update": {
                                                "sessionUpdate": "agent_message_chunk",
                                                "content": {"type": "text", "text": "ok"}
                                            }
                                        }
                                    }
                                }),
                            )
                            .await
                            .unwrap();
                            json!({
                                "jsonrpc": "2.0",
                                "method": "agent/acp",
                                "params": {
                                    "jsonrpc": "2.0",
                                    "id": frame["id"],
                                    "result": {"stopReason": "end_turn"}
                                }
                            })
                        }
                    }
                    other => panic!("unexpected ACP method: {other}"),
                }
            }
            other => panic!("unexpected plugin method: {other}"),
        };
        if write_message(&mut writer, &response).await.is_err() {
            break;
        }
    }
    exited.send_replace(true);
}

fn entry(name: &str, desc: &str, path: &str, dir: &str) -> SkillCatalogEntry {
    SkillCatalogEntry {
        name: name.to_string(),
        description: desc.to_string(),
        skill_md_path: PathBuf::from(path),
        package_dir: PathBuf::from(dir),
    }
}

async fn send_prompt<H: AgentRuntimeHost>(
    manager: &AgentRuntimeManager<H>,
    session_id: &str,
    text: &str,
) {
    send_prompt_texts(manager, session_id, &[text]).await;
}

async fn send_prompt_texts<H: AgentRuntimeHost>(
    manager: &AgentRuntimeManager<H>,
    session_id: &str,
    texts: &[&str],
) {
    let mut stream = manager
        .prompt_session(PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: session_id.to_string(),
            prompt: texts
                .iter()
                .map(|text| ContentBlock::Text(TextContent::new(*text)))
                .collect(),
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        })
        .await
        .unwrap();
    let mut completed = false;
    while let Some(event) = stream.recv().await {
        if let PromptSessionEvent::Completed { stop_reason, .. } = event.unwrap() {
            assert_eq!(stop_reason, StopReason::EndTurn);
            completed = true;
        }
    }
    assert!(completed);
}

fn acp_methods<'a>(frames: &'a [Value], method: &str) -> Vec<&'a Value> {
    frames
        .iter()
        .filter(|frame| frame["method"] == method)
        .collect()
}

fn prompt_texts(prompt_frame: &Value) -> Vec<String> {
    prompt_frame["params"]["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["text"].as_str().unwrap().to_string())
        .collect()
}

/// Verifies send-time catalog injection, deltas, admission failure preservation, MCP refresh
/// retention, cold-start/stop full reset, slash command ordering, capability negotiation, legacy
/// `effectResources` tolerance, and clean user history recording across real actors and ACP wire.
///
/// Covers `catalog-delivery.md` and `session-setup-and-hosts.md`.
async fn run_skill_catalog_e2e_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "a",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ true,
            frames.clone(),
            fail_next_prompt.clone(),
            next_prompt_updates.clone(),
            next_load_updates.clone(),
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    let read_roots = vec![
        dir.path().join("atoms").join("skills"),
        dir.path().join("plugins").join("installed"),
    ];
    skills.set_roots(read_roots.clone());

    let mcp = ControllableMcpSetup::default();
    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach: attach.clone(),
        store: store.clone(),
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp.clone(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills.clone(),
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    // Start session while catalog is empty; then add a skill BEFORE the first prompt so we verify
    // send-time catalog reading (catalog-delivery.md#first-prompt-must-carry-the-full-catalog-of-available-skills).
    let session = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;
    {
        let recorded = frames.lock().unwrap();
        let news = acp_methods(&recorded, "session/new");
        assert_eq!(news.len(), 1);
        assert_eq!(
            news[0]["params"]["additionalDirectories"],
            serde_json::to_value(&read_roots).unwrap()
        );
        assert!(news[0]["params"].get("_meta").is_none());
    }

    let skill_a = entry(
        "alpha",
        "Alpha skill.",
        &dir.path()
            .join("atoms/skills/alpha/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/alpha").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a.clone()]);

    // Prompt 1: full catalog ahead of ordinary user prompt.
    send_prompt(&manager, &session.id, "hello alpha").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 1);
        let texts = prompt_texts(prompts[0]);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].starts_with("<available_skills>\n"));
        assert!(texts[0].contains("alpha: Alpha skill."));
        assert_eq!(texts[1], "hello alpha");
    }

    // Prompt 2 with identical path set: no catalog block added.
    send_prompt(&manager, &session.id, "second turn").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompt_texts(prompts[1]), vec!["second turn".to_string()]);
    }

    // Install skill B, but make MCP refresh fail admission before sending: delta must NOT be lost.
    let skill_b = entry(
        "beta",
        "Beta skill.",
        &dir.path()
            .join("atoms/skills/beta/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/beta").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a.clone(), skill_b.clone()]);
    mcp.fail_next();
    mcp.bump();
    let failed_admission = manager
        .prompt_session(PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: session.id.clone(),
            prompt: vec![ContentBlock::Text(TextContent::new("blocked turn"))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        })
        .await;
    assert!(failed_admission.is_err());

    // Prompt 3 succeeds (including MCP refresh `session/load`) with leading slash command:
    // leading `/review` stays first, `<available_skills_update>` for beta follows immediately!
    // Also MCP refresh `session/load` must carry full additionalDirectories & _meta, and MUST NOT
    // clear announced skills (so prompt 3 sends delta, not full).
    send_prompt(&manager, &session.id, "/review check diff").await;
    {
        let recorded = frames.lock().unwrap();
        let loads = acp_methods(&recorded, "session/load");
        assert_eq!(loads.len(), 1);
        assert_eq!(
            loads[0]["params"]["additionalDirectories"],
            serde_json::to_value(&read_roots).unwrap()
        );
        assert!(
            loads[0]["params"]["_meta"][SKILL_DIRECTORIES_META_KEY]
                .as_array()
                .unwrap()
                .len()
                == 2
        );

        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 3);
        let texts = prompt_texts(prompts[2]);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0], "/review check diff");
        assert!(texts[1].starts_with("<available_skills_update>\n"));
        assert!(texts[1].contains("beta: Beta skill."));
        assert!(!texts[1].contains("alpha"));
    }

    // Stopping and prompting again (`session/load` restoration) must resend FULL catalog.
    manager
        .stop_session(StopSessionRequest {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();
    send_prompt(&manager, &session.id, "after stop").await;
    {
        let recorded = frames.lock().unwrap();
        let loads = acp_methods(&recorded, "session/load");
        assert_eq!(loads.len(), 2);
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 4);
        let texts = prompt_texts(prompts[3]);
        assert!(texts[0].starts_with("<available_skills>\n"));
        assert!(texts[0].contains("alpha"));
        assert!(texts[0].contains("beta"));
        assert_eq!(texts[1], "after stop");
    }

    // Cold restart with a brand new AgentRuntimeManager & attach over the same store & history:
    // recorded history contains ONLY user input (no `<available_skills*>`), and next prompt
    // after cold `session/load` sends full catalog again.
    drop(manager);
    let restarted_attach = Arc::new(MockAgentAttach::default());
    restarted_attach
        .install(
            dir.path(),
            /*provider_prefix*/ "b",
            /*additional_directories_supported*/ false,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt.clone(),
            next_prompt_updates.clone(),
            next_load_updates.clone(),
        )
        .await;
    let restarted = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach: restarted_attach.clone(),
        store: store.clone(),
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp.clone(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills.clone(),
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    // Recovery may admit a workflow on the first poll after restart, before
    // the provider supervisor has had a chance to initialize.
    let wf = restarted
        .start_workflow_node_session(
            StartSessionRequest {
                workspace_id: "ws-1".into(),
                agent_ref: PLUGIN_ID.into(),
                model: None,
            },
            SessionMcpSelection::Automatic,
            SessionHostCapabilities::None,
        )
        .await
        .unwrap()
        .session;

    // Verify user history does not contain injected catalog blocks.
    let mut load_stream = restarted
        .load_session(LoadSessionRequest {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();
    let mut loaded_user_texts = Vec::new();
    while let Some(event) = load_stream.recv().await {
        if let LoadSessionEvent::SessionUpdate {
            update: SessionUpdate::UserMessageChunk(chunk),
            ..
        } = event.unwrap()
            && let ContentBlock::Text(text) = chunk.content
        {
            loaded_user_texts.push(text.text);
        }
    }
    assert_eq!(
        loaded_user_texts,
        vec![
            "hello alpha".to_string(),
            "second turn".to_string(),
            "/review check diff".to_string(),
            "after stop".to_string(),
        ]
    );

    // Agent without `additionalDirectories` capability still succeeds on `session/load` and
    // `session/new`, omits `additionalDirectories`, and delivers full `<available_skills>`.
    let frames_before_cold_prompt = frames.lock().unwrap().len();
    send_prompt(&restarted, &session.id, "cold restart prompt").await;
    {
        let recorded = frames.lock().unwrap();
        let new_frames = &recorded[frames_before_cold_prompt..];
        let loads = acp_methods(new_frames, "session/load");
        assert_eq!(loads.len(), 1);
        assert!(loads[0]["params"].get("additionalDirectories").is_none());
        let prompts = acp_methods(new_frames, "session/prompt");
        assert_eq!(prompts.len(), 1);
        assert!(prompt_texts(prompts[0])[0].starts_with("<available_skills>\n"));
    }

    // Workflow node session uses the same catalog delivery logic.
    let mut wf_stream = restarted
        .prompt_session_with_inactivity_policy(
            PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: wf.id,
                prompt: vec![ContentBlock::Text(TextContent::new(
                    "/alpha\n\n<required_skills>...</required_skills>",
                ))],
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            },
            PromptInactivityPolicy::Wait,
        )
        .await
        .unwrap();
    while let Some(event) = wf_stream.recv().await {
        if let PromptSessionEvent::Completed { .. } = event.unwrap() {
            break;
        }
    }
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let wf_texts = prompt_texts(prompts.last().unwrap());
        assert_eq!(wf_texts.len(), 2);
        assert_eq!(
            wf_texts[0],
            "/alpha\n\n<required_skills>...</required_skills>"
        );
        assert!(wf_texts[1].starts_with("<available_skills>\n"));
    }

    // `commit_admission` failure must keep the pending delta unconsumed for the next turn.
    let skill_c = entry(
        "gamma",
        "Gamma skill.",
        &dir.path()
            .join("atoms/skills/gamma/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/gamma").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a, skill_b, skill_c]);
    let frames_before_rejected = frames.lock().unwrap().len();
    let rejected = restarted
        .prompt_session_with_admission(
            PromptSessionRequest {
                message_id: None,
                queued: false,
                managed_intent_id: None,
                session_id: session.id.clone(),
                prompt: vec![ContentBlock::Text(TextContent::new("rejected commit"))],
                record_prompt: None,
                selected_skills: Vec::new(),
                model: None,
            },
            MessageId::new("msg-rejected"),
            || Err(RuntimeError::mcp_retry_required()),
        )
        .await;
    assert!(rejected.is_err());

    send_prompt(&restarted, &session.id, "after rejected commit").await;
    {
        let recorded = frames.lock().unwrap();
        let after_rejected = &recorded[frames_before_rejected..];
        assert!(acp_methods(after_rejected, "session/load").is_empty());
        assert!(acp_methods(after_rejected, "session/new").is_empty());
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts.last().unwrap());
        assert!(
            texts[0].starts_with("<available_skills_update>\n"),
            "unexpected texts: {texts:?}"
        );
        assert!(texts[0].contains("gamma: Gamma skill."));
    }

    scheduler.shutdown().await;
}

/// Verifies ADR D3 item 3 (an empty initial turn initializes the announced set as empty so a
/// skill installed later arrives as an incremental update) and ADR D4 / invariant 5 (parent
/// `opencode/compaction` completion clears the announced set so the next turn re-emits the full
/// catalog even when paths did not change, while `started`, `failed`, and child-session
/// compactions do not reset it).
async fn run_empty_init_and_compaction_reset_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "compact",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt,
            next_prompt_updates.clone(),
            next_load_updates,
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    let mcp = ControllableMcpSetup::default();
    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach,
        store,
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp.clone(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills.clone(),
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    let session = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;

    // Turn 1 with empty catalog: no block injected, announced set becomes empty (not uninitialized).
    send_prompt(&manager, &session.id, "first empty turn").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompt_texts(prompts[0]), vec!["first empty turn"]);
    }

    // Install first skill; Turn 2 must emit incremental `<available_skills_update>`, not full.
    let skill_a = entry(
        "alpha",
        "Alpha skill.",
        &dir.path()
            .join("atoms/skills/alpha/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/alpha").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a]);
    // Also deliver non-resetting compaction notices during Turn 2: parent started, parent failed,
    // and child-session completed must NOT clear the parent session's announced set.
    *next_prompt_updates.lock().unwrap() = vec![
        json!({
            "sessionUpdate": "session_info_update",
            "_meta": { "opencode/compaction": { "status": "started" } }
        }),
        json!({
            "sessionUpdate": "session_info_update",
            "_meta": { "opencode/compaction": { "status": "failed" } }
        }),
        json!({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "opencode/child-session": { "id": "child-1", "parentID": "parent-1", "depth": 1 },
                "opencode/compaction": { "status": "completed" }
            }
        }),
    ];
    send_prompt(&manager, &session.id, "install first skill").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[1]);
        assert_eq!(texts.len(), 2);
        assert!(
            texts[0].starts_with("<available_skills_update>\n"),
            "expected incremental update after empty turn 1, got: {texts:?}"
        );
        assert!(texts[0].contains("alpha: Alpha skill."));
        assert_eq!(texts[1], "install first skill");
    }

    // Turn 3: path set unchanged and no parent compaction completed -> no block injected.
    // During Turn 3, provider reports parent `opencode/compaction` completed.
    *next_prompt_updates.lock().unwrap() = vec![json!({
        "sessionUpdate": "session_info_update",
        "_meta": { "opencode/compaction": { "status": "completed" } }
    })];
    send_prompt(&manager, &session.id, "trigger compaction").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompt_texts(prompts[2]), vec!["trigger compaction"]);
    }

    // Turn 4: path set still unchanged, but compaction cleared announced skills -> full catalog!
    send_prompt(&manager, &session.id, "after compaction").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[3]);
        assert_eq!(texts.len(), 2);
        assert!(
            texts[0].starts_with("<available_skills>\n"),
            "expected full catalog after parent compaction completion, got: {texts:?}"
        );
        assert!(texts[0].contains("alpha: Alpha skill."));
        assert_eq!(texts[1], "after compaction");
    }

    scheduler.shutdown().await;
}

/// Verifies M1: a catalog read failure on turn 1 neither injects nor commits `announced_skills`
/// (so turn 2 still emits the full catalog), and a mid-session read failure emits no false removal
/// delta and preserves the prior announced baseline for later turns.
async fn run_catalog_read_failure_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "readerr",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt,
            next_prompt_updates,
            next_load_updates,
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    let read_roots = vec![dir.path().join("atoms").join("skills")];
    skills.set_roots(read_roots.clone());
    let skill_a = entry(
        "alpha",
        "Alpha skill.",
        &dir.path()
            .join("atoms/skills/alpha/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/alpha").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a.clone()]);
    skills.set_fail_reads(true);

    let mcp = ControllableMcpSetup::default();
    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach,
        store,
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp.clone(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills.clone(),
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    // `session/new` succeeds even when `skill_catalog()` fails: keeps `additionalDirectories`
    // and omits `_meta["ora/skillDirectories"]`.
    let session = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;
    {
        let recorded = frames.lock().unwrap();
        let news = acp_methods(&recorded, "session/new");
        assert_eq!(news.len(), 1);
        assert_eq!(
            news[0]["params"]["additionalDirectories"],
            serde_json::to_value(&read_roots).unwrap()
        );
        assert!(news[0]["params"].get("_meta").is_none());
    }

    // Turn 1 with failing catalog read: no catalog injected, and `announced_skills` stays `None`.
    send_prompt(&manager, &session.id, "turn 1 while failing").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompt_texts(prompts[0]), vec!["turn 1 while failing"]);
    }

    // Catalog read recovers before Turn 2: because Turn 1 did NOT commit an empty baseline,
    // Turn 2 must emit the FULL `<available_skills>` catalog rather than an incremental update.
    skills.set_fail_reads(false);
    send_prompt(&manager, &session.id, "turn 2 recovered").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[1]);
        assert_eq!(texts.len(), 2);
        assert!(
            texts[0].starts_with("<available_skills>\n"),
            "expected full catalog after turn 1 read failure, got: {texts:?}"
        );
        assert!(texts[0].contains("alpha: Alpha skill."));
        assert_eq!(texts[1], "turn 2 recovered");
    }

    // Mid-session catalog read failure on Turn 3: must NOT emit a false removal delta and must
    // preserve `announced_skills = {alpha}`.
    skills.set_fail_reads(true);
    send_prompt(&manager, &session.id, "turn 3 mid-session read failure").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(
            prompt_texts(prompts[2]),
            vec!["turn 3 mid-session read failure"]
        );
    }

    // Catalog recovers unchanged on Turn 4: baseline still holds `alpha`, so no block is emitted.
    skills.set_fail_reads(false);
    send_prompt(&manager, &session.id, "turn 4 recovered unchanged").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompt_texts(prompts[3]), vec!["turn 4 recovered unchanged"]);
    }

    // Adding `beta` on Turn 5 produces an incremental `<available_skills_update>` for `beta` only.
    let skill_b = entry(
        "beta",
        "Beta skill.",
        &dir.path()
            .join("atoms/skills/beta/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/beta").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a.clone(), skill_b.clone()]);
    send_prompt(&manager, &session.id, "turn 5 add beta").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[4]);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].starts_with("<available_skills_update>\n"));
        assert!(texts[0].contains("beta: Beta skill."));
        assert!(!texts[0].contains("alpha"));
        assert_eq!(texts[1], "turn 5 add beta");
    }

    // Catalog read failure during MCP refresh `session/load`: succeeds, preserves
    // `additionalDirectories`, omits `_meta["ora/skillDirectories"]`, skips prompt injection,
    // and keeps the `{alpha, beta}` announced baseline intact.
    skills.set_fail_reads(true);
    mcp.bump();
    send_prompt(&manager, &session.id, "turn 6 mcp refresh while failing").await;
    {
        let recorded = frames.lock().unwrap();
        let loads = acp_methods(&recorded, "session/load");
        assert_eq!(loads.len(), 1);
        assert_eq!(
            loads[0]["params"]["additionalDirectories"],
            serde_json::to_value(&read_roots).unwrap()
        );
        assert!(loads[0]["params"].get("_meta").is_none());
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(
            prompt_texts(prompts[5]),
            vec!["turn 6 mcp refresh while failing"]
        );
    }

    // Recover reads unchanged after MCP refresh -> baseline still `{alpha, beta}`, no block.
    skills.set_fail_reads(false);
    send_prompt(&manager, &session.id, "turn 7 after mcp refresh recovery").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(
            prompt_texts(prompts[6]),
            vec!["turn 7 after mcp refresh recovery"]
        );
    }

    // Catalog read failure during restore `session/load` after stop: `session/load` succeeds,
    // keeps `additionalDirectories`, omits `_meta`, skips prompt injection without committing an
    // empty baseline, so the next recovered prompt sends the FULL `<available_skills>` catalog.
    manager
        .stop_session(StopSessionRequest {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();
    skills.set_fail_reads(true);
    send_prompt(&manager, &session.id, "turn 8 restore load while failing").await;
    {
        let recorded = frames.lock().unwrap();
        let loads = acp_methods(&recorded, "session/load");
        assert_eq!(loads.len(), 2);
        assert_eq!(
            loads[1]["params"]["additionalDirectories"],
            serde_json::to_value(&read_roots).unwrap()
        );
        assert!(loads[1]["params"].get("_meta").is_none());
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(
            prompt_texts(prompts[7]),
            vec!["turn 8 restore load while failing"]
        );
    }

    skills.set_fail_reads(false);
    send_prompt(&manager, &session.id, "turn 9 recovered after restore").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[8]);
        assert_eq!(texts.len(), 2);
        assert!(
            texts[0].starts_with("<available_skills>\n"),
            "expected full catalog after failing restore turn, got: {texts:?}"
        );
        assert!(texts[0].contains("alpha: Alpha skill."));
        assert!(texts[0].contains("beta: Beta skill."));
        assert_eq!(texts[1], "turn 9 recovered after restore");
    }

    // N6 partial unreadable entry: mark `alpha` unreadable and add `gamma` -> `gamma` arrives as
    // addition delta without falsely removing `alpha`; an unannounced unreadable `delta` is not
    // added until it becomes readable.
    let skill_c = entry(
        "gamma",
        "Gamma skill.",
        &dir.path()
            .join("atoms/skills/gamma/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/gamma").to_string_lossy(),
    );
    let skill_d = entry(
        "delta",
        "Delta skill.",
        &dir.path()
            .join("atoms/skills/delta/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/delta").to_string_lossy(),
    );
    skills.set_entries(vec![skill_b.clone(), skill_c.clone()]);
    skills.set_unreadable_paths([skill_a.skill_md_path.clone(), skill_d.skill_md_path.clone()]);
    send_prompt(&manager, &session.id, "turn 10 partial unreadable").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[9]);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].starts_with("<available_skills_update>\n"));
        assert!(texts[0].contains("gamma: Gamma skill."));
        assert!(!texts[0].contains("Removed skills"));
        assert!(!texts[0].contains("alpha"));
        assert!(!texts[0].contains("delta"));
        assert_eq!(texts[1], "turn 10 partial unreadable");
    }

    // Both `alpha` and `delta` recover readable -> only `delta` is added (`alpha` stayed announced).
    skills.set_entries(vec![skill_a, skill_b, skill_c, skill_d]);
    skills.set_unreadable_paths(Vec::new());
    send_prompt(&manager, &session.id, "turn 11 unreadable recovered").await;
    {
        let recorded = frames.lock().unwrap();
        let prompts = acp_methods(&recorded, "session/prompt");
        let texts = prompt_texts(prompts[10]);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].starts_with("<available_skills_update>\n"));
        assert!(texts[0].contains("delta: Delta skill."));
        assert!(!texts[0].contains("alpha"));
        assert!(!texts[0].contains("Removed skills"));
        assert_eq!(texts[1], "turn 11 unreadable recovered");
    }

    scheduler.shutdown().await;
}

/// Discovers with commands given exactly the Skills a session set up from the same catalog gets,
/// and a revision that moves with every change to them.
async fn run_discovery_matches_session_setup_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "d",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        )
        .await;
    let skills = DynamicSkillCatalog::default();
    let local_root = dir.path().join("atoms").join("skills");
    let plugin_root = dir.path().join("plugins").join("installed");
    skills.set_roots(vec![local_root.clone(), plugin_root.clone()]);
    let skill = |name: &str, root: &Path| {
        let directory = root.join(name);
        let path = directory.join("SKILL.md");
        entry(
            name,
            "A skill.",
            &path.to_string_lossy(),
            &directory.to_string_lossy(),
        )
    };
    skills.set_entries(vec![
        skill("alpha", &local_root),
        skill("beta", &plugin_root),
    ]);
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach: attach.clone(),
        store: MemorySessionStore::default(),
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: ControllableMcpSetup::default(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills.clone(),
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();
    let discover = |include_commands| {
        manager.discover_agent(ora_contracts::DiscoverAgentRequest {
            agent_ref: PLUGIN_ID.into(),
            workspace_id: "ws-1".into(),
            include_commands,
        })
    };
    let discovered = || {
        let recorded = frames.lock().unwrap();
        let requests = acp_methods(&recorded, "agent/discover");
        requests.last().map(|request| request["params"].clone())
    };

    manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap();
    discover(true).await.unwrap();
    let first = discovered().expect("discovery with commands");
    let setup = {
        let recorded = frames.lock().unwrap();
        acp_methods(&recorded, "session/new")[0]["params"].clone()
    };
    assert_eq!(
        setup["additionalDirectories"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(first["skills"]["readRoots"], setup["additionalDirectories"]);
    assert_eq!(
        first["skills"]["directories"],
        setup["_meta"][SKILL_DIRECTORIES_META_KEY]
    );

    discover(false).await.unwrap();
    assert_eq!(
        discovered().expect("models-only discovery").get("skills"),
        None
    );

    skills.advance();
    discover(true).await.unwrap();
    let after = discovered().expect("discovery after a change");
    assert_eq!(after["skills"]["readRoots"], first["skills"]["readRoots"]);
    assert_ne!(after["skills"]["revision"], first["skills"]["revision"]);

    scheduler.shutdown().await;
}

#[tokio::test]
async fn discovery_is_given_the_skills_a_session_set_up_now_would_get() {
    tokio::time::timeout(
        Duration::from_secs(10),
        run_discovery_matches_session_setup_scenario(),
    )
    .await
    .expect("discovery and session setup scenario timed out");
}

#[tokio::test]
async fn skill_catalog_delivery_deltas_resets_capabilities_and_history_across_live_sessions() {
    tokio::time::timeout(Duration::from_secs(10), run_skill_catalog_e2e_scenario())
        .await
        .expect("skill catalog e2e scenario timed out");
}

#[tokio::test]
async fn empty_first_turn_emits_delta_on_first_install_and_compaction_resets_to_full_catalog() {
    tokio::time::timeout(
        Duration::from_secs(10),
        run_empty_init_and_compaction_reset_scenario(),
    )
    .await
    .expect("empty init and compaction reset scenario timed out");
}

#[tokio::test]
async fn catalog_read_failure_skips_injection_and_preserves_announced_skills() {
    tokio::time::timeout(Duration::from_secs(10), run_catalog_read_failure_scenario())
        .await
        .expect("catalog read failure scenario timed out");
}

/// Verifies that an in-session MCP refresh `session/load` replaying a historical parent
/// `opencode/compaction` completion notification does NOT reset `announced_skills`.
async fn run_mcp_refresh_replay_compaction_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "mcpreplay",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt,
            next_prompt_updates,
            next_load_updates.clone(),
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    let skill_a = entry(
        "alpha",
        "Alpha skill.",
        &dir.path()
            .join("atoms/skills/alpha/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/alpha").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a]);

    let mcp = ControllableMcpSetup::default();
    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach,
        store,
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp.clone(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills,
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    let session = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;

    // Turn 1 announces `alpha`.
    send_prompt(&manager, &session.id, "turn 1").await;

    // Queue a historical parent compaction completion to be replayed during MCP refresh `session/load`.
    *next_load_updates.lock().unwrap() = vec![json!({
        "sessionUpdate": "session_info_update",
        "_meta": { "opencode/compaction": { "status": "completed" } }
    })];
    mcp.bump();

    // Turn 2 refreshes MCP via `session/load`, receives the replayed compaction notice, and must
    // NOT treat that historical replay as a live compaction reset.
    send_prompt(&manager, &session.id, "turn 2 unchanged").await;
    {
        let recorded = frames.lock().unwrap();
        assert_eq!(
            acp_methods(&recorded, "session/load").len(),
            1,
            "MCP refresh must have executed session/load"
        );
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(
            prompt_texts(prompts[1]),
            vec!["turn 2 unchanged".to_string()],
            "replayed compaction during MCP refresh must not re-inject the full skill catalog"
        );
    }

    scheduler.shutdown().await;
}

/// Verifies that when the first prompt after `session/load` fails before producing output
/// (`fail_next_prompt = true`), the actor rebuilds the provider session and re-emits the full
/// `<available_skills>` catalog on the retry prompt.
async fn run_stale_load_rebuild_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "stale",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt.clone(),
            next_prompt_updates,
            next_load_updates,
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    let skill_a = entry(
        "alpha",
        "Alpha skill.",
        &dir.path()
            .join("atoms/skills/alpha/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/alpha").to_string_lossy(),
    );
    skills.set_entries(vec![skill_a]);

    let mcp = ControllableMcpSetup::default();
    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach,
        store,
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: mcp,
        host_tools: crate::NoHostTools,
        skill_catalog: skills,
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    let session = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;

    send_prompt(&manager, &session.id, "$alpha turn 1").await;
    manager
        .stop_session(StopSessionRequest {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();

    // A pick the host did not resolve is refused instead of being dropped without a word.
    let unresolved = manager
        .prompt_session(PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: session.id.clone(),
            prompt: vec![ContentBlock::Text(TextContent::new("[skill 1: alpha]"))],
            record_prompt: None,
            selected_skills: vec![SelectedSkill {
                skill_id: "alpha".into(),
                name: "alpha".into(),
            }],
            model: None,
        })
        .await
        .err()
        .expect("an unresolved pick must not reach the agent");
    assert_eq!(
        unresolved.public_error(),
        &PublicError::InvalidRequest(EmptyErrorParams {})
    );

    // Force the first prompt on the restored provider session to fail with no output, triggering
    // `replace_stale_session` -> `rebuild_provider_session` and a single automatic retry.
    fail_next_prompt.store(true, Ordering::Release);
    // The second block stands for paths the backend resolved when it accepted the message.
    let sent = [
        "turn 2 after stale load",
        "<selected_skills>\n- [skill 1: alpha] /picked/SKILL.md\n</selected_skills>",
    ];
    send_prompt_texts(&manager, &session.id, &sent).await;

    {
        let recorded = frames.lock().unwrap();
        assert_eq!(
            acp_methods(&recorded, "session/new").len(),
            2,
            "stale load failure must rebuild a replacement provider session via session/new"
        );
        let prompts = acp_methods(&recorded, "session/prompt");
        assert_eq!(prompts.len(), 3);
        let retry_texts = prompt_texts(prompts[2]);
        assert!(
            retry_texts
                .iter()
                .any(|text| text.starts_with("<available_skills>\n") && text.contains("alpha")),
            "rebuilt retry prompt must re-emit full <available_skills> catalog: {retry_texts:?}"
        );
        assert!(
            retry_texts.ends_with(&sent.map(String::from)),
            "rebuilt retry prompt must end with the message exactly as accepted: {retry_texts:?}"
        );
        assert!(
            retry_texts[0].contains("[skill: alpha] turn 1") && !retry_texts[0].contains("$alpha"),
            "the transcript must not mention a Skill in a form an agent expands: {retry_texts:?}"
        );
    }

    scheduler.shutdown().await;
}

/// Independently verifies `restore_provider_session` and `rebuild_provider_session` each clear
/// `actor.announced_skills` even when neither `mark_stopped` nor `unload` ran beforehand.
async fn run_direct_attach_reset_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "direct",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames,
            fail_next_prompt,
            next_prompt_updates,
            next_load_updates,
        )
        .await;

    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let agent_ref = AgentRef::parse(PLUGIN_ID).unwrap();
    let connections = crate::connection::ConnectionSupervisors::<SkillTestHost>::start(
        attach,
        RedactionRegistry::default(),
        store.clone(),
        dir.path().to_path_buf(),
        crate::clock::SystemClock,
    );
    let connection = connections.for_agent(&agent_ref).unwrap();
    connection.ready().await.unwrap();

    let session = ora_domain::Session::new(
        ora_domain::SessionId::new("session-direct"),
        WorkspaceId::new("ws-1"),
        agent_ref,
        "provider-direct-existing",
        ora_domain::SessionStatus::Running,
        SessionMcpSelection::Automatic,
        ora_domain::AuditFields::new(1, 1, /*is_deleted*/ false),
    );
    crate::host::SessionStore::create_session(&store, session.clone()).unwrap();
    let recorder = crate::history::SessionRecorder::open(
        &dir.path().join("sessions"),
        "session-direct",
        0,
        &ora_domain::HistoryState::Writable,
        RecordedEvents::default(),
        crate::history::LocalHistoryClock,
    )
    .unwrap();
    let (commands, command_receiver) = mpsc::unbounded_channel();
    let command_sender = commands.downgrade();
    let mut actor = crate::RuntimeActor::<SkillTestHost> {
        steering_port: Default::default(),
        managed_version: None,
        cleanup_outcomes: std::collections::HashMap::new(),
        session,
        cwd: dir.path().to_path_buf(),
        repository: store,
        clock: crate::clock::SystemClock,
        connection: connection.clone(),
        channel: None,
        commands: crate::command::CommandQueue::new(command_receiver),
        recorder,
        sessions_root: dir.path().join("sessions"),
        connections,
        handoff: crate::HandoffDebt::Settled,
        branch_handoff_in_turn: false,
        prompt_accepted: false,
        rebuilt_binding: None,
        load_restoration: Default::default(),
        reported_config_options: Vec::new(),
        held_provider: false,
        commands_exceed_limit: false,
        scheduler: scheduler.clone(),
        events: RecordedEvents::default(),
        title_acquisition: crate::TitleAcquisition::disabled(),
        command_sender,
        session_mcp: ControllableMcpSetup::default(),
        host_tools: crate::host_tools::SessionTools::new(crate::NoHostTools),
        skill_catalog: DynamicSkillCatalog::default(),
        announced_skills: Some(crate::skill_catalog::AnnouncedSkills::default()),
        barriers: Arc::new(crate::session_setup::AgentSessionBarriers::new()),
        live_mcp: crate::session_setup::LiveMcpState::Inactive,
        turn_cancel: Default::default(),
        #[cfg(feature = "test-support")]
        test_prompt_inactivity_windows: None,
        exit_probe: None,
    };

    // 1. Direct `restore_provider_session` clears `announced_skills` without `mark_stopped`.
    let channel = connection
        .open_session_channel("provider-direct-existing", "session-direct")
        .unwrap();
    let snapshot = SessionMcpSnapshot::new(Vec::new(), SessionMcpRevision::default(), Vec::new());
    actor
        .restore_provider_session(channel, &snapshot)
        .await
        .expect("restore_provider_session succeeds");
    assert_eq!(
        actor.announced_skills, None,
        "restore_provider_session must clear announced_skills directly"
    );

    // 2. Direct `rebuild_provider_session` clears `announced_skills` without `mark_stopped`.
    actor.announced_skills = Some(crate::skill_catalog::AnnouncedSkills::default());
    actor
        .rebuild_provider_session(None)
        .await
        .expect("rebuild_provider_session succeeds");
    assert_eq!(
        actor.announced_skills, None,
        "rebuild_provider_session must clear announced_skills directly"
    );

    drop(commands);
    drop(actor);
    scheduler.shutdown().await;
}

#[tokio::test]
async fn mcp_refresh_replay_compaction_does_not_reset_announced_skills() {
    tokio::time::timeout(
        Duration::from_secs(10),
        run_mcp_refresh_replay_compaction_scenario(),
    )
    .await
    .expect("mcp refresh replay compaction scenario timed out");
}

#[tokio::test]
async fn stale_load_prompt_failure_rebuilds_and_resends_full_catalog() {
    tokio::time::timeout(Duration::from_secs(10), run_stale_load_rebuild_scenario())
        .await
        .expect("stale load rebuild scenario timed out");
}

#[tokio::test]
async fn restore_and_rebuild_provider_session_independently_clear_announced_skills() {
    tokio::time::timeout(Duration::from_secs(10), run_direct_attach_reset_scenario())
        .await
        .expect("direct attach reset scenario timed out");
}

/// A branch transcript near the 128 KiB budget that mentions a Skill is converged after the
/// Skill reference rewrite rather than rejected at send time.
async fn run_branch_transcript_skill_rewrite_scenario() {
    ora_logging::initialize_test_clock();
    let dir = TempDir::new().unwrap();
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fail_next_prompt = Arc::new(AtomicBool::new(false));
    let next_prompt_updates = Arc::new(Mutex::new(Vec::new()));
    let next_load_updates = Arc::new(Mutex::new(Vec::new()));
    let attach = Arc::new(MockAgentAttach::default());
    attach
        .install(
            dir.path(),
            /*provider_prefix*/ "branch",
            /*additional_directories_supported*/ true,
            /*legacy_effect_resources*/ false,
            frames.clone(),
            fail_next_prompt,
            next_prompt_updates,
            next_load_updates,
        )
        .await;

    let skills = DynamicSkillCatalog::default();
    skills.set_entries(vec![entry(
        "review",
        "Reviews code changes.",
        &dir.path()
            .join("atoms/skills/review/SKILL.md")
            .to_string_lossy(),
        &dir.path().join("atoms/skills/review").to_string_lossy(),
    )]);

    let store = MemorySessionStore::default();
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
        redactions: RedactionRegistry::default(),
        attach,
        store,
        directory: FixedDir(dir.path().to_path_buf()),
        session_setup: ControllableMcpSetup::default(),
        host_tools: crate::NoHostTools,
        skill_catalog: skills,
        events: RecordedEvents::default(),
        home_directory: dir.path().to_path_buf(),
        sessions_root: dir.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    manager
        .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
        .await
        .unwrap();

    let parent = manager
        .start_session(StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        })
        .await
        .unwrap()
        .session;
    let mentions = vec!["$review"; 100].join(" ");
    let filler = "a".repeat(31_900usize.saturating_sub(mentions.len()));
    let huge_prompt = format!("{filler}{mentions}");
    for _ in 0..4 {
        send_prompt(&manager, parent.id.as_ref(), &huge_prompt).await;
    }

    let history =
        ora_history::read_session_history(&manager.inner.sessions_root, parent.id.as_ref())
            .unwrap();
    let cutoff = history
        .lines
        .iter()
        .rev()
        .find_map(|line| match line.record {
            ora_history::HistoryRecord::TurnEnded { .. } => line.seq.checked_add(1),
            _ => None,
        })
        .expect("turn boundary");
    let identity =
        ora_history::render_branch_transcript(&history, ora_history::BRANCH_TRANSCRIPT_MAX_BYTES)
            .unwrap()
            .unwrap();
    assert!(identity.text.len() <= ora_history::BRANCH_TRANSCRIPT_MAX_BYTES);
    assert!(
        identity.text.replace("$review", "[skill: review]").len()
            > ora_history::BRANCH_TRANSCRIPT_MAX_BYTES,
        "test history must exceed the budget only after the Skill rewrite"
    );

    let branch = manager
        .branch_session(BranchSessionRequest {
            session_id: parent.id.to_string(),
            fork_from_seq: cutoff,
            cutoff_seq: cutoff,
            fork_kind: ora_contracts::SessionForkKind::AfterTurn,
            replacement_prompt: None,
            model: None,
        })
        .await
        .unwrap()
        .session;
    send_prompt(&manager, branch.id.as_ref(), "continue on the branch").await;
    let recorded = frames.lock().unwrap();
    let prompts = acp_methods(&recorded, "session/prompt");
    let transcript = prompt_texts(prompts.last().unwrap())
        .into_iter()
        .find(|text| text.contains("<ora_session_handoff>"))
        .expect("branch transcript block");
    assert!(transcript.len() <= ora_history::BRANCH_TRANSCRIPT_MAX_BYTES);
    assert!(transcript.contains("[skill: review]"));
    assert!(transcript.contains("Branch transcript convergence"));

    scheduler.shutdown().await;
}

#[tokio::test]
async fn branch_transcript_containing_skill_references_converges_within_budget() {
    tokio::time::timeout(
        Duration::from_secs(20),
        run_branch_transcript_skill_rewrite_scenario(),
    )
    .await
    .expect("branch transcript skill rewrite scenario timed out");
}
