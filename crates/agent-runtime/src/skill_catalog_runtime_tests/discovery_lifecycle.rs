//! What a discovery, and the invalidation of one, leave untouched about a running agent.
//!
//! Exercises the real `AgentRuntimeManager`, connection supervisor and `PluginRuntime` protocol
//! boundary to satisfy obligations in:
//! - `specs/test-cases/desktop/plugin/agent/discovery-methods-and-compatibility.md`
//! - `specs/test-cases/desktop/plugin/agent/discovery-invalidation.md`

use super::*;
use ora_contracts::{AgentRuntimeStatus, AgentStatus, DiscoverAgentRequest, DiscoverAgentResponse};
use pretty_assertions::assert_eq;

/// One manager over the mock plugin, past its startup.
struct Running {
    manager: AgentRuntimeManager<SkillTestHost>,
    attach: Arc<MockAgentAttach>,
    frames: Arc<Mutex<Vec<Value>>>,
    skills: DynamicSkillCatalog,
    events: RecordedEvents,
    scheduler: Scheduler,
    _directory: TempDir,
}

impl Running {
    async fn start() -> Self {
        ora_logging::initialize_test_clock();
        let directory = TempDir::new().unwrap();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let attach = Arc::new(MockAgentAttach::default());
        attach
            .install(
                directory.path(),
                /*provider_prefix*/ "l",
                /*additional_directories_supported*/ true,
                /*legacy_effect_resources*/ false,
                frames.clone(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
            )
            .await;
        let skills = DynamicSkillCatalog::default();
        let events = RecordedEvents::default();
        let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
        let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<SkillTestHost> {
            redactions: RedactionRegistry::default(),
            attach: attach.clone(),
            store: MemorySessionStore::default(),
            directory: FixedDir(directory.path().to_path_buf()),
            session_setup: ControllableMcpSetup::default(),
            host_tools: crate::NoHostTools,
            skill_catalog: skills.clone(),
            events: events.clone(),
            home_directory: directory.path().to_path_buf(),
            sessions_root: directory.path().join("sessions"),
            scheduler: scheduler.clone(),
        })
        .unwrap();
        manager
            .wait_for_agent(&AgentRef::parse(PLUGIN_ID).unwrap())
            .await
            .unwrap();
        Self {
            manager,
            attach,
            frames,
            skills,
            events,
            scheduler,
            _directory: directory,
        }
    }

    async fn discover(&self) -> Result<DiscoverAgentResponse, RuntimeError> {
        self.manager
            .discover_agent(DiscoverAgentRequest {
                agent_ref: PLUGIN_ID.into(),
                workspace_id: "ws-1".into(),
                include_commands: true,
            })
            .await
    }

    async fn start_session(&self) -> String {
        self.manager
            .start_session(StartSessionRequest {
                workspace_id: "ws-1".into(),
                agent_ref: PLUGIN_ID.into(),
                model: None,
            })
            .await
            .unwrap()
            .session
            .id
    }

    /// Counts the ACP frames of one method the plugin has received.
    fn received(&self, method: &str) -> usize {
        acp_methods(&self.frames.lock().unwrap(), method).len()
    }

    /// Asserts the one agent process started at launch is still the one serving, and ready.
    fn assert_never_restarted(&self) {
        assert_eq!(
            self.manager.agent_runtime_status().statuses,
            vec![AgentRuntimeStatus {
                agent_ref: PLUGIN_ID.into(),
                status: AgentStatus::Ready,
            }]
        );
        assert_eq!(
            *self.attach.controls.lifecycle.lock().unwrap(),
            vec!["agent/start".to_string()]
        );
    }
}

/// A failed discovery is that request's failure only: the agent stays ready, the next discovery
/// succeeds, and a conversation can still be held with it.
async fn run_failed_discovery_scenario() {
    let running = Running::start().await;
    running
        .attach
        .controls
        .fail_next_discovery
        .store(true, Ordering::Release);

    // The failure has to be the plugin's own, and the next answer a second request to it.
    let failure = running.discover().await.unwrap_err();
    assert!(
        std::error::Error::source(&failure)
            .is_some_and(|source| source.to_string().contains("synthetic discovery failure"))
    );
    assert_eq!(running.received("agent/discover"), 1);
    running.assert_never_restarted();

    assert_eq!(
        running.discover().await.unwrap(),
        DiscoverAgentResponse {
            models: Vec::new(),
            commands: Some(Vec::new()),
        }
    );
    assert_eq!(running.received("agent/discover"), 2);
    let session_id = running.start_session().await;
    send_prompt(&running.manager, &session_id, "after a failed discovery").await;
    running.assert_never_restarted();

    running.scheduler.shutdown().await;
}

/// A Skill change announces that discoveries are out of date while a turn is running, and neither
/// restarts the agent nor disturbs the turn or discovers anything by itself.
async fn run_invalidation_during_a_turn_scenario() {
    let running = Running::start().await;
    let session_id = running.start_session().await;
    let (release, held) = oneshot::channel();
    *running.attach.controls.prompt_hold.lock().unwrap() = Some(held);
    let mut turn = running
        .manager
        .prompt_session(PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: session_id.clone(),
            prompt: vec![ContentBlock::Text(TextContent::new("a long turn"))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        })
        .await
        .unwrap();
    while running.received("session/prompt") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // What Desktop does when the Skill revision advances.
    running.skills.advance();
    running.manager.invalidate_discovered_commands();

    assert_eq!(
        running.events.models_invalidated(),
        vec![AgentRef::parse(PLUGIN_ID).unwrap()]
    );
    running.assert_never_restarted();
    while let Some(event) = turn.try_recv() {
        assert!(!matches!(
            event.unwrap(),
            PromptSessionEvent::Completed { .. }
        ));
    }

    release.send(()).unwrap();
    let mut stop_reasons = Vec::new();
    while let Some(event) = turn.recv().await {
        if let PromptSessionEvent::Completed { stop_reason, .. } = event.unwrap() {
            stop_reasons.push(stop_reason);
        }
    }
    assert_eq!(stop_reasons, vec![StopReason::EndTurn]);
    // The plugin answers in order, so this also shows nothing else was waiting to reach it.
    send_prompt(&running.manager, &session_id, "the next turn").await;
    running.assert_never_restarted();
    assert_eq!(
        [
            "session/new",
            "session/load",
            "session/cancel",
            "agent/discover"
        ]
        .map(|method| running.received(method)),
        [1, 0, 0, 0]
    );

    running.scheduler.shutdown().await;
}

#[tokio::test]
async fn a_failed_discovery_leaves_the_agent_usable_for_the_next() {
    tokio::time::timeout(Duration::from_secs(10), run_failed_discovery_scenario())
        .await
        .expect("failed discovery scenario timed out");
}

#[tokio::test]
async fn invalidating_discoveries_neither_restarts_the_agent_nor_disturbs_a_running_turn() {
    tokio::time::timeout(
        Duration::from_secs(10),
        run_invalidation_during_a_turn_scenario(),
    )
    .await
    .expect("invalidation during a turn scenario timed out");
}
