//! Replaces a plugin at the host boundary while keeping the real supervisor and session actor.

use super::{PipeProcess, PipeSpawner, prompt};
use crate::host::{
    AgentAttach, AgentPluginAttachment, AgentRuntimeHost, SessionSetup, WorkspaceDirectory,
};
use crate::session_setup::{AgentSessionMcpCapabilities, SessionMcpRevision, SessionMcpSnapshot};
use crate::test_host::{NeverFails, RecordedEvents};
use crate::{
    AgentRuntimeManager, AgentRuntimeSetup, MemorySessionStore, NoSessionMcp, NoSkillCatalog,
    RuntimeError,
};
use agent_client_protocol_schema::v1::{ContentBlock, SessionUpdate, StopReason};
use ora_contracts::{
    EmptyErrorParams, PromptSessionEvent, PublicError, StartSessionRequest, StopSessionRequest,
};
use ora_domain::{AgentRef, PluginId, SessionId, SessionMcpSelection, WorkspaceId};
use ora_plugin_lifecycle::{
    ConnectionError, InboundNotification, PluginGenerationKey, RedactionRegistry,
};
use ora_plugin_protocol::{
    AgentBoundModel, AgentModelConfiguration, AgentModelContext, AgentModelProtocol, read_message,
    write_message,
};
use ora_plugin_runtime::{
    NoHostRequests, PluginLogSetup, PluginRuntime, PluginRuntimeConfig, REDACTION_PLACEHOLDER,
    Redactions,
};
use ora_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, watch};

const PLUGIN: &str = "official/replacement.agent";

struct ReplacementHost;

impl AgentRuntimeHost for ReplacementHost {
    type Store = MemorySessionStore;
    type Attach = InstalledPlugin;
    type Setup = NoSessionMcp;
    type Skills = NoSkillCatalog;
    type Events = RecordedEvents;
    type Directory = Directory;
    type Tools = crate::NoHostTools;
}

struct Directory(PathBuf);

impl WorkspaceDirectory for Directory {
    /// Resolves the test Workspace without changing any user directory.
    fn workspace_cwd(&self, _workspace_id: &WorkspaceId) -> Result<PathBuf, RuntimeError> {
        Ok(self.0.clone())
    }
}

#[derive(Default)]
struct InstalledPlugin {
    /// Opt into fresh pipe-backed processes for each automatic restart.
    restart_root: Option<PathBuf>,
    launches: AtomicU64,
    /// Mirrors Node's exclusive lifecycle, which never restarts a failed process by itself.
    exclusive: std::sync::atomic::AtomicBool,
    installed: Mutex<bool>,
    attachment: Mutex<Option<AgentPluginAttachment>>,
    runtime: Mutex<Option<PluginRuntime>>,
    /// The frozen startup context handed to the next incarnation, exercising the token delivery
    /// path when set.
    model_context: Mutex<Option<AgentModelContext>>,
    /// The delivery probe the next incarnation reports into, if a test set one.
    probe: Mutex<Option<RedactionProbe>>,
}

impl InstalledPlugin {
    /// Publishes a new process incarnation through the same host interface used by Desktop.
    async fn install(&self, root: &Path, generation: u64, load_supported: bool) {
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
        tokio::spawn(serve_plugin(
            reader,
            writer,
            exited,
            generation,
            load_supported,
            self.probe.lock().unwrap().clone(),
        ));
        let (_level, level) = watch::channel(ora_logging::LogLevel::Info);
        let (_redactions, redactions) = watch::channel(Redactions::default());
        let (runtime, mut notifications) = PluginRuntime::launch(
            &spawner,
            PluginRuntimeConfig {
                plugin_id: PLUGIN.to_string(),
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
                directory: root.join("logs").join(generation.to_string()),
                host_session_id: "replacement-test".to_string(),
                generation,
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
                        plugin_id: PluginId::parse(PLUGIN).unwrap(),
                        generation: PluginGenerationKey(generation),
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
        *self.installed.lock().unwrap() = true;
    }
}

impl AgentAttach for InstalledPlugin {
    type StopError = NeverFails;

    /// Only an exclusive host waits for a fresh turn or target before retrying a failed process.
    fn automatic_restarts(&self) -> bool {
        !self.exclusive.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Supplies the frozen startup context a test set, so the token delivery path is exercised.
    fn model_context(&self) -> Option<AgentModelContext> {
        self.model_context.lock().unwrap().clone()
    }

    /// Reports whether this generation's package is still installed.
    fn installed_agent_plugins(&self) -> Vec<PluginId> {
        if *self.installed.lock().unwrap() {
            vec![PluginId::parse(PLUGIN).unwrap()]
        } else {
            Vec::new()
        }
    }

    /// Keeps package identity stable across replacement generations.
    fn is_installed(&self, plugin_id: &PluginId) -> bool {
        plugin_id.canonical() == PLUGIN && *self.installed.lock().unwrap()
    }

    /// Transfers the process's lossless notification tap to the production supervisor.
    async fn attach_agent(
        &self,
        _plugin_id: &PluginId,
    ) -> Result<AgentPluginAttachment, ConnectionError> {
        if let Some(root) = &self.restart_root {
            let generation = self.launches.fetch_add(1, Ordering::AcqRel) + 1;
            self.install(root, generation, true).await;
        }
        self.attachment
            .lock()
            .unwrap()
            .take()
            .ok_or(ConnectionError::NoProcess)
    }

    /// Waits for the retired plugin to exit before another incarnation can be installed.
    async fn stop_plugin(&self, _plugin_id: &PluginId) -> Result<(), NeverFails> {
        let runtime = self.runtime.lock().unwrap().take();
        if let Some(runtime) = runtime {
            runtime.shutdown_and_wait().await;
        }
        Ok(())
    }
}

/// Verifies, inside the fake agent and before it replies to `method`, that the generation's
/// matcher can already redact `sentinel`; the verdict is reported to the test. Registration moved
/// after delivery would leave the matcher empty at this point, so the probe fails (ADR D2).
#[derive(Clone)]
struct RedactionProbe {
    method: &'static str,
    sentinel: String,
    /// The matcher of the generation under test; filled once `begin_generation` has run, which may
    /// be after the fake agent was spawned (e.g. a replacement or refresh generation).
    matcher: Arc<Mutex<Option<watch::Receiver<Redactions>>>>,
    report: mpsc::UnboundedSender<bool>,
}

impl RedactionProbe {
    /// Checks the sentinel against the current matcher and reports whether it is redacted.
    fn check(&self) {
        let mut text = self.sentinel.clone();
        if let Some(matcher) = self.matcher.lock().unwrap().as_ref() {
            matcher.borrow().redact_text(&mut text);
        }
        let _ = self.report.send(text == REDACTION_PLACEHOLDER);
    }
}

/// Speaks real plugin envelopes and ACP, with both restoring and rebuilding providers.
async fn serve_plugin(
    mut reader: DuplexStream,
    mut writer: DuplexStream,
    exited: watch::Sender<bool>,
    generation: u64,
    load_supported: bool,
    probe: Option<RedactionProbe>,
) {
    write_message(
        &mut writer,
        &json!({"jsonrpc":"2.0","method":"ora/register","params":{
            "methods":["agent/start","agent/stop","agent/list_models"],"emits":["agent/acp"]
        }}),
    )
    .await
    .unwrap();
    let mut sessions = 0;
    while let Ok(Some(envelope)) = read_message(&mut reader).await {
        let response = match envelope["method"].as_str() {
            Some("ora/shutdown") => break,
            Some("agent/start") => {
                if let Some(probe) = &probe {
                    if probe.method == "agent/start" {
                        probe.check();
                    }
                }
                // Echo the model-applied proof when the start context carries a model context, so
                // the host's `agent_model_adapter_not_applied` check passes for the token path.
                let mut result = json!({"protocol":"acp","acpVersion":1});
                if let Some(context) = envelope["params"]["modelContext"].as_object() {
                    result["modelApplied"] = json!({
                        "adapterVersion": context["configuration"]["adapterVersion"],
                        "declarationFingerprint": context["configuration"]["declarationFingerprint"],
                        "configurationRevision": context["configuration"]["configurationRevision"],
                    });
                }
                json!({"jsonrpc":"2.0","id":envelope["id"],"result":result})
            }
            Some("agent/stop") => json!({"jsonrpc":"2.0","id":envelope["id"],"result":{}}),
            Some("agent/acp") => {
                let frame = &envelope["params"];
                let result = match frame["method"].as_str() {
                    Some("initialize") => {
                        json!({"protocolVersion":1,"agentCapabilities":{"loadSession":load_supported}})
                    }
                    Some("session/new") => {
                        if let Some(probe) = &probe {
                            if probe.method == "session/new" {
                                probe.check();
                            }
                        }
                        sessions += 1;
                        json!({"sessionId":format!("provider-{generation}-{sessions}")})
                    }
                    Some("session/load") => {
                        if let Some(probe) = &probe {
                            if probe.method == "session/load" {
                                probe.check();
                            }
                        }
                        json!({})
                    }
                    Some("session/prompt") => {
                        write_message(&mut writer, &json!({"jsonrpc":"2.0","method":"agent/acp","params":{
                            "jsonrpc":"2.0","method":"session/update","params":{
                                "sessionId":frame["params"]["sessionId"],"update":{
                                    "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":format!("reply from generation {generation}")}
                                }
                            }
                        }})).await.unwrap();
                        json!({"stopReason":"end_turn"})
                    }
                    None if frame["result"]["stallReader"] == true => {
                        // Keep the pipe open but stop reading until the host kills this process.
                        let mut killed = exited.subscribe();
                        let _ = killed.wait_for(|done| *done).await;
                        return;
                    }
                    other => panic!("unexpected ACP request: {other:?}"),
                };
                json!({"jsonrpc":"2.0","method":"agent/acp","params":{"jsonrpc":"2.0","id":frame["id"],"result":result}})
            }
            other => panic!("unexpected plugin request: {other:?}"),
        };
        if write_message(&mut writer, &response).await.is_err() {
            break;
        }
    }
    exited.send_replace(true);
}

/// A blocked settlement writer consumes one restart per generation, including
/// the fourth failure that stops the supervisor rather than spawning a fifth.
#[tokio::test]
async fn settlement_saturation_trips_the_desktop_restart_circuit() {
    use crate::connection::{ConnectionStatus, ConnectionSupervisor};
    use ora_plugin_runtime::PluginRuntimeError;

    let directory = TempDir::new().unwrap();
    let host = Arc::new(InstalledPlugin {
        installed: Mutex::new(true),
        restart_root: Some(directory.path().to_path_buf()),
        ..Default::default()
    });
    let supervisor = ConnectionSupervisor::start::<ReplacementHost>(
        AgentRef::parse(PLUGIN).unwrap(),
        PluginId::parse(PLUGIN).unwrap(),
        Default::default(),
        host.clone(),
        RedactionRegistry::default(),
        MemorySessionStore::default(),
        directory.path().to_path_buf(),
        crate::clock::SystemClock,
    );
    tokio::time::timeout(Duration::from_secs(30),async {
        for generation in 1..=4 {
            let runtime=loop {
                if let Ok(connection)=supervisor.current() && connection.generation==generation {
                    break connection.runtime;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let mut saturated=false;
            for id in 0..512 {
                let reply=json!({"jsonrpc":"2.0","id":id,"result":{"stallReader":true,"padding":"x".repeat(1024)}});
                match runtime.try_notify_settlement("agent/acp",reply){
                    Ok(())=>{},
                    Err(PluginRuntimeError::SettlementQueueFull)=>{saturated=true;break;},
                    Err(error)=>panic!("unexpected settlement failure: {error}"),
                }
            }
            assert!(saturated);
            runtime.wait_for_exit().await;
        }
        while supervisor.status()!=ConnectionStatus::Failing {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("four failed generations should end automatic restarts");
    assert_eq!(host.launches.load(Ordering::Acquire), 4);
}

/// Proves the admitted turn actually reached the expected process incarnation.
async fn assert_reply(manager: &AgentRuntimeManager<ReplacementHost>, id: &str, generation: u64) {
    let mut stream = manager
        .prompt_session(prompt(id))
        .await
        .expect("existing session must use the installed agent");
    let mut replies = Vec::new();
    let mut completion = None;
    while let Some(event) = stream.recv().await {
        match event.unwrap() {
            PromptSessionEvent::SessionUpdate {
                update: SessionUpdate::AgentMessageChunk(chunk),
                ..
            } => {
                if let ContentBlock::Text(text) = chunk.content {
                    replies.push(text.text);
                }
            }
            PromptSessionEvent::Completed { stop_reason, .. } => completion = Some(stop_reason),
            _ => {}
        }
    }
    assert_eq!(
        (replies, completion),
        (
            vec![format!("reply from generation {generation}")],
            Some(StopReason::EndTurn)
        )
    );
}

/// Reinstall has an observable absent interval; update keeps the package identity installed.
enum Replacement {
    Reinstall,
    Update,
}

/// Keeps the same actor through removal and two installations, then compares old and new sessions.
async fn replacement_case(load_supported: bool) {
    let directory = TempDir::new().unwrap();
    let host = Arc::new(InstalledPlugin::default());
    host.install(directory.path(), /*generation*/ 1, load_supported)
        .await;
    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<ReplacementHost> {
        redactions: RedactionRegistry::default(),
        attach: host.clone(),
        store: MemorySessionStore::default(),
        directory: Directory(directory.path().to_path_buf()),
        session_setup: NoSessionMcp::default(),
        host_tools: crate::NoHostTools,
        skill_catalog: NoSkillCatalog,
        events: RecordedEvents::default(),
        home_directory: directory.path().to_path_buf(),
        sessions_root: directory.path().join("sessions"),
        scheduler: scheduler.clone(),
    })
    .unwrap();
    let agent = AgentRef::parse(PLUGIN).unwrap();
    manager.wait_for_agent(&agent).await.unwrap();
    let request = || StartSessionRequest {
        workspace_id: "workspace".to_string(),
        agent_ref: PLUGIN.to_string(),
        model: None,
    };
    let existing = manager.start_session(request()).await.unwrap().session.id;
    assert_reply(&manager, &existing, /*generation*/ 1).await;
    for (generation, replacement) in [(2, Replacement::Reinstall), (3, Replacement::Update)] {
        let old = manager.inner.connections.for_agent(&agent).unwrap();
        let mut retired = old.state.clone();
        manager.suspend_plugin_agent(PLUGIN);
        if matches!(replacement, Replacement::Reinstall) {
            *host.installed.lock().unwrap() = false;
        }
        host.stop_plugin(&PluginId::parse(PLUGIN).unwrap())
            .await
            .unwrap();
        while retired.changed().await.is_ok() {}
        if matches!(replacement, Replacement::Reinstall) {
            manager.resume_plugin_agent(PLUGIN);
            manager.sync_plugin_agents();
            let unavailable = match manager.prompt_session(prompt(&existing)).await {
                Ok(_) => panic!("an uninstalled agent accepted a prompt"),
                Err(error) => error,
            };
            assert_eq!(
                unavailable.public_error(),
                &PublicError::AgentRuntimeUnavailable(EmptyErrorParams {})
            );
        }
        host.install(directory.path(), generation, load_supported)
            .await;
        if matches!(replacement, Replacement::Update) {
            manager.resume_plugin_agent(PLUGIN);
        }
        manager.sync_plugin_agents();
        manager.wait_for_agent(&agent).await.unwrap();
        // Reaching Ready proves installation succeeded; this exact admission used to keep
        // consulting the retired supervisor even though newly-created sessions could work.
        for _ in 0..2 {
            assert_reply(&manager, &existing, generation).await;
        }
    }
    let fresh = manager.start_session(request()).await.unwrap().session.id;
    assert_reply(&manager, &fresh, /*generation*/ 3).await;
    for session_id in [existing, fresh] {
        manager
            .stop_session(StopSessionRequest { session_id })
            .await
            .unwrap();
    }
    manager.suspend_plugin_agent(PLUGIN);
    host.stop_plugin(&PluginId::parse(PLUGIN).unwrap())
        .await
        .unwrap();
    scheduler.shutdown().await;
}

/// Exercises real supervisor retirement and prompt admission under a bounded test runtime.
fn run_replacement_case(load_supported: bool) {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(15), replacement_case(load_supported))
                    .await
                    .expect("replacement must settle");
            });
    });
}

/// A restorable provider must reattach the existing conversation after every reinstall.
#[test]
fn existing_session_recovers_after_plugin_reinstall_with_load() {
    run_replacement_case(/*load_supported*/ true);
}

/// Providers without load support must rebuild and retain the same logical conversation.
#[test]
fn existing_session_recovers_after_plugin_reinstall_without_load() {
    run_replacement_case(/*load_supported*/ false);
}

#[cfg(test)]
mod default_mcp {
    use super::*;
    use crate::host::SessionSetup;
    use crate::session_setup::{
        AgentSessionMcpCapabilities, SessionMcpRevision, SessionMcpSnapshot,
    };
    use ora_domain::{SessionId, SessionMcpSelection};
    use pretty_assertions::assert_eq;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone, Default)]
    struct Setup {
        base: NoSessionMcp,
        desired: Arc<AtomicU64>,
        loaded: Arc<AtomicU64>,
        replacing: Arc<Mutex<Option<Arc<ReplacementContext>>>>,
    }
    struct ReplacementContext {
        host: Arc<InstalledPlugin>,
        root: PathBuf,
        count: AtomicU64,
        /// The Desired generation each replacement attempt ran for, in order.
        attempts: Mutex<Vec<u64>>,
        /// What each replacement does after recording its attempt.
        outcome: ReplacementOutcome,
    }
    /// The ways a host-owned replacement can end, each reaching a different failure exit.
    #[derive(Clone, Copy, Debug)]
    enum ReplacementOutcome {
        /// Stops the old incarnation and installs the next one.
        Installs { load_supported: bool },
        /// Fails before anything is stopped or installed.
        Fails,
        /// Stops the old incarnation and installs nothing, so the new supervisor never gets ready.
        LeavesNoProcess,
    }
    impl SessionSetup for Setup {
        fn preserve_provider_identity(&self) -> bool {
            self.replacing.lock().unwrap().is_some()
        }
        fn mcp_replacement_required(&self, _: &SessionMcpRevision) -> bool {
            self.replacing.lock().unwrap().is_some()
        }
        async fn replace_mcp_process(&self) -> Result<(), RuntimeError> {
            let context = self.replacing.lock().unwrap().clone().unwrap();
            context
                .attempts
                .lock()
                .unwrap()
                .push(self.desired.load(Ordering::Acquire));
            let load_supported = match context.outcome {
                ReplacementOutcome::Installs { load_supported } => load_supported,
                ReplacementOutcome::Fails => return Err(crate::support::runtime_unavailable()),
                ReplacementOutcome::LeavesNoProcess => {
                    context
                        .host
                        .stop_plugin(&PluginId::parse(PLUGIN).unwrap())
                        .await
                        .unwrap();
                    return Ok(());
                }
            };
            let generation = context.count.fetch_add(1, Ordering::AcqRel) + 2;
            assert!(
                context.host.runtime.lock().unwrap().is_none(),
                "old supervisor must finish identity-based cleanup before installation"
            );
            context
                .host
                .stop_plugin(&PluginId::parse(PLUGIN).unwrap())
                .await
                .unwrap();
            context
                .host
                .install(&context.root, generation, load_supported)
                .await;
            Ok(())
        }
        fn with_selection(&self, _: SessionMcpSelection) -> Self {
            self.clone()
        }
        fn selection(&self) -> &SessionMcpSelection {
            self.base.selection()
        }
        fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError> {
            Ok(SessionMcpRevision::for_generation(
                self.desired.load(Ordering::Acquire),
                vec![],
            ))
        }
        fn resolve_mcp(
            &self,
            _: &Path,
            _: AgentSessionMcpCapabilities,
        ) -> Result<SessionMcpSnapshot, RuntimeError> {
            Ok(SessionMcpSnapshot::new(
                vec![],
                self.desired_mcp_revision()?,
                Vec::new(),
            ))
        }
        fn observe_mcp_health(&self, _: &SessionId, _: &Path) {}
        fn plugin_id_for_agent(&self, _: &AgentRef) -> Option<PluginId> {
            PluginId::parse(PLUGIN).ok()
        }
        fn mcp_loaded(&self, revision: &SessionMcpRevision) {
            self.loaded.store(revision.generation(), Ordering::Release);
        }
    }
    struct Host;
    impl AgentRuntimeHost for Host {
        type Store = MemorySessionStore;
        type Attach = InstalledPlugin;
        type Setup = Setup;
        type Skills = NoSkillCatalog;
        type Events = RecordedEvents;
        type Directory = Directory;
        type Tools = crate::NoHostTools;
    }

    /// A target that keeps moving cannot turn one start or refresh into an unbounded spawn loop.
    #[test]
    fn one_start_or_refresh_attempt_replaces_at_most_once() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    ora_logging::initialize_test_clock();
                    for existing in [false, true] {
                        let directory = TempDir::new().unwrap();
                        let host = Arc::new(InstalledPlugin::default());
                        host.install(directory.path(), 1, true).await;
                        let setup = Setup::default();
                        let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                        let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<Host> {
                            redactions: RedactionRegistry::default(),
                            attach: host.clone(),
                            store: MemorySessionStore::default(),
                            directory: Directory(directory.path().to_path_buf()),
                            session_setup: setup.clone(),
                            host_tools: crate::NoHostTools,
                            skill_catalog: NoSkillCatalog,
                            events: RecordedEvents::default(),
                            home_directory: directory.path().to_path_buf(),
                            sessions_root: directory.path().join("sessions"),
                            scheduler: scheduler.clone(),
                        })
                        .unwrap();
                        manager
                            .wait_for_agent(&AgentRef::parse(PLUGIN).unwrap())
                            .await
                            .unwrap();
                        let request = || StartSessionRequest {
                            workspace_id: "workspace".into(),
                            agent_ref: PLUGIN.into(),
                            model: None,
                        };
                        let session = if existing {
                            Some(manager.start_session(request()).await.unwrap().session.id)
                        } else {
                            None
                        };
                        let context = Arc::new(ReplacementContext {
                            host,
                            root: directory.path().to_path_buf(),
                            count: AtomicU64::new(0),
                            attempts: Mutex::default(),
                            outcome: ReplacementOutcome::Installs {
                                load_supported: true,
                            },
                        });
                        *setup.replacing.lock().unwrap() = Some(context.clone());
                        if let Some(session) = session {
                            setup.desired.store(1, Ordering::Release);
                            // Prompt is one explicit retry; no extra Desired notifications can explain a spawn.
                            let result = tokio::time::timeout(
                                Duration::from_secs(3),
                                manager.prompt_session(prompt(&session)),
                            )
                            .await
                            .unwrap();
                            assert!(result.is_err());
                        } else {
                            let result = tokio::time::timeout(
                                Duration::from_secs(3),
                                manager.start_session(request()),
                            )
                            .await
                            .unwrap();
                            assert!(result.is_err());
                        }
                        assert_eq!(context.count.load(Ordering::Acquire), 1);
                        scheduler.shutdown().await;
                    }
                })
        });
    }

    /// Every failed attach under the host policy blocks the revision it attempted: repeated
    /// broadcast notifications of that Desired revision must not replace or load again, while a
    /// later generation is a new retry input. Each outcome reaches a different failure exit: the
    /// replacement itself, the new supervisor's readiness, and the provider restore.
    #[test]
    fn failed_attach_retries_only_for_a_new_desired_generation() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    ora_logging::initialize_test_clock();
                    for outcome in [
                        ReplacementOutcome::Fails,
                        ReplacementOutcome::LeavesNoProcess,
                        ReplacementOutcome::Installs {
                            load_supported: false,
                        },
                    ] {
                        let directory = TempDir::new().unwrap();
                        let host = Arc::new(InstalledPlugin::default());
                        host.exclusive.store(true, Ordering::Release);
                        host.install(directory.path(), 1, true).await;
                        let setup = Setup::default();
                        let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                        let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<Host> {
                            redactions: RedactionRegistry::default(),
                            attach: host.clone(),
                            store: MemorySessionStore::default(),
                            directory: Directory(directory.path().to_path_buf()),
                            session_setup: setup.clone(),
                            host_tools: crate::NoHostTools,
                            skill_catalog: NoSkillCatalog,
                            events: RecordedEvents::default(),
                            home_directory: directory.path().to_path_buf(),
                            sessions_root: directory.path().join("sessions"),
                            scheduler: scheduler.clone(),
                        })
                        .unwrap();
                        manager
                            .wait_for_agent(&AgentRef::parse(PLUGIN).unwrap())
                            .await
                            .unwrap();
                        let session = manager
                            .start_session(StartSessionRequest {
                                workspace_id: "workspace".into(),
                                agent_ref: PLUGIN.into(),
                                model: None,
                            })
                            .await
                            .unwrap()
                            .session
                            .id;
                        let context = Arc::new(ReplacementContext {
                            host,
                            root: directory.path().to_path_buf(),
                            count: AtomicU64::new(0),
                            attempts: Mutex::default(),
                            outcome,
                        });
                        *setup.replacing.lock().unwrap() = Some(context.clone());
                        setup.desired.store(1, Ordering::Release);
                        // Broadcast notifications are level-triggered: the idle Session observes
                        // the same Desired revision three times.
                        for _ in 0..3 {
                            manager.notify_mcp_desired_changed();
                        }
                        // The actor handles commands in order, so its own reply proves all three
                        // observations were settled before Desired moves to generation 2.
                        let settled = tokio::time::timeout(
                            Duration::from_secs(3),
                            manager.respond_to_permission(
                                ora_contracts::RespondToPermissionRequest {
                                    session_id: session.to_string(),
                                    permission_request_id: "none".into(),
                                    option_id: "none".into(),
                                },
                            ),
                        )
                        .await
                        .unwrap_or_else(|_| panic!("{outcome:?}: the actor never settled"));
                        assert_eq!(
                            settled
                                .map(drop)
                                .map_err(|error| error.public_error().clone()),
                            Err(PublicError::PermissionRequestNotPending(
                                EmptyErrorParams {}
                            )),
                            "{outcome:?}"
                        );
                        assert_eq!(*context.attempts.lock().unwrap(), vec![1], "{outcome:?}");
                        setup.desired.store(2, Ordering::Release);
                        manager.notify_mcp_desired_changed();
                        tokio::time::timeout(Duration::from_secs(3), async {
                            while !context.attempts.lock().unwrap().contains(&2) {
                                tokio::task::yield_now().await;
                            }
                        })
                        .await
                        .unwrap();
                        assert_eq!(*context.attempts.lock().unwrap(), vec![1, 2], "{outcome:?}");
                        scheduler.shutdown().await;
                    }
                })
        });
    }

    /// Desktop's default replacement policy must still refresh an idle provider and admit prompts.
    #[test]
    fn desktop_default_policy_refreshes_without_replacing_provider() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    ora_logging::initialize_test_clock();
                    let directory = TempDir::new().unwrap();
                    let host = Arc::new(InstalledPlugin::default());
                    host.install(directory.path(), 1, true).await;
                    let setup = Setup::default();
                    assert!(!setup.preserve_provider_identity());
                    assert!(host.automatic_restarts());
                    let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                    let store = MemorySessionStore::default();
                    let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<Host> {
                        redactions: RedactionRegistry::default(),
                        attach: host.clone(),
                        store: store.clone(),
                        directory: Directory(directory.path().to_path_buf()),
                        session_setup: setup.clone(),
                        host_tools: crate::NoHostTools,
                        skill_catalog: NoSkillCatalog,
                        events: RecordedEvents::default(),
                        home_directory: directory.path().to_path_buf(),
                        sessions_root: directory.path().join("sessions"),
                        scheduler: scheduler.clone(),
                    })
                    .unwrap();
                    manager
                        .wait_for_agent(&AgentRef::parse(PLUGIN).unwrap())
                        .await
                        .unwrap();
                    let session = manager
                        .start_session(StartSessionRequest {
                            workspace_id: "workspace".into(),
                            agent_ref: PLUGIN.into(),
                            model: None,
                        })
                        .await
                        .unwrap()
                        .session;
                    setup.desired.store(1, Ordering::Release);
                    manager.notify_mcp_desired_changed();
                    tokio::time::timeout(Duration::from_secs(3), async {
                        while setup.loaded.load(Ordering::Acquire) != 1 {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                    let mut stream = manager.prompt_session(prompt(&session.id)).await.unwrap();
                    let mut completed = false;
                    while let Some(event) = stream.recv().await {
                        completed |= matches!(event.unwrap(), PromptSessionEvent::Completed { .. });
                    }
                    assert!(completed);
                    manager
                        .stop_session(StopSessionRequest {
                            session_id: session.id,
                        })
                        .await
                        .unwrap();
                    scheduler.shutdown().await;
                })
        });
    }
}

/// Resolves an MCP snapshot carrying one sentinel String value, for redaction delivery tests.
#[derive(Clone, Default)]
struct SentinelMcp {
    selection: SessionMcpSelection,
    desired: Arc<AtomicU64>,
    loaded: Arc<AtomicU64>,
}

impl SessionSetup for SentinelMcp {
    fn with_selection(&self, selection: SessionMcpSelection) -> Self {
        Self {
            selection,
            desired: Arc::clone(&self.desired),
            loaded: Arc::clone(&self.loaded),
        }
    }

    fn selection(&self) -> &SessionMcpSelection {
        &self.selection
    }

    fn desired_mcp_revision(&self) -> Result<SessionMcpRevision, RuntimeError> {
        Ok(SessionMcpRevision::for_generation(
            self.desired.load(Ordering::Acquire),
            vec![],
        ))
    }

    fn resolve_mcp(
        &self,
        _cwd: &Path,
        _capabilities: AgentSessionMcpCapabilities,
    ) -> Result<SessionMcpSnapshot, RuntimeError> {
        Ok(SessionMcpSnapshot::new(
            Vec::new(),
            self.desired_mcp_revision()?,
            vec!["mcp-sentinel".to_string()],
        ))
    }

    fn observe_mcp_health(&self, _session_id: &SessionId, _cwd: &Path) {}

    fn plugin_id_for_agent(&self, agent_ref: &AgentRef) -> Option<PluginId> {
        PluginId::parse(agent_ref.as_str()).ok()
    }

    fn mcp_loaded(&self, revision: &SessionMcpRevision) {
        self.loaded.store(revision.generation(), Ordering::Release);
    }
}

/// A host whose MCP setup resolves one sentinel value, for delivery redaction assertions.
struct SentinelHost;

impl AgentRuntimeHost for SentinelHost {
    type Store = MemorySessionStore;
    type Attach = InstalledPlugin;
    type Setup = SentinelMcp;
    type Skills = NoSkillCatalog;
    type Events = RecordedEvents;
    type Directory = Directory;
    type Tools = crate::NoHostTools;
}

/// `session/new` registers the resolved MCP String values before the agent receives the setup.
#[test]
fn session_new_registers_mcp_values_before_delivery() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let directory = TempDir::new().unwrap();
                let host = Arc::new(InstalledPlugin::default());
                let redactions = RedactionRegistry::default();
                let plugin_id = PluginId::parse(PLUGIN).unwrap();
                // The test attach launches the plugin runtime directly, so it does not run the
                // lifecycle's `begin_generation`; simulate the launch's fresh generation before the
                // fake agent is spawned, and hand its matcher to the delivery probe.
                let matcher = Arc::new(Mutex::new(None));
                let (report_tx, mut report_rx) = mpsc::unbounded_channel();
                *matcher.lock().unwrap() = Some(redactions.begin_generation(&plugin_id, 1));
                *host.probe.lock().unwrap() = Some(RedactionProbe {
                    method: "session/new",
                    sentinel: "mcp-sentinel".to_string(),
                    matcher: matcher.clone(),
                    report: report_tx,
                });
                host.install(
                    directory.path(),
                    /*generation*/ 1,
                    /*load_supported*/ false,
                )
                .await;
                let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SentinelHost> {
                    redactions: redactions.clone(),
                    attach: host.clone(),
                    store: MemorySessionStore::default(),
                    directory: Directory(directory.path().to_path_buf()),
                    session_setup: SentinelMcp::default(),
                    host_tools: crate::NoHostTools,
                    skill_catalog: NoSkillCatalog,
                    events: RecordedEvents::default(),
                    home_directory: directory.path().to_path_buf(),
                    sessions_root: directory.path().join("sessions"),
                    scheduler: scheduler.clone(),
                })
                .unwrap();
                let agent = AgentRef::parse(PLUGIN).unwrap();
                manager.wait_for_agent(&agent).await.unwrap();
                manager
                    .start_session(StartSessionRequest {
                        workspace_id: "workspace".to_string(),
                        agent_ref: PLUGIN.to_string(),
                        model: None,
                    })
                    .await
                    .unwrap();
                // The fake agent checked the matcher before replying to `session/new`.
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(3), report_rx.recv()).await,
                    Ok(Some(true)),
                    "the MCP String value is redacted before the agent replies to session/new",
                );
                scheduler.shutdown().await;
            });
    });
}

/// `session/load` registers the resolved MCP String values before the agent restores the session.
#[test]
fn session_load_registers_mcp_values_before_delivery() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let directory = TempDir::new().unwrap();
                let host = Arc::new(InstalledPlugin::default());
                host.install(
                    directory.path(),
                    /*generation*/ 1,
                    /*load_supported*/ true,
                )
                .await;
                let redactions = RedactionRegistry::default();
                let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SentinelHost> {
                    redactions: redactions.clone(),
                    attach: host.clone(),
                    store: MemorySessionStore::default(),
                    directory: Directory(directory.path().to_path_buf()),
                    session_setup: SentinelMcp::default(),
                    host_tools: crate::NoHostTools,
                    skill_catalog: NoSkillCatalog,
                    events: RecordedEvents::default(),
                    home_directory: directory.path().to_path_buf(),
                    sessions_root: directory.path().join("sessions"),
                    scheduler: scheduler.clone(),
                })
                .unwrap();
                let agent = AgentRef::parse(PLUGIN).unwrap();
                manager.wait_for_agent(&agent).await.unwrap();
                let plugin_id = PluginId::parse(PLUGIN).unwrap();
                // The test attach launches the plugin runtime directly, so it does not run the
                // lifecycle's `begin_generation`; simulate the launch's fresh generation.
                let _receiver = redactions.begin_generation(&plugin_id, 1);
                let session = manager
                    .start_session(StartSessionRequest {
                        workspace_id: "workspace".to_string(),
                        agent_ref: PLUGIN.to_string(),
                        model: None,
                    })
                    .await
                    .unwrap()
                    .session
                    .id;
                // Replace the process so the existing session's channel is gone and the next prompt
                // must restore it via `session/load`. The new generation's entry starts empty, so
                // only the load delivery can re-register the sentinel. Wait for the retired
                // supervisor before installing the replacement, mirroring `replacement_case`.
                let old = manager.inner.connections.for_agent(&agent).unwrap();
                let mut retired = old.state.clone();
                manager.suspend_plugin_agent(PLUGIN);
                host.stop_plugin(&plugin_id).await.unwrap();
                while retired.changed().await.is_ok() {}
                let matcher = Arc::new(Mutex::new(None));
                let (report_tx, mut report_rx) = mpsc::unbounded_channel();
                *matcher.lock().unwrap() = Some(redactions.begin_generation(&plugin_id, 2));
                *host.probe.lock().unwrap() = Some(RedactionProbe {
                    method: "session/load",
                    sentinel: "mcp-sentinel".to_string(),
                    matcher: matcher.clone(),
                    report: report_tx,
                });
                host.install(
                    directory.path(),
                    /*generation*/ 2,
                    /*load_supported*/ true,
                )
                .await;
                manager.resume_plugin_agent(PLUGIN);
                manager.sync_plugin_agents();
                manager.wait_for_agent(&agent).await.unwrap();
                let mut stream = manager.prompt_session(prompt(&session)).await.unwrap();
                while let Some(event) = stream.recv().await {
                    if matches!(event.unwrap(), PromptSessionEvent::Completed { .. }) {
                        break;
                    }
                }
                // The fake agent checked the matcher before replying to `session/load`.
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(3), report_rx.recv()).await,
                    Ok(Some(true)),
                    "the MCP String value is redacted before the agent replies to session/load",
                );
                scheduler.shutdown().await;
            });
    });
}

/// A live `session/load` refresh registers the resolved MCP String values before delivery.
#[test]
fn session_refresh_registers_mcp_values_before_delivery() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let directory = TempDir::new().unwrap();
                let host = Arc::new(InstalledPlugin::default());
                let redactions = RedactionRegistry::default();
                let plugin_id = PluginId::parse(PLUGIN).unwrap();
                // The probe reports from the refresh generation, whose `begin_generation` runs after
                // the fake agent is already spawned; fill the shared matcher slot then.
                let matcher = Arc::new(Mutex::new(None));
                let (report_tx, mut report_rx) = mpsc::unbounded_channel();
                *host.probe.lock().unwrap() = Some(RedactionProbe {
                    method: "session/load",
                    sentinel: "mcp-sentinel".to_string(),
                    matcher: matcher.clone(),
                    report: report_tx,
                });
                host.install(
                    directory.path(),
                    /*generation*/ 1,
                    /*load_supported*/ true,
                )
                .await;
                let desired = Arc::new(AtomicU64::new(0));
                let session_setup = SentinelMcp {
                    selection: SessionMcpSelection::Automatic,
                    desired: desired.clone(),
                    loaded: Arc::new(AtomicU64::new(0)),
                };
                let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SentinelHost> {
                    redactions: redactions.clone(),
                    attach: host.clone(),
                    store: MemorySessionStore::default(),
                    directory: Directory(directory.path().to_path_buf()),
                    session_setup: session_setup.clone(),
                    host_tools: crate::NoHostTools,
                    skill_catalog: NoSkillCatalog,
                    events: RecordedEvents::default(),
                    home_directory: directory.path().to_path_buf(),
                    sessions_root: directory.path().join("sessions"),
                    scheduler: scheduler.clone(),
                })
                .unwrap();
                let agent = AgentRef::parse(PLUGIN).unwrap();
                manager.wait_for_agent(&agent).await.unwrap();
                // The test attach launches the plugin runtime directly, so it does not run the
                // lifecycle's `begin_generation`; simulate the launch's fresh generation.
                let _receiver = redactions.begin_generation(&plugin_id, 1);
                let session = manager
                    .start_session(StartSessionRequest {
                        workspace_id: "workspace".to_string(),
                        agent_ref: PLUGIN.to_string(),
                        model: None,
                    })
                    .await
                    .unwrap()
                    .session
                    .id;
                // A fresh generation clears the `session/new` registration so only the refresh
                // delivery can re-register the sentinel before the agent reconnects its MCP set.
                *matcher.lock().unwrap() = Some(redactions.begin_generation(&plugin_id, 2));
                desired.store(1, Ordering::Release);
                // The next prompt observes the moved Desired revision and refreshes MCP first.
                let mut stream = manager.prompt_session(prompt(&session)).await.unwrap();
                while let Some(event) = stream.recv().await {
                    if matches!(event.unwrap(), PromptSessionEvent::Completed { .. }) {
                        break;
                    }
                }
                // The fake agent checked the matcher before replying to the refresh `session/load`.
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(3), report_rx.recv()).await,
                    Ok(Some(true)),
                    "the MCP String value is redacted before the agent replies to the refresh",
                );
                scheduler.shutdown().await;
            });
    });
}

/// Builds a minimal frozen startup context whose token is the only field under test.
fn model_context(token: &str) -> AgentModelContext {
    AgentModelContext {
        configuration: AgentModelConfiguration {
            plugin_id: "official/example".to_string(),
            plugin_version: "1.0.0".to_string(),
            target: "adapter".to_string(),
            package_sha256: "sha".to_string(),
            schema_version: 1,
            declaration_fingerprint: "fp".to_string(),
            adapter_version: 1,
            configuration_revision: 1,
            settings_json: "{}".to_string(),
            protocol: AgentModelProtocol::OpenaiCompletions,
            model: AgentBoundModel {
                id: "m1".to_string(),
                name: "Model".to_string(),
                context_window: 1000,
                max_tokens: 100,
            },
        },
        proxy_base_url: "https://example.test".to_string(),
        token: token.to_string(),
    }
}

/// `agent/start` registers the frozen startup token before the agent receives the start context, so
/// a plugin echo never persists it. Removing the call in the spawn path fails this test (R2-1).
#[test]
fn agent_start_registers_the_model_token_before_delivery() {
    ora_logging::initialize_test_clock();
    ora_logging::with_trace_logging(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let directory = TempDir::new().unwrap();
                let host = Arc::new(InstalledPlugin::default());
                *host.model_context.lock().unwrap() = Some(model_context("sentinel-token"));
                let redactions = RedactionRegistry::default();
                let plugin_id = PluginId::parse(PLUGIN).unwrap();
                let matcher = Arc::new(Mutex::new(None));
                let (report_tx, mut report_rx) = mpsc::unbounded_channel();
                *matcher.lock().unwrap() = Some(redactions.begin_generation(&plugin_id, 1));
                *host.probe.lock().unwrap() = Some(RedactionProbe {
                    method: "agent/start",
                    sentinel: "sentinel-token".to_string(),
                    matcher: matcher.clone(),
                    report: report_tx,
                });
                host.install(
                    directory.path(),
                    /*generation*/ 1,
                    /*load_supported*/ false,
                )
                .await;
                let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
                let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SentinelHost> {
                    redactions: redactions.clone(),
                    attach: host.clone(),
                    store: MemorySessionStore::default(),
                    directory: Directory(directory.path().to_path_buf()),
                    session_setup: SentinelMcp::default(),
                    host_tools: crate::NoHostTools,
                    skill_catalog: NoSkillCatalog,
                    events: RecordedEvents::default(),
                    home_directory: directory.path().to_path_buf(),
                    sessions_root: directory.path().join("sessions"),
                    scheduler: scheduler.clone(),
                })
                .unwrap();
                let agent = AgentRef::parse(PLUGIN).unwrap();
                manager.wait_for_agent(&agent).await.unwrap();
                // The fake agent checked the matcher before replying to `agent/start`.
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(3), report_rx.recv()).await,
                    Ok(Some(true)),
                    "the model token is redacted before the agent replies to agent/start",
                );
                scheduler.shutdown().await;
            });
    });
}
