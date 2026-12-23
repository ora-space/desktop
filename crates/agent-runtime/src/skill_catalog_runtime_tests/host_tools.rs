//! What a session's agent gets from the host's own tools, and when the host hears about its turns.

use super::*;
use crate::{HostTools, PromptEndCause};
use agent_client_protocol_schema::v1::{McpServer, McpServerHttp};
use ora_contracts::PublicError;
use ora_domain::SessionId;
use pretty_assertions::assert_eq;

/// Serves one tool server to every session and writes down what it is told.
#[derive(Clone, Default)]
struct RecordingTools(Arc<Mutex<Vec<String>>>);

impl RecordingTools {
    fn note(&self, what: String) {
        self.0.lock().unwrap().push(what);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl HostTools for RecordingTools {
    async fn servers(
        &self,
        _session: &SessionId,
        workspace: &WorkspaceId,
    ) -> Result<Vec<McpServer>, RuntimeError> {
        self.note(format!("servers of {workspace}"));
        Ok(vec![McpServer::Http(McpServerHttp::new(
            "host-tools",
            "http://127.0.0.1:9/mcp",
        ))])
    }

    async fn introduction(&self, _session: &SessionId) -> Option<String> {
        self.note("introduction".to_owned());
        Some("The project is elsewhere.".to_owned())
    }

    fn turn_began(&self, _session: &SessionId, turn: &str) {
        self.note("began".to_owned());
        self.note(turn.to_owned());
    }

    fn turn_ended(&self, _session: &SessionId, turn: &str, cause: Option<PromptEndCause>) {
        self.note(turn.to_owned());
        self.note(format!("ended: {cause:?}"));
    }
}

struct ToolTestHost;

impl AgentRuntimeHost for ToolTestHost {
    type Store = MemorySessionStore;
    type Attach = MockAgentAttach;
    type Setup = ControllableMcpSetup;
    type Skills = DynamicSkillCatalog;
    type Events = RecordedEvents;
    type Directory = FixedDir;
    type Tools = RecordingTools;
}

struct Running {
    manager: AgentRuntimeManager<ToolTestHost>,
    frames: Arc<Mutex<Vec<Value>>>,
    tools: RecordingTools,
    scheduler: Scheduler,
    directory: TempDir,
}

impl Running {
    async fn start(attach: MockAgentAttach) -> Self {
        ora_logging::initialize_test_clock();
        let directory = TempDir::new().unwrap();
        let frames = Arc::new(Mutex::new(Vec::new()));
        attach
            .install(
                directory.path(),
                /*provider_prefix*/ "t",
                /*additional_directories_supported*/ false,
                /*legacy_effect_resources*/ false,
                frames.clone(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
            )
            .await;
        let tools = RecordingTools::default();
        let scheduler = Scheduler::new(chrono_tz::Asia::Shanghai);
        let manager = AgentRuntimeManager::new(AgentRuntimeSetup::<ToolTestHost> {
            redactions: RedactionRegistry::default(),
            attach: Arc::new(attach),
            store: MemorySessionStore::default(),
            directory: FixedDir(directory.path().to_path_buf()),
            session_setup: ControllableMcpSetup::default(),
            host_tools: tools.clone(),
            skill_catalog: DynamicSkillCatalog::default(),
            events: RecordedEvents::default(),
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
            frames,
            tools,
            scheduler,
            directory,
        }
    }

    async fn session(&self) -> Result<String, RuntimeError> {
        let request = StartSessionRequest {
            workspace_id: "ws-1".into(),
            agent_ref: PLUGIN_ID.into(),
            model: None,
        };
        Ok(self.manager.start_session(request).await?.session.id)
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        let frames = self.frames.lock().unwrap();
        acp_methods(&frames, method).into_iter().cloned().collect()
    }
}

/// Every setup of the agent carries the tools, and every new context of it the introduction.
#[tokio::test]
async fn a_new_context_gets_the_tools_and_hears_about_them_once() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    send_prompt(&running.manager, &session, "first").await;
    send_prompt(&running.manager, &session, "second").await;
    running
        .manager
        .stop_session(StopSessionRequest {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    send_prompt(&running.manager, &session, "after a restart").await;

    let served: Vec<_> = ["session/new", "session/load"]
        .into_iter()
        .flat_map(|method| running.sent(method))
        .map(|frame| frame["params"]["mcpServers"][0]["name"].clone())
        .collect();
    assert_eq!(served, ["host-tools", "host-tools"]);
    let prompts: Vec<_> = running
        .sent("session/prompt")
        .iter()
        .map(prompt_texts)
        .collect();
    let introduction = "The project is elsewhere.".to_owned();
    assert_eq!(
        prompts,
        [
            vec![introduction.clone(), "first".to_owned()],
            vec!["second".to_owned()],
            vec![introduction.clone(), "after a restart".to_owned()],
        ]
    );
    let sessions = running.directory.path().join("sessions");
    let history = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(history).unwrap();
    assert!(
        history.contains("after a restart") && !history.contains(&introduction),
        "what only the agent is told stays out of the conversation"
    );
    running.scheduler.shutdown().await;
}

/// A turn has one name from before it is sent until it is over.
#[tokio::test]
async fn the_host_hears_when_a_turn_begins_and_ends() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    running.tools.take();
    send_prompt(&running.manager, &session, "go").await;
    // The actor reports the end after the stream has told the caller.
    running
        .manager
        .stop_session(StopSessionRequest {
            session_id: session,
        })
        .await
        .unwrap();
    let noted = running.tools.take();
    let turn = noted[1].clone();
    assert_eq!(
        noted,
        [
            "began",
            &turn,
            "introduction",
            &turn,
            "ended: Some(Settled)"
        ]
    );
    running.scheduler.shutdown().await;
}

/// Without the tools the agent would do its work on the wrong computer.
#[tokio::test]
async fn an_agent_that_cannot_use_the_tools_is_refused() {
    let attach = MockAgentAttach::default();
    attach
        .controls
        .without_http_mcp
        .store(true, Ordering::Release);
    let running = Running::start(attach).await;
    let error = running.session().await.unwrap_err();
    assert!(matches!(
        error.public_error(),
        PublicError::RemoteToolsUnsupported(_)
    ));
    assert_eq!(running.sent("session/new"), Vec::<Value>::new());
    running.scheduler.shutdown().await;
}
