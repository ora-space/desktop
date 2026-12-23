//! What a session's agent gets from the host's own tools, and when the host hears about its turns.

use super::*;
use crate::{HostCall, HostCallSink, HostToolNames, HostTools, PromptEndCause};
use agent_client_protocol_schema::v1::{
    McpServer, McpServerHttp, ToolCallStatus, ToolCallUpdateFields,
};
use ora_contracts::PublicError;
use ora_domain::SessionId;
use pretty_assertions::assert_eq;

/// Serves one tool server to every session and writes down what it is told.
#[derive(Clone, Default)]
struct RecordingTools {
    notes: Arc<Mutex<Vec<String>>>,
    /// Reported as soon as the next turn begins, before the agent says anything.
    calls: Arc<Mutex<Vec<HostCall>>>,
}

impl RecordingTools {
    fn note(&self, what: String) {
        self.notes.lock().unwrap().push(what);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.notes.lock().unwrap())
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

    fn turn_began(
        &self,
        _session: &SessionId,
        turn: &str,
        sink: HostCallSink,
    ) -> Option<HostToolNames> {
        self.note("began".to_owned());
        self.note(turn.to_owned());
        for call in self.calls.lock().unwrap().drain(..) {
            sink.show(call);
        }
        Some(HostToolNames {
            names: &["host_read"],
            other_tool_key: "host/other",
        })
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
    /// What the agent says during the next turn.
    updates: Arc<Mutex<Vec<Value>>>,
    scheduler: Scheduler,
    directory: TempDir,
}

impl Running {
    async fn start(attach: MockAgentAttach) -> Self {
        ora_logging::initialize_test_clock();
        let directory = TempDir::new().unwrap();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let updates = Arc::<Mutex<Vec<Value>>>::default();
        attach
            .install(
                directory.path(),
                /*provider_prefix*/ "t",
                /*additional_directories_supported*/ false,
                /*legacy_effect_resources*/ false,
                frames.clone(),
                Arc::default(),
                updates.clone(),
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
            updates,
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

/// The host's facts make one card with the agent's messages about the same call, live and on
/// record, and calls of other tools are told apart from it.
#[tokio::test]
async fn the_facts_of_the_host_replace_the_words_of_the_agent() {
    let running = Running::start(MockAgentAttach::default()).await;
    let session = running.session().await.unwrap();
    running.tools.calls.lock().unwrap().push(HostCall {
        id: "call-1".into(),
        named_by_agent: true,
        fields: ToolCallUpdateFields::new()
            .title("/srv/a.txt".to_owned())
            .status(ToolCallStatus::Completed),
        meta: serde_json::from_value(json!({ "host/call": 1 })).unwrap(),
    });
    let words = |id: &str, title: &str| {
        [
            json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title }),
            json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": id,
                "status": "completed",
                "rawOutput": format!("output of {id}"),
            }),
        ]
    };
    running
        .updates
        .lock()
        .unwrap()
        .extend([words("call-1", "host_read"), words("call-2", "glob")].concat());
    send_prompt(&running.manager, &session, "go").await;

    let sessions = running.directory.path().join("sessions");
    let path = ora_history::history_path(&sessions, &session).unwrap();
    let history = std::fs::read_to_string(path).unwrap();
    // The last line about a call is its settled state.
    let card = |id: &str| -> Value {
        history
            .lines()
            .filter(|line| line.contains(&format!("\"toolCallId\":\"{id}\"")))
            .map(|line| find_card(&serde_json::from_str(line).unwrap()).unwrap())
            .next_back()
            .unwrap()
    };
    let facts = |card: Value| [card["title"].clone(), card["_meta"].clone()];
    assert_eq!(
        facts(card("call-1")),
        [json!("/srv/a.txt"), json!({ "host/call": 1 })]
    );
    assert_eq!(
        facts(card("call-2")),
        [json!("glob"), json!({ "host/other": true })]
    );
    assert!(!history.contains("output of call-1"));
    running.scheduler.shutdown().await;
}

/// The object with the call's number, wherever the record puts it.
fn find_card(value: &Value) -> Option<Value> {
    match value {
        Value::Object(fields) if fields.contains_key("toolCallId") => Some(value.clone()),
        Value::Object(fields) => fields.values().find_map(find_card),
        Value::Array(items) => items.iter().find_map(find_card),
        _ => None,
    }
}
